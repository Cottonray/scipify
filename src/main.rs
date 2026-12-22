//! scipify — reads source code without building it and writes a SCIP index. See README.md for usage.

mod code;
mod data;
mod flow;
mod jvm;
mod markup;
mod model;
mod names;
mod resolve;
mod schema;
mod script;
mod sql;
mod syntax;
mod write;

use anyhow::{Context, Result, bail};
use model::File;
use rayon::prelude::*;
use regex::Regex;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Instant;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const USAGE: &str = "scipify [--name NAME] [--skip REGEX]... [--out index.scip] [--gaps gaps.tsv] <DIR | - (tar on stdin)>
       scipify flow --watch REGEX [--skip REGEX]... [--out flow.jsonl] <DIR | ->";
/// Anything larger is bundled or generated.
const LARGEST: u64 = 2 << 20;

struct Options {
    name: String,
    skip: Vec<Regex>,
    out: String,
    /// Where to list unresolved references and unparsable spots
    gaps: Option<String>,
    /// `flow` lists the order in which these names are reached instead of writing an index
    watch: Option<flow::Watch>,
    from: String,
}

fn options() -> Result<Options> {
    let mut o = Options { name: "source".into(), skip: vec![], out: "index.scip".into(), gaps: None, watch: None, from: String::new() };
    let mut args = std::env::args().skip(1).peekable();
    let flow = args.next_if(|a| a == "flow").is_some();
    if flow {
        o.out = "flow.jsonl".into();
    }
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value\n{USAGE}"));
        match arg.as_str() {
            "--name" => o.name = value()?,
            "--skip" => o.skip.push(Regex::new(&value()?)?),
            "--watch" if flow => o.watch = Some(flow::Watch::new(&value()?)?),
            "--gaps" if !flow => o.gaps = Some(value()?),
            "--out" => o.out = value()?,
            "--version" | "-V" => {
                println!("scipify {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            _ if arg.starts_with("--") || !o.from.is_empty() => bail!("unknown argument: {arg}\n{USAGE}"),
            _ => o.from = arg,
        }
    }
    if o.from.is_empty() || flow && o.watch.is_none() {
        bail!(USAGE);
    }
    Ok(o)
}

fn language(path: &str) -> Option<&'static str> {
    match path.rsplit('/').next()? {
        // Read only for the names imports use
        "go.mod" => return Some("Go module"),
        "Cargo.toml" => return Some("Cargo"),
        // Generated, and nothing refers to its keys
        "package-lock.json" | "npm-shrinkwrap.json" | "pnpm-lock.yaml" | "composer.lock" => return None,
        _ => {}
    }
    Some(match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "jsp" | "jspf" => "JSP",
        "html" | "htm" => "HTML",
        "js" | "mjs" | "cjs" | "jsx" => "JavaScript",
        "ts" | "mts" | "cts" | "tsx" => "TypeScript",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "xml" => "XML",
        "go" => "Go",
        "rs" => "Rust",
        "c" => "C",
        "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" | "inl" => "C++",
        "cs" => "C#",
        "py" | "pyi" => "Python",
        "php" => "PHP",
        "rb" | "rake" => "Ruby",
        "swift" => "Swift",
        "pc" | "pcc" => "Pro*C",
        "sql" | "ddl" | "pks" | "pkb" | "pls" | "plsql" | "plb" | "pck" | "prc" | "fnc" | "trg" | "tps" | "tpb" | "spc" | "bdy" | "vw" => "PL/SQL",
        "sh" | "bash" => "Shell",
        "yaml" | "yml" => "YAML",
        "json" | "jsonc" | "json5" => "JSON",
        _ => return None,
    })
}

/// Older Korean sources are EUC-KR.
fn decode(bytes: Vec<u8>) -> String {
    let text = String::from_utf8(bytes).unwrap_or_else(|e| encoding_rs::EUC_KR.decode(e.as_bytes()).0.into_owned());
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn sources(o: &Options) -> Result<Vec<(String, Vec<u8>)>> {
    let wanted = |path: &str, size: u64| size <= LARGEST && language(path).is_some() && !o.skip.iter().any(|s| s.is_match(path));
    let mut out = vec![];
    if o.from == "-" {
        for entry in tar::Archive::new(std::io::stdin().lock()).entries()? {
            let mut entry = entry?;
            let path = entry.path()?.to_string_lossy().into_owned();
            if entry.header().entry_type().is_file() && wanted(&path, entry.size()) {
                let mut bytes = vec![];
                entry.read_to_end(&mut bytes)?;
                out.push((path, bytes));
            }
        }
    } else {
        let root = Path::new(&o.from);
        for entry in walkdir::WalkDir::new(root).into_iter().filter_entry(|e| e.file_name() != ".git") {
            let entry = entry?;
            let path = entry.path().strip_prefix(root)?.to_string_lossy().replace('\\', "/");
            if entry.file_type().is_file() && wanted(&path, entry.metadata()?.len()) {
                out.push((path, std::fs::read(entry.path())?));
            }
        }
    }
    out.sort();
    Ok(out)
}

static EXEC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bEXEC\s+(SQL|ORACLE)\b").unwrap());

fn read(path: String, bytes: Vec<u8>) -> Option<File> {
    let language = language(&path)?;
    let mut file = File::new(path, language, decode(bytes));
    markup::describe(&mut file);
    let grammar = match language {
        "JSP" | "HTML" => {
            markup::page(&mut file);
            return Some(file);
        }
        "XML" => {
            markup::xml(&mut file);
            return Some(file);
        }
        "PL/SQL" => {
            let text = std::mem::take(&mut file.text);
            sql::script(&mut file, &text);
            file.text = text;
            return Some(file);
        }
        // `.pc` is also what pkg-config calls its files
        "Pro*C" if !EXEC.is_match(&file.text) && file.text.lines().any(|l| l.starts_with("Version:") || l.starts_with("Libs:")) => return None,
        "Go module" | "Cargo" => {
            let mark = if language == "Cargo" { "name" } else { "module" };
            let line = file.text.lines().find_map(|l| l.trim().strip_prefix(mark).filter(|r| r.starts_with([' ', '='])));
            file.package = line.map_or(String::new(), |l| l.split("//").next().unwrap_or("").trim_matches([' ', '=', '"', '\'']).into());
            return Some(file);
        }
        "Go" => tree_sitter_go::LANGUAGE.into(),
        "Rust" => tree_sitter_rust::LANGUAGE.into(),
        "Pro*C" if !file.text.contains("::") => tree_sitter_c::LANGUAGE.into(),
        "C" => tree_sitter_c::LANGUAGE.into(),
        "C++" | "Pro*C" => tree_sitter_cpp::LANGUAGE.into(),
        "C#" => tree_sitter_c_sharp::LANGUAGE.into(),
        "Python" => tree_sitter_python::LANGUAGE.into(),
        "PHP" => tree_sitter_php::LANGUAGE_PHP.into(),
        "Ruby" => tree_sitter_ruby::LANGUAGE.into(),
        "Swift" => tree_sitter_swift::LANGUAGE.into(),
        "Shell" => tree_sitter_bash::LANGUAGE.into(),
        "YAML" => tree_sitter_yaml::LANGUAGE.into(),
        "JSON" => tree_sitter_json::LANGUAGE.into(),
        "Java" => tree_sitter_java::LANGUAGE.into(),
        "Kotlin" => tree_sitter_kotlin_ng::LANGUAGE.into(),
        "TypeScript" if file.path.ends_with('x') => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "TypeScript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        _ => tree_sitter_javascript::LANGUAGE.into(),
    };
    let text = std::mem::take(&mut file.text);
    let (blank, statements) = if matches!(language, "C" | "C++" | "Pro*C") && EXEC.is_match(&text) { sql::cut(&text) } else { (vec![], vec![]) };
    let parsed = if statements.is_empty() { text.as_bytes() } else { &blank };
    let heads = if matches!(language, "C" | "C++" | "Pro*C") { code::old_heads(parsed) } else { None };
    let (parsed, shifted) = heads.as_ref().map_or((parsed, &[][..]), |h| (&h.0, &h.1));
    if let Some(tree) = syntax::parse(grammar, parsed) {
        syntax::broken(&mut file, tree.root_node());
        let (source, root) = (parsed, tree.root_node());
        file.module = language == "JavaScript" && syntax::children(root).iter().any(|n| matches!(n.kind(), "import_statement" | "export_statement"));
        match language {
            "Java" | "Kotlin" => jvm::extract(&mut file, source, root),
            "YAML" | "JSON" => data::extract(&mut file, source, root),
            "JavaScript" if !file.module => script::extract(&mut file, source, root),
            _ => code::extract(&mut file, source, root, &text, statements),
        }
        if !shifted.is_empty() {
            code::unshift(&mut file, shifted);
        }
    }
    file.text = text;
    Some(file)
}

/// Scripts of one file. JSP and HTML give the ones written in the page.
fn flows(path: &str, bytes: Vec<u8>, watch: &flow::Watch) -> Vec<flow::Flow> {
    let Some(language) = language(path).filter(|l| matches!(*l, "JavaScript" | "TypeScript" | "JSP" | "HTML")) else { return vec![] };
    let text = decode(bytes);
    if !watch.finds(&text) {
        return vec![];
    }
    let source = if matches!(language, "JSP" | "HTML") { markup::page(&mut File::new(path.into(), language, text)) } else { text.into_bytes() };
    let grammar = match language {
        "TypeScript" if path.ends_with('x') => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "TypeScript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        _ => tree_sitter_javascript::LANGUAGE.into(),
    };
    syntax::parse(grammar, &source).map_or(vec![], |tree| flow::read(&source, tree.root_node(), watch))
}

fn main() -> Result<()> {
    #[cfg(target_env = "musl")]
    // SAFETY: called before the first parser is made, with functions from one allocator
    unsafe {
        use libmimalloc_sys::{mi_calloc, mi_free, mi_malloc, mi_realloc};
        tree_sitter::set_allocator(Some(tree_sitter::Allocator { malloc: mi_malloc, calloc: mi_calloc, realloc: mi_realloc, free: mi_free }));
    }
    let o = options()?;
    let began = Instant::now();
    // Scripts squeezed onto one line make deep syntax trees
    rayon::ThreadPoolBuilder::new().stack_size(64 << 20).build_global()?;
    if let Some(watch) = &o.watch {
        let mut found: Vec<_> = sources(&o)?.into_par_iter().map(|(path, bytes)| (flows(&path, bytes, watch), path)).filter(|(f, _)| !f.is_empty()).collect();
        found.sort_by(|a, b| a.1.cmp(&b.1));
        let lines: Vec<_> = found.iter().flat_map(|(flows, path)| flows.iter().map(|f| flow::line(path, f) + "\n")).collect();
        std::fs::write(&o.out, lines.concat())?;
        println!(r#"{{"files":{},"flows":{},"ms":{}}}"#, found.len(), lines.len(), began.elapsed().as_millis());
        return Ok(());
    }
    let files: Vec<File> = sources(&o)?.into_par_iter().filter_map(|(path, bytes)| read(path, bytes)).collect();
    let links = resolve::resolve(&files);
    if let Some(path) = &o.gaps {
        let mut out = String::new();
        for (file, found) in files.iter().zip(&links) {
            let done: std::collections::HashSet<_> = found.iter().map(|l| l.span.start).collect();
            for (line, column) in &file.broken {
                out += &format!("{}\t{}:{}:{}\tSyntax\t\n", file.language, file.path, line + 1, column + 1);
            }
            for r in file.refs.iter().filter(|r| !r.parts.iter().any(|p| done.contains(&p.1.start))) {
                let name: Vec<_> = r.parts.iter().map(|p| p.0.as_str()).collect();
                let kind = format!("{:?}", r.target);
                out += &format!("{}\t{}:{}\t{}\t{}\n", file.language, file.path, r.parts[0].1.start.0 + 1, kind.split(' ').next().unwrap_or(""), name.join("."));
            }
        }
        std::fs::write(path, out)?;
    }
    write::write(&files, &links, &o.name, Path::new(&o.out))?;
    println!(
        r#"{{"files":{},"symbols":{},"links":{},"ms":{}}}"#,
        files.len(),
        files.iter().map(|f| f.defs.len()).sum::<usize>(),
        links.iter().map(Vec::len).sum::<usize>(),
        began.elapsed().as_millis()
    );
    Ok(())
}

#[cfg(test)]
mod tests;
