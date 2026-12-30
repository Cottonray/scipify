//! Finds the definition each reference points to, once every file is read. Ambiguous references stay unlinked.

use crate::model::{File, Kind, Span, Target};
use crate::names::{Names, family, join};
use crate::schema::Schema;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

/// File index, and definition index within it.
pub type Id = (usize, usize);

pub struct Link {
    pub span: Span,
    pub to: Id,
}

struct Index<'a> {
    files: &'a [File],
    code: Names<'a>,
    schema: Schema<'a>,
    keys: HashMap<&'a str, Vec<Id>>,
    /// JavaScript globals
    scripts: HashMap<&'a str, Vec<Id>>,
    types: HashMap<&'a str, Vec<Id>>,
    /// Types by their full name: the package, the types they are written inside, and their own name
    full: HashMap<String, Id>,
    functions: HashMap<&'a str, Vec<Id>>,
    elements: HashMap<&'a str, Vec<Id>>,
    resources: HashMap<&'a str, Vec<Id>>,
    /// Names apps give their web pages, and the methods pages may call
    bridges: HashMap<&'a str, Vec<Id>>,
    /// What an app answers a command with, by the name of the command
    answers: HashMap<&'a str, Vec<Id>>,
    exposed: HashMap<&'a str, Vec<Id>>,
    stems: HashMap<&'a str, Vec<usize>>,
    names: HashMap<&'a str, Vec<usize>>,
    members: HashMap<(Id, &'a str), usize>,
    parents: HashMap<Id, Vec<&'a str>>,
    /// Files loaded with each page. A script sees only what the pages that load it have
    pages: Vec<HashSet<usize>>,
    opened_by: Vec<Vec<usize>>,
    /// Files loaded by layouts. Every screen shown inside a layout shares them
    layout: HashSet<usize>,
    /// The script a router pairs with a page by name: `X.js` for `X_V.jsp`
    paired: Vec<Option<usize>>,
}

/// A script loaded by more pages than this is shared, so pages cannot narrow its candidates.
const SHARED: usize = 60;

pub fn resolve(files: &[File]) -> Vec<Vec<Link>> {
    let index = Index::new(files);
    (0..files.len()).into_par_iter().map(|f| index.links(f)).collect()
}

/// The full name of a type: its package, the types it is written inside, and its own name.
fn full(file: &File, d: usize) -> String {
    let mut names = vec![file.defs[d].name.as_str()];
    let mut outer = file.defs[d].parent;
    while let Some(o) = outer.filter(|o| file.defs[*o].kind.is_type()) {
        names.push(&file.defs[o].name);
        outer = file.defs[o].parent;
    }
    names.extend(Some(file.package.as_str()).filter(|p| !p.is_empty()));
    names.reverse();
    names.join(".")
}

/// Folders Android sorts resources into. `layout-land` and the like count as `layout`.
const RESOURCE_KINDS: [&str; 14] =
    ["anim", "animator", "color", "drawable", "font", "interpolator", "layout", "menu", "mipmap", "navigation", "raw", "transition", "values", "xml"];

/// The folder a resource sits in, such as `layout-land` in `app/src/main/res/layout-land/main.xml`.
/// A build may add resource folders under other names, such as `res-test`. `resources` is a Java folder.
pub fn resource_folder(path: &str) -> Option<&str> {
    let mut up = path.rsplit('/').skip(1);
    let (folder, root) = (up.next()?, up.next()?);
    let named = |rest: &str| rest.starts_with(|c: char| c == '-' || c == '_' || c.is_ascii_uppercase());
    let added = || root.strip_prefix("res").is_some_and(named) && RESOURCE_KINDS.contains(&folder.split('-').next().unwrap_or(folder));
    (root == "res" || added()).then_some(folder)
}

pub fn common(a: &str, b: &str) -> usize {
    a.split('/').zip(b.split('/')).take_while(|(x, y)| x == y).count()
        + a.rsplit('/').skip(1).zip(b.rsplit('/').skip(1)).take_while(|(x, y)| x == y).count()
}

impl<'a> Index<'a> {
    fn new(files: &'a [File]) -> Self {
        let mut index = Index {
            files,
            code: Names::new(files),
            schema: Schema::new(files),
            keys: HashMap::new(),
            scripts: HashMap::new(),
            types: HashMap::new(),
            full: HashMap::new(),
            functions: HashMap::new(),
            elements: HashMap::new(),
            resources: HashMap::new(),
            bridges: HashMap::new(),
            answers: HashMap::new(),
            exposed: HashMap::new(),
            stems: HashMap::new(),
            names: HashMap::new(),
            members: HashMap::new(),
            parents: HashMap::new(),
            pages: vec![],
            opened_by: vec![vec![]; files.len()],
            layout: HashSet::new(),
            paired: vec![],
        };
        for (f, file) in files.iter().enumerate() {
            index.stems.entry(file.stem()).or_default().push(f);
            index.names.entry(&file.defs[0].name).or_default().push(f);
            let jvm = matches!(file.language, "Java" | "Kotlin");
            let code = family(file).is_some() || !file.areas.is_empty();
            for (d, def) in file.defs.iter().enumerate().skip(1) {
                if def.kind == Kind::Bridge {
                    let table = if file.commands.contains(&d) { &mut index.answers } else { &mut index.bridges };
                    table.entry(&def.name).or_default().push((f, d));
                    continue;
                }
                // Apps that find the handler of a command by its name write it between underscores: `_scan_`
                let handles = matches!(file.language, "Java" | "Kotlin" | "Swift") && matches!(def.kind, Kind::Method | Kind::Function);
                if let Some(name) = def.name.strip_prefix('_').and_then(|n| n.strip_suffix('_')).filter(|n| handles && !n.is_empty()) {
                    index.answers.entry(name).or_default().push((f, d));
                }
                if file.exposed.contains(&d) {
                    index.exposed.entry(&def.name).or_default().push((f, d));
                }
                if file.shared.contains(&d) {
                    index.scripts.entry(&def.name).or_default().push((f, d));
                    continue;
                }
                if code && def.kind != Kind::Element {
                    continue;
                }
                let table = match def.kind {
                    Kind::Element => &mut index.elements,
                    Kind::Resource => &mut index.resources,
                    Kind::Key => &mut index.keys,
                    _ if !jvm => &mut index.scripts,
                    k if k.is_type() => &mut index.types,
                    _ if def.parent.is_none() => &mut index.functions,
                    _ => &mut index.functions,
                };
                if !(jvm && def.parent.is_some() && !def.kind.is_type()) {
                    table.entry(&def.name).or_default().push((f, d));
                }
                if jvm && def.kind.is_type() {
                    index.full.entry(full(file, d)).or_insert((f, d));
                }
                if let Some(p) = def.parent.filter(|_| jvm) {
                    index.members.entry(((f, p), def.name.as_str())).or_insert(d);
                }
            }
            for (d, name) in &file.parents {
                index.parents.entry((f, *d)).or_default().push(name);
            }
        }
        index.paired = (0..files.len()).map(|f| index.script_of(f)).collect();
        let direct: Vec<Vec<usize>> = files
            .par_iter()
            .enumerate()
            .map(|(f, file)| file.refs.iter().filter(|r| r.target == Target::Path).filter_map(|r| index.path(f, &r.parts[0].0)).chain(index.paired[f]).collect())
            .collect();
        index.pages = (0..files.len())
            .into_par_iter()
            .map(|f| {
                let mut seen = HashSet::new();
                let mut todo = direct[f].clone();
                while let Some(next) = todo.pop() {
                    if seen.insert(next) {
                        todo.extend(&direct[next]);
                    }
                }
                seen
            })
            .collect();
        for (page, opened) in index.pages.iter().enumerate() {
            for f in opened {
                index.opened_by[*f].push(page);
            }
            if files[page].path.to_ascii_lowercase().split('/').rev().skip(1).any(|d| d == "layout" || d == "layouts") {
                index.layout.extend(opened);
            }
        }
        index
    }

    /// The script named after a page. The router loads it by name, so the JSP does not mention it.
    fn script_of(&self, page: usize) -> Option<usize> {
        let file = &self.files[page];
        if file.language != "JSP" {
            return None;
        }
        let name = file.stem().strip_suffix("_V")?;
        let found = self.stems.get(name)?.iter().filter(|f| self.files[**f].language == "JavaScript");
        found.max_by_key(|f| common(&self.files[**f].path, &file.path)).copied()
    }

    /// The file a path names: next to this file, further up, or anywhere if only one file ends with it.
    fn exact(&self, from: usize, path: &str) -> Option<usize> {
        let found = self.names.get(path.rsplit('/').next()?)?;
        let at = |whole: &str| found.iter().find(|f| **f != from && self.files[**f].path == whole).copied();
        let mut base = Some(self.files[from].path.rsplit_once('/').map_or("", |(d, _)| d));
        while let Some(b) = base {
            if let Some(f) = at(&join(b, path)) {
                return Some(f);
            }
            if path.starts_with('.') {
                return None;
            }
            base = (!b.is_empty()).then(|| b.rsplit_once('/').map_or("", |(d, _)| d));
        }
        // Include folders are given to the compiler, not written in the source
        let end = format!("/{}", path.trim_start_matches('/'));
        let mut anywhere = found.iter().filter(|f| **f != from && self.files[**f].path.ends_with(&end));
        let one = anywhere.next().filter(|_| anywhere.next().is_none()).copied();
        one.filter(|_| path.contains('/') || matches!(self.files[from].language, "C" | "C++" | "Pro*C" | "SQL" | "PL/SQL" | "Ruby"))
    }

    /// The file sharing the longest path suffix. The front of the path is a URL set by the server, so it does not match.
    fn path(&self, from: usize, path: &str) -> Option<usize> {
        if family(&self.files[from]).is_some() || matches!(self.files[from].language, "YAML" | "JSON" | "SQL" | "PL/SQL") {
            return self.exact(from, path);
        }
        let name = path.rsplit('/').next().filter(|n| !n.is_empty())?;
        let same = |f: &usize| self.files[*f].path.rsplit('/').zip(path.rsplit('/')).take_while(|(a, b)| a == b).count();
        let near = &self.files[from].path;
        // Minified files are usually skipped, so fall back to the original
        let found = self.names.get(name).or_else(|| self.names.get(name.replace(".min.", ".").as_str()))?;
        found.iter().filter(|f| **f != from).max_by_key(|f| (same(f), common(&self.files[**f].path, near))).copied()
    }

    fn unit(&self, from: usize, name: &str) -> Option<usize> {
        let near = &self.files[from].path;
        let action = format!("{name}_A");
        let view = format!("{name}_V");
        for (stem, end) in [(action.as_str(), "jsp"), (&view, "jsp"), (name, "jsp"), (name, "html"), (name, "xml"), (name, "js")] {
            let found = self.stems.get(stem).into_iter().flatten().filter(|f| **f != from && self.files[**f].path.ends_with(&format!(".{end}")));
            if let Some(f) = found.max_by_key(|f| common(&self.files[**f].path, near)) {
                return Some(*f);
            }
        }
        None
    }

    /// Among globals of the same name, prefer the same file, then the same page, then a unique one.
    fn visible(&self, from: usize, found: &[Id]) -> Option<Id> {
        if let Some(id) = found.iter().find(|id| id.0 == from) {
            return Some(*id);
        }
        if let Some(id) = found.iter().find(|id| self.pages[from].contains(&id.0)) {
            return Some(*id);
        }
        let pages = &self.opened_by[from];
        if pages.len() <= SHARED {
            if let Some(id) = found.iter().find(|id| pages.iter().any(|p| *p == id.0 || self.pages[*p].contains(&id.0))) {
                return Some(*id);
            }
        }
        // Screen scripts run inside a layout. A standalone HTML page sees only what it loads
        if self.files[from].language != "HTML" {
            if let Some(id) = found.iter().find(|id| self.layout.contains(&id.0)) {
                return Some(*id);
            }
        }
        (found.len() == 1).then(|| found[0])
    }

    fn type_named(&self, from: usize, name: &str) -> Option<Id> {
        let short = name.rsplit('.').next()?;
        let found = self.types.get(short)?;
        let file = &self.files[from];
        let is_type = |id: &Id| self.files[id.0].defs[id.1].kind.is_type();
        if let Some((before, _)) = name.rsplit_once('.').filter(|_| !name.starts_with('.')) {
            // A full name, or a type written inside the one named before it: `Map.Entry` is no other Entry
            return self.full.get(name).copied().or_else(|| {
                let outer = self.type_named(from, before)?;
                self.full.get(&format!("{}.{short}", full(&self.files[outer.0], outer.1))).copied()
            });
        }
        if let Some(id) = found.iter().find(|id| id.0 == from) {
            return Some(*id);
        }
        for import in &file.imports {
            if import.ends_with(&format!(".{short}")) {
                // Imported by name but not in this source: it belongs to a library
                return self.full.get(import.as_str()).copied();
            }
        }
        // A type written inside another goes by its short name only where it is imported: `import a.Outer.*`
        let within = |outer: &str| self.full.get(&format!("{outer}.{short}")).copied();
        let own = if file.package.is_empty() { self.full.get(short).copied() } else { within(&file.package) };
        own.or_else(|| file.imports.iter().filter_map(|i| i.strip_suffix(".*")).find_map(within)).or_else(|| {
            let mut top = found.iter().filter(|id| !self.files[id.0].defs[id.1].parent.is_some_and(|p| is_type(&(id.0, p))));
            top.next().filter(|_| top.next().is_none()).copied()
        })
    }

    fn member(&self, owner: Id, name: &str, depth: usize) -> Option<Id> {
        if let Some(d) = self.members.get(&(owner, name)) {
            return Some((owner.0, *d));
        }
        if depth == 0 {
            return None;
        }
        self.parents.get(&owner)?.iter().find_map(|p| self.member(self.type_named(owner.0, p)?, name, depth - 1))
    }

    fn function(&self, from: usize, name: &str) -> Option<Id> {
        let found = self.functions.get(name)?;
        let file = &self.files[from];
        found
            .iter()
            .find(|id| {
                let package = &self.files[id.0].package;
                id.0 == from || *package == file.package || file.imports.iter().any(|i| *i == format!("{package}.{name}") || *i == format!("{package}.*"))
            })
            .copied()
    }

    fn jvm(&self, from: usize, local: &Option<String>, class: Option<usize>, parts: &[(String, Span)], out: &mut Vec<Link>) {
        let kind_of = |id: Id| &self.files[id.0].defs[id.1];
        let type_of = |id: Id| if kind_of(id).kind.is_type() { Some(id) } else { self.type_named(id.0, &kind_of(id).ty).filter(|_| !kind_of(id).ty.is_empty()) };
        let class = class.map(|c| (from, c));
        let (first, span) = &parts[0];
        let mut owner = match local {
            Some(ty) if ty.is_empty() => return,
            Some(ty) => self.type_named(from, ty),
            None if first == "this" => class,
            None => {
                // Inner classes can use members of the outer class
                let mut at = class;
                let mut found = None;
                while let Some(c) = at.filter(|_| found.is_none()) {
                    found = self.member(c, first, 5);
                    at = kind_of(c).parent.map(|p| (from, p));
                }
                let found = found.or_else(|| self.type_named(from, first)).or_else(|| self.function(from, first));
                let Some(id) = found else { return };
                out.push(Link { span: *span, to: id });
                type_of(id)
            }
        };
        for (name, span) in &parts[1..] {
            let Some(id) = owner.and_then(|o| self.member(o, name, 5)) else { return };
            out.push(Link { span: *span, to: id });
            owner = type_of(id);
        }
    }

    /// What a page calls in the app that shows it: `App.scan()` for a name given with `addJavascriptInterface`,
    /// `webkit.messageHandlers.App.postMessage()` for a message handler of a WKWebView.
    fn bridge(&self, parts: &[(String, Span)], out: &mut Vec<Link>) {
        let parts = if matches!(parts.first().map(|p| p.0.as_str()), Some("window" | "globalThis")) { &parts[1..] } else { parts };
        let ios = parts.len() > 2 && parts[0].0 == "webkit" && parts[1].0 == "messageHandlers";
        let Some(((name, span), rest)) = parts[if ios { 2 } else { 0 }..].split_first() else { return };
        let def = |id: &Id| &self.files[id.0].defs[id.1];
        let found: Vec<Id> = self.bridges.get(name.as_str()).into_iter().flatten().filter(|id| (self.files[id.0].language == "Swift") == ios).copied().collect();
        if let [one] = found[..] {
            out.push(Link { span: *span, to: one });
        }
        let Some((method, span)) = rest.first().filter(|_| !found.is_empty()) else { return };
        let (mut hits, mut unknown) = (vec![], false);
        for id in &found {
            let ty = &def(id).ty;
            if ios {
                // Every message arrives in one method
                hits.extend(self.code.method(id.0, ty, "userContentController").filter(|_| !ty.is_empty() && method == "postMessage"));
                continue;
            }
            match self.type_named(id.0, ty).filter(|_| !ty.is_empty()) {
                Some(owner) => hits.extend(self.member(owner, method, 5).filter(|m| self.files[m.0].exposed.contains(&m.1))),
                None => unknown = true,
            }
        }
        // The object that answers may be anything, so the method has to be the only one of its name
        if hits.is_empty() && unknown {
            hits = self.exposed.get(method.as_str()).cloned().unwrap_or_default();
        }
        hits.sort();
        hits.dedup();
        if let [one] = hits[..] {
            out.push(Link { span: *span, to: one });
        }
    }

    fn links(&self, from: usize) -> Vec<Link> {
        let file = &self.files[from];
        let mut out = vec![];
        // Not written anywhere in the source, so attach it to the start of the file
        out.extend(self.paired[from].map(|to| Link { span: Span::default(), to: (to, 0) }));
        for r in &file.refs {
            let (name, span) = &r.parts[0];
            let to = match &r.target {
                Target::Script => {
                    // Try the longest name first: a.b.c, then a.b, then a
                    let mut full: Vec<&str> = r.parts.iter().map(|p| p.0.as_str()).take(5).collect();
                    let mut hit = None;
                    while !full.is_empty() && hit.is_none() {
                        let found = self.scripts.get(full.join(".").as_str()).and_then(|found| self.visible(from, found));
                        hit = found.map(|id| Link { span: r.parts[full.len() - 1].1, to: id });
                        full.pop();
                    }
                    match hit {
                        Some(link) => out.push(link),
                        None => self.bridge(&r.parts, &mut out),
                    }
                    continue;
                }
                Target::Command => {
                    // The Android app and the iOS app may each answer the same command
                    for swift in [false, true] {
                        let mut found: Vec<&Id> = self.answers.get(name.as_str()).into_iter().flatten().filter(|id| (self.files[id.0].language == "Swift") == swift).collect();
                        // A handler registered under the name says more than a method that carries it
                        let registered = |id: &&Id| self.files[id.0].defs[id.1].kind == Kind::Bridge;
                        if found.iter().any(registered) {
                            found.retain(registered);
                        }
                        if let Some(first) = found.first().filter(|first| found.iter().all(|id| id.0 == first.0)) {
                            out.push(Link { span: *span, to: **first });
                        }
                    }
                    continue;
                }
                Target::Page => {
                    // Nothing says which page the app shows, so only one file may have the name. Try a.b, then a
                    let mut full: Vec<&str> = r.parts.iter().map(|p| p.0.as_str()).take(5).collect();
                    while !full.is_empty() {
                        let found: Vec<&Id> = self.scripts.get(full.join(".").as_str()).into_iter().flatten().filter(|id| matches!(self.files[id.0].language, "JavaScript" | "TypeScript" | "HTML" | "JSP")).collect();
                        if let Some(first) = found.first() {
                            if found.iter().all(|id| id.0 == first.0) {
                                out.push(Link { span: r.parts[full.len() - 1].1, to: **first });
                            }
                            break;
                        }
                        full.pop();
                    }
                    continue;
                }
                Target::Jvm { local, class } => {
                    self.jvm(from, local, *class, &r.parts, &mut out);
                    continue;
                }
                Target::Code { local, owner } => {
                    let before = out.len();
                    self.code.links(from, owner, local, &r.parts, &self.pages[from], &mut out);
                    if out.len() == before && local.is_none() && family(file) == Some("JavaScript") {
                        self.bridge(&r.parts, &mut out);
                    }
                    continue;
                }
                Target::Sql { area, place } => {
                    self.schema.links(from, *area, *place, &r.parts, &mut out);
                    continue;
                }
                Target::Module => self.code.module(from, name).first().map(|f| (*f, 0)),
                Target::Key => {
                    let near = |id: &&Id| (id.0 == from, common(&self.files[id.0].path, &file.path));
                    self.keys.get(name.as_str()).and_then(|found| found.iter().filter(|id| id.0 == from || !name.starts_with('&')).max_by_key(near)).copied()
                }
                Target::Type => self.type_named(from, name),
                Target::Element => self.elements.get(name.as_str()).and_then(|found| {
                    let found: Vec<Id> = found.iter().copied().filter(|id| id.0 == from || self.pages[from].contains(&id.0) || self.together(from, id.0)).collect();
                    found.into_iter().max_by_key(|id| (id.0 == from, common(&self.files[id.0].path, &file.path)))
                }),
                Target::Unit => self.unit(from, name).map(|f| (f, 0)),
                Target::Path => self.path(from, name).map(|f| (f, 0)),
                Target::Resource => {
                    let near = |f: usize| common(&self.files[f].path, &file.path);
                    let (kind, short) = name.split_once('/').unwrap_or(("", name));
                    match self.resources.get(name.as_str()) {
                        Some(found) => found.iter().max_by_key(|id| (id.0 == from, near(id.0))).copied(),
                        None => self.stems.get(short).into_iter().flatten().filter(|f| resource_folder(&self.files[**f].path).is_some_and(|folder| folder.starts_with(kind))).max_by_key(|f| near(**f)).map(|f| (*f, 0)),
                    }
                }
            };
            if let Some(to) = to.filter(|to| *to != (from, 0)) {
                out.push(Link { span: *span, to });
            }
        }
        out
    }

    /// Whether a script and a page are loaded together.
    fn together(&self, script: usize, page: usize) -> bool {
        self.pages[page].contains(&script) || self.opened_by[script].len() <= SHARED && self.opened_by[script].iter().any(|p| self.pages[*p].contains(&page))
    }
}
