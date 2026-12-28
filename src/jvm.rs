//! Java and Kotlin, including the Java parts of JSP.

use crate::model::{Def, File, Kind, Ref, Span, Target, brief};
use crate::syntax::{called, children, literal, span, text};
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

    /// The name of a type as it is written, without what it is given: List for `List<Foo>`, Outer.Inner for `Outer.Inner?`.
    fn type_name(&self, node: Node) -> String {
        let whole = self.text(node);
        whole.split(['<', '?', '[', '(', ' ']).next().unwrap_or("").to_string()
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

    /// How a string starts, and where: the first piece of `"a" + b` or `"a$b"`.
    fn head(&self, node: Node) -> Option<(&'a str, (u32, u32))> {
        let mut at = node;
        while matches!(at.kind(), "binary_expression" | "parenthesized_expression") {
            at = at.child_by_field_name("left").or_else(|| at.named_child(0))?;
        }
        let first = at.named_child(0).filter(|f| at.kind() == "string_literal" && matches!(f.kind(), "string_fragment" | "string_content" | "multiline_string_fragment") && f.start_byte() - at.start_byte() <= 3)?;
        Some((self.text(first), (first.start_position().row as u32, first.start_position().column as u32)))
    }

    /// A script the app runs in the page it shows calls a function there. JSP writes pages and does not show them.
    fn script(&mut self, (text, at): (&str, (u32, u32))) {
        if let Some(parts) = called(text, at).filter(|_| self.file.language != "JSP") {
            self.file.refs.push(Ref { target: Target::Page, parts });
        }
    }

    /// `addJavascriptInterface(Scanner(this), "App")` lets web pages call the app as `App`, and
    /// `evaluateJavascript("done('" + id + "')")` calls a function of the page.
    fn web(&mut self, node: Node) {
        let parts = children(node);
        // `run(js) { }` in Kotlin: the call is inside the one that carries the lambda
        if let Some(inner) = parts.first().filter(|c| c.kind() == "call_expression" && parts.len() > 1) {
            return self.web(*inner);
        }
        let callee = node.child_by_field_name("name").or_else(|| parts.first().map(|c| if c.kind() == "navigation_expression" { children(*c).pop().unwrap_or(*c) } else { *c }));
        let callee = callee.map_or("", |c| self.text(c));
        if !matches!(callee, "addJavascriptInterface" | "evaluateJavascript" | "registerHandler") {
            return;
        }
        let list = node.child_by_field_name("arguments").or_else(|| parts.iter().find(|c| c.kind() == "value_arguments").copied());
        let values: Vec<Node> = list.map_or(vec![], children).into_iter().map(|a| a.named_child(0).filter(|_| a.kind() == "value_argument").unwrap_or(a)).collect();
        if callee == "registerHandler" {
            // `bridge.registerHandler("scan", …)` answers the command a page sends by that name
            let name = values.first().filter(|v| v.kind() == "string_literal" && v.named_child_count() == 1).and_then(|v| v.named_child(0));
            let Some(name) = name.filter(|n| matches!(n.kind(), "string_fragment" | "string_content")) else { return };
            let def = self.file.define(Def { name: self.text(name).into(), kind: Kind::Bridge, span: span(name), body: span(node), parent: self.class, ty: String::new(), doc: String::new() });
            self.file.commands.insert(def);
            return;
        }
        if callee == "evaluateJavascript" {
            let found = values.first().and_then(|v| if v.kind() == "identifier" { self.given(node, self.text(*v)) } else { Some(*v) }).and_then(|v| self.head(v));
            // One that starts with javascript: is read where it is written
            return found.into_iter().filter(|(t, _)| !t.trim_start().starts_with("javascript:")).for_each(|f| self.script(f));
        }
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
            "type_identifier" => {
                // In `a.b.C` only the first name stands alone: the others are read with what is written before them
                let before = node.parent().filter(|p| p.kind() == "scoped_type_identifier" && p.named_child(0).is_some_and(|first| first.id() != node.id()));
                let name = before.map(|p| self.text(p)).filter(|whole| whole.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '$'))).unwrap_or(self.text(node));
                self.file.refer(Target::Type, name, span(node));
            }
            "user_type" => {
                let parts = children(node);
                if let Some(name) = parts.iter().rfind(|c| c.kind() == "identifier") {
                    // `Map.Entry` is the Entry of Map, not any Entry
                    let names: Vec<&str> = parts.iter().filter(|c| c.kind() == "identifier").map(|c| self.text(*c)).collect();
                    self.file.refer(Target::Type, names.join("."), span(*name));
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
                // `loadUrl("javascript:done()")` runs a script too
                self.head(node).into_iter().filter(|(t, _)| t.trim_start().starts_with("javascript:")).for_each(|f| self.script(f));
                children(node).into_iter().filter(|c| c.kind() == "interpolation").for_each(|c| self.walk(c));
            }
            "method_invocation" | "call_expression" => {
                self.web(node);
                self.follow(node);
            }
            "identifier" | "field_access" | "navigation_expression" => self.follow(node),
            "block" | "lambda_literal" | "for_statement" | "try_statement" | "try_with_resources_statement" => self.scoped(node),
            "line_comment" | "block_comment" | "labeled_statement" => {}
            _ => self.each(node),
        }
    }

    /// What a variable was given where it was declared: a local of the blocks around `from`, or a member of its class.
    fn given(&self, from: Node<'a>, name: &str) -> Option<Node<'a>> {
        // The value if `node` declares the name, and nothing inside if it declares it without one
        let declared = |node: Node<'a>| -> Option<Option<Node<'a>>> {
            let parts = children(node);
            match node.kind() {
                "local_variable_declaration" | "field_declaration" => {
                    parts.iter().find(|d| d.kind() == "variable_declarator" && d.child_by_field_name("name").is_some_and(|n| self.text(n) == name)).map(|d| d.child_by_field_name("value"))
                }
                "property_declaration" => {
                    let variable = parts.iter().find(|c| c.kind() == "variable_declaration")?;
                    variable.named_child(0).filter(|n| self.text(*n) == name)?;
                    Some(parts.iter().rev().find(|c| c.start_byte() >= variable.end_byte()).copied())
                }
                _ => None,
            }
        };
        let mut at = from;
        while let Some(up) = at.parent() {
            if up.kind() == "class_body" {
                // Members may be written after the place that uses them
                let members = children(up).into_iter().flat_map(|m| if m.kind() == "companion_object" { children(m).into_iter().filter(|c| c.kind() == "class_body").flat_map(children).collect() } else { vec![m] });
                return members.into_iter().find_map(declared).flatten();
            }
            let mut before = at.prev_named_sibling();
            while let Some(b) = before {
                if let Some(value) = declared(b) {
                    return value;
                }
                // A parameter of the same name hides what is outside
                if b.kind().ends_with("parameters") && self.text(b).split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == name) {
                    return None;
                }
                before = b.prev_named_sibling();
            }
            at = up;
        }
        None
    }

    fn field(&mut self, name: Node, body: Node, ty: String, value: Option<Node>) {
        let text = self.text(name);
        let constant = text.len() > 1 && !text.contains(|c: char| c.is_lowercase());
        let doc = value.map_or(String::new(), |v| brief(self.text(v)));
        self.define(name, if constant { Kind::Constant } else { Kind::Field }, body, ty, doc);
    }
}
