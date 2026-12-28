//! Small helpers for syntax trees, and rules the languages share.

use crate::model::{File, Span, Target};
use regex::Regex;
use std::sync::LazyLock;
use tree_sitter::{Language, Node, Parser, Tree};

pub fn parse(language: Language, source: &[u8]) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&language).ok()?;
    parser.parse(source, None)
}

/// Records spots that do not parse. Everything around them is still read.
pub fn broken(file: &mut File, node: Node) {
    if node.is_error() || node.is_missing() {
        let at = node.start_position();
        file.broken.push((at.row as u32, at.column as u32));
    } else if node.has_error() {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            broken(file, child);
        }
    }
}

pub fn span(node: Node) -> Span {
    let (a, b) = (node.start_position(), node.end_position());
    Span { start: (a.row as u32, a.column as u32), end: (b.row as u32, b.column as u32) }
}

pub fn text<'a>(node: Node, source: &'a [u8]) -> &'a str {
    std::str::from_utf8(&source[node.byte_range()]).unwrap_or("")
}

pub fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

/// A code given to a screen or service, like `ORDER_01`. Whether such a file exists is checked later.
static UNIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9]*_[A-Za-z0-9_]{2,60}$").unwrap());
static ELEMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#([A-Za-z_][\w-]*)").unwrap());

/// Finds screen codes and page elements in a string. `at` is where the text inside the quotes starts.
pub fn literal(file: &mut File, value: &str, at: (u32, u32), elements: bool) {
    if value.contains('\n') || value.len() > 300 {
        return;
    }
    let place = |start: usize, end: usize| Span { start: (at.0, at.1 + start as u32), end: (at.0, at.1 + end as u32) };
    key(file, value, at);
    if UNIT.is_match(value) {
        file.refer(Target::Unit, value, place(0, value.len()));
    } else if elements {
        for m in ELEMENT.find_iter(value) {
            file.refer(Target::Element, m.as_str(), place(m.start(), m.end()));
        }
    }
}

static FIRST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:javascript:\s*)?((?:[A-Za-z_$][\w$]*\.)*[A-Za-z_$][\w$]*)\s*\(").unwrap());

/// The names a script calls first: `App.done` in `javascript:App.done('x')`. `at` is where its text starts.
pub fn called(script: &str, at: (u32, u32)) -> Option<Vec<(String, Span)>> {
    let whole = FIRST.captures(script)?.get(1)?;
    if matches!(whole.as_str(), "if" | "for" | "while" | "switch" | "function" | "void" | "typeof" | "catch" | "with") {
        return None;
    }
    let before = &script[..whole.start()];
    let line = at.0 + before.matches('\n').count() as u32;
    let mut column = before.rfind('\n').map_or(at.1 as usize + whole.start(), |n| whole.start() - n - 1) as u32;
    let mut parts = vec![];
    for name in whole.as_str().split('.') {
        parts.push((name.to_string(), Span { start: (line, column), end: (line, column + name.len() as u32) }));
        column += name.len() as u32 + 1;
    }
    if parts.len() > 1 && parts[0].0 == "window" {
        parts.remove(0);
    }
    Some(parts)
}

/// The command a page sends its app by name, and where the name is written: `app.callNative('scan', …)`.
pub fn command(call: Node, source: &[u8]) -> Option<(String, Span)> {
    let verb = call.child_by_field_name("function").filter(|f| f.kind() == "member_expression")?.child_by_field_name("property")?;
    if !matches!(text(verb, source), "callNative" | "callHandler") {
        return None;
    }
    let first = call.child_by_field_name("arguments")?.named_child(0).filter(|a| a.kind() == "string" && a.named_child_count() == 1)?;
    let name = first.named_child(0).filter(|n| n.kind() == "string_fragment")?;
    Some((text(name, source).to_string(), span(name)))
}

static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][\w-]*(\.[\w-]+)+$").unwrap());
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{([A-Za-z][\w-]*(?:\.[\w-]+)+)").unwrap());

/// Finds dotted configuration keys: a whole string `a.b.c`, or `${a.b.c}` inside one.
pub fn key(file: &mut File, value: &str, at: (u32, u32)) {
    if value.contains('\n') || value.len() > 300 {
        return;
    }
    let mut add = |name: &str, start: usize| {
        file.refer(Target::Key, name, Span { start: (at.0, at.1 + start as u32), end: (at.0, at.1 + (start + name.len()) as u32) });
    };
    if KEY.is_match(value) {
        add(value, 0);
    }
    for m in PLACEHOLDER.captures_iter(value).filter_map(|c| c.get(1)) {
        add(m.as_str(), m.start());
    }
}
