//! Definitions and references found in one file. `resolve` decides what they point to once every file is read.

use std::collections::{HashMap, HashSet};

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
    Module,
    /// A key in YAML or JSON, named with its full path `a.b.c`
    Key,
    /// A table or view
    Table,
    /// A cursor or prepared statement
    Cursor,
    /// An Android resource, named like `string/title`
    Resource,
    /// A name an app gives its web pages to call it by
    Bridge,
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
    /// Type of a field, return type of a function, or the type that answers a bridge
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
    /// `a.b().c` in the languages of `code`. `local` is as for `Jvm`, `owner` the type whose member is being read
    Code { local: Option<String>, owner: String },
    /// The module named in an import
    Module,
    /// A dotted key in YAML or JSON
    Key,
    /// `a.b.c` that an app calls in the pages it shows: `evaluateJavascript("a.b.c()")`
    Page,
    /// A command a page sends its app by name: `app.callNative('scan', …)`
    Command,
    /// A name in SQL, in upper case. `area` is the block or query it stands in
    Sql { area: usize, place: Place },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A table in a statement
    Table,
    /// A type, or what stands before `%TYPE` and `%ROWTYPE`
    Type,
    Call,
    Name,
}

/// A name declared in a block.
#[derive(Clone, Debug, Default)]
pub struct Local {
    pub def: Option<usize>,
    /// Its type as written: `PKG.T_ROW`, `EMP%ROWTYPE`. Empty when it has no members
    pub ty: String,
    /// The query a loop reads its rows from
    pub query: Option<usize>,
}

/// A PL/SQL block, or a query and its tables.
#[derive(Debug, Default)]
pub struct Area {
    pub parent: Option<usize>,
    pub query: bool,
    pub names: HashMap<String, Local>,
    /// The package or object type whose members are visible
    pub package: String,
    /// Alias and name. The name is empty for a subquery
    pub tables: Vec<(String, Vec<String>)>,
    /// Names given to select items, with the column behind each. Empty when it is an expression
    pub aliases: HashMap<String, Vec<String>>,
    /// Whether the query has columns that are not in its tables
    pub opaque: bool,
}

/// `alias` stands for `name` in `module`, or for the module itself. `*` brings in everything
#[derive(Clone, Debug)]
pub struct Use {
    pub alias: String,
    pub module: String,
    pub name: Option<String>,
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
    pub uses: Vec<Use>,
    /// Whether a script imports or exports, so that its names are its own
    pub module: bool,
    /// The type each member belongs to, which may be defined in another file
    pub owners: HashMap<usize, String>,
    /// Types and what they extend, by name
    pub supers: Vec<(String, String)>,
    /// Prototypes, which give way to the real definition
    pub declared: HashSet<usize>,
    /// Definitions no other file can see
    pub hidden: HashSet<usize>,
    /// Methods a web page may call: `@JavascriptInterface`
    pub exposed: HashSet<usize>,
    /// Globals a module gives every script of its page: `window.name = …`
    pub shared: HashSet<usize>,
    /// Bridges that answer a command sent by name: `registerHandler("scan", …)`
    pub commands: HashSet<usize>,
    /// Blocks and queries in SQL. The first is the file itself
    pub areas: Vec<Area>,
    /// The area each SQL definition stands in
    pub within: HashMap<usize, usize>,
    /// The query of each cursor
    pub queries: HashMap<usize, usize>,
    /// Names seen in front of tables
    pub schemas: HashSet<String>,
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
