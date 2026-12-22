//! The order in which JavaScript reaches the names someone asks about, through functions and callbacks of one file.
//! SCIP says what refers to what, but not in which order or under which condition.

use crate::syntax::{children, text};
use regex::Regex;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;
use tree_sitter::Node;

const FUNCTIONS: [&str; 6] =
    ["function_declaration", "function_expression", "arrow_function", "method_definition", "generator_function", "generator_function_declaration"];
/// Callbacks given to these run when the user acts, not after what is written before them.
const HANDLERS: [&str; 22] = [
    "on", "one", "off", "bind", "live", "delegate", "addEventListener", "click", "dblclick", "change", "submit", "input", "focus", "blur", "keyup",
    "keydown", "keypress", "touchstart", "touchend", "mousedown", "mouseup", "scroll",
];
const DEEPEST: usize = 24;
/// Nodes one entry may visit. Functions are walked again at every call.
const MOST: usize = 400_000;

#[derive(Clone, PartialEq, Debug)]
pub struct When {
    /// `line:column` of the branch. Two events with the same place and another side never run together.
    pub at: String,
    pub test: String,
    pub is: bool,
}

#[derive(Debug)]
pub struct Event {
    pub name: String,
    pub line: usize,
    /// The function it is written in
    pub within: String,
    pub when: Vec<When>,
    /// The other members of the object that names it, such as `skip`, or the options a call is given
    pub with: Vec<(String, String)>,
}

#[derive(Debug)]
pub struct Flow {
    pub entry: String,
    pub line: usize,
    pub events: Vec<Event>,
    /// Too large to follow to the end
    pub cut: bool,
}

/// Matches whole names. `any` finds files worth parsing.
pub struct Watch {
    any: Regex,
    name: Regex,
}

impl Watch {
    pub fn new(pattern: &str) -> Result<Self, regex::Error> {
        Ok(Watch { any: Regex::new(pattern)?, name: Regex::new(&format!("^(?:{pattern})$"))? })
    }

    pub fn finds(&self, text: &str) -> bool {
        self.any.is_match(text)
    }
}

struct Function<'t> {
    /// `ORDER_01.next`
    name: String,
    node: Node<'t>,
}

/// A function given as an argument, with the arguments that were known where it was written.
#[derive(Clone)]
struct Callback<'t> {
    node: Node<'t>,
    scope: Rc<Scope<'t>>,
    used: Rc<Cell<bool>>,
}

#[derive(Default)]
struct Scope<'t> {
    names: HashMap<String, Callback<'t>>,
    outer: Option<Rc<Scope<'t>>>,
}

impl<'t> Scope<'t> {
    fn get(&self, name: &str) -> Option<&Callback<'t>> {
        self.names.get(name).or_else(|| self.outer.as_ref()?.get(name))
    }
}

struct Reader<'a, 't> {
    source: &'a [u8],
    watch: &'a Watch,
    functions: Vec<Function<'t>>,
    /// Function numbers by last name
    named: HashMap<String, Vec<usize>>,
    /// Variables that only ever hold one string
    strings: HashMap<String, Option<String>>,
    used: HashSet<usize>,
    handlers: Vec<(Node<'t>, String, Rc<Scope<'t>>)>,
    seen: HashSet<usize>,
    // The entry being read
    stack: Vec<usize>,
    within: Vec<String>,
    when: Vec<When>,
    events: Vec<Event>,
    visited: usize,
}

pub fn read(source: &[u8], root: Node, watch: &Watch) -> Vec<Flow> {
    let mut r = Reader {
        source,
        watch,
        functions: vec![],
        named: HashMap::new(),
        strings: HashMap::new(),
        used: HashSet::new(),
        handlers: vec![],
        seen: HashSet::new(),
        stack: vec![],
        within: vec![],
        when: vec![],
        events: vec![],
        visited: 0,
    };
    r.collect(root, "");
    for (i, f) in r.functions.iter().enumerate() {
        r.named.entry(last(&f.name).to_string()).or_default().push(i);
    }
    r.references(root);
    let mut flows = vec![];
    let nothing = Rc::new(Scope::default());
    r.entry("", root, &nothing, &mut flows);
    let all: Vec<_> = r.functions.iter().map(|f| (f.node, f.name.clone())).collect();
    // Functions nothing here calls come first. What is left after them only calls itself.
    for called in [false, true] {
        for (i, (node, name)) in all.iter().enumerate() {
            if r.used.contains(&i) == called && !r.seen.contains(&node.id()) {
                r.entry(name, *node, &nothing, &mut flows);
            }
        }
        let mut next = 0;
        while next < r.handlers.len() {
            let (node, name, scope) = r.handlers[next].clone();
            next += 1;
            if !r.seen.contains(&node.id()) {
                r.entry(&name, node, &scope, &mut flows);
            }
        }
    }
    flows.sort_by_key(|f| f.line);
    flows
}

fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn is_function(node: Node) -> bool {
    FUNCTIONS.contains(&node.kind())
}

impl<'t> Reader<'_, 't> {
    fn text(&self, node: Node) -> String {
        text(node, self.source).to_string()
    }

    /// On one line and not too long.
    fn short(&self, node: Node) -> String {
        let line = text(node, self.source).split_whitespace().collect::<Vec<_>>().join(" ");
        let line = line.strip_prefix('(').and_then(|l| l.strip_suffix(')')).map_or(line.as_str(), str::trim);
        if line.chars().count() > 160 { line.chars().take(159).chain(['…']).collect() } else { line.to_string() }
    }

    /// Finds every named function, and strings held in variables.
    fn collect(&mut self, node: Node<'t>, owner: &str) {
        let join = |name: &str| if owner.is_empty() { name.to_string() } else { format!("{owner}.{name}") };
        let (key, value) = match node.kind() {
            "function_declaration" | "generator_function_declaration" => (node.child_by_field_name("name"), Some(node)),
            "variable_declarator" => (node.child_by_field_name("name"), node.child_by_field_name("value")),
            "pair" => (node.child_by_field_name("key"), node.child_by_field_name("value")),
            "method_definition" => (node.child_by_field_name("name"), Some(node)),
            "assignment_expression" => (node.child_by_field_name("left"), node.child_by_field_name("right")),
            _ => (None, None),
        };
        if let (Some(key), Some(value)) = (key, value) {
            let written = self.text(key).trim_matches(['"', '\'']).trim_start_matches("window.").to_string();
            let member = matches!(node.kind(), "pair" | "method_definition");
            let name = if member { join(&written) } else { written };
            if is_function(value) {
                self.functions.push(Function { name, node: value });
                // Names inside a function belong to nobody outside it
                children(value).into_iter().for_each(|c| self.collect(c, if member { owner } else { "" }));
                return;
            }
            if value.kind() == "string" {
                let held = self.string(value);
                self.strings.entry(name.clone()).and_modify(|old| if *old != held { *old = None }).or_insert(held);
            } else if key.kind() == "identifier" && node.kind() == "assignment_expression" {
                self.strings.insert(name.clone(), None);
            }
            if value.kind() == "object" {
                children(value).into_iter().for_each(|c| self.collect(c, &name));
                return;
            }
        }
        children(node).into_iter().for_each(|c| self.collect(c, if node.kind() == "arguments" { "" } else { owner }));
    }

    fn string(&self, node: Node) -> Option<String> {
        match node.kind() {
            "string" => Some(self.text(node).trim_matches(['"', '\'']).to_string()),
            "identifier" => self.strings.get(&self.text(node)).cloned().flatten(),
            _ => None,
        }
    }

    /// `a.b.c`, or only the last name when what is before it is not a name.
    fn name(&self, node: Node) -> String {
        match node.kind() {
            "identifier" | "this" | "property_identifier" => self.text(node),
            "member_expression" => {
                let property = node.child_by_field_name("property").map_or(String::new(), |p| self.text(p));
                match node.child_by_field_name("object") {
                    Some(o) if matches!(o.kind(), "identifier" | "this" | "member_expression") => {
                        format!("{}.{property}", self.name(o)).trim_start_matches("window.").to_string()
                    }
                    _ => property,
                }
            }
            _ => String::new(),
        }
    }

    /// A function of this file. A name that fits several is left alone.
    fn function(&self, node: Node) -> Option<usize> {
        if !matches!(node.kind(), "identifier" | "member_expression") {
            return None;
        }
        let name = self.name(node);
        let same = self.named.get(last(&name))?;
        if let Some(i) = same.iter().find(|i| self.functions[**i].name == name) {
            return Some(*i);
        }
        let owner = name.rsplit_once('.').map_or("", |(o, _)| o);
        (matches!(owner, "this" | "self" | "_this" | "that" | "me") && same.len() == 1).then(|| same[0])
    }

    fn references(&mut self, node: Node<'t>) {
        if node.kind() == "call_expression" {
            let mut said = node.child_by_field_name("arguments").map(children).unwrap_or_default();
            said.extend(node.child_by_field_name("function"));
            for n in said {
                self.used.extend(self.function(n));
            }
        }
        children(node).into_iter().for_each(|c| self.references(c));
    }

    fn entry(&mut self, name: &str, node: Node<'t>, scope: &Rc<Scope<'t>>, flows: &mut Vec<Flow>) {
        self.visited = 0;
        if is_function(node) {
            self.enter(name, node, scope.clone());
        } else {
            self.walk(node, scope);
        }
        let events = std::mem::take(&mut self.events);
        if !events.is_empty() {
            flows.push(Flow { entry: name.to_string(), line: node.start_position().row + 1, events, cut: self.visited > MOST });
        }
    }

    fn enter(&mut self, name: &str, node: Node<'t>, scope: Rc<Scope<'t>>) {
        self.seen.insert(node.id());
        if self.stack.contains(&node.id()) || self.stack.len() >= DEEPEST {
            return;
        }
        self.stack.push(node.id());
        self.within.push(name.to_string());
        if let Some(body) = node.child_by_field_name("body") {
            self.walk(body, &scope);
        }
        self.within.pop();
        self.stack.pop();
    }

    fn event(&mut self, name: String, node: Node, with: Vec<(String, String)>) {
        if self.watch.name.is_match(&name) {
            let within = self.within.iter().rev().find(|w| !w.is_empty()).cloned().unwrap_or_default();
            self.events.push(Event { name, line: node.start_position().row + 1, within, when: self.when.clone(), with });
        }
    }

    fn under(&mut self, at: Node, test: String, is: bool, work: impl FnOnce(&mut Self)) {
        let place = at.start_position();
        self.when.push(When { at: format!("{}:{}", place.row + 1, place.column + 1), test, is });
        work(self);
        self.when.pop();
    }

    /// Whether control never comes out of the end.
    fn leaves(&self, node: Node) -> bool {
        match node.kind() {
            "return_statement" | "throw_statement" => true,
            "statement_block" => children(node).into_iter().rfind(|c| c.kind() != "comment").is_some_and(|c| self.leaves(c)),
            _ => false,
        }
    }

    fn walk(&mut self, node: Node<'t>, scope: &Rc<Scope<'t>>) {
        self.visited += 1;
        if self.visited > MOST {
            return;
        }
        match node.kind() {
            "comment" | "regex" => {}
            // Only runs when called
            _ if is_function(node) => {}
            "program" | "statement_block" => {
                let depth = self.when.len();
                for c in children(node) {
                    self.walk(c, scope);
                    // `if (x) return;` puts a condition on everything after it
                    if c.kind() == "if_statement" && c.child_by_field_name("alternative").is_none() && c.child_by_field_name("consequence").is_some_and(|b| self.leaves(b)) {
                        let (test, place) = (c.child_by_field_name("condition").map_or(String::new(), |t| self.short(t)), c.start_position());
                        self.when.push(When { at: format!("{}:{}", place.row + 1, place.column + 1), test, is: false });
                    }
                }
                self.when.truncate(depth);
            }
            "if_statement" | "ternary_expression" => {
                let Some(test) = node.child_by_field_name("condition") else { return };
                self.walk(test, scope);
                let said = self.short(test);
                for (side, is) in [("consequence", true), ("alternative", false)] {
                    if let Some(body) = node.child_by_field_name(side) {
                        self.under(node, said.clone(), is, |r| r.walk(body, scope));
                    }
                }
            }
            "switch_statement" => {
                let (Some(value), Some(body)) = (node.child_by_field_name("value"), node.child_by_field_name("body")) else { return };
                let said = self.short(value);
                for case in children(body) {
                    let test = case.child_by_field_name("value").map_or("default".into(), |v| format!("{said} === {}", self.short(v)));
                    self.under(node, test, true, |r| children(case).into_iter().for_each(|c| r.walk(c, scope)));
                }
            }
            "catch_clause" => self.under(node, "catch".into(), true, |r| children(node).into_iter().for_each(|c| r.walk(c, scope))),
            "call_expression" | "new_expression" => self.call(node, scope),
            "pair" => {
                let Some(value) = node.child_by_field_name("value") else { return };
                if value.kind() == "member_expression" {
                    let with = node.parent().map_or(vec![], |o| self.members(o, node.id()));
                    self.event(self.name(value), value, with);
                }
                self.walk(value, scope);
            }
            _ => children(node).into_iter().for_each(|c| self.walk(c, scope)),
        }
    }

    /// The members of an object, but one.
    fn members(&self, object: Node, but: usize) -> Vec<(String, String)> {
        let pairs = children(object).into_iter().filter(|p| p.kind() == "pair" && p.id() != but);
        pairs.filter_map(|p| Some((self.text(p.child_by_field_name("key")?), self.short(p.child_by_field_name("value")?)))).collect()
    }

    fn call(&mut self, node: Node<'t>, scope: &Rc<Scope<'t>>) {
        let Some(callee) = node.child_by_field_name("function").or_else(|| node.child_by_field_name("constructor")) else { return };
        let given: Vec<_> = node.child_by_field_name("arguments").map(children).unwrap_or_default().into_iter().filter(|a| a.kind() != "comment").collect();
        // `first().then(…)` runs first
        if let Some(object) = callee.child_by_field_name("object") {
            self.walk(object, scope);
        }
        let name = self.name(callee);
        let mut callbacks: Vec<Option<(String, Callback<'t>)>> = vec![];
        for a in &given {
            let known = if is_function(*a) {
                Some((String::new(), Callback { node: *a, scope: scope.clone(), used: Rc::default() }))
            } else if let Some(c) = scope.get(&self.name(*a)) {
                Some((String::new(), c.clone()))
            } else if let Some(i) = self.function(*a) {
                let f = &self.functions[i];
                Some((f.name.clone(), Callback { node: f.node, scope: Rc::default(), used: Rc::default() }))
            } else {
                self.walk(*a, scope);
                None
            };
            callbacks.push(known);
        }
        let options = given.iter().filter(|a| a.kind() == "object").flat_map(|o| self.members(*o, 0)).collect();
        self.event(name.clone(), node, options);
        for a in &given {
            if let Some(said) = self.string(*a) {
                self.event(said, *a, vec![]);
            }
        }
        if HANDLERS.contains(&last(&name)) && callee.kind() == "member_expression" {
            for (called, c) in callbacks.into_iter().flatten() {
                let label = if called.is_empty() { self.short(callee) } else { called };
                self.handlers.push((c.node, label, c.scope));
            }
            return;
        }
        let inner = if is_function(callee) || callee.kind() == "parenthesized_expression" {
            let f = if is_function(callee) { Some(callee) } else { callee.named_child(0).filter(|c| is_function(*c)) };
            f.map(|f| (String::new(), f, scope.clone()))
        } else if let Some(c) = scope.get(&name).cloned() {
            c.used.set(true);
            Some((String::new(), c.node, c.scope))
        } else {
            self.function(callee).map(|i| (self.functions[i].name.clone(), self.functions[i].node, Rc::default()))
        };
        if let Some((called, f, outer)) = inner {
            let mut names = HashMap::new();
            let parameters = f.child_by_field_name("parameters").map(children).unwrap_or_default();
            for (p, c) in parameters.iter().zip(&callbacks) {
                if let Some((_, c)) = c {
                    names.insert(self.text(*p), c.clone());
                }
            }
            self.enter(&called, f, Rc::new(Scope { names, outer: Some(outer) }));
        }
        // Whatever takes a callback calls it once its own work is done
        for (called, c) in callbacks.into_iter().flatten().filter(|(_, c)| !c.used.get()) {
            if last(&name) == "catch" {
                self.under(node, "catch".into(), true, |r| r.enter(&called, c.node, c.scope.clone()));
            } else {
                self.enter(&called, c.node, c.scope.clone());
            }
        }
    }
}

fn quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).expect("writing to a string"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// One line of JSON.
pub fn line(file: &str, flow: &Flow) -> String {
    let mut o = String::from("{\"file\":");
    quote(&mut o, file);
    o += ",\"entry\":";
    quote(&mut o, &flow.entry);
    write!(o, ",\"line\":{},\"cut\":{},\"events\":[", flow.line, flow.cut).expect("writing to a string");
    for (i, e) in flow.events.iter().enumerate() {
        o += if i > 0 { ",{\"name\":" } else { "{\"name\":" };
        quote(&mut o, &e.name);
        write!(o, ",\"line\":{},\"in\":", e.line).expect("writing to a string");
        quote(&mut o, &e.within);
        o += ",\"when\":[";
        for (i, w) in e.when.iter().enumerate() {
            o += if i > 0 { ",{\"at\":" } else { "{\"at\":" };
            quote(&mut o, &w.at);
            o += ",\"if\":";
            quote(&mut o, &w.test);
            write!(o, ",\"is\":{}}}", w.is).expect("writing to a string");
        }
        o += "],\"with\":{";
        for (i, (k, v)) in e.with.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            quote(&mut o, k);
            o.push(':');
            quote(&mut o, v);
        }
        o += "}}";
    }
    o += "]}";
    o
}
