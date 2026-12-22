//! Definitions and references found in one file. `resolve` decides what they point to once every file is read.

/// Zero-based line and UTF-8 byte column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: (u32, u32),
    pub end: (u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Class,
    Interface,
    Enum,
    Object,
    Method,
    Function,
    Field,
    Constant,
    Variable,
    /// A page element, named `#id`
    Element,
    /// An Android resource, named like `string/title`
    Resource,
}

impl Kind {
    pub fn is_type(self) -> bool {
        matches!(self, Kind::Class | Kind::Interface | Kind::Enum | Kind::Object)
    }
}

#[derive(Clone, Debug)]
pub struct Def {
    pub name: String,
    pub kind: Kind,
    /// Where the name is written
    pub span: Span,
    /// The whole definition
    pub body: Span,
    /// The enclosing definition
    pub parent: Option<usize>,
    /// Type of a field, or return type of a function
    pub ty: String,
    /// For people to read: the value of a constant, the visible text of an element
    pub doc: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// `a.b.c` in JavaScript
    Script,
    /// `a.b().c` in Java or Kotlin. `local` is the type when the first name is a local variable, empty if unknown
    Jvm { local: Option<String>, class: Option<usize> },
    /// A type name
    Type,
    /// A page element `#id`
    Element,
    /// A quoted screen or service code
    Unit,
    /// An included or loaded file
    Path,
    /// `R.string.x` · `@string/x`
    Resource,
}

#[derive(Clone, Debug)]
pub struct Ref {
    pub target: Target,
    pub parts: Vec<(String, Span)>,
}

#[derive(Default, Debug)]
pub struct File {
    pub path: String,
    pub language: &'static str,
    pub text: String,
    /// The first definition is always the file itself
    pub defs: Vec<Def>,
    pub refs: Vec<Ref>,
    pub package: String,
    /// `a.b.C` or `a.b.*`
    pub imports: Vec<String>,
    /// Supertypes of each type definition
    pub parents: Vec<(usize, String)>,
    /// Spots skipped because they do not parse
    pub broken: Vec<(u32, u32)>,
}

impl File {
    pub fn new(path: String, language: &'static str, text: String) -> Self {
        let lines = text.split('\n').count() as u32;
        let last = text.rsplit('\n').next().unwrap_or("").len() as u32;
        let file = Def {
            name: path.rsplit('/').next().unwrap_or(&path).to_string(),
            kind: Kind::File,
            span: Span::default(),
            body: Span { start: (0, 0), end: (lines.saturating_sub(1), last) },
            parent: None,
            ty: String::new(),
            doc: String::new(),
        };
        File { path, language, text, defs: vec![file], ..Default::default() }
    }

    pub fn define(&mut self, def: Def) -> usize {
        self.defs.push(def);
        self.defs.len() - 1
    }

    pub fn refer(&mut self, target: Target, name: impl Into<String>, span: Span) {
        self.refs.push(Ref { target, parts: vec![(name.into(), span)] });
    }

    /// File name without its extension.
    pub fn stem(&self) -> &str {
        let name = &self.defs[0].name;
        name.split_once('.').map_or(name, |(stem, _)| stem)
    }
}

/// Descriptions are squeezed onto one line.
pub fn brief(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(200).collect()
}
