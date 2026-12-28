//! JavaScript and TypeScript. Global names and members of global objects count as definitions.

use crate::model::{Def, File, Kind, Ref, Span, Target, brief};
use crate::syntax::{children, command, literal, span, text};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use tree_sitter::Node;

static MADE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<([A-Za-z]\w*)\s[^<>]*?\bid\s*=\s*\\?["']([A-Za-z_][\w-]*)\\?["']"#).unwrap());

struct Script<'a> {
    file: &'a mut File,
    source: &'a [u8],
    /// Names declared inside each function, so they are not mistaken for globals
    scopes: Vec<HashSet<String>>,
    /// The global object `this` refers to
    this: Option<String>,
}

const FUNCTIONS: [&str; 6] =
    ["function_declaration", "function_expression", "arrow_function", "method_definition", "generator_function", "generator_function_declaration"];

pub fn extract(file: &mut File, source: &[u8], root: Node) {
    let mut s = Script { file, source, scopes: vec![], this: None };
    for node in children(root) {
        s.top(node);
    }
}

impl<'a> Script<'a> {
    fn text(&self, node: Node) -> &'a str {
        text(node, self.source)
    }

    fn local(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.contains(name))
    }

    fn define(&mut self, name: String, name_at: Node, body: Node, value: Option<Node>, parent: Option<usize>) -> usize {
        let kind = match value.map(|v| v.kind()) {
            Some(k) if FUNCTIONS.contains(&k) => if parent.is_some() { Kind::Method } else { Kind::Function },
            Some("object") => Kind::Object,
            Some("class" | "class_declaration") => Kind::Class,
            _ if parent.is_some() => Kind::Field,
            _ if name.len() > 1 && !name.contains(|c: char| c.is_lowercase()) => Kind::Constant,
            _ => Kind::Variable,
        };
        let doc = match value {
            Some(v) if matches!(kind, Kind::Constant | Kind::Variable | Kind::Field) => brief(self.text(v)),
            _ => String::new(),
        };
        self.file.define(Def { name, kind, span: span(name_at), body: span(body), parent, ty: String::new(), doc })
    }

    /// A top-level statement. Only what is declared here is visible to other files.
    fn top(&mut self, node: Node) {
        match node.kind() {
            "export_statement" => children(node).into_iter().for_each(|c| self.top(c)),
            "function_declaration" | "generator_function_declaration" | "class_declaration" => {
                let Some(name) = node.child_by_field_name("name") else { return self.walk(node) };
                let full = self.text(name).to_string();
                let def = self.define(full.clone(), name, node, Some(node), None);
                if node.kind() == "class_declaration" {
                    self.class(node, &full, def);
                } else {
                    self.function(node);
                }
            }
            "variable_declaration" | "lexical_declaration" => {
                for d in children(node) {
                    let (Some(name), value) = (d.child_by_field_name("name"), d.child_by_field_name("value")) else { continue };
                    if name.kind() == "identifier" {
                        let full = self.text(name).to_string();
                        self.assigned(full, name, d, value);
                    } else if let Some(v) = value {
                        self.walk(v);
                    }
                }
            }
            "expression_statement" => {
                let Some(e) = node.named_child(0) else { return };
                let (left, right) = (e.child_by_field_name("left"), e.child_by_field_name("right"));
                match (e.kind(), left, right) {
                    ("assignment_expression", Some(left), Some(right)) => match self.chain(left) {
                        Some(parts) => {
                            let names: Vec<_> = parts.iter().map(|p| p.0.as_str()).filter(|n| *n != "window").collect();
                            let name_at = left.child_by_field_name("property").unwrap_or(left);
                            self.assigned(names.join("."), name_at, e, Some(right));
                        }
                        None => self.walk(e),
                    },
                    _ => self.walk(e),
                }
            }
            _ => self.walk(node),
        }
    }

    fn assigned(&mut self, name: String, name_at: Node, body: Node, value: Option<Node>) {
        let parent = name.rsplit_once('.').and_then(|(owner, _)| self.file.defs.iter().position(|d| d.name == owner));
        let def = self.define(name.clone(), name_at, body, value, parent);
        if let Some(v) = value {
            let owner = self.this.replace(name.rsplit_once('.').map_or(name.clone(), |(o, _)| o.to_string()));
            self.value(v, &name, def, 0);
            self.this = owner;
        }
    }

    /// The value of a global. Members of an object, or of the object an IIFE returns, become definitions.
    fn value(&mut self, value: Node, name: &str, def: usize, depth: usize) {
        match value.kind() {
            "object" if depth < 3 => {
                for member in children(value) {
                    let (key, inner) = match member.kind() {
                        "pair" => (member.child_by_field_name("key"), member.child_by_field_name("value")),
                        "method_definition" => (member.child_by_field_name("name"), Some(member)),
                        _ => (None, None),
                    };
                    let (Some(key), Some(inner)) = (key, inner) else {
                        self.walk(member);
                        continue;
                    };
                    let full = format!("{name}.{}", self.text(key).trim_matches(['"', '\'']));
                    let id = self.define(full.clone(), key, member, Some(inner), Some(def));
                    let owner = self.this.replace(name.to_string());
                    self.value(inner, &full, id, depth + 1);
                    self.this = owner;
                }
            }
            "class" => self.class(value, name, def),
            k if FUNCTIONS.contains(&k) => self.function(value),
            "call_expression" => {
                // Member values are visited when the whole function is walked below
                for member in module(value).map(children).unwrap_or_default() {
                    if let (Some(key), Some(inner)) = (member.child_by_field_name("key"), member.child_by_field_name("value")) {
                        let full = format!("{name}.{}", self.text(key).trim_matches(['"', '\'']));
                        self.define(full, key, member, Some(inner), Some(def));
                    }
                }
                self.walk(value);
            }
            _ => self.walk(value),
        }
    }

    fn class(&mut self, node: Node, name: &str, def: usize) {
        let Some(body) = node.child_by_field_name("body") else { return };
        let owner = self.this.replace(name.to_string());
        for member in children(body) {
            if let Some(key) = member.child_by_field_name("name").or_else(|| member.child_by_field_name("property")) {
                let value = if member.kind() == "method_definition" { Some(member) } else { member.child_by_field_name("value") };
                self.define(format!("{name}.{}", self.text(key)), key, member, value, Some(def));
            }
            self.walk(member);
        }
        self.this = owner;
    }

    fn function(&mut self, node: Node) {
        let mut names = HashSet::new();
        for field in ["parameters", "parameter"] {
            if let Some(p) = node.child_by_field_name(field) {
                self.names(p, &mut names);
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.declared(body, &mut names);
            self.scopes.push(names);
            self.walk(body);
            self.scopes.pop();
        }
    }

    /// Names in parameters or destructuring.
    fn names(&self, node: Node, out: &mut HashSet<String>) {
        if matches!(node.kind(), "identifier" | "shorthand_property_identifier_pattern") {
            out.insert(self.text(node).to_string());
        }
        for c in children(node) {
            self.names(c, out);
        }
    }

    /// Names this function declares, without entering inner functions.
    fn declared(&self, node: Node, out: &mut HashSet<String>) {
        for c in children(node) {
            match c.kind() {
                "variable_declarator" => {
                    if let Some(name) = c.child_by_field_name("name") {
                        self.names(name, out);
                    }
                    self.declared(c, out);
                }
                "function_declaration" => {
                    if let Some(name) = c.child_by_field_name("name") {
                        out.insert(self.text(name).to_string());
                    }
                }
                "catch_clause" => {
                    if let Some(p) = c.child_by_field_name("parameter") {
                        self.names(p, out);
                    }
                    self.declared(c, out);
                }
                "for_in_statement" => {
                    if let Some(left) = c.child_by_field_name("left") {
                        self.names(left, out);
                    }
                    self.declared(c, out);
                }
                k if FUNCTIONS.contains(&k) => {}
                _ => self.declared(c, out),
            }
        }
    }

    /// Flattens `a.b.c` into a list of names. `this` is replaced by the object it refers to.
    fn chain(&self, node: Node) -> Option<Vec<(String, Span)>> {
        match node.kind() {
            "identifier" => Some(vec![(self.text(node).to_string(), span(node))]),
            "this" => self.this.as_ref().map(|t| t.split('.').map(|p| (p.to_string(), span(node))).collect()),
            "member_expression" => {
                let mut parts = self.chain(node.child_by_field_name("object")?)?;
                let property = node.child_by_field_name("property")?;
                parts.push((self.text(property).to_string(), span(property)));
                Some(parts)
            }
            _ => None,
        }
    }

    /// The name in `window.name = …`.
    fn global<'t>(&self, node: Node<'t>) -> Option<(String, Node<'t>)> {
        let left = node.child_by_field_name("left").filter(|l| l.kind() == "member_expression")?;
        let object = left.child_by_field_name("object").filter(|o| self.text(*o) == "window")?;
        let name = left.child_by_field_name("property").filter(|_| object.kind() == "identifier")?;
        Some((self.text(name).to_string(), name))
    }

    /// `getElementById("amount")`
    fn by_id(&mut self, call: Node) {
        let name = call.child_by_field_name("function").and_then(|f| f.child_by_field_name("property"));
        if name.is_none_or(|n| self.text(n) != "getElementById") {
            return;
        }
        let id = call.child_by_field_name("arguments").and_then(|a| a.named_child(0)).filter(|a| a.kind() == "string" && a.named_child_count() == 1);
        if let Some(id) = id.and_then(|a| a.named_child(0)) {
            self.file.refer(Target::Element, format!("#{}", self.text(id)), span(id));
        }
    }

    /// The `id` of tags written in a string. Once inserted they are page elements.
    fn markup(&mut self, node: Node) {
        let (text, from) = (self.text(node), node.start_position());
        if !text.contains('<') {
            return;
        }
        for m in MADE.captures_iter(text) {
            let (tag, id) = (&m[1], m.get(2).expect("the group always matches"));
            let line = text[..id.start()].matches('\n').count();
            let column = text[..id.start()].rfind('\n').map_or(from.column + id.start(), |n| id.start() - n - 1);
            let at = ((from.row + line) as u32, column as u32);
            let place = Span { start: at, end: (at.0, at.1 + id.len() as u32) };
            let doc = format!("<{tag}>");
            self.file.define(Def { name: format!("#{}", id.as_str()), kind: Kind::Element, span: place, body: place, parent: Some(0), ty: String::new(), doc });
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "identifier" | "member_expression" => match self.chain(node) {
                Some(mut parts) => {
                    if parts.len() > 1 && parts[0].0 == "window" {
                        parts.remove(0);
                    }
                    if !self.local(&parts[0].0) {
                        self.file.refs.push(Ref { target: Target::Script, parts });
                    }
                }
                None => {
                    if let Some(object) = node.child_by_field_name("object") {
                        self.walk(object);
                    }
                }
            },
            "string" => {
                if let Some(inner) = node.named_child(0).filter(|_| node.named_child_count() == 1) {
                    let at = inner.start_position();
                    literal(self.file, self.text(inner), (at.row as u32, at.column as u32), true);
                }
                self.markup(node);
            }
            "template_string" => {
                for part in children(node) {
                    if part.kind() == "string_fragment" {
                        for (i, line) in self.text(part).split('\n').enumerate() {
                            let at = part.start_position();
                            literal(self.file, line, ((at.row + i) as u32, if i == 0 { at.column as u32 } else { 0 }), true);
                        }
                    } else {
                        self.walk(part);
                    }
                }
                self.markup(node);
            }
            // Assigning to window inside a function also makes a global
            "assignment_expression" if self.global(node).is_some() => {
                let (name, at) = self.global(node).expect("checked by the guard");
                let value = node.child_by_field_name("right");
                self.define(name, at, node, value, None);
                value.into_iter().for_each(|v| self.walk(v));
            }
            "call_expression" => {
                self.by_id(node);
                if let Some((name, at)) = command(node, self.source) {
                    self.file.refer(Target::Command, name, at);
                }
                children(node).into_iter().for_each(|c| self.walk(c));
            }
            "variable_declarator" => {
                if let Some(v) = node.child_by_field_name("value") {
                    self.walk(v);
                }
            }
            "pair" => {
                if let Some(v) = node.child_by_field_name("value") {
                    self.walk(v);
                }
            }
            "comment" | "regex" => {}
            k if FUNCTIONS.contains(&k) => self.function(node),
            _ => children(node).into_iter().for_each(|c| self.walk(c)),
        }
    }
}

/// The object that `(function () { … return { … } })()` returns.
fn module(call: Node) -> Option<Node> {
    let mut f = call.child_by_field_name("function")?;
    while f.kind() == "parenthesized_expression" {
        f = f.named_child(0)?;
    }
    if !FUNCTIONS.contains(&f.kind()) {
        return None;
    }
    let body = f.child_by_field_name("body")?;
    children(body).into_iter().rev().find(|s| s.kind() == "return_statement")?.named_child(0).filter(|v| v.kind() == "object")
}
