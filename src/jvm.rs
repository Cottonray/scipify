//! Java and Kotlin, including the Java parts of JSP.

use crate::model::{Def, File, Kind, Ref, Span, Target, brief};
use crate::syntax::{children, literal, span, text};
use std::collections::HashMap;
use tree_sitter::Node;

struct Jvm<'a> {
    file: &'a mut File,
    source: &'a [u8],
    /// Types of local variables, empty if unknown
    scopes: Vec<HashMap<String, String>>,
    class: Option<usize>,
    /// Bridges answered by a field, whose type is known once the file is read
    fields: Vec<(usize, String)>,
}

pub fn extract(file: &mut File, source: &[u8], root: Node) {
    let mut s = Jvm { file, source, scopes: vec![HashMap::new()], class: None, fields: vec![] };
    s.walk(root);
    for (bridge, field) in std::mem::take(&mut s.fields) {
        let mut types: Vec<&String> = s.file.defs.iter().filter(|d| d.name == field && matches!(d.kind, Kind::Field | Kind::Constant) && !d.ty.is_empty()).map(|d| &d.ty).collect();
        types.dedup();
        if let [ty] = types[..] {
            s.file.defs[bridge].ty = ty.clone();
        }
    }
}

impl<'a> Jvm<'a> {
    fn text(&self, node: Node) -> &'a str {
        text(node, self.source)
    }

    /// The leading name of a type: List for `List<Foo>`, C for `a.b.C`.
    fn type_name(&self, node: Node) -> String {
        let whole = self.text(node);
        let head = whole.split(['<', '?', '[', '(', ' ']).next().unwrap_or("");
        head.rsplit('.').next().unwrap_or("").to_string()
    }

    fn typed(&self, node: Node) -> String {
        children(node)
            .into_iter()
            .find(|c| matches!(c.kind(), "user_type" | "nullable_type"))
            .map_or(String::new(), |t| self.type_name(t))
    }

    fn local(&mut self, name: Node, ty: String) {
        let name = self.text(name).to_string();
        self.scopes.last_mut().expect("there is always an outer scope").insert(name, ty);
    }

    fn define(&mut self, name: Node, kind: Kind, body: Node, ty: String, doc: String) -> usize {
        let parent = self.class;
        self.file.define(Def { name: self.text(name).to_string(), kind, span: span(name), body: span(body), parent, ty, doc })
    }

    fn scoped(&mut self, node: Node) {
        self.scopes.push(HashMap::new());
        self.each(node);
        self.scopes.pop();
    }

    fn each(&mut self, node: Node) {
        children(node).into_iter().for_each(|c| self.walk(c));
    }

    fn type_body(&mut self, node: Node, def: usize) {
        for c in children(node) {
            let supers = match c.kind() {
                "superclass" | "super_interfaces" | "extends_interfaces" => self.types_in(c),
                "delegation_specifiers" => children(c).into_iter().flat_map(|d| self.types_in(d).into_iter().take(1)).collect(),
                _ => vec![],
            };
            self.file.parents.extend(supers.into_iter().map(|t| (def, t)));
        }
        let outer = self.class.replace(def);
        self.scoped(node);
        self.class = outer;
    }

    fn types_in(&self, node: Node) -> Vec<String> {
        if matches!(node.kind(), "type_identifier" | "user_type" | "scoped_type_identifier") {
            return vec![self.type_name(node)];
        }
        children(node).into_iter().filter(|c| c.kind() != "value_arguments").flat_map(|c| self.types_in(c)).collect()
    }

    /// Flattens `a.b().c` into a list of names. Arguments are walked separately.
    fn chain<'t>(&self, node: Node<'t>, inside: &mut Vec<Node<'t>>) -> Option<Vec<(String, Span)>> {
        let named = |n: Node| (self.text(n).to_string(), span(n));
        match node.kind() {
            "identifier" => Some(vec![named(node)]),
            "this" | "this_expression" => Some(vec![("this".into(), span(node))]),
            "method_invocation" => {
                inside.extend(node.child_by_field_name("arguments"));
                let mut parts = match node.child_by_field_name("object") {
                    Some(o) => self.chain(o, inside)?,
                    None => vec![],
                };
                parts.push(named(node.child_by_field_name("name")?));
                Some(parts)
            }
            "field_access" => {
                let mut parts = self.chain(node.child_by_field_name("object")?, inside)?;
                parts.push(named(node.child_by_field_name("field")?));
                Some(parts)
            }
            "navigation_expression" => {
                let parts = children(node);
                let mut out = self.chain(*parts.first()?, inside)?;
                out.push(named(*parts.last().filter(|n| n.kind() == "identifier")?));
                Some(out)
            }
            "call_expression" => {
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
            Some(parts) => {
                if parts.len() == 3 && parts[0].0 == "R" {
                    let whole = Span { start: parts[0].1.start, end: parts[2].1.end };
                    self.file.refer(Target::Resource, format!("{}/{}", parts[1].0, parts[2].0), whole);
                } else {
                    let local = self.scopes.iter().rev().find_map(|s| s.get(&parts[0].0)).cloned();
                    self.file.refs.push(Ref { target: Target::Jvm { local, class: self.class }, parts });
                }
                inside.into_iter().for_each(|n| self.walk(n));
            }
            None => self.each(node),
        }
    }

    /// `addJavascriptInterface(Scanner(this), "App")` lets web pages call the app as `App`.
    fn bridge(&mut self, node: Node) {
        let parts = children(node);
        let callee = node.child_by_field_name("name").or_else(|| parts.first().map(|c| if c.kind() == "navigation_expression" { children(*c).pop().unwrap_or(*c) } else { *c }));
        if callee.is_none_or(|c| self.text(c) != "addJavascriptInterface") {
            return;
        }
        let list = node.child_by_field_name("arguments").or_else(|| parts.iter().find(|c| c.kind() == "value_arguments").copied());
        let values: Vec<Node> = list.map_or(vec![], children).into_iter().map(|a| a.named_child(0).filter(|_| a.kind() == "value_argument").unwrap_or(a)).collect();
        let [object, name] = values[..] else { return };
        let Some(name) = name.named_child(0).filter(|_| name.kind() == "string_literal" && name.named_child_count() == 1) else { return };
        let mut field = None;
        let ty = match object.kind() {
            "object_creation_expression" => object.child_by_field_name("type").map_or(String::new(), |t| self.type_name(t)),
            // Scanner(this) is a Scanner
            "call_expression" => object.named_child(0).map(|c| self.text(c)).filter(|c| c.starts_with(char::is_uppercase) && c.chars().all(char::is_alphanumeric)).unwrap_or("").into(),
            "this" | "this_expression" => self.class.map_or(String::new(), |c| self.file.defs[c].name.clone()),
            "identifier" => match self.scopes.iter().rev().find_map(|s| s.get(self.text(object))) {
                Some(ty) => ty.clone(),
                None => {
                    field = Some(self.text(object).to_string());
                    String::new()
                }
            },
            _ => String::new(),
        };
        let def = self.file.define(Def { name: self.text(name).into(), kind: Kind::Bridge, span: span(name), body: span(node), parent: self.class, ty, doc: String::new() });
        self.fields.extend(field.map(|f| (def, f)));
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "package_declaration" | "package_header" => {
                self.file.package = node.named_child(0).map_or(String::new(), |n| self.text(n).to_string());
            }
            "import_declaration" | "import" => {
                let line = self.text(node).trim_start_matches("import").trim().trim_start_matches("static ").trim();
                let name = line.trim_end_matches(';').split(" as ").next().unwrap_or("").trim();
                self.file.imports.push(name.to_string());
            }
            "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration" | "object_declaration" | "annotation_type_declaration" => {
                let Some(name) = node.child_by_field_name("name") else { return self.each(node) };
                let head = &self.text(node)[..name.start_byte() - node.start_byte()];
                let kind = match node.kind() {
                    "interface_declaration" => Kind::Interface,
                    "enum_declaration" => Kind::Enum,
                    "object_declaration" => Kind::Object,
                    _ if head.split_whitespace().any(|w| w == "interface") => Kind::Interface,
                    _ if head.split_whitespace().any(|w| w == "enum") => Kind::Enum,
                    _ => Kind::Class,
                };
                let def = self.define(name, kind, node, String::new(), String::new());
                self.type_body(node, def);
            }
            // Companion members are used through the outer class
            "companion_object" => self.each(node),
            "method_declaration" | "constructor_declaration" | "function_declaration" => {
                let Some(name) = node.child_by_field_name("name") else { return self.each(node) };
                let ty = match node.child_by_field_name("type") {
                    Some(t) => self.type_name(t),
                    // In an extension function, the type before the name is the receiver
                    None => children(node)
                        .into_iter()
                        .find(|c| c.start_byte() > name.end_byte() && matches!(c.kind(), "user_type" | "nullable_type"))
                        .map_or(String::new(), |t| self.type_name(t)),
                };
                let kind = if self.class.is_some() { Kind::Method } else { Kind::Function };
                let def = self.define(name, kind, node, ty, String::new());
                if self.text(node).get(..name.start_byte() - node.start_byte()).is_some_and(|head| head.contains("JavascriptInterface")) {
                    self.file.exposed.insert(def);
                }
                self.scopes.push(HashMap::new());
                children(node).into_iter().filter(|c| c.id() != name.id()).for_each(|c| self.walk(c));
                self.scopes.pop();
            }
            "enum_constant" | "enum_entry" => {
                if let Some(name) = node.child_by_field_name("name").or_else(|| node.named_child(0)) {
                    self.define(name, Kind::Constant, node, String::new(), String::new());
                }
            }
            "field_declaration" | "constant_declaration" | "local_variable_declaration" => {
                let ty = node.child_by_field_name("type").map_or(String::new(), |t| self.type_name(t));
                for d in children(node) {
                    let Some(name) = d.child_by_field_name("name").filter(|_| d.kind() == "variable_declarator") else {
                        self.walk(d);
                        continue;
                    };
                    let value = d.child_by_field_name("value");
                    if node.kind() == "local_variable_declaration" {
                        self.local(name, ty.clone());
                    } else {
                        self.field(name, d, ty.clone(), value);
                    }
                    if let Some(v) = value {
                        self.walk(v);
                    }
                }
            }
            "property_declaration" => {
                let parts = children(node);
                let Some(variable) = parts.iter().find(|c| c.kind() == "variable_declaration").copied() else { return self.each(node) };
                let Some(name) = variable.named_child(0) else { return };
                let value = parts.iter().rev().find(|c| c.start_byte() >= variable.end_byte()).copied();
                let mut ty = self.typed(variable);
                if ty.is_empty() {
                    // val x = Foo(1) is a Foo
                    if let Some(callee) = value.filter(|v| v.kind() == "call_expression").and_then(|v| v.named_child(0)) {
                        let callee = self.text(callee);
                        if callee.starts_with(char::is_uppercase) && callee.chars().all(char::is_alphanumeric) {
                            ty = callee.to_string();
                        }
                    }
                }
                let inside = node.parent().is_some_and(|p| matches!(p.kind(), "class_body" | "enum_class_body" | "source_file"));
                if inside {
                    self.field(name, node, ty, value);
                } else {
                    self.local(name, ty);
                }
                children(variable).into_iter().skip(1).for_each(|c| self.walk(c));
                parts.into_iter().filter(|c| c.id() != variable.id()).for_each(|c| self.walk(c));
            }
            "class_parameter" => {
                let Some(name) = children(node).into_iter().find(|c| c.kind() == "identifier") else { return };
                let ty = self.typed(node);
                let head = &self.text(node)[..name.start_byte() - node.start_byte()];
                if head.split_whitespace().any(|w| w == "val" || w == "var") {
                    self.field(name, node, ty, None);
                } else {
                    self.local(name, ty);
                }
                children(node).into_iter().filter(|c| c.id() != name.id()).for_each(|c| self.walk(c));
            }
            "formal_parameter" | "parameter" | "variable_declaration" | "catch_formal_parameter" | "enhanced_for_statement" | "resource" => {
                let name = node.child_by_field_name("name").or_else(|| children(node).into_iter().find(|c| c.kind() == "identifier"));
                let ty = node.child_by_field_name("type").map_or_else(|| self.typed(node), |t| self.type_name(t));
                if let Some(name) = name {
                    self.local(name, ty);
                    children(node).into_iter().filter(|c| c.id() != name.id()).for_each(|c| self.walk(c));
                }
            }
            "lambda_expression" => {
                self.scopes.push(HashMap::new());
                if let Some(p) = node.child_by_field_name("parameters") {
                    let names = if p.kind() == "identifier" { vec![p] } else { children(p) };
                    for n in names {
                        if n.kind() == "identifier" { self.local(n, String::new()) } else { self.walk(n) }
                    }
                }
                if let Some(b) = node.child_by_field_name("body") {
                    self.walk(b);
                }
                self.scopes.pop();
            }
            "type_identifier" => self.file.refer(Target::Type, self.text(node), span(node)),
            "user_type" => {
                let parts = children(node);
                if let Some(name) = parts.iter().rfind(|c| c.kind() == "identifier") {
                    self.file.refer(Target::Type, self.text(*name), span(*name));
                }
                parts.into_iter().filter(|c| c.kind() != "identifier").for_each(|c| self.walk(c));
            }
            "marker_annotation" | "annotation" if node.child_by_field_name("name").is_some() => {
                let name = node.child_by_field_name("name").expect("checked by the guard");
                self.file.refer(Target::Type, self.text(name), span(name));
                children(node).into_iter().skip(1).for_each(|c| self.walk(c));
            }
            // In text = "…", text is a parameter name of the callee
            "value_argument" => {
                let parts = children(node);
                let named = parts.len() > 1 && parts[0].kind() == "identifier";
                parts.into_iter().skip(named as usize).for_each(|c| self.walk(c));
            }
            "element_value_pair" => node.child_by_field_name("value").into_iter().for_each(|v| self.walk(v)),
            "string_literal" => {
                if let Some(inner) = node.named_child(0).filter(|_| node.named_child_count() == 1) {
                    let at = inner.start_position();
                    literal(self.file, self.text(inner), (at.row as u32, at.column as u32), false);
                }
                children(node).into_iter().filter(|c| c.kind() == "interpolation").for_each(|c| self.walk(c));
            }
            "method_invocation" | "call_expression" => {
                self.bridge(node);
                self.follow(node);
            }
            "identifier" | "field_access" | "navigation_expression" => self.follow(node),
            "block" | "lambda_literal" | "for_statement" | "try_statement" | "try_with_resources_statement" => self.scoped(node),
            "line_comment" | "block_comment" | "labeled_statement" => {}
            _ => self.each(node),
        }
    }

    fn field(&mut self, name: Node, body: Node, ty: String, value: Option<Node>) {
        let text = self.text(name);
        let constant = text.len() > 1 && !text.contains(|c: char| c.is_lowercase());
        let doc = value.map_or(String::new(), |v| brief(self.text(v)));
        self.define(name, if constant { Kind::Constant } else { Kind::Field }, body, ty, doc);
    }
}
