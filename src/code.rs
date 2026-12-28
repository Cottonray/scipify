//! Languages whose names are found through modules, owners and imports: C, C++, C#, Go, PHP, Python, Ruby, Rust,
//! shell, Swift, TypeScript, and JavaScript modules.

use crate::model::{Def, File, Kind, Ref, Span, Target, Use, brief};
use crate::syntax::{called, command, children, key, literal, span, text};
use crate::sql::{self, Piece};
use regex::Regex;
use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;
use tree_sitter::Node;

/// Separates the names of a chain whose type is still to be found.
pub const STEP: char = '\u{1}';

/// Ends the name of a method that is called.
pub const CALL: &str = "()";

struct Code<'a> {
    file: &'a mut File,
    source: &'a [u8],
    lang: &'static str,
    /// Types of local variables: a name, a chain to evaluate (after `STEP`), or empty if unknown
    scopes: Vec<HashMap<String, String>>,
    /// The enclosing definition, and the type whose members are being read
    parent: Option<usize>,
    owner: String,
    inside: bool,
    /// SQL that is still to be read
    whole: &'a str,
    statements: VecDeque<Piece>,
    /// Bridges answered by a field of a type, whose type is known once the file is read
    fields: Vec<(usize, String, String)>,
}

/// `whole` still has the SQL that is blank in `source`.
pub fn extract(file: &mut File, source: &[u8], root: Node, whole: &str, statements: Vec<Piece>) {
    // Pro*C is C, or C++ if it has to be
    let lang = if file.language != "Pro*C" { file.language } else if whole.contains("::") { "C++" } else { "C" };
    let mut c = Code { file, source, lang, scopes: vec![HashMap::new()], parent: None, owner: String::new(), inside: false, whole, statements: statements.into(), fields: vec![] };
    c.each(root);
    c.embedded((usize::MAX, 0));
    for (bridge, owner, field) in std::mem::take(&mut c.fields) {
        let named = |(d, def): (usize, &Def)| (def.name == field && c.file.owners.get(&d) == Some(&owner)).then(|| made(&def.ty));
        if let Some(ty) = c.file.defs.iter().enumerate().find_map(named) {
            c.file.defs[bridge].ty = ty;
        }
    }
}

/// The type of a value that is made in place, as `infer` gives it for `Handler()`. Empty for anything longer.
fn made(ty: &str) -> String {
    let name = ty.strip_prefix(STEP).unwrap_or(ty);
    if name.starts_with(char::is_uppercase) && !name.contains(STEP) { name.into() } else { String::new() }
}

/// `#if __STDC__` around the two ways to write the head of a function, as Tuxedo's templates do.
static TWO_HEADS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^([ \t]*#[ \t]*if[^\n]*__(?:STDC__|cplusplus)[^\n]*)\n[^#{};]*\n([ \t]*#[ \t]*else\b[^#{}]*\n[ \t]*#[ \t]*endif[^\n]*)\n\s*\{").unwrap());
/// `main(argc, argv)` without a return type.
static NO_TYPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^([A-Za-z_]\w*)[ \t]*\([^;{}()]*\)\s*(?:[^(){};#=]*;\s*)*\{").unwrap());

/// Rewrites heads of C functions the grammar cannot read. Lines given back got `int ` in front, see `unshift`.
pub fn old_heads(source: &[u8]) -> Option<(Vec<u8>, Vec<u32>)> {
    let text = std::str::from_utf8(source).ok()?;
    let mut out = source.to_vec();
    for found in TWO_HEADS.captures_iter(text) {
        for part in [found.get(1), found.get(2)].into_iter().flatten() {
            out[part.range()].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
        }
    }
    let text = String::from_utf8(out).ok()?;
    let head = |at: usize, name: &str| {
        // A type may stand on the line above
        let above = text[..at].trim_end();
        let line = above.rsplit('\n').next().unwrap_or("").trim_start();
        !matches!(name, "if" | "for" | "while" | "switch" | "return" | "else" | "do") && (above.is_empty() || above.ends_with([';', '}']) || above.ends_with("*/") || line.starts_with(['#', '/']))
    };
    let (mut whole, mut rows, mut last) = (String::with_capacity(text.len() + 16), vec![], 0);
    for name in NO_TYPE.captures_iter(&text).filter_map(|c| c.get(1)).filter(|n| head(n.start(), n.as_str())) {
        whole += &text[last..name.start()];
        whole += "int ";
        rows.push(text[..name.start()].matches('\n').count() as u32);
        last = name.start();
    }
    whole += &text[last..];
    (whole.as_bytes() != source).then(|| (whole.into_bytes(), rows))
}

/// Moves what was found on these lines back to where it is written.
pub fn unshift(file: &mut File, rows: &[u32]) {
    let fix = |at: &mut (u32, u32)| at.1 -= if rows.contains(&at.0) { 4.min(at.1) } else { 0 };
    let spans = file.defs.iter_mut().skip(1).flat_map(|d| [&mut d.span, &mut d.body]).chain(file.refs.iter_mut().flat_map(|r| r.parts.iter_mut().map(|p| &mut p.1)));
    spans.for_each(|s| {
        fix(&mut s.start);
        fix(&mut s.end);
    });
}

/// Wrappers whose first argument is the type that matters.
const WRAPPERS: [&str; 30] = [
    "Option", "Result", "Box", "Arc", "Rc", "RefCell", "Mutex", "Cow", "Pin", "Optional", "Awaitable", "Coroutine", "Promise", "Readonly", "Partial",
    "Task", "ValueTask", "Nullable", "unique_ptr", "shared_ptr", "weak_ptr", "std::unique_ptr", "std::shared_ptr", "std::weak_ptr", "MutexGuard", "Ref",
    "RefMut", "Annotated", "Final", "ClassVar",
];

/// The name of a type: `Foo` for `&mut a::Foo<T>`, `*pkg.Foo`, `Option<Foo>` and `Foo | null`. Collections have none.
pub fn type_name(whole: &str) -> String {
    let mut t = whole.trim();
    loop {
        let before = t;
        t = t.trim_start_matches(['&', '*', '?', '(', ':', '\\', ' ', '"', '\'']);
        for word in ["mut ", "const ", "dyn ", "impl ", "struct ", "enum ", "union ", "class ", "static ", "final ", "readonly ", "some ", "any ", "unsigned ", "extern ", "inline "] {
            t = t.strip_prefix(word).unwrap_or(t);
        }
        if before.starts_with("&'") {
            t = t.split_once(' ').map_or("", |(_, rest)| rest);
        }
        if t == before {
            break;
        }
    }
    if t.starts_with('[') || t.contains("[]") {
        return String::new();
    }
    let end = t.find(['<', '[', '?', '*', '&', ' ', ',', ')', '|', '!', '{', '"']).unwrap_or(t.len());
    let head = t[..end].trim_end_matches("::");
    if WRAPPERS.contains(&head) && t[end..].starts_with(['<', '[']) {
        return type_name(&t[end + 1..]);
    }
    head.rsplit([':', '.', '\\']).next().unwrap_or("").to_string()
}

fn type_kind(kind: &str) -> Option<Kind> {
    Some(match kind {
        "struct_item" | "union_item" | "class_definition" | "class" | "class_specifier" | "struct_specifier" | "union_specifier" | "struct_declaration"
        | "record_declaration" | "class_declaration" | "abstract_class_declaration" | "type_item" | "type_alias" | "type_alias_declaration" | "type_spec"
        | "alias_declaration" | "delegate_declaration" | "typealias_declaration" | "associated_type" => Kind::Class,
        "trait_item" | "interface_declaration" | "trait_declaration" | "protocol_declaration" => Kind::Interface,
        "enum_item" | "enum_specifier" | "enum_declaration" => Kind::Enum,
        "mod_item" | "module" | "namespace_definition" | "internal_module" => Kind::Module,
        _ => return None,
    })
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_item" | "function_signature_item" | "function_declaration" | "method_declaration" | "method_elem" | "function_definition" | "method"
            | "singleton_method" | "generator_function_declaration" | "method_definition" | "method_signature" | "abstract_method_signature"
            | "function_signature" | "constructor_declaration" | "protocol_function_declaration" | "init_declaration" | "local_function_statement"
    )
}

const FUNCTION_VALUES: [&str; 4] = ["arrow_function", "function_expression", "generator_function", "lambda"];

impl<'a> Code<'a> {
    fn text(&self, node: Node) -> &'a str {
        text(node, self.source)
    }

    fn each(&mut self, node: Node) {
        children(node).into_iter().for_each(|c| self.walk(c));
    }

    fn field(&mut self, node: Node, name: &str) {
        node.child_by_field_name(name).into_iter().for_each(|c| self.walk(c));
    }

    fn rest(&mut self, node: Node, skip: &[Node]) {
        children(node).into_iter().filter(|c| !skip.iter().any(|s| s.id() == c.id())).for_each(|c| self.walk(c));
    }

    fn scoped(&mut self, node: Node) {
        self.scopes.push(HashMap::new());
        self.each(node);
        self.scopes.pop();
    }

    fn local(&self, name: &str) -> Option<&String> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn set(&mut self, name: &str, ty: String) {
        self.scopes.last_mut().expect("there is always an outer scope").insert(name.trim_start_matches('$').to_string(), ty);
    }

    /// Every name a pattern binds.
    fn bind(&mut self, node: Node, ty: &str) {
        match node.kind() {
            "identifier" | "simple_identifier" | "shorthand_property_identifier_pattern" | "variable_name" | "shorthand_field_identifier" | "field_identifier" => {
                let name = self.text(node);
                let own = self.lang == "Python" && matches!(name, "self" | "cls") && !self.owner.is_empty();
                if !own && !(self.lang == "Rust" && name.starts_with(char::is_uppercase)) {
                    self.set(name, ty.to_string());
                }
            }
            "scoped_identifier" | "scoped_type_identifier" | "type_identifier" | "attribute" | "member_expression" | "subscript" | "field_expression" | "selector_expression"
            | "index_expression" | "subscript_expression" | "call" => self.walk(node),
            "assignment_pattern" | "default_parameter" => {
                let parts = children(node);
                parts.first().into_iter().for_each(|p| self.bind(*p, ty));
                parts.iter().skip(1).for_each(|p| self.walk(*p));
            }
            "tuple_struct_pattern" | "struct_pattern" => {
                let named = node.child_by_field_name("type");
                named.into_iter().for_each(|t| self.walk(t));
                children(node).into_iter().filter(|c| Some(c.id()) != named.map(|t| t.id())).for_each(|c| self.bind(c, ""));
            }
            _ => {
                let parts = children(node);
                let ty = if parts.len() == 1 { ty } else { "" };
                parts.into_iter().for_each(|c| self.bind(c, ty));
            }
        }
    }

    fn define(&mut self, name: Node, kind: Kind, body: Node, ty: String, doc: String) -> usize {
        let written = self.text(name).trim_start_matches('$').to_string();
        self.define_as(written, name, kind, body, ty, doc)
    }

    fn define_as(&mut self, name: String, at: Node, kind: Kind, body: Node, ty: String, doc: String) -> usize {
        let def = self.file.define(Def { name, kind, span: span(at), body: span(body), parent: self.parent, ty, doc });
        if !self.owner.is_empty() && !kind.is_type() && kind != Kind::Module {
            self.file.owners.insert(def, self.owner.clone());
        }
        def
    }

    fn value(&mut self, name: Node, body: Node, ty: String, value: Option<Node>) -> usize {
        let written = self.text(name);
        let constant = written.len() > 1 && !written.contains(|c: char| c.is_lowercase());
        let kind = if constant { Kind::Constant } else if self.owner.is_empty() { Kind::Variable } else { Kind::Field };
        self.define(name, kind, body, ty, value.map_or(String::new(), |v| brief(self.text(v))))
    }

    /// Reads the members of a type.
    fn members(&mut self, node: Node, owner: String, parent: Option<usize>, skip: &[Node]) {
        let outer = (std::mem::replace(&mut self.owner, owner), self.parent, self.inside);
        self.parent = parent.or(self.parent);
        self.inside = false;
        self.scopes.push(HashMap::new());
        self.rest(node, skip);
        self.scopes.pop();
        (self.owner, self.parent, self.inside) = outer;
    }

    /// Reads a function's parameters and body. Names defined in there are local.
    fn body(&mut self, node: Node, skip: &[Node]) {
        let outer = std::mem::replace(&mut self.inside, true);
        self.scopes.push(HashMap::new());
        self.rest(node, skip);
        self.scopes.pop();
        self.inside = outer;
    }

    fn supers(&mut self, name: &str, node: Node) {
        for c in children(node) {
            match c.kind() {
                "class_heritage" | "extends_clause" | "implements_clause" | "extends_type_clause" | "base_class_clause" | "base_list" | "base_clause"
                | "class_interface_clause" | "superclass" | "inheritance_specifier" => self.supers(name, c),
                "argument_list" if node.kind() == "class_definition" => self.supers(name, c),
                "access_specifier" | "type_arguments" | "keyword_argument" | "body_statement" => {}
                _ if matches!(node.kind(), "class_definition" | "class" | "class_declaration" | "abstract_class_declaration" | "interface_declaration" | "class_specifier" | "struct_specifier"
                    | "struct_declaration" | "record_declaration" | "trait_declaration" | "enum_declaration" | "protocol_declaration") => {}
                _ => self.file.supers.push((name.to_string(), type_name(self.text(c)))),
            }
        }
    }

    /// Flattens `a.b(x)::c` into a list of names. Arguments are walked separately.
    fn chain<'t>(&self, node: Node<'t>, inside: &mut Vec<Node<'t>>) -> Option<Vec<(String, Span)>> {
        let named = |n: Node| Some((self.text(n).trim_start_matches('$').to_string(), span(n)));
        let pair = |object: Option<Node<'t>>, name: Option<Node<'t>>, inside: &mut Vec<Node<'t>>| -> Option<Vec<(String, Span)>> {
            let mut parts = match object {
                Some(o) => self.chain(o, inside)?,
                None => vec![],
            };
            parts.extend(self.chain(name?, inside)?);
            Some(parts)
        };
        let of = |name: &str| node.child_by_field_name(name);
        let first = || node.named_child(0);
        match node.kind() {
            "identifier" | "type_identifier" | "field_identifier" | "constant" | "name" | "simple_identifier" | "package_identifier" | "property_identifier"
            | "namespace_identifier" | "private_property_identifier" | "variable_name" | "shorthand_property_identifier" | "word" => Some(vec![named(node)?]),
            "self" | "this" | "self_expression" | "this_expression" | "relative_scope" => Some(vec![("this".into(), span(node))]),
            "super" if self.lang == "Rust" => Some(vec![("super".into(), span(node))]),
            "super" | "super_expression" | "base_expression" | "base" => Some(vec![("base".into(), span(node))]),
            "crate" => Some(vec![("crate".into(), span(node))]),
            "selector_expression" => pair(of("operand"), of("field"), inside),
            "field_expression" => pair(of("value").or(of("argument")), of("field"), inside),
            "attribute" if self.lang == "Python" => pair(of("object"), of("attribute"), inside),
            "member_expression" => pair(of("object"), of("property"), inside),
            "nested_type_identifier" => pair(of("module"), of("name"), inside),
            "scoped_identifier" | "scoped_type_identifier" => pair(of("path"), of("name"), inside),
            "qualified_identifier" | "scope_resolution" => pair(of("scope"), of("name"), inside),
            "qualified_type" => pair(of("package"), of("name"), inside),
            "qualified_name" => match of("name") {
                Some(name) => pair(of("qualifier"), Some(name), inside),
                None => pair(None, node.named_child(node.named_child_count().checked_sub(1)? as u32), inside),
            },
            "member_access_expression" | "nullsafe_member_access_expression" => pair(of("expression").or(of("object")), of("name"), inside),
            "member_call_expression" | "nullsafe_member_call_expression" => {
                inside.extend(of("arguments"));
                pair(of("object"), of("name"), inside)
            }
            "scoped_call_expression" => {
                inside.extend(of("arguments"));
                pair(of("scope"), of("name"), inside)
            }
            "class_constant_access_expression" => pair(node.named_child(0), node.named_child(1), inside),
            "call" if self.lang == "Ruby" => {
                inside.extend(of("arguments"));
                inside.extend(of("block"));
                let parts = pair(of("receiver"), of("method"), inside)?;
                // `Foo.new` is a Foo
                Some(if parts.len() > 1 && parts.last()?.0 == "new" { parts[..parts.len() - 1].to_vec() } else { parts })
            }
            "call" | "call_expression" | "invocation_expression" | "function_call_expression" => {
                if let Some(f) = of("function") {
                    inside.extend(of("arguments"));
                    inside.extend(of("type_arguments"));
                    let mut parts = self.chain(f, inside)?;
                    // Fields and methods may share a name in Rust
                    if self.lang == "Rust" {
                        parts.last_mut()?.0 += CALL;
                    }
                    return Some(parts);
                }
                inside.extend(children(node).into_iter().skip(1));
                self.chain(first()?, inside)
            }
            "navigation_expression" => pair(of("target"), of("suffix")?.child_by_field_name("suffix"), inside),
            "object_creation_expression" | "new_expression" | "composite_literal" | "struct_expression" => {
                let made = of("type").or(of("constructor")).or(of("name")).or_else(|| first().filter(|n| matches!(n.kind(), "name" | "qualified_name")))?;
                inside.extend(children(node).into_iter().filter(|c| c.id() != made.id()));
                self.chain(made, inside)
            }
            "generic_function" | "generic_type" | "generic_type_with_turbofish" | "template_function" | "template_type" | "generic_name" | "instantiation_expression" => {
                let head = of("function").or(of("type")).or(of("name")).or_else(first)?;
                inside.extend(children(node).into_iter().filter(|c| c.id() != head.id()));
                self.chain(head, inside)
            }
            "user_type" => {
                let parts = children(node);
                let (names, more): (Vec<_>, Vec<_>) = parts.into_iter().partition(|c| c.kind() == "type_identifier");
                inside.extend(more);
                names.into_iter().map(named).collect()
            }
            "parenthesized_expression" | "try_expression" | "await_expression" | "await" | "non_null_expression" | "reference_expression" | "unary_expression" | "pointer_expression"
            | "postfix_unary_expression" | "named_type" | "as_expression" | "expression_list" | "scoped_use_list" => {
                let parts = children(node);
                inside.extend(parts.iter().skip(1));
                self.chain(*parts.first()?, inside)
            }
            _ => None,
        }
    }

    fn follow(&mut self, node: Node) {
        let mut inside = vec![];
        match self.chain(node, &mut inside) {
            Some(parts) if !parts.is_empty() => {
                let local = self.local(parts[0].0.trim_end_matches(CALL)).cloned();
                if !(parts.len() == 1 && local.is_some()) {
                    self.file.refs.push(Ref { target: Target::Code { local, owner: self.owner.clone() }, parts });
                }
                inside.into_iter().for_each(|n| self.walk(n));
            }
            // Whatever `f()[0].name` belongs to is unknown, so its last name is not looked up
            _ => {
                let skip = ["method", "field", "property", "attribute", "name"].iter().find_map(|f| node.child_by_field_name(f)).or_else(|| node.child_by_field_name("suffix"));
                self.rest(node, &skip.into_iter().collect::<Vec<_>>());
            }
        }
    }

    /// The type of a value, as a chain the resolver can evaluate.
    fn infer(&self, value: Node) -> String {
        let Some(parts) = self.chain(value, &mut vec![]).filter(|p| !p.is_empty() && p.len() < 7) else { return String::new() };
        let mut out = String::new();
        let mut names = parts.iter().map(|p| p.0.as_str());
        if let Some(ty) = self.local(parts[0].0.trim_end_matches(CALL)) {
            if ty.is_empty() {
                return String::new();
            }
            names.next();
            out += if ty.starts_with(STEP) { "" } else { "\u{1}" };
            out += ty;
        }
        names.for_each(|n| {
            out.push(STEP);
            out += n;
        });
        out.chars().take(300).collect()
    }

    fn declared(&self, node: Node) -> String {
        let ty = ["type", "result", "return_type", "returns"].iter().find_map(|f| node.child_by_field_name(f));
        match ty.map(|t| type_name(self.text(t))) {
            Some(t) if t == "Self" || t == "self" || t == "static" => self.owner.clone(),
            Some(t) => {
                // http.Request is not any Request
                let whole = ty.map_or("", |t| self.text(t)).trim_start_matches(['&', '*', ':', ' ']);
                let end = whole.find(|c: char| !(c.is_alphanumeric() || "_.:".contains(c))).unwrap_or(whole.len());
                let path: Vec<&str> = whole[..end].split(['.', ':']).filter(|s| !s.is_empty()).collect();
                if path.len() > 1 && path.last() == Some(&t.as_str()) { path.iter().map(|p| format!("{STEP}{p}")).collect() } else { t }
            }
            None => String::new(),
        }
    }

    fn import(&mut self, alias: &str, module: &str, name: Option<&str>) {
        self.file.uses.push(Use { alias: alias.into(), module: module.into(), name: name.map(Into::into) });
    }

    /// `use a::{b, c as d}` as one entry per name.
    fn rust_use(&mut self, node: Node, prefix: &str) {
        let whole = |s: &Self, n: Node| if prefix.is_empty() { s.text(n).to_string() } else { format!("{prefix}::{}", s.text(n)) };
        match node.kind() {
            "scoped_use_list" => {
                let next = node.child_by_field_name("path").map_or(prefix.to_string(), |p| whole(self, p));
                node.child_by_field_name("list").into_iter().flat_map(children).for_each(|c| self.rust_use(c, &next));
            }
            "use_list" => children(node).into_iter().for_each(|c| self.rust_use(c, prefix)),
            "use_wildcard" => {
                let path = node.named_child(0).map_or(prefix.to_string(), |p| whole(self, p));
                self.import("*", &path, None);
            }
            "use_as_clause" => {
                let (Some(path), Some(alias)) = (node.child_by_field_name("path"), node.child_by_field_name("alias")) else { return };
                let path = whole(self, path);
                let (module, name) = path.rsplit_once("::").unwrap_or(("", &path));
                self.import(self.text(alias), module, Some(name));
            }
            "self" => {
                let (module, name) = prefix.rsplit_once("::").unwrap_or(("", prefix));
                self.import(name, module, Some(name));
            }
            _ => {
                let path = whole(self, node);
                let (module, name) = path.rsplit_once("::").unwrap_or(("", &path));
                self.import(name, module, Some(name));
                let name = node.child_by_field_name("name").unwrap_or(node);
                self.mention(name);
            }
        }
    }

    /// Links a name written in an import.
    fn mention(&mut self, name: Node) {
        let parts = vec![(self.text(name).to_string(), span(name))];
        self.file.refs.push(Ref { target: Target::Code { local: None, owner: String::new() }, parts });
    }

    fn imports(&mut self, node: Node) {
        match node.kind() {
            "use_declaration" if self.lang == "Rust" => node.child_by_field_name("argument").into_iter().for_each(|a| self.rust_use(a, "")),
            "import_spec" => {
                let Some(path) = node.child_by_field_name("path").map(|p| self.text(p).trim_matches(['"', '`'])) else { return };
                let mut last = path.rsplit('/');
                let base = last.next().filter(|b| !(b.starts_with('v') && b[1..].parse::<u32>().is_ok())).or_else(|| last.next()).unwrap_or(path);
                let alias = node.child_by_field_name("name").map_or(base, |n| self.text(n));
                self.import(if alias == "." { "*" } else { alias }, path, None);
            }
            "import_statement" if self.lang == "Python" => {
                for n in children(node) {
                    let path = n.child_by_field_name("name").filter(|_| n.kind() == "aliased_import").map_or(self.text(n), |p| self.text(p));
                    match n.child_by_field_name("alias") {
                        Some(alias) => self.import(self.text(alias), path, None),
                        None => self.import(path, path, None),
                    }
                }
            }
            "import_from_statement" => {
                let Some(from) = node.child_by_field_name("module_name") else { return };
                let module = self.text(from);
                for n in children(node).into_iter().filter(|n| n.id() != from.id()) {
                    match n.kind() {
                        "wildcard_import" => self.import("*", module, None),
                        "aliased_import" => {
                            let (Some(name), Some(alias)) = (n.child_by_field_name("name"), n.child_by_field_name("alias")) else { continue };
                            self.import(self.text(alias), module, Some(self.text(name)));
                        }
                        _ => {
                            self.import(self.text(n), module, Some(self.text(n)));
                            self.mention(n);
                        }
                    }
                }
            }
            "import_statement" | "export_statement" => {
                let Some(source) = node.child_by_field_name("source") else { return };
                let module = self.text(source).trim_matches(['"', '\'', '`']);
                self.file.refer(Target::Module, module, span(source));
                let mut todo = children(node);
                if node.kind() == "export_statement" && !todo.iter().any(|c| c.kind() == "export_clause") {
                    let space = todo.iter().find(|c| c.kind() == "namespace_export").and_then(|c| c.named_child(0));
                    self.import(space.map_or("*", |n| self.text(n)), module, None);
                }
                while let Some(n) = todo.pop() {
                    match n.kind() {
                        "import_clause" | "named_imports" | "export_clause" => todo.extend(children(n)),
                        "identifier" => self.import(self.text(n), module, Some("default")),
                        "namespace_import" => n.named_child(0).into_iter().for_each(|a| self.import(self.text(a), module, None)),
                        "import_specifier" | "export_specifier" => {
                            let Some(name) = n.child_by_field_name("name") else { continue };
                            let alias = n.child_by_field_name("alias").unwrap_or(name);
                            self.import(self.text(alias), module, Some(self.text(name)));
                            self.mention(alias);
                        }
                        _ => {}
                    }
                }
            }
            "using_directive" => {
                if let Some(alias) = node.child_by_field_name("name") {
                    let path = node.named_child(node.named_child_count().saturating_sub(1) as u32).map_or("", |n| self.text(n));
                    self.import(self.text(alias), "", Some(&type_name(path)));
                }
            }
            "namespace_use_clause" => {
                let path = node.named_child(0).map_or("", |n| self.text(n));
                let name = path.rsplit('\\').next().unwrap_or(path);
                let alias = node.child_by_field_name("alias").map_or(name, |a| self.text(a));
                self.import(alias, "", Some(name));
            }
            _ => {}
        }
    }

    /// The name inside a C declarator, and whether it declares a function.
    fn declarator<'t>(&self, node: Node<'t>) -> Option<(Node<'t>, bool)> {
        let mut at = node;
        let mut function = false;
        loop {
            match at.kind() {
                "identifier" | "field_identifier" | "type_identifier" | "qualified_identifier" | "destructor_name" | "operator_name" => return Some((at, function)),
                "function_declarator" => function = true,
                // int (*callback)(void) is a variable
                "parenthesized_declarator" => function = false,
                _ => {}
            }
            at = at.child_by_field_name("declarator").or_else(|| at.named_child(0))?;
        }
    }

    /// Reads the parameters inside a C declarator.
    fn parameters(&mut self, declarator: Node) {
        let mut at = Some(declarator);
        while let Some(d) = at {
            self.field(d, "parameters");
            at = d.child_by_field_name("declarator").or_else(|| d.named_child(0).filter(|_| d.kind().ends_with("reference_declarator")));
        }
    }

    /// Reads a type written in place, whose members belong to `Outer.field`.
    fn nested(&mut self, name: Node, node: Node, skip: &[Node]) {
        let owner = self.unnamed(name);
        let outer = std::mem::replace(&mut self.owner, owner);
        self.rest(node, skip);
        self.owner = outer;
    }

    fn unnamed(&self, name: Node) -> String {
        format!("{}.{}", self.owner, self.text(name))
    }

    fn is_static(&self, node: Node) -> bool {
        self.lang == "C" && children(node).iter().any(|c| c.kind() == "storage_class_specifier" && self.text(*c) == "static")
    }

    /// A C or C++ function, prototype, variable or field.
    fn c_declaration(&mut self, node: Node) {
        let mut ty = self.declared(node);
        let declarators: Vec<Node> = node.children_by_field_name("declarator", &mut node.walk()).collect();
        let defined = node.kind() == "function_definition";
        let mut done = vec![];
        let anonymous = node.child_by_field_name("type").filter(|t| t.child_by_field_name("name").is_none() && t.child_by_field_name("body").is_some());
        if let (Some(t), Some((name, _)), false) = (anonymous, declarators.first().and_then(|d| self.declarator(*d)), defined) {
            ty = self.unnamed(name);
            if t.kind() == "enum_specifier" {
                self.walk(t);
            } else {
                self.nested(name, t, &[]);
            }
            done.push(t);
        }
        for d in &declarators {
            let Some((name, function)) = self.declarator(*d) else { continue };
            if function && !self.inside || defined {
                // `Foo::bar` defined outside its class
                let (owner, name) = match name.kind() {
                    "qualified_identifier" => {
                        let mut last = name;
                        while let Some(n) = last.child_by_field_name("name").filter(|_| last.kind() == "qualified_identifier") {
                            last = n;
                        }
                        let path = self.text(name);
                        let scope = path[..path.len() - self.text(last).len()].trim_end_matches("::");
                        (type_name(scope), last)
                    }
                    _ => (self.owner.clone(), name),
                };
                let outer = std::mem::replace(&mut self.owner, owner);
                let kind = if self.owner.is_empty() { Kind::Function } else { Kind::Method };
                let def = self.define(name, kind, node, ty.clone(), String::new());
                if !defined {
                    self.file.declared.insert(def);
                }
                if self.is_static(node) {
                    self.file.hidden.insert(def);
                }
                node.child_by_field_name("type").into_iter().for_each(|t| self.walk(t));
                let outer_inside = std::mem::replace(&mut self.inside, true);
                self.scopes.push(HashMap::new());
                self.parameters(*d);
                self.rest(node, &[*d, node.child_by_field_name("type").unwrap_or(node)]);
                self.scopes.pop();
                self.inside = outer_inside;
                self.owner = outer;
                if defined {
                    return;
                }
                done.push(*d);
            } else {
                let value = d.child_by_field_name("value");
                if self.inside {
                    let ty = if ty == "auto" { value.map_or(String::new(), |v| self.infer(v)) } else { ty.clone() };
                    self.set(self.text(name), ty);
                } else if node.kind() == "field_declaration" || !self.owner.is_empty() || !children(node).iter().any(|c| self.text(*c) == "extern") {
                    let def = self.value(name, node, ty.clone(), value);
                    if self.is_static(node) {
                        self.file.hidden.insert(def);
                    }
                }
                value.into_iter().for_each(|v| self.walk(v));
                done.push(*d);
            }
        }
        if !defined || declarators.is_empty() {
            self.rest(node, &done);
        }
    }

    /// `controller.add(self, name: "App")` lets web pages post messages to the app as `App`.
    fn handler(&mut self, node: Node) {
        let callee = node.named_child(0).map(|c| c.child_by_field_name("suffix").and_then(|s| s.child_by_field_name("suffix")).unwrap_or(c));
        let callee = callee.map_or("", |c| self.text(c));
        if !matches!(callee, "add" | "addScriptMessageHandler" | "registerHandler") {
            return;
        }
        let values: Vec<Node> = children(node).into_iter().filter(|c| c.kind() == "call_suffix").flat_map(children).filter(|c| c.kind() == "value_arguments").flat_map(children).collect();
        let label = |a: &Node| a.child_by_field_name("name").map(|n| self.text(n));
        if callee == "registerHandler" {
            // `bridge.registerHandler("scan") { … }` answers the command a page sends by that name
            let first = values.first().filter(|a| label(a).is_none()).and_then(|a| a.child_by_field_name("value"));
            let Some(name) = first.filter(|n| n.kind() == "line_string_literal" && n.named_child_count() == 1).and_then(|n| n.named_child(0)) else { return };
            let def = self.file.define(Def { name: self.text(name).into(), kind: Kind::Bridge, span: span(name), body: span(node), parent: self.parent, ty: String::new(), doc: String::new() });
            self.file.commands.insert(def);
            return;
        }
        let object = values.first().filter(|a| label(a).is_none()).and_then(|a| a.child_by_field_name("value"));
        let name = values.iter().find(|a| label(a) == Some("name")).and_then(|a| a.child_by_field_name("value"));
        let (Some(object), Some(name)) = (object, name.filter(|n| n.kind() == "line_string_literal" && n.named_child_count() == 1).and_then(|n| n.named_child(0))) else { return };
        let mut field = None;
        let ty = match object.kind() {
            "self_expression" => self.owner.clone(),
            "call_expression" => object.named_child(0).filter(|c| c.kind() == "simple_identifier").map_or(String::new(), |c| made(self.text(c))),
            "simple_identifier" => match self.local(self.text(object)) {
                Some(ty) => made(ty),
                None => {
                    field = Some(self.text(object).to_string());
                    String::new()
                }
            },
            _ => String::new(),
        };
        let def = self.file.define(Def { name: self.text(name).into(), kind: Kind::Bridge, span: span(name), body: span(node), parent: self.parent, ty, doc: String::new() });
        self.fields.extend(field.map(|f| (def, self.owner.clone(), f)));
    }

    /// `web.evaluateJavaScript("done('\(id)')")` calls a function of the page the app shows.
    fn script(&mut self, node: Node) {
        let callee = node.named_child(0).map(|c| c.child_by_field_name("suffix").and_then(|s| s.child_by_field_name("suffix")).unwrap_or(c));
        if callee.is_none_or(|c| self.text(c) != "evaluateJavaScript") {
            return;
        }
        let first = children(node).into_iter().filter(|c| c.kind() == "call_suffix").flat_map(children).filter(|c| c.kind() == "value_arguments").flat_map(children).next();
        let Some(mut value) = first.filter(|a| a.child_by_field_name("name").is_none()).and_then(|a| a.child_by_field_name("value")) else { return };
        if value.kind() == "simple_identifier" {
            // A local of the blocks around the call: `let js = "done()"`
            let name = self.text(value);
            let declares = |d: &Node| d.kind() == "property_declaration" && d.child_by_field_name("name").and_then(|p| p.child_by_field_name("bound_identifier")).is_some_and(|n| self.text(n) == name);
            let (mut at, mut found) = (node, None);
            while let Some(up) = at.parent().filter(|_| found.is_none() && !matches!(at.kind(), "function_declaration" | "init_declaration" | "class_body")) {
                found = std::iter::successors(at.prev_named_sibling(), |b| b.prev_named_sibling()).find(declares);
                at = up;
            }
            let Some(given) = found.and_then(|d| d.child_by_field_name("value")) else { return };
            value = given;
        }
        while value.kind() == "additive_expression" {
            let Some(left) = value.child_by_field_name("lhs") else { return };
            value = left;
        }
        let first = value.named_child(0).filter(|f| matches!(value.kind(), "line_string_literal" | "multi_line_string_literal") && matches!(f.kind(), "line_str_text" | "multi_line_str_text") && f.start_byte() - value.start_byte() <= 3);
        let Some(first) = first else { return };
        if let Some(parts) = called(self.text(first), (first.start_position().row as u32, first.start_position().column as u32)) {
            self.file.refs.push(Ref { target: Target::Page, parts });
        }
    }

    /// `window.done = …` in a module gives every script of the page, and the app that shows it, a name to call.
    fn global(&mut self, node: Node) {
        let Some(left) = node.child_by_field_name("left").filter(|l| l.kind() == "member_expression") else { return };
        let (Some(mut object), Some(name)) = (left.child_by_field_name("object"), left.child_by_field_name("property")) else { return };
        while matches!(object.kind(), "parenthesized_expression" | "as_expression" | "non_null_expression" | "satisfies_expression") {
            let Some(inner) = object.named_child(0) else { return };
            object = inner;
        }
        if matches!(self.text(object), "window" | "globalThis") {
            let function = node.child_by_field_name("right").is_some_and(|r| FUNCTION_VALUES.contains(&r.kind()));
            let kind = if function { Kind::Function } else { Kind::Variable };
            let def = self.file.define(Def { name: self.text(name).into(), kind, span: span(name), body: span(node), parent: None, ty: String::new(), doc: String::new() });
            self.file.shared.insert(def);
        }
    }

    /// Reads the SQL written before `until`, with the variables known so far.
    fn embedded(&mut self, until: (usize, usize)) {
        while let Some(piece) = self.statements.pop_front_if(|p| p.place() < until) {
            let outside = sql::embedded(self.file, self.whole, piece);
            for parts in outside.hosts.into_iter().chain(outside.calls) {
                let local = self.local(&parts[0].0).cloned();
                if !(parts.len() == 1 && local.is_some()) {
                    self.file.refs.push(Ref { target: Target::Code { local, owner: self.owner.clone() }, parts });
                }
            }
        }
    }

    fn walk(&mut self, node: Node) {
        if !self.statements.is_empty() {
            self.embedded((node.start_position().row, node.start_position().column));
        }
        let kind = node.kind();
        let of = |name: &str| node.child_by_field_name(name);
        if kind == "call_expression" && matches!(self.lang, "TypeScript" | "JavaScript") && let Some((name, at)) = command(node, self.source) {
            self.file.refer(Target::Command, name, at);
        }
        if matches!(self.lang, "C" | "C++") {
            match kind {
                "function_definition" | "declaration" | "field_declaration" => return self.c_declaration(node),
                "parameter_declaration" | "optional_parameter_declaration" => {
                    let ty = self.declared(node);
                    if let Some((name, _)) = of("declarator").and_then(|d| self.declarator(d)) {
                        self.set(self.text(name), ty);
                    }
                    self.field(node, "type");
                    return self.field(node, "default_value");
                }
                "for_range_loop" => {
                    of("declarator").into_iter().for_each(|d| self.bind(d, ""));
                    return self.rest(node, &of("declarator").into_iter().collect::<Vec<_>>());
                }
                "type_definition" => {
                    let names: Vec<Node> = node.children_by_field_name("declarator", &mut node.walk()).collect();
                    for d in &names {
                        let Some((name, _)) = self.declarator(*d) else { continue };
                        // typedef struct Foo { … } Foo; names one type, not two
                        let inner = of("type").and_then(|t| t.child_by_field_name("name")).map(|n| self.text(n));
                        if inner != Some(self.text(name)) || of("type").is_some_and(|t| t.child_by_field_name("body").is_none()) {
                            let ty = self.declared(node);
                            let def = self.define(name, Kind::Class, node, ty.clone(), String::new());
                            let members = of("type").filter(|t| t.child_by_field_name("body").is_some() && inner.is_none());
                            if let Some(t) = members {
                                let owner = self.text(name).to_string();
                                self.members(t, owner, Some(def), &[]);
                                return;
                            }
                            if !ty.is_empty() && ty != self.text(name) {
                                self.file.supers.push((self.text(name).to_string(), ty));
                            }
                        }
                    }
                    return self.field(node, "type");
                }
                "preproc_include" => {
                    if let Some(p) = of("path") {
                        self.file.refer(Target::Path, self.text(p).trim_matches(['"', '<', '>']), span(p));
                    }
                    return;
                }
                "preproc_def" | "preproc_function_def" => {
                    if let Some(name) = of("name") {
                        let outer = std::mem::take(&mut self.owner);
                        let doc = of("value").map_or(String::new(), |v| brief(self.text(v)));
                        self.define(name, if kind == "preproc_def" { Kind::Constant } else { Kind::Function }, node, String::new(), doc);
                        self.owner = outer;
                    }
                    return;
                }
                // Only a body defines a type; `struct foo *p` uses one
                "struct_specifier" | "union_specifier" | "enum_specifier" | "class_specifier" if of("body").is_none() => {
                    return of("name").into_iter().for_each(|n| self.follow(n));
                }
                "new_expression" => return self.follow(node),
                _ => {}
            }
        }
        match (kind, self.lang) {
            ("import_declaration", "Swift") | ("package_clause", _) => return,
            ("use_declaration", "Rust") | ("import_spec" | "using_directive" | "namespace_use_clause" | "import_from_statement" | "import_statement", _) => return self.imports(node),
            ("export_statement", _) => {
                if of("source").is_some() {
                    return self.imports(node);
                }
                if let Some(v) = of("value").filter(|v| v.kind() == "identifier") {
                    self.import("default", "", Some(self.text(v)));
                }
                if let Some(name) = of("declaration").and_then(|d| d.child_by_field_name("name")).filter(|_| self.text(node).starts_with("export default")) {
                    self.import("default", "", Some(self.text(name)));
                }
                for s in children(node).into_iter().filter(|c| c.kind() == "export_clause").flat_map(children) {
                    if let (Some(name), Some(alias)) = (s.child_by_field_name("name"), s.child_by_field_name("alias")) {
                        self.import(self.text(alias), "", Some(self.text(name)));
                    }
                }
                return self.each(node);
            }
            ("impl_item", _) => {
                let Some(ty) = of("type") else { return };
                let owner = type_name(self.text(ty));
                if let Some(t) = of("trait") {
                    self.file.supers.push((owner.clone(), type_name(self.text(t))));
                }
                let parent = self.file.defs.iter().position(|d| d.name == owner && d.kind.is_type());
                return self.members(node, owner, parent, &[]);
            }
            ("class_declaration", "Swift") => {
                let Some(name) = of("name") else { return self.each(node) };
                let word = of("declaration_kind").map_or("", |k| self.text(k));
                let owner = type_name(self.text(name));
                self.supers(&owner, node);
                let parent = if word == "extension" {
                    self.follow(name);
                    self.file.defs.iter().position(|d| d.name == owner && d.kind.is_type())
                } else {
                    Some(self.define(name, if word == "enum" { Kind::Enum } else { Kind::Class }, node, String::new(), String::new()))
                };
                return self.members(node, owner, parent, &[name]);
            }
            ("class" | "module", "Ruby") | ("module", "TypeScript") if of("name").is_none() => return,
            ("namespace_definition" | "namespace_declaration" | "file_scoped_namespace_declaration" | "internal_module" | "module", "C#" | "PHP" | "C++" | "TypeScript") => {
                if let Some(name) = of("name").filter(|_| self.lang == "C++") {
                    self.define(name, Kind::Module, node, String::new(), String::new());
                }
                return self.rest(node, &of("name").into_iter().collect::<Vec<_>>());
            }
            _ => {}
        }
        if let Some(shape) = type_kind(kind) {
            let Some(name) = of("name") else { return self.each(node) };
            if self.inside && self.lang != "Rust" {
                self.set(self.text(name), String::new());
                return self.body(node, &[name]);
            }
            let written = type_name(self.text(name));
            let shape = match of("type").map(|t| t.kind()) {
                Some("interface_type") => Kind::Interface,
                _ => shape,
            };
            let at = if name.kind() == "scope_resolution" { name.child_by_field_name("name").unwrap_or(name) } else { name };
            let target = of("type").or(of("value")).filter(|_| kind.contains("alias") || matches!(kind, "type_item" | "type_spec"));
            let ty = target.map_or(String::new(), |t| type_name(self.text(t).split(['{', '(']).next().unwrap_or("")));
            let def = self.define(at, shape, node, String::new(), String::new());
            if !ty.is_empty() && ty != written && ty != "struct" && ty != "interface" && ty != "func" && ty != "map" {
                self.file.supers.push((written.clone(), ty));
            }
            self.supers(&written, node);
            let owner = if shape == Kind::Module && self.lang != "Ruby" { String::new() } else { written };
            return self.members(node, owner, Some(def), &[name]);
        }
        if is_function(kind) {
            return self.function(node);
        }
        match kind {
            "call" if self.lang == "Ruby" && !self.inside && matches!(of("method").map_or("", |m| self.text(m)), "include" | "extend" | "prepend") => {
                for c in of("arguments").into_iter().flat_map(children) {
                    self.file.supers.push((self.owner.clone(), type_name(self.text(c))));
                    self.walk(c);
                }
            }
            "comment" | "line_comment" | "block_comment" | "multiline_comment" | "label_name" | "statement_identifier" | "attribute_item" | "inner_attribute_item" | "heredoc_body" => {}
            "macro_definition" => {
                if let Some(name) = of("name") {
                    self.define(name, Kind::Function, node, String::new(), String::new());
                }
            }
            "macro_invocation" => {
                of("macro").into_iter().for_each(|m| self.follow(m));
                children(node).into_iter().filter(|c| c.kind() == "token_tree").for_each(|t| self.tokens(t));
            }
            "enum_variant" | "enumerator" | "enum_member_declaration" | "enum_assignment" | "enum_case" | "enum_entry" => {
                let Some(name) = of("name").or_else(|| node.named_child(0)) else { return };
                let doc = of("value").map_or(String::new(), |v| brief(self.text(v)));
                let ty = self.owner.clone();
                self.define(name, Kind::Constant, node, ty, doc);
                self.rest(node, &[name]);
            }
            "enum_body" if self.lang != "C#" => {
                for c in children(node) {
                    if matches!(c.kind(), "property_identifier" | "string") {
                        let ty = self.owner.clone();
                        self.define(c, Kind::Constant, c, ty, String::new());
                    } else {
                        self.walk(c);
                    }
                }
            }
            "field_declaration" | "const_spec" | "var_spec" | "const_item" | "static_item" | "public_field_definition" | "property_signature" | "property_declaration" | "property_element"
            | "const_element" | "protocol_property_declaration" => self.fields(node),
            "required_parameter" | "optional_parameter" if children(node).iter().any(|c| c.kind() == "accessibility_modifier") => {
                if let Some(p) = of("pattern") {
                    let ty = self.declared(node);
                    self.define(p, Kind::Field, node, ty.clone(), String::new());
                    self.bind(p, &ty);
                }
                self.field(node, "type");
            }
            "property_promotion_parameter" => {
                if let Some(n) = of("name") {
                    let ty = self.declared(node);
                    self.define(n, Kind::Field, node, ty.clone(), String::new());
                    self.set(self.text(n), ty);
                }
                self.field(node, "type");
            }
            "parameter" | "simple_parameter" | "variadic_parameter" | "required_parameter" | "optional_parameter" | "parameter_declaration" | "typed_parameter" | "typed_default_parameter"
            | "default_parameter" | "lambda_parameter" | "variadic_parameter_declaration" | "implicit_parameter" => {
                let ty = self.declared(node);
                let names: Vec<Node> = node.children_by_field_name("name", &mut node.walk()).chain(of("pattern")).filter(|n| n.kind() != "user_type").collect();
                let names = if names.is_empty() && kind == "typed_parameter" { node.named_child(0).into_iter().collect() } else { names };
                names.iter().for_each(|n| self.bind(*n, &ty));
                let external = of("external_name");
                self.rest(node, &names.into_iter().chain(external).collect::<Vec<_>>());
            }
            "parameters" | "formal_parameters" | "lambda_parameters" | "method_parameters" | "block_parameters" | "closure_parameters" | "parameter_list" => {
                for c in children(node) {
                    if matches!(c.kind(), "identifier" | "list_splat_pattern" | "dictionary_splat_pattern" | "splat_parameter" | "block_parameter" | "object_pattern" | "array_pattern" | "assignment_pattern"
                        | "tuple_pattern" | "reference_pattern" | "hash_splat_parameter" | "destructured_parameter" | "rest_pattern") {
                        self.bind(c, "");
                    } else if matches!(c.kind(), "optional_parameter" | "keyword_parameter") && self.lang == "Ruby" {
                        c.child_by_field_name("name").into_iter().for_each(|n| self.bind(n, ""));
                        self.field(c, "value");
                    } else {
                        self.walk(c);
                    }
                }
            }
            "let_declaration" | "let_condition" | "for_expression" | "match_arm" | "short_var_declaration" | "range_clause" | "for_statement" | "for_in_statement" | "for_in_clause" | "foreach_statement"
            | "named_expression" | "assignment" | "declaration_pattern" | "catch_clause" | "catch_declaration" | "receive_statement" => self.binding(node),
            "variable_declarator" => self.variable(node),
            "variable_declaration" if self.lang == "C#" => {
                let ty = self.declared(node);
                self.field(node, "type");
                for d in children(node).into_iter().filter(|c| c.kind() == "variable_declarator") {
                    let Some(name) = d.child_by_field_name("name") else { continue };
                    let value = children(d).into_iter().find(|c| c.id() != name.id());
                    let ty = if ty == "var" { value.map_or(String::new(), |v| self.infer(v)) } else { ty.clone() };
                    value.into_iter().for_each(|v| self.walk(v));
                    if self.inside {
                        self.set(self.text(name), ty);
                    } else {
                        self.value(name, node, ty, value);
                    }
                }
            }
            "assignment_expression" | "assignment_statement" => {
                if matches!(self.lang, "TypeScript" | "JavaScript") {
                    self.global(node);
                }
                // $x = new Foo() in PHP
                if let (Some(left), Some(right)) = (of("left").filter(|l| l.kind() == "variable_name"), of("right")) {
                    let ty = self.infer(right);
                    self.walk(right);
                    return self.set(self.text(left), ty);
                }
                self.each(node);
            }
            "as_pattern" => {
                let parts = children(node);
                let ty = parts.first().map_or(String::new(), |v| self.infer(*v));
                parts.iter().take(1).for_each(|v| self.walk(*v));
                parts.iter().skip(1).for_each(|p| self.bind(*p, &ty));
            }
            "arrow_function" | "function_expression" | "closure_expression" | "lambda" | "func_literal" | "lambda_expression" | "anonymous_function" | "lambda_literal" | "block" | "do_block" | "statement_block"
            | "compound_statement" | "do_statement" => {
                self.scopes.push(HashMap::new());
                let inside = self.inside || !matches!(kind, "block" | "compound_statement" | "statement_block");
                let outer = std::mem::replace(&mut self.inside, inside);
                of("parameter").into_iter().for_each(|p| self.bind(p, ""));
                self.each(node);
                self.inside = outer;
                self.scopes.pop();
            }
            "keyword_argument" | "attribute_argument" => self.field(node, "value"),
            "labeled_statement" => children(node).into_iter().skip(1).for_each(|c| self.walk(c)),
            // Names of fields and arguments, not references of their own
            "keyed_element" if self.lang == "Go" => {
                let parts = children(node);
                parts.first().filter(|k| k.named_child(0).is_none_or(|c| c.kind() != "identifier")).into_iter().for_each(|k| self.walk(*k));
                parts.iter().skip(1).for_each(|v| self.walk(*v));
            }
            "pair" if matches!(self.lang, "TypeScript" | "JavaScript") => self.field(node, "value"),
            "field_initializer" => self.field(node, "value"),
            "value_argument" => {
                let label = of("name");
                self.rest(node, &label.into_iter().collect::<Vec<_>>());
            }
            "named_argument" => self.rest(node, &of("name").into_iter().collect::<Vec<_>>()),
            "jsx_opening_element" | "jsx_self_closing_element" => {
                let name = of("name");
                if let Some(n) = name.filter(|n| self.text(*n).starts_with(char::is_uppercase) || n.kind() == "member_expression") {
                    self.follow(n);
                }
                self.rest(node, &name.into_iter().collect::<Vec<_>>());
            }
            "jsx_closing_element" => {}
            "jsx_attribute" => children(node).into_iter().skip(1).for_each(|c| self.walk(c)),
            "command" => self.command(node),
            "call_expression" if self.lang == "Swift" => {
                self.handler(node);
                self.script(node);
                self.follow(node);
            }
            "interpreted_string_literal" | "raw_string_literal" | "string_literal" | "string" | "encapsed_string" | "line_string_literal" | "template_string" => self.string(node),
            "identifier" | "type_identifier" | "simple_identifier" | "constant" | "name" | "field_identifier" | "shorthand_property_identifier" | "shorthand_field_initializer" | "call" | "call_expression"
            | "selector_expression" | "field_expression" | "member_expression" | "member_access_expression" | "nullsafe_member_access_expression" | "member_call_expression"
            | "nullsafe_member_call_expression" | "scoped_call_expression" | "class_constant_access_expression" | "invocation_expression" | "function_call_expression" | "scoped_identifier"
            | "scoped_type_identifier" | "qualified_identifier" | "qualified_type" | "qualified_name" | "nested_type_identifier" | "scope_resolution" | "navigation_expression" | "object_creation_expression"
            | "new_expression" | "composite_literal" | "struct_expression" | "generic_function" | "generic_type" | "generic_name" | "template_function" | "template_type" | "user_type" => self.follow(node),
            "attribute" if self.lang == "Python" => self.follow(node),
            _ => self.each(node),
        }
    }

    fn function(&mut self, node: Node) {
        let of = |name: &str| node.child_by_field_name(name);
        let name = of("name").or_else(|| node.child(0).filter(|_| node.kind() == "init_declaration"));
        let Some(name) = name else { return self.body(node, &[]) };
        let ty = self.declared(node);
        if self.inside {
            self.set(self.text(name), String::new());
            return self.body(node, &[name]);
        }
        let mut owner = self.owner.clone();
        let receiver = of("receiver");
        if let Some(p) = receiver.and_then(|r| r.named_child(0)) {
            owner = self.declared(p);
        }
        if let Some(o) = of("object").filter(|o| o.kind() == "constant") {
            owner = self.text(o).to_string();
        }
        let outer = std::mem::replace(&mut self.owner, owner);
        let parent = self.parent;
        if self.parent.is_none() && !self.owner.is_empty() {
            self.parent = self.file.defs.iter().position(|d| d.name == self.owner && d.kind.is_type());
        }
        let ty = if ty.is_empty() && matches!(self.text(name), "constructor" | "__init__" | "init" | "initialize") { self.owner.clone() } else { ty };
        let def = self.define(name, if self.owner.is_empty() { Kind::Function } else { Kind::Method }, node, ty, String::new());
        if matches!(node.kind(), "function_signature" | "method_signature" | "abstract_method_signature") {
            self.file.declared.insert(def);
        }
        let outer_parent = std::mem::replace(&mut self.parent, parent);
        self.body(node, &[name]);
        self.parent = outer_parent.and(parent).or(parent);
        self.owner = outer;
    }

    fn fields(&mut self, node: Node) {
        let of = |name: &str| node.child_by_field_name(name);
        if self.lang == "C#" && node.kind() == "field_declaration" || self.lang == "PHP" && node.kind() == "property_declaration" {
            return self.each(node);
        }
        let mut names: Vec<Node> = node.children_by_field_name("name", &mut node.walk()).filter(|n| n.is_named()).collect();
        if names.is_empty() && node.kind() == "const_element" {
            names.extend(node.named_child(0));
        }
        let written = matches!(node.kind(), "field_declaration" if self.lang == "Go") || node.kind() == "property_signature";
        if written && (self.inside || self.owner.is_empty()) {
            // Part of a type without a name
            return self.rest(node, &names);
        }
        let mut ty = self.declared(node);
        if let Some(p) = node.parent().filter(|_| node.kind() == "property_element") {
            ty = self.declared(p);
        }
        let annotation = of("type").map(|t| if t.kind() == "type_annotation" { t.named_child(0).unwrap_or(t) } else { t });
        if let (Some("struct_type" | "object_type"), Some(n)) = (annotation.map(|t| t.kind()), names.first()) {
            ty = self.unnamed(*n);
        }
        let value = of("value").or_else(|| of("default_value"));
        if names.is_empty() {
            // An embedded struct lends its members
            if let Some(t) = of("type") {
                self.file.supers.push((self.owner.clone(), type_name(self.text(t))));
                let short = t.child_by_field_name("name").unwrap_or(t);
                let ty = type_name(self.text(t));
                self.define_as(ty.clone(), short, Kind::Field, node, ty, String::new());
            }
        }
        if ty.is_empty() {
            ty = value.map_or(String::new(), |v| self.infer(v));
        }
        for n in &names {
            let target = if n.kind() == "pattern" { n.child_by_field_name("bound_identifier").unwrap_or(*n) } else { *n };
            if self.inside {
                self.bind(*n, &ty);
            } else if value.is_some_and(|v| FUNCTION_VALUES.contains(&v.kind())) {
                self.define(target, Kind::Method, node, String::new(), String::new());
            } else {
                self.value(target, node, ty.clone(), value);
            }
        }
        match names.first() {
            Some(n) if written => self.nested(*n, node, &names),
            _ => self.rest(node, &names),
        }
    }

    /// `const x = …` in JavaScript and TypeScript.
    fn variable(&mut self, node: Node) {
        let (Some(name), value) = (node.child_by_field_name("name"), node.child_by_field_name("value")) else { return };
        let mut ty = self.declared(node);
        if ty.is_empty() {
            ty = value.map_or(String::new(), |v| self.infer(v));
        }
        let top = !self.inside && name.kind() == "identifier" && self.scopes.len() == 1;
        if !top {
            self.bind(name, &ty);
            return self.rest(node, &[name]);
        }
        let mut inner = value;
        while let Some(v) = inner.filter(|v| matches!(v.kind(), "as_expression" | "satisfies_expression" | "parenthesized_expression")) {
            inner = v.named_child(0);
        }
        match inner {
            Some(v) if FUNCTION_VALUES.contains(&v.kind()) => {
                let ty = self.declared(v);
                self.define(name, Kind::Function, node, ty, String::new());
                self.field(node, "type");
                self.walk(v);
            }
            Some(v) if v.kind() == "object" => {
                let owner = self.text(name).to_string();
                let def = self.define(name, Kind::Object, node, String::new(), brief(self.text(v)));
                let outer = (std::mem::replace(&mut self.owner, owner), self.parent.replace(def));
                self.field(node, "type");
                for m in children(v) {
                    match (m.kind(), m.child_by_field_name("key"), m.child_by_field_name("value")) {
                        ("pair", Some(k), Some(v)) if k.kind() == "property_identifier" => {
                            let ty = self.infer(v);
                            if FUNCTION_VALUES.contains(&v.kind()) {
                                self.define(k, Kind::Method, m, String::new(), String::new());
                            } else {
                                self.define(k, Kind::Field, m, ty, brief(self.text(v)));
                            }
                            self.walk(v);
                        }
                        _ => self.walk(m),
                    }
                }
                (self.owner, self.parent) = outer;
            }
            _ => {
                self.value(name, node, ty, value);
                self.rest(node, &[name]);
            }
        }
    }

    /// Anything that gives names to values inside a function, or at the top level of a script.
    fn binding(&mut self, node: Node) {
        let of = |name: &str| node.child_by_field_name(name);
        if node.kind() == "assignment" && self.lang == "Swift" {
            return self.each(node);
        }
        let Some(left) = of("pattern").or(of("left")).or(of("name")).or(of("parameter")) else { return self.scoped(node) };
        let right = of("value").or(of("right"));
        let looping = node.kind().starts_with("for") || node.kind() == "range_clause";
        let mut ty = self.declared(node);
        if ty.is_empty() && !looping && node.kind() != "match_arm" {
            ty = right.map_or(String::new(), |v| self.infer(v));
        }
        if matches!(node.kind(), "let_condition" | "let_declaration") && left.kind() != "identifier" && left.kind() != "mut_pattern" {
            // `if let Some(x) = make()` gives x what make returns; a tuple gives nothing
            if !matches!(left.kind(), "tuple_struct_pattern" | "ref_pattern" | "reference_pattern") {
                ty.clear();
            }
        }
        if node.kind() == "match_arm" {
            self.scopes.push(HashMap::new());
            self.bind(left, "");
            self.rest(node, &[left]);
            self.scopes.pop();
            return;
        }
        if node.kind() == "assignment" {
            right.into_iter().for_each(|v| self.walk(v));
            self.field(node, "type");
            // self.x = … in Python and @x = … in Ruby make a field
            if left.kind() == "attribute" && self.inside && !self.owner.is_empty() {
                let (object, name) = (left.child_by_field_name("object"), left.child_by_field_name("attribute"));
                if let (Some(object), Some(name)) = (object, name) {
                    let written = self.text(name);
                    if self.text(object) == "self" && !self.file.owners.iter().any(|(d, o)| *o == self.owner && self.file.defs[*d].name == written) {
                        self.value(name, node, ty, right);
                        return;
                    }
                }
                return self.walk(left);
            }
            let plain = matches!(left.kind(), "identifier" | "constant");
            if !self.inside && plain && self.scopes.len() <= 1 + usize::from(!self.owner.is_empty()) {
                let written = self.text(left);
                let again = self.file.defs.iter().enumerate().any(|(d, def)| def.name == written && self.file.owners.get(&d).map_or("", String::as_str) == self.owner);
                if self.lang == "Ruby" && left.kind() == "identifier" {
                    return self.set(written, ty);
                }
                if !again {
                    self.value(left, node, ty, right);
                }
                return;
            }
            return self.bind(left, &ty);
        }
        if looping || node.kind() == "catch_clause" || node.kind() == "foreach_statement" {
            // Python's loop variables and Go's range outlive the statement; the others do no harm outside it
            right.into_iter().for_each(|v| self.walk(v));
            self.bind(left, &ty);
            return self.rest(node, &[left, right.unwrap_or(left)]);
        }
        if let (("expression_list", Some("expression_list")), Some(v)) = ((left.kind(), right.map(|r| r.kind())), right) {
            let (names, values) = (children(left), children(v));
            self.each(v);
            let paired = names.len() == values.len();
            for (i, n) in names.into_iter().enumerate() {
                let ty = match values.get(if paired { i } else { 0 }) {
                    Some(v) if paired || i == 0 => self.infer(*v),
                    _ => String::new(),
                };
                self.bind(n, &ty);
            }
            return;
        }
        right.into_iter().for_each(|v| self.walk(v));
        self.bind(left, &ty);
        self.rest(node, &[left, right.unwrap_or(left)]);
    }

    /// Inside a macro there is no syntax tree, only tokens. `name(` is read as a call.
    fn tokens(&mut self, node: Node) {
        let parts: Vec<Node> = node.children(&mut node.walk()).collect();
        for (i, c) in parts.iter().enumerate() {
            match c.kind() {
                "token_tree" => self.tokens(*c),
                "string_literal" => self.string(*c),
                "identifier" => {
                    let before = i.checked_sub(1).map_or("", |b| self.text(parts[b]));
                    let after = parts.get(i + 1).map_or("", |a| self.text(*a));
                    let name = self.text(*c);
                    let known = after.starts_with('(') || after == "::" || name.starts_with(char::is_uppercase);
                    if !matches!(before, "." | "::") && known && self.local(name).is_none() {
                        let mut chain = vec![(name.to_string(), span(*c))];
                        let mut at = i + 1;
                        while let (Some(dot), Some(next)) = (parts.get(at), parts.get(at + 1)) {
                            if self.text(*dot) != "::" || next.kind() != "identifier" {
                                break;
                            }
                            chain.push((self.text(*next).to_string(), span(*next)));
                            at += 2;
                        }
                        self.file.refs.push(Ref { target: Target::Code { local: None, owner: self.owner.clone() }, parts: chain });
                    }
                }
                _ => {}
            }
        }
    }

    fn command(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else { return self.each(node) };
        let written = self.text(name);
        let arguments: Vec<Node> = node.children_by_field_name("argument", &mut node.walk()).collect();
        if matches!(written, "source" | "." | "bash" | "sh") {
            if let Some(a) = arguments.iter().find(|a| !self.text(**a).starts_with('-')) {
                let path = self.text(*a).trim_matches(['"', '\'']);
                self.file.refer(Target::Path, path.rsplit_once('}').map_or(path, |(_, rest)| rest.trim_start_matches('/')), span(*a));
            }
        } else if written.contains('/') && written.ends_with("sh") {
            self.file.refer(Target::Path, written.trim_matches('"'), span(name));
        } else {
            let parts = vec![(written.to_string(), span(name))];
            self.file.refs.push(Ref { target: Target::Code { local: None, owner: String::new() }, parts });
        }
        arguments.into_iter().for_each(|a| self.walk(a));
    }

    fn string(&mut self, node: Node) {
        let whole = self.text(node);
        let open = whole.find(['"', '\'', '`']).map_or(0, |i| i + whole[i..].chars().take_while(|c| *c == whole[i..].chars().next().unwrap_or('"')).count().min(3));
        let inner = whole.get(open..).unwrap_or("").trim_end_matches(['"', '\'', '`', '#']);
        let start = node.start_position();
        let at = (start.row as u32, (start.column + open) as u32);
        if !inner.contains('\n') {
            if matches!(self.lang, "TypeScript" | "JavaScript") { literal(self.file, inner, at, true) } else { key(self.file, inner, at) }
            let call = node.parent().and_then(|p| p.parent()).filter(|c| c.kind() == "call");
            if self.lang == "Ruby" && call.and_then(|c| c.child_by_field_name("method")).is_some_and(|m| self.text(m).starts_with("require")) {
                self.file.refer(Target::Path, format!("{inner}.rb"), Span { start: at, end: (at.0, at.1 + inner.len() as u32) });
            }
            if self.lang == "PHP" && node.parent().is_some_and(|p| p.kind().starts_with("require") || p.kind().starts_with("include") || p.kind() == "binary_expression") && inner.ends_with(".php") {
                self.file.refer(Target::Path, inner.trim_start_matches('/'), Span { start: at, end: (at.0, at.1 + inner.len() as u32) });
            }
        }
        children(node).into_iter().filter(|c| matches!(c.kind(), "interpolation" | "template_substitution" | "command_substitution" | "interpolated_expression")).for_each(|c| self.each(c));
    }
}
