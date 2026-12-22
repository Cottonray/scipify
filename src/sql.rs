//! PL/SQL and SQL scripts, and the SQL inside Pro*C. There is no grammar here: a reader that only knows how blocks and
//! queries nest gets through dialects and half-written scripts that a strict parser rejects.

use crate::model::{Area, Def, File, Kind, Local, Place, Ref, Span, Target, brief};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Word,
    Quoted,
    Text,
    Number,
    Sign,
    /// `:name`
    Host,
    /// A SQL*Plus command that takes the whole line
    Line,
    /// `/` on a line of its own
    Stop,
}

#[derive(Clone, Debug)]
struct Token {
    shape: Shape,
    /// Upper case for names, as names are not case-sensitive
    up: String,
    from: usize,
    to: usize,
    span: Span,
}

fn named(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'#') || b >= 0x80
}

const COMMANDS: [&str; 37] = [
    "PROMPT", "PRO", "REM", "REMARK", "SPOOL", "SET", "DEFINE", "DEF", "UNDEFINE", "UNDEF", "COLUMN", "COL", "TTITLE", "BTITLE", "BREAK", "COMPUTE", "WHENEVER", "ACCEPT",
    "PAUSE", "SHOW", "SHO", "CONNECT", "CONN", "DISCONNECT", "EXIT", "QUIT", "HOST", "VARIABLE", "VAR", "PRINT", "CLEAR", "STORE", "TIMING", "DESC", "DESCRIBE", "START", "USE",
];

/// A stretch of source, with the line it starts on and where that line starts.
#[derive(Clone, Copy, Debug)]
pub struct Piece {
    pub from: usize,
    pub to: usize,
    pub line: u32,
    pub line_start: usize,
}

impl Piece {
    /// Line and column
    pub fn place(&self) -> (usize, usize) {
        (self.line as usize, self.from - self.line_start)
    }
}

fn tokens(source: &str, piece: Piece, script: bool) -> Vec<Token> {
    let s = source.as_bytes();
    let Piece { from: mut i, to: end, mut line, mut line_start } = piece;
    let mut out: Vec<Token> = vec![];
    // Whether this is inside a PL/SQL unit, where `EXIT` and the like are statements
    let mut unit = false;
    let mut creating = false;
    while i < end {
        let (from, at) = (i, (line, (i - line_start) as u32));
        let next = s.get(i + 1).copied().filter(|_| i + 1 < end).unwrap_or(0);
        let first = script && source[line_start.max(piece.from)..i].trim().is_empty();
        let rest = |i: usize| s[i..end].iter().position(|b| *b == b'\n').map_or(end, |n| i + n);
        let fresh = !unit && out.last().is_none_or(|t| matches!(t.shape, Shape::Line | Shape::Stop) || t.shape == Shape::Sign && t.up == ";");
        let mut shape = Shape::Sign;
        match s[i] {
            b'\n' => {
                i += 1;
                line += 1;
                line_start = i;
                continue;
            }
            b if b.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'-' if next == b'-' => {
                i = rest(i);
                continue;
            }
            b'/' if next == b'*' => {
                i = source[i + 2..end].find("*/").map_or(end, |n| i + n + 4);
                shape = Shape::Line;
            }
            b'/' if first && source[i + 1..rest(i)].trim().is_empty() => {
                i += 1;
                shape = Shape::Stop;
                (unit, creating) = (false, false);
            }
            b'@' if first && fresh => {
                i = rest(i);
                shape = Shape::Line;
            }
            b'\'' => {
                i = quote(s, i, end);
                shape = Shape::Text;
            }
            b'q' | b'Q' | b'n' | b'N' if next == b'\'' || matches!(next, b'q' | b'Q') && s.get(i + 2) == Some(&b'\'') => {
                let open = i + if next == b'\'' { 1 } else { 2 };
                let alternative = matches!(s[open - 1], b'q' | b'Q');
                i = if alternative && open + 1 < end {
                    let close = match s[open + 1] {
                        b'[' => b']',
                        b'(' => b')',
                        b'{' => b'}',
                        b'<' => b'>',
                        b => b,
                    };
                    (open + 2..end.saturating_sub(1)).find(|n| s[*n] == close && s[n + 1] == b'\'').map_or(end, |n| n + 2)
                } else {
                    quote(s, open, end)
                };
                shape = Shape::Text;
            }
            b @ (b'"' | b'`') => {
                i = s[i + 1..end].iter().position(|c| *c == b).map_or(end, |n| i + n + 2);
                shape = Shape::Quoted;
            }
            // Substitution variables: `&owner..emp`
            b'&' if named(next) || next == b'&' => {
                while i < end && (s[i] == b'&' || named(s[i])) {
                    i += 1;
                }
                i += usize::from(i < end && s[i] == b'.');
                continue;
            }
            // `$IF … $THEN`, `$$PLSQL_UNIT`, and the `$body$` around PostgreSQL functions
            b'$' => {
                while i < end && named(s[i]) {
                    i += 1;
                }
                if matches!(source[from..i].to_ascii_uppercase().as_str(), "$IF" | "$ELSIF") {
                    while i < end && !source.get(i..i + 5).is_some_and(|w| w.eq_ignore_ascii_case("$then")) {
                        if s[i] == b'\n' {
                            line += 1;
                            line_start = i + 1;
                        }
                        i += 1;
                    }
                }
                continue;
            }
            b':' if named(next) && !next.is_ascii_digit() => {
                i += 1;
                while i < end && named(s[i]) {
                    i += 1;
                }
                shape = Shape::Host;
            }
            b if b.is_ascii_digit() => {
                while i < end && (s[i].is_ascii_alphanumeric() || s[i] == b'.' && s.get(i + 1).is_some_and(u8::is_ascii_digit)) {
                    i += 1;
                }
                shape = Shape::Number;
            }
            b if named(b) => {
                while i < end && named(s[i]) {
                    i += 1;
                }
                shape = Shape::Word;
            }
            b => i += if matches!((b, next), (b':', b':' | b'=') | (b'=', b'>') | (b'.', b'.') | (b'-', b'>') | (b'<', b'<') | (b'>', b'>')) { 2 } else { 1 },
        }
        i = i.min(end);
        let mut up = match shape {
            Shape::Word => source[from..i].to_uppercase(),
            Shape::Quoted => source[from + 1..i].trim_end_matches(['"', '`']).to_uppercase(),
            Shape::Host => source[from + 1..i].to_string(),
            _ => source[from..i].to_string(),
        };
        if script && shape == Shape::Word && fresh {
            let assigned = source[i..rest(i)].trim_start().starts_with([':', '.', '(']);
            if first && COMMANDS.contains(&up.as_str()) && !assigned {
                i = rest(i);
                shape = Shape::Line;
                up = source[from..i].to_string();
            }
            creating = up == "CREATE";
            unit = matches!(up.as_str(), "DECLARE" | "BEGIN");
        } else if creating && shape == Shape::Word {
            unit |= matches!(up.as_str(), "PACKAGE" | "PROCEDURE" | "FUNCTION" | "TRIGGER" | "TYPE");
            // Only the words right after CREATE say what is created
            creating = !unit && matches!(up.as_str(), "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE" | "FORCE" | "NO");
        }
        // Texts and comments may run over several lines
        for n in (from..i).filter(|n| s[*n] == b'\n') {
            line += 1;
            line_start = n + 1;
        }
        if !source[from..i].starts_with("/*") {
            out.push(Token { shape, up, from, to: i, span: Span { start: at, end: (line, (i - line_start) as u32) } });
        }
    }
    out
}

/// The end of a text in single quotes that starts at `i`.
fn quote(s: &[u8], mut i: usize, end: usize) -> usize {
    i += 1;
    while i < end {
        if s[i] == b'\'' {
            if s.get(i + 1) != Some(&b'\'') || i + 1 >= end {
                return i + 1;
            }
            i += 1;
        }
        i += 1;
    }
    end
}

/// Words that never name anything.
fn reserved(w: &str) -> bool {
    matches!(
        w,
        "ALL" | "ALTER" | "AND" | "ANY" | "AS" | "BEGIN" | "BETWEEN" | "BULK" | "BY" | "CASE" | "CLOSE" | "COLLECT" | "COMMIT" | "CONNECT" | "CONNECT_BY_ROOT" | "CONTINUE"
            | "CREATE" | "CROSS" | "CURRENT" | "DECLARE" | "DEFAULT" | "DELETE" | "DISTINCT" | "DROP" | "ELSE" | "ELSIF" | "END" | "EXCEPT" | "EXCEPTION" | "EXECUTE" | "EXISTS"
            | "EXIT" | "FALSE" | "FETCH" | "FOR" | "FORALL" | "FROM" | "FULL" | "GOTO" | "GRANT" | "GROUP" | "HAVING" | "IF" | "IMMEDIATE" | "IN" | "INDICATOR" | "INNER" | "INSERT"
            | "INTERSECT" | "INTO" | "IS" | "JOIN" | "LEFT" | "LIKE" | "LIMIT" | "LOCK" | "LOOP" | "MERGE" | "MINUS" | "NATURAL" | "NOT" | "NOWAIT" | "NULL" | "OF" | "ON" | "OPEN" | "OR"
            | "ORDER" | "OUT" | "OUTER" | "PRIOR" | "PRAGMA" | "RAISE" | "RETURN" | "RETURNING" | "REVERSE" | "REVOKE" | "RIGHT" | "ROLLBACK" | "SAVEPOINT" | "SELECT" | "SET" | "START"
            | "THEN" | "TO" | "TRUE" | "UNION" | "UNIQUE" | "UPDATE" | "USING" | "VALUES" | "WHEN" | "WHERE" | "WHILE" | "WITH"
    )
}

/// Words that may follow a table, so they are not its alias.
fn after_table(w: &str) -> bool {
    reserved(w)
        || matches!(
            w,
            "PIVOT" | "UNPIVOT" | "MODEL" | "MATCH_RECOGNIZE" | "PARTITION" | "SUBPARTITION" | "SAMPLE" | "OFFSET" | "WINDOW" | "LOG" | "TABLESAMPLE" | "FORCE" | "IGNORE" | "STRAIGHT_JOIN" | "QUALIFY"
        )
}

/// Words that follow a value inside an expression.
fn after_value(w: &str) -> bool {
    matches!(w, "OVER" | "WITHIN" | "KEEP" | "ASC" | "DESC" | "NULLS" | "ESCAPE" | "COLLATE" | "AT" | "RESPECT" | "MULTISET" | "MEMBER" | "SUBMULTISET" | "XOR" | "DIV" | "MOD" | "REGEXP" | "ILIKE")
}

fn built_in(w: &str) -> bool {
    matches!(
        w,
        "VARCHAR2" | "VARCHAR" | "NVARCHAR2" | "CHAR" | "NCHAR" | "CHARACTER" | "NUMBER" | "NUMERIC" | "DECIMAL" | "DEC" | "INTEGER" | "INT" | "SMALLINT" | "BIGINT" | "TINYINT" | "FLOAT" | "REAL"
            | "DOUBLE" | "DATE" | "TIMESTAMP" | "INTERVAL" | "BOOLEAN" | "BLOB" | "CLOB" | "NCLOB" | "BFILE" | "LONG" | "RAW" | "ROWID" | "UROWID" | "PLS_INTEGER" | "BINARY_INTEGER"
            | "SIMPLE_INTEGER" | "NATURAL" | "NATURALN" | "POSITIVE" | "POSITIVEN" | "BINARY_FLOAT" | "BINARY_DOUBLE" | "STRING" | "XMLTYPE" | "SYS_REFCURSOR" | "TEXT" | "JSON" | "SERIAL" | "RECORD"
            | "DATETIME" | "TIME" | "BIT" | "ANYDATA" | "TRIGGER" | "VOID"
    )
}

type Parts = Vec<(String, Span)>;

/// What a precompiled statement says about the C code around it.
#[derive(Default, Debug)]
pub struct Outside {
    /// `:name.field` and `:name->field`
    pub hosts: Vec<Parts>,
    /// `WHENEVER … DO name()`
    pub calls: Vec<Parts>,
}

struct Reader<'a> {
    file: &'a mut File,
    source: &'a str,
    tokens: Vec<Token>,
    at: usize,
    /// Nothing is read past the next `/`
    limit: usize,
    area: usize,
    parent: Option<usize>,
    /// The package or object type being read, and whether this is its body
    package: String,
    embedded: bool,
    /// Names given by `WITH`
    given: Vec<String>,
    /// Whether the last token ended a value, so that a name after it is an alias
    ended: bool,
    querying: bool,
    outside: Outside,
}

/// The first `SELECT` of a query, and the columns it gives.
struct Query {
    area: usize,
    columns: Parts,
}

pub fn script(file: &mut File, source: &str) {
    file.areas.push(Area::default());
    let whole = Piece { from: 0, to: source.len(), line: 0, line_start: 0 };
    let tokens = tokens(source, whole, true);
    let mut r = Reader::new(file, source, tokens, false);
    while r.at < r.tokens.len() {
        r.limit = r.tokens[r.at..].iter().position(|t| t.shape == Shape::Stop).map_or(r.tokens.len(), |n| r.at + n);
        while r.at < r.limit {
            let before = r.at;
            r.statement();
            r.at = r.at.max(before + 1);
        }
        r.at = r.limit + 1;
    }
    let plain = |d: &Def| !matches!(d.kind, Kind::Module | Kind::Function | Kind::Method | Kind::Class);
    if file.defs[1..].iter().all(plain) && file.path.to_ascii_lowercase().ends_with(".sql") {
        file.language = "SQL";
    }
}

/// Reads one `EXEC SQL` statement.
pub fn embedded(file: &mut File, source: &str, piece: Piece) -> Outside {
    if file.areas.is_empty() {
        file.areas.push(Area::default());
    }
    let tokens = tokens(source, piece, false);
    let mut r = Reader::new(file, source, tokens, true);
    r.at = 2;
    r.precompiled();
    r.outside
}

impl<'a> Reader<'a> {
    fn new(file: &'a mut File, source: &'a str, tokens: Vec<Token>, embedded: bool) -> Self {
        let limit = tokens.len();
        Reader {
            file,
            source,
            tokens,
            at: 0,
            limit,
            area: 0,
            parent: None,
            package: String::new(),
            embedded,
            given: vec![],
            ended: false,
            querying: false,
            outside: Outside::default(),
        }
    }

    // ── Tokens ──

    fn peek(&self, ahead: usize) -> Option<&Token> {
        self.tokens[..self.limit].get(self.at + ahead)
    }

    fn word_at(&self, ahead: usize) -> &str {
        self.peek(ahead).filter(|t| t.shape == Shape::Word).map_or("", |t| &t.up)
    }

    fn word(&self) -> &str {
        self.word_at(0)
    }

    fn sign_at(&self, ahead: usize) -> &str {
        self.peek(ahead).filter(|t| t.shape == Shape::Sign).map_or("", |t| &t.up)
    }

    fn sign(&self) -> &str {
        self.sign_at(0)
    }

    fn take(&mut self, what: &str) -> bool {
        let found = self.word() == what || self.sign() == what;
        self.at += usize::from(found);
        found
    }

    fn done(&self) -> bool {
        self.at >= self.limit
    }

    fn is_name(&self, ahead: usize) -> bool {
        self.peek(ahead).is_some_and(|t| matches!(t.shape, Shape::Word | Shape::Quoted))
    }

    fn queries(&self, ahead: usize) -> bool {
        matches!(self.word_at(ahead), "SELECT" | "WITH")
    }

    /// Skips to the end of the statement.
    fn finish(&mut self) {
        while !self.done() && !self.take(";") {
            self.at += 1;
        }
    }

    /// Skips `( … )`.
    fn skip_group(&mut self) {
        let mut depth = 0;
        while !self.done() {
            match self.sign() {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            self.at += 1;
            if depth <= 0 {
                return;
            }
        }
    }

    /// A dotted name, without its schema if `CREATE` gives one.
    fn name(&mut self) -> Parts {
        let mut parts = vec![];
        while self.is_name(0) {
            let t = &self.tokens[self.at];
            parts.push((t.up.clone(), t.span));
            self.at += 1;
            if self.sign() != "." || !self.is_name(1) {
                break;
            }
            self.at += 1;
        }
        parts
    }

    // ── Definitions, references and areas ──

    fn open(&mut self, query: bool) -> usize {
        self.file.areas.push(Area { parent: Some(self.area), query, ..Default::default() });
        self.file.areas.len() - 1
    }

    /// Runs `read` in an area of its own.
    fn within(&mut self, read: impl FnOnce(&mut Self)) {
        let (outer, parent) = (self.area, self.parent);
        self.area = self.open(false);
        read(self);
        (self.area, self.parent) = (outer, parent);
    }

    fn know(&mut self, name: &str, local: Local) {
        self.file.areas[self.area].names.insert(name.to_string(), local);
    }

    fn refer(&mut self, place: Place, parts: Parts) {
        if !parts.is_empty() {
            self.file.refs.push(Ref { target: Target::Sql { area: self.area, place }, parts });
        }
    }

    /// The table of a statement. A name in front of it is a schema.
    fn refer_table(&mut self, parts: Parts) {
        if let [schema, _] = &parts[..] {
            self.file.schemas.insert(schema.0.clone());
        }
        self.refer(Place::Table, parts);
    }

    /// Defines a name written at `span`. `from` is the token its definition starts with.
    fn define(&mut self, span: Span, kind: Kind, from: usize, ty: String) -> usize {
        let line = self.tokens.iter().find(|t| t.span == span).map_or("", |t| &self.source[t.from..t.to]);
        let name = line.trim_matches(['"', '`']).to_string();
        let start = self.tokens.get(from).map_or(span.start, |t| t.span.start);
        let def = self.file.define(Def { name, kind, span, body: Span { start, end: span.end }, parent: self.parent, ty, doc: String::new() });
        self.file.within.insert(def, self.area);
        def
    }

    /// Its definition ends with the token before this one.
    fn close(&mut self, def: usize) {
        if let Some(t) = self.at.checked_sub(1).and_then(|i| self.tokens.get(i.min(self.limit.saturating_sub(1)))) {
            self.file.defs[def].body.end = t.span.end.max(self.file.defs[def].span.end);
        }
    }

    fn own(&mut self, def: usize, owner: &str) {
        self.file.owners.insert(def, owner.to_string());
    }

    fn created(&mut self) -> Option<(String, Span)> {
        let mut parts = self.name();
        let name = parts.pop()?;
        self.file.schemas.extend(parts.pop().map(|p| p.0));
        Some(name)
    }

    // ── Statements of a script ──

    fn statement(&mut self) {
        let from = self.at;
        let t = &self.tokens[from];
        if t.shape == Shape::Line {
            let mut words = t.up.split_whitespace();
            let first = words.next().unwrap_or("");
            // `@@folder/file arg`, `START file`
            let path = first.strip_prefix('@').map(|p| p.trim_start_matches('@')).filter(|p| !p.is_empty()).or_else(|| words.next().filter(|_| first.starts_with('@') || first.eq_ignore_ascii_case("start")));
            if let Some(path) = path.map(|p| p.trim_matches(['"', '\'', ';'])) {
                let known = if path.contains('&') { path.split_once('/').map_or("", |p| p.1) } else { path };
                let known = known.trim_start_matches("?/");
                if !known.is_empty() {
                    let column = t.span.start.1 + (path.as_ptr() as usize - t.up.as_ptr() as usize) as u32;
                    let span = Span { start: (t.span.start.0, column), end: (t.span.start.0, column + path.len() as u32) };
                    let whole = if known.rsplit('/').next().is_some_and(|n| n.contains('.')) { known.to_string() } else { format!("{known}.sql") };
                    self.file.refer(Target::Path, whole, span);
                }
            }
            self.at += 1;
            return;
        }
        match self.word() {
            "CREATE" => self.create(),
            "ALTER" => {
                self.at += 1;
                if self.take("TABLE") { self.alter() } else { self.finish() }
            }
            "COMMENT" => self.comment(),
            "TRUNCATE" | "LOCK" => {
                self.at += 1;
                if self.take("TABLE") {
                    let table = self.name();
                    self.refer_table(table);
                }
                self.finish();
            }
            "DECLARE" | "BEGIN" => self.block(),
            "EXEC" | "EXECUTE" | "CALL" => {
                let line = self.tokens[from].span.start.0;
                self.at += 1;
                while !self.done() && self.sign() != ";" && self.tokens[self.at].span.start.0 == line {
                    self.unit();
                }
            }
            "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" => {
                self.query();
                self.finish();
            }
            _ => self.finish(),
        }
    }

    fn create(&mut self) {
        let from = self.at;
        self.at += 1;
        while matches!(
            self.word(),
            "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE" | "FORCE" | "NO" | "GLOBAL" | "PRIVATE" | "TEMPORARY" | "TEMP" | "UNIQUE" | "BITMAP" | "PUBLIC" | "MATERIALIZED" | "EDITIONING" | "SHARDED"
                | "DUPLICATED" | "IMMUTABLE" | "UNLOGGED" | "LOCAL" | "RECURSIVE"
        ) {
            self.at += 1;
        }
        let what = self.word().to_string();
        match what.as_str() {
            "PROCEDURE" | "FUNCTION" => return self.routine(from),
            "PACKAGE" | "TYPE" | "TRIGGER" | "TABLE" | "VIEW" | "SEQUENCE" | "SYNONYM" | "INDEX" => self.at += 1,
            _ => return self.finish(),
        }
        let body = matches!(what.as_str(), "PACKAGE" | "TYPE") && self.take("BODY");
        if self.word() == "IF" {
            self.at += 3 - usize::from(self.word_at(1) == "EXISTS");
        }
        if what == "INDEX" && self.word() == "ON" {
            return self.finish();
        }
        let Some((name, span)) = self.created() else { return self.finish() };
        let kind = match what.as_str() {
            "PACKAGE" => Kind::Module,
            "TYPE" => Kind::Class,
            "TRIGGER" => Kind::Function,
            "TABLE" | "VIEW" => Kind::Table,
            "INDEX" => return self.index(),
            _ => Kind::Object,
        };
        let def = self.define(span, kind, from, String::new());
        self.file.defs[def].doc = if body { format!("{} body", what.to_lowercase()) } else { what.to_lowercase() };
        if body {
            // The specification is what other code refers to
            self.file.declared.insert(def);
        }
        let outer = self.parent.replace(def);
        match what.as_str() {
            "PACKAGE" => {
                self.package = name;
                self.within(|r| {
                    r.file.areas[r.area].package = r.package.clone();
                    while !r.done() && !matches!(r.word(), "IS" | "AS") {
                        r.at += 1;
                    }
                    r.at += 1;
                    r.declarations();
                    if r.take("BEGIN") { r.body() } else { r.end() }
                });
                self.package.clear();
            }
            "TYPE" => self.object(&name, def, body),
            "TRIGGER" => self.trigger(),
            "TABLE" => {
                if self.sign() == "(" {
                    self.at += 1;
                    self.columns(&name);
                }
                while !self.done() && self.sign() != ";" {
                    if self.word() == "AS" && (self.queries(1) || self.sign_at(1) == "(" && self.queries(2)) {
                        self.at += 1 + usize::from(self.sign_at(1) == "(");
                        self.outputs(&name);
                    } else {
                        self.at += 1;
                    }
                }
            }
            "VIEW" => {
                let mut listed = false;
                while !self.done() && self.sign() != ";" && !(matches!(self.word(), "AS" | "IS") && (self.queries(1) || self.sign_at(1) == "(")) {
                    if self.sign() == "(" && !listed {
                        self.at += 1;
                        self.columns(&name);
                        listed = true;
                    } else {
                        self.at += 1;
                    }
                }
                self.at += 1;
                while self.sign() == "(" {
                    self.at += 1;
                }
                if listed {
                    self.query();
                } else {
                    self.outputs(&name);
                }
            }
            "SYNONYM" => {
                if self.take("FOR") {
                    let target = self.name();
                    if self.sign() != "@" {
                        self.file.defs[def].ty = target.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(".");
                        self.refer(Place::Type, target);
                    }
                }
            }
            _ => {}
        }
        self.parent = outer;
        self.close(def);
        self.finish();
    }

    /// The columns a query gives to a table or view.
    fn outputs(&mut self, table: &str) {
        for (_, span) in self.query().columns {
            let from = self.tokens.iter().position(|t| t.span == span).unwrap_or(0);
            let def = self.define(span, Kind::Field, from, String::new());
            self.own(def, table);
        }
    }

    /// An area where only the columns of one table are known.
    fn about(&mut self, table: &str, read: impl FnOnce(&mut Self)) {
        let outer = self.area;
        self.area = self.open(true);
        self.file.areas[self.area].tables.push((table.to_string(), vec![table.to_string()]));
        read(self);
        self.area = outer;
    }

    fn index(&mut self) {
        if self.take("ON") {
            let table = self.name();
            if let Some((name, _)) = table.last().cloned() {
                self.refer_table(table);
                self.about(&name, |r| r.group());
            }
        }
        self.finish();
    }

    /// Column definitions, from after `(` to after `)`.
    fn columns(&mut self, table: &str) {
        while !self.done() && !self.take(")") {
            let from = self.at;
            let constraint = matches!(self.word(), "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "FOREIGN" | "CHECK" | "SUPPLEMENTAL" | "PERIOD" | "LIKE" | "EXCLUDE" | "FULLTEXT" | "SCOPE")
                || matches!(self.word(), "KEY" | "INDEX") && (self.sign_at(1) == "(" || self.is_name(1) && self.sign_at(2) == "(" && !built_in(self.word_at(1)));
            let def = if constraint || !self.is_name(0) {
                None
            } else {
                let span = self.tokens[from].span;
                self.at += 1;
                let written = self.at;
                let ty = if matches!(self.sign(), "," | ")") { String::new() } else { self.a_type() };
                let def = self.define(span, Kind::Field, from, ty);
                self.own(def, table);
                if self.at > written {
                    self.file.defs[def].doc = brief(&self.source[self.tokens[written].from..self.tokens[self.at - 1].to]);
                }
                Some(def)
            };
            self.about(table, |r| {
                while !r.done() && !matches!(r.sign(), "," | ")") {
                    match r.word() {
                        "REFERENCES" => {
                            r.at += 1;
                            let other = r.name();
                            if let Some((name, _)) = other.last().cloned() {
                                r.refer_table(other);
                                if r.sign() == "(" {
                                    r.about(&name, |r| r.group());
                                }
                            }
                        }
                        // MySQL
                        "COMMENT" if def.is_some() && r.peek(1).is_some_and(|t| t.shape == Shape::Text) => {
                            r.describe(def.unwrap_or(0), 1);
                            r.at += 2;
                        }
                        _ if r.sign() == "(" => r.group(),
                        _ => r.at += 1,
                    }
                }
            });
            def.into_iter().for_each(|d| self.close(d));
            self.take(",");
        }
    }

    /// Puts the text `ahead` in front of what is known about a definition.
    fn describe(&mut self, def: usize, ahead: usize) {
        let Some(t) = self.peek(ahead).filter(|t| t.shape == Shape::Text) else { return };
        let text = brief(&self.source[t.from..t.to].trim_matches('\'').replace("''", "'"));
        let doc = &mut self.file.defs[def].doc;
        *doc = if doc.is_empty() { text } else { format!("{text} ({doc})") };
    }

    fn alter(&mut self) {
        let table = self.name();
        let Some((name, _)) = table.last().cloned() else { return self.finish() };
        self.refer_table(table);
        while !self.done() && self.sign() != ";" {
            if self.word() == "ADD" {
                self.at += 1;
                self.take("COLUMN");
                let many = self.take("(");
                // One column is read as a list that the end of the statement closes
                let end = if many { self.limit } else { (self.at..self.limit).find(|i| self.tokens[*i].up == ";").unwrap_or(self.limit) };
                let limit = std::mem::replace(&mut self.limit, end);
                self.columns(&name);
                self.limit = limit;
            } else {
                self.at += 1;
            }
        }
        self.finish();
    }

    /// `COMMENT ON COLUMN t.c IS '…'`
    fn comment(&mut self) {
        self.at += 2;
        let what = self.word().to_string();
        self.at += 1;
        let mut parts = self.name();
        if matches!(what.as_str(), "TABLE" | "COLUMN") && self.word() == "IS" && !parts.is_empty() {
            let column = (what == "COLUMN").then(|| parts.pop()).flatten();
            let table = parts.last().map_or(String::new(), |p| p.0.clone());
            let found = self.file.defs.iter().enumerate().rposition(|(d, def)| match &column {
                Some(c) => def.kind == Kind::Field && def.name.to_uppercase() == c.0 && self.file.owners.get(&d) == Some(&table),
                None => def.kind == Kind::Table && def.name.to_uppercase() == table,
            });
            found.into_iter().for_each(|d| self.describe(d, 1));
            match column {
                Some(c) => self.refer(Place::Type, parts.into_iter().chain([c]).collect()),
                None => self.refer_table(parts),
            }
        }
        self.finish();
    }

    fn object(&mut self, name: &str, def: usize, body: bool) {
        while !self.done() && !matches!(self.word(), "AS" | "IS" | "UNDER") && self.sign() != ";" {
            self.at += 1;
        }
        if self.word() == "UNDER" {
            self.at += 1;
            let parent = self.a_type();
            self.file.supers.push((name.to_string(), parent));
        } else {
            self.at += 1;
        }
        self.package = name.to_string();
        self.within(|r| {
            r.file.areas[r.area].package = name.to_string();
            r.know("SELF", Local { ty: name.to_string(), ..Default::default() });
            if body {
                r.declarations();
                r.end();
            } else if r.take("OBJECT") || r.sign() == "(" {
                if r.take("(") {
                    r.attributes(name);
                }
            } else {
                r.shape(def);
            }
        });
        self.package.clear();
    }

    fn attributes(&mut self, name: &str) {
        while !self.done() && !self.take(")") {
            let from = self.at;
            match self.word() {
                "MEMBER" | "STATIC" | "CONSTRUCTOR" | "MAP" | "ORDER" | "OVERRIDING" | "FINAL" | "NOT" | "INSTANTIABLE" => self.at += 1,
                "PROCEDURE" | "FUNCTION" => self.routine(from),
                "PRAGMA" => {
                    self.at += 2;
                    if self.sign() == "(" {
                        self.skip_group();
                    }
                }
                _ if self.is_name(0) => {
                    let span = self.tokens[from].span;
                    self.at += 1;
                    let ty = self.a_type();
                    let def = self.define(span, Kind::Field, from, ty);
                    self.own(def, name);
                }
                _ => self.at += 1,
            }
        }
    }

    fn trigger(&mut self) {
        self.within(|r| {
            let mut table = vec![];
            while !r.done() && !matches!(r.word(), "DECLARE" | "BEGIN" | "COMPOUND" | "CALL" | "EXECUTE") {
                match r.word() {
                    "ON" if table.is_empty() => {
                        r.at += 1;
                        if r.take("NESTED") {
                            r.at += 2;
                        }
                        table = r.name();
                        r.refer_table(table.clone());
                        let ty = table.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(".") + "%ROWTYPE";
                        for row in ["NEW", "OLD"] {
                            r.know(row, Local { ty: ty.clone(), ..Default::default() });
                        }
                    }
                    "REFERENCING" => {
                        r.at += 1;
                        while matches!(r.word(), "NEW" | "OLD" | "PARENT") {
                            r.at += 1;
                            r.take("AS");
                            let row = r.file.areas[r.area].names.get("NEW").cloned().unwrap_or_default();
                            let name = r.peek(0).map_or(String::new(), |t| t.up.clone());
                            r.know(&name, row);
                            r.at += 1;
                        }
                    }
                    "WHEN" => {
                        r.at += 1;
                        r.group();
                    }
                    // `UPDATE OF a, b ON t`: the table comes after its columns
                    "OF" => {
                        let on = (r.at..r.limit).find(|i| r.tokens[*i].up == "ON").and_then(|i| (i + 1..r.limit).take_while(|n| !reserved(&r.tokens[*n].up)).filter(|n| matches!(r.tokens[*n].shape, Shape::Word | Shape::Quoted)).take(3).filter(|n| *n == i + 1 || r.tokens[n - 1].up == ".").last());
                        r.at += 1;
                        if let Some(table) = on.map(|i| r.tokens[i].up.clone()) {
                            r.about(&table, |r| {
                                while !r.done() && !matches!(r.word(), "ON" | "OR") {
                                    r.unit();
                                }
                            });
                        }
                    }
                    _ => r.at += 1,
                }
            }
            if r.take("COMPOUND") {
                r.at += 1;
                r.declarations();
                // Sections such as `BEFORE EACH ROW IS … END BEFORE EACH ROW;`
                while !r.done() && r.word() != "END" {
                    while !r.done() && !matches!(r.word(), "IS" | "AS" | "END") {
                        r.at += 1;
                    }
                    if r.word() == "END" {
                        break;
                    }
                    r.at += 1;
                    r.within(|r| {
                        r.declarations();
                        if r.take("BEGIN") {
                            r.body();
                        }
                    });
                    r.finish();
                }
                r.end();
            } else if matches!(r.word(), "DECLARE" | "BEGIN") {
                r.block();
            } else {
                while !r.done() && r.sign() != ";" {
                    r.unit();
                }
            }
        });
    }

    // ── PL/SQL ──

    fn block(&mut self) {
        self.within(|r| {
            if r.take("DECLARE") {
                r.declarations();
            }
            if r.take("BEGIN") {
                r.body();
            }
        });
    }

    /// `END name`
    fn end(&mut self) {
        if self.take("END") {
            while self.is_name(0) && self.word() != "CREATE" {
                self.at += 1;
            }
        }
    }

    /// `PROCEDURE name (…) IS … BEGIN … END name;`
    fn routine(&mut self, from: usize) {
        self.at += 1;
        if self.word() == "IF" {
            self.at += 3;
        }
        let Some((name, span)) = self.created() else { return self.finish() };
        let member = !self.package.is_empty() && !self.package_of_area().is_empty();
        let def = self.define(span, if member { Kind::Method } else { Kind::Function }, from, String::new());
        if member {
            let owner = self.package.clone();
            self.own(def, &owner);
        } else if self.parent.is_some() || self.area != 0 {
            self.know(&name, Local { def: Some(def), ..Default::default() });
        }
        self.parent = Some(def).filter(|_| self.area != 0 || self.parent.is_none());
        let before = self.file.defs[def].parent;
        self.within(|r| {
            r.parent = Some(def);
            if r.take("(") {
                r.parameters();
            }
            if r.take("RETURN") || r.take("RETURNS") {
                // Constructors return `SELF AS RESULT`
                let ty = if r.word() == "SELF" && r.word_at(1) == "AS" {
                    r.at += 3;
                    r.package.clone()
                } else {
                    r.a_type()
                };
                r.file.defs[def].ty = ty;
            }
            while !r.done() && !matches!(r.word(), "IS" | "AS") && !matches!(r.sign(), ";" | "," | ")") {
                if r.sign() == "(" { r.skip_group() } else { r.at += 1 }
            }
            if matches!(r.sign(), ";" | "," | ")") || r.done() {
                r.file.declared.insert(def);
                return;
            }
            r.at += 1;
            if matches!(r.word(), "LANGUAGE" | "EXTERNAL") {
                return r.finish();
            }
            r.declarations();
            if r.take("BEGIN") {
                r.body();
            } else if r.queries(0) || matches!(r.word(), "INSERT" | "UPDATE" | "DELETE") {
                r.query();
            }
        });
        self.close(def);
        self.parent = before;
        if self.sign() == ";" {
            self.at += 1;
        }
    }

    /// The package whose members are declared here, empty inside a routine.
    fn package_of_area(&self) -> &str {
        &self.file.areas[self.area].package
    }

    /// Parameters, from after `(` to after `)`.
    fn parameters(&mut self) {
        while !self.done() && !self.take(")") {
            let name = self.peek(0).map_or(String::new(), |t| t.up.clone());
            self.at += 1;
            while matches!(self.word(), "IN" | "OUT" | "NOCOPY" | "INOUT") {
                self.at += 1;
            }
            let ty = if matches!(self.sign(), "," | ")") { String::new() } else { self.a_type() };
            self.expression(&[",", ")"]);
            self.know(&name, Local { ty, ..Default::default() });
            self.take(",");
        }
    }

    /// Declarations up to `BEGIN` or `END`.
    fn declarations(&mut self) {
        while !self.done() {
            let from = self.at;
            let top = !self.package_of_area().is_empty();
            match self.word() {
                "BEGIN" | "END" | "CREATE" | "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" => return,
                // Sections of a compound trigger
                "BEFORE" | "AFTER" | "INSTEAD" if matches!(self.word_at(1), "STATEMENT" | "EACH" | "OF") => return,
                "DECLARE" => self.at += 1,
                "MEMBER" | "STATIC" | "CONSTRUCTOR" | "MAP" | "ORDER" | "OVERRIDING" | "FINAL" | "NOT" | "INSTANTIABLE"
                    if matches!(self.word_at(1), "MEMBER" | "STATIC" | "CONSTRUCTOR" | "MAP" | "ORDER" | "OVERRIDING" | "FINAL" | "INSTANTIABLE" | "PROCEDURE" | "FUNCTION") =>
                {
                    self.at += 1
                }
                "PROCEDURE" | "FUNCTION" => self.routine(from),
                "PRAGMA" => self.finish(),
                "CURSOR" => {
                    self.at += 1;
                    let Some((name, span)) = self.created() else { return self.finish() };
                    self.cursor(from, &name, span);
                    self.finish();
                }
                "TYPE" | "SUBTYPE" if self.is_name(1) && matches!(self.word_at(2), "IS" | "AS") => {
                    self.at += 1;
                    let Some((name, span)) = self.created() else { return self.finish() };
                    self.at += 1;
                    let def = self.define(span, Kind::Class, from, String::new());
                    let owner = self.package_of_area().to_string();
                    if top { self.own(def, &owner) } else { self.know(&name, Local { def: Some(def), ..Default::default() }) }
                    let outer = self.parent.replace(def);
                    self.shape(def);
                    self.parent = outer;
                    self.close(def);
                    self.finish();
                }
                _ if self.is_name(0) => {
                    let (name, span) = (self.tokens[from].up.clone(), self.tokens[from].span);
                    self.at += 1;
                    let constant = self.take("CONSTANT");
                    let raised = self.take("EXCEPTION");
                    if !raised && !self.is_name(0) {
                        self.file.broken.push(span.start);
                        self.finish();
                        continue;
                    }
                    let ty = if raised { String::new() } else { self.a_type() };
                    let mut local = Local { ty: ty.clone(), ..Default::default() };
                    let value = self.at;
                    self.expression(&[";"]);
                    if top {
                        let def = self.define(span, if constant { Kind::Constant } else { Kind::Variable }, from, ty);
                        let owner = self.package_of_area().to_string();
                        self.own(def, &owner);
                        self.close(def);
                        local.def = Some(def);
                        if constant && value + 1 < self.at {
                            self.file.defs[def].doc = brief(&self.source[self.tokens[value + 1].from..self.tokens[self.at - 1].to]);
                        }
                    }
                    self.know(&name, local);
                    self.take(";");
                }
                _ => self.at += 1,
            }
        }
    }

    /// `CURSOR name (…) RETURN t IS select`, from after the name.
    fn cursor(&mut self, from: usize, name: &str, span: Span) {
        let def = self.define(span, Kind::Cursor, from, String::new());
        let owner = self.package_of_area().to_string();
        if owner.is_empty() { self.know(name, Local { def: Some(def), ..Default::default() }) } else { self.own(def, &owner) }
        let mut query = None;
        self.within(|r| {
            if r.take("(") {
                r.parameters();
            }
            if r.take("RETURN") {
                r.file.defs[def].ty = r.a_type();
            }
            while !r.done() && !r.queries(0) && r.sign() != ";" {
                if r.peek(0).is_some_and(|t| t.shape == Shape::Host) { r.host() } else { r.at += 1 }
            }
            if r.queries(0) {
                query = Some(r.query().area);
            }
        });
        if let Some(q) = query {
            self.file.queries.insert(def, q);
        } else if self.file.defs[def].ty.is_empty() && !self.embedded {
            // Only its body has the query
            self.file.declared.insert(def);
        }
        self.close(def);
    }

    /// What a type is made of, after `IS`.
    fn shape(&mut self, def: usize) {
        match self.word() {
            "RECORD" => {
                self.at += 1;
                self.take("(");
                while !self.done() && !self.take(")") {
                    let from = self.at;
                    if self.is_name(0) {
                        let span = self.tokens[from].span;
                        self.at += 1;
                        let ty = self.a_type();
                        self.define(span, Kind::Field, from, ty);
                    } else {
                        self.at += 1;
                    }
                    self.expression(&[",", ")"]);
                    self.take(",");
                }
            }
            "TABLE" | "VARRAY" | "VARYING" | "REF" => {
                while !self.done() && !matches!(self.word(), "OF" | "RETURN") && self.sign() != ";" {
                    self.at += 1;
                }
                if self.sign() != ";" {
                    self.at += 1;
                    self.file.defs[def].ty = self.a_type();
                }
                if self.take("INDEX") {
                    self.at += 1;
                    self.a_type();
                }
            }
            _ if self.is_name(0) => self.file.defs[def].ty = self.a_type(),
            _ => {}
        }
    }

    /// A type, up to what follows it. Empty when it is built in.
    fn a_type(&mut self) -> String {
        while matches!(self.word(), "REF" | "SETOF") {
            self.at += 1;
        }
        let parts = self.name();
        let known = parts.len() == 1 && built_in(&parts[0].0);
        let mut ty = parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(".");
        let away = self.sign() == "@";
        if away {
            self.at += 1;
            self.name();
        }
        if self.sign() == "%" {
            ty = format!("{ty}%{}", self.word_at(1));
            self.at += 2;
        }
        if !known && !away {
            self.refer(Place::Type, parts);
        }
        if self.sign() == "(" {
            self.skip_group();
        }
        while matches!(self.word(), "WITH" | "LOCAL" | "TIME" | "ZONE" | "PRECISION" | "VARYING" | "UNSIGNED" | "RAW" | "YEAR" | "MONTH" | "DAY" | "SECOND" | "TO") {
            self.at += 1;
            if self.sign() == "(" {
                self.skip_group();
            }
        }
        if known || away { String::new() } else { ty }
    }

    /// Statements, from after the word that opens them to after the `END` that closes them.
    fn body(&mut self) {
        while !self.done() {
            match self.word() {
                "END" => {
                    self.at += 1;
                    if matches!(self.word(), "IF" | "LOOP" | "CASE") {
                        self.at += 1;
                    }
                    if self.is_name(0) && self.sign_at(1) == ";" {
                        self.at += 1;
                    }
                    self.ended = true;
                    return;
                }
                "CREATE" => return,
                "DECLARE" | "BEGIN" => self.block(),
                "IF" | "LOOP" | "CASE" => {
                    self.at += 1;
                    self.body();
                }
                "FOR" => self.each(),
                "FORALL" => {
                    let name = self.peek(1).map_or(String::new(), |t| t.up.clone());
                    self.know(&name, Local::default());
                    self.at += 2;
                }
                "GOTO" => self.at += 2,
                "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" => {
                    self.query();
                }
                "LOCK" if self.word_at(1) == "TABLE" => {
                    self.at += 2;
                    let table = self.name();
                    self.refer_table(table);
                    self.finish();
                }
                "SAVEPOINT" | "ROLLBACK" | "COMMIT" | "PRAGMA" => self.finish(),
                _ if self.sign() == "<<" => self.at += 3,
                _ => self.unit(),
            }
        }
    }

    /// `FOR name IN … LOOP`, and `OPEN c FOR select`
    fn each(&mut self) {
        self.at += 1;
        if self.word_at(1) != "IN" {
            return;
        }
        let name = self.tokens[self.at].up.clone();
        self.at += 2;
        self.take("REVERSE");
        let mut row = Local::default();
        if self.queries(0) || self.sign() == "(" && self.queries(1) {
            self.take("(");
            row.query = Some(self.query().area);
        } else if self.is_name(0) {
            let from = self.at;
            let cursor = self.name().into_iter().map(|p| p.0).collect::<Vec<_>>().join(".");
            if self.word() == "LOOP" || self.sign() == "(" {
                row.ty = cursor + "%ROWTYPE";
            }
            self.at = from;
        }
        self.expression(&["LOOP", ";"]);
        self.within(|r| {
            r.know(&name, row);
            if r.take("LOOP") {
                r.body();
            }
        });
    }

    // ── Expressions ──

    fn expression(&mut self, until: &[&str]) {
        while !self.done() && !until.contains(&self.sign()) && !until.contains(&self.word()) && self.sign() != ")" {
            self.unit();
        }
    }

    /// `( … )`, with a query or a list inside.
    fn group(&mut self) {
        if !self.take("(") {
            return;
        }
        self.ended = false;
        while !self.done() && !self.take(")") {
            if self.queries(0) {
                self.query();
            } else {
                self.unit();
            }
        }
        self.ended = true;
    }

    /// One step of an expression.
    fn unit(&mut self) {
        let Some(t) = self.peek(0) else { return };
        match t.shape {
            Shape::Host if self.embedded => self.host(),
            Shape::Host => {
                // `:new.name` in a trigger
                let (mut parts, span) = (vec![(t.up.to_uppercase(), t.span)], t.span);
                self.at += 1;
                if self.take(".") {
                    parts.extend(self.name());
                    parts[0].1 = Span { start: (span.start.0, span.start.1 + 1), end: span.end };
                    self.refer(Place::Name, parts);
                }
                self.ended = true;
            }
            Shape::Text | Shape::Number => {
                self.at += 1;
                self.ended = true;
            }
            Shape::Sign if t.up == "(" => self.group(),
            Shape::Word if reserved(&t.up) => {
                let (value, renames) = (matches!(t.up.as_str(), "END" | "NULL" | "TRUE" | "FALSE"), t.up == "AS" && self.querying);
                self.ended = value;
                self.at += 1;
                if renames && self.is_name(0) {
                    self.at += 1;
                    self.ended = true;
                }
            }
            Shape::Word if self.querying && after_value(&t.up) && self.ended => {
                self.at += 1;
                self.ended = false;
            }
            Shape::Word | Shape::Quoted if self.querying && self.ended => self.at += 1,
            Shape::Word | Shape::Quoted => {
                self.chain();
                self.ended = true;
            }
            _ => {
                self.at += 1;
                self.ended = false;
            }
        }
    }

    /// `:name`, `:name.field`, `:name->field`, `:name[i]`
    fn host(&mut self) {
        let t = &self.tokens[self.at];
        let mut parts = vec![(t.up.clone(), Span { start: (t.span.start.0, t.span.start.1 + 1), end: t.span.end })];
        self.at += 1;
        loop {
            match self.sign() {
                "[" => {
                    while !self.done() && !self.take("]") {
                        self.at += 1;
                    }
                }
                "." | "->" if self.is_name(1) => {
                    let t = &self.tokens[self.at + 1];
                    parts.push((self.source[t.from..t.to].to_string(), t.span));
                    self.at += 2;
                }
                _ => break,
            }
        }
        self.outside.hosts.push(parts);
        self.ended = true;
    }

    /// `a.b(x).c`
    fn chain(&mut self) {
        let mut parts: Parts = vec![];
        let mut place = Place::Name;
        let mut gone = false;
        while self.is_name(0) {
            let t = &self.tokens[self.at];
            parts.push((t.up.clone(), t.span));
            self.at += 1;
            place = Place::Name;
            if self.sign() == "(" && self.sign_at(1) != "+" {
                place = Place::Call;
                self.group();
            }
            if self.sign() == "." && self.is_name(1) {
                self.at += 1;
                continue;
            }
            break;
        }
        match self.sign() {
            // The name of an argument, or everything in a table
            "=>" => gone = true,
            "." if self.sign_at(1) == "*" => {
                self.at += 2;
                gone = true;
            }
            // Over a database link
            "@" => {
                self.at += 1;
                self.name();
                if self.sign() == "(" {
                    self.group();
                }
                gone = true;
            }
            "%" if self.is_name(1) => self.at += 2,
            _ => {}
        }
        // `DATE '2020-01-01'`
        gone |= parts.len() == 1 && self.peek(0).is_some_and(|t| t.shape == Shape::Text);
        if !gone {
            self.refer(place, parts);
        }
    }

    // ── Queries ──

    /// A query or a change to a table, up to `;`, `)` or `LOOP`.
    fn query(&mut self) -> Query {
        let (outer, given) = (self.area, self.given.len());
        let (querying, ended) = (std::mem::replace(&mut self.querying, true), std::mem::replace(&mut self.ended, false));
        self.area = self.open(true);
        let mut out = Query { area: self.area, columns: vec![] };
        let (mut inserting, mut merging, mut from) = (false, false, false);
        // Where the current item of the first select list starts
        let mut item = None;
        let mut selects = 0;
        while !self.done() && !matches!(self.sign(), ";" | ")") {
            let word = self.word().to_string();
            if item.is_some() && (self.sign() == "," || matches!(word.as_str(), "FROM" | "INTO" | "BULK" | "UNION" | "MINUS" | "INTERSECT")) {
                self.column(item.unwrap_or(0), selects == 1, &mut out);
                item = (self.sign() == ",").then_some(self.at + 1);
            }
            match word.as_str() {
                "LOOP" => break,
                "WITH" if selects == 0 && !from => self.subqueries(),
                "SELECT" => {
                    if inserting {
                        // What is inserted does not see the table it goes to
                        self.area = outer;
                        self.area = self.open(true);
                        inserting = false;
                    }
                    self.at += 1;
                    self.ended = false;
                    while matches!(self.word(), "DISTINCT" | "ALL" | "UNIQUE") {
                        self.at += 1;
                    }
                    selects += 1;
                    if selects == 1 {
                        out.area = self.area;
                    }
                    (item, from) = (Some(self.at), false);
                }
                "UNION" | "INTERSECT" | "MINUS" | "EXCEPT" => {
                    self.at += 1;
                    self.area = outer;
                    self.area = self.open(true);
                    (from, self.ended) = (false, false);
                }
                "INSERT" => {
                    self.at += 1;
                    if merging {
                        // Its columns are those of the first table only
                        let table = self.file.areas[self.area].tables.first().cloned();
                        let whole = self.area;
                        self.area = self.open(true);
                        self.file.areas[self.area].tables.extend(table);
                        self.group();
                        self.area = whole;
                    } else {
                        inserting = true;
                        while matches!(self.word(), "ALL" | "FIRST" | "IGNORE") {
                            self.at += 1;
                        }
                    }
                }
                "MERGE" => {
                    self.at += 1;
                    merging = true;
                    if self.take("INTO") {
                        self.table();
                    }
                }
                "INTO" if inserting => {
                    self.at += 1;
                    self.area = outer;
                    self.area = self.open(true);
                    self.table();
                    self.group();
                }
                "INTO" => {
                    // Variables, not columns
                    let query = std::mem::replace(&mut self.area, outer);
                    self.at += 1;
                    self.ended = false;
                    self.querying = false;
                    while !self.done() && !matches!(self.word(), "FROM" | "WHERE" | "USING" | "UNION") && !matches!(self.sign(), ";" | ")") {
                        self.unit();
                    }
                    self.querying = true;
                    self.area = query;
                }
                "VALUES" if inserting => {
                    let table = std::mem::replace(&mut self.area, outer);
                    self.at += 1;
                    if self.sign() == "(" { self.group() } else { self.unit() }
                    self.area = table;
                }
                "UPDATE" => {
                    self.at += 1;
                    if self.word() != "SET" {
                        self.table();
                    }
                }
                "DELETE" => {
                    self.at += 1;
                    if !merging || self.word() == "FROM" {
                        self.take("FROM");
                        self.table();
                    }
                }
                "FROM" => {
                    self.at += 1;
                    from = true;
                    self.table();
                }
                "JOIN" => {
                    self.at += 1;
                    self.table();
                }
                "USING" if merging => {
                    self.at += 1;
                    self.table();
                }
                "FOR" => {
                    self.at += 1;
                    self.take("UPDATE");
                    self.ended = false;
                }
                "WHERE" | "GROUP" | "ORDER" | "HAVING" | "CONNECT" | "START" | "SET" => {
                    self.at += 1;
                    (from, self.ended) = (false, false);
                }
                "PIVOT" | "UNPIVOT" | "MODEL" | "MATCH_RECOGNIZE" => {
                    // These rename what the tables give
                    self.file.areas[self.area].opaque = true;
                    self.at += 1;
                    while !self.done() && self.is_name(0) && !after_table(self.word()) {
                        self.at += 1;
                    }
                    if self.sign() == "(" {
                        self.skip_group();
                    }
                }
                _ if from && self.sign() == "," => {
                    self.at += 1;
                    self.table();
                }
                _ => self.unit(),
            }
        }
        if let Some(start) = item {
            self.column(start, selects == 1, &mut out);
        }
        self.area = outer;
        self.given.truncate(given);
        (self.querying, self.ended) = (querying, ended);
        out
    }

    /// Notes the name of one item in a select list that ends here.
    fn column(&mut self, start: usize, first: bool, out: &mut Query) {
        let Some(last) = self.at.checked_sub(1).filter(|l| *l >= start) else { return };
        let t = self.tokens[last].clone();
        if !matches!(t.shape, Shape::Word | Shape::Quoted) || t.shape == Shape::Word && reserved(&t.up) {
            return;
        }
        if first {
            out.columns.push((t.up.clone(), t.span));
        }
        if last > start && self.tokens[last - 1].up != "." {
            // `e.name AS n` is e.name; `sum(x) AS n` is no column
            let end = last - usize::from(self.tokens[last - 1].up == "AS");
            let whole = &self.tokens[start..end];
            let plain = whole.len() % 2 == 1
                && whole.iter().enumerate().all(|(i, t)| if i % 2 == 1 { t.up == "." } else { matches!(t.shape, Shape::Word | Shape::Quoted) && !(t.shape == Shape::Word && reserved(&t.up)) });
            let parts = if plain { whole.iter().step_by(2).map(|t| t.up.clone()).collect() } else { vec![] };
            self.file.areas[self.area].aliases.insert(t.up, parts);
        }
    }

    /// `WITH a AS (…), b AS (…)`
    fn subqueries(&mut self) {
        self.at += 1;
        self.take("RECURSIVE");
        while self.is_name(0) && !matches!(self.word(), "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE") {
            let name = self.tokens[self.at].up.clone();
            self.given.push(name);
            self.at += 1;
            if self.sign() == "(" {
                self.skip_group();
            }
            while !self.done() && !matches!(self.sign(), "(" | ";") {
                self.at += 1;
            }
            self.group();
            while !self.done() && !matches!(self.sign(), "," | ";" | ")") && !matches!(self.word(), "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE") {
                self.at += 1;
            }
            if !self.take(",") {
                break;
            }
        }
        self.ended = false;
    }

    /// One table of `FROM`, with its alias.
    fn table(&mut self) {
        self.ended = false;
        while matches!(self.word(), "LATERAL" | "ONLY") {
            self.at += 1;
        }
        let mut parts: Parts = vec![];
        let mut known = false;
        if self.sign() == "(" {
            if self.queries(1) || self.sign_at(1) == "(" {
                self.group();
            } else {
                // `(a JOIN b ON …)`
                self.at += 1;
                self.table();
                while !self.done() && !self.take(")") {
                    if self.word() == "JOIN" || self.sign() == "," {
                        self.at += 1;
                        self.table();
                    } else {
                        self.unit();
                    }
                }
                if self.word().is_empty() || after_table(self.word()) {
                    return;
                }
            }
        } else if self.peek(0).is_some_and(|t| t.shape == Shape::Host) {
            self.unit();
        } else {
            let from = self.at;
            parts = self.name();
            if parts.is_empty() {
                return;
            }
            // `TABLE(f(x))`, `XMLTABLE(…)`. The list after INSERT INTO is not an argument
            let into = from > 0 && self.tokens[from - 1].up == "INTO";
            if self.sign() == "(" && (!into || parts[0].0 == "TABLE") {
                self.at = from;
                if parts[0].0 == "TABLE" { self.at += 1 } else { self.chain() }
                self.group();
            } else if self.sign() == "@" {
                self.at += 1;
                self.name();
            } else if parts.len() > 1 || !self.given.contains(&parts[0].0) {
                known = true;
                self.refer_table(parts.clone());
            }
        }
        while matches!(self.word(), "PARTITION" | "SUBPARTITION" | "SAMPLE" | "TABLESAMPLE") {
            self.at += 1;
            self.take("FOR");
            self.take("BLOCK");
            self.skip_group();
        }
        if self.word() == "AS" && self.word_at(1) == "OF" {
            self.at += 3;
            while !self.done() && !after_table(self.word()) && !matches!(self.sign(), ";" | ")" | ",") {
                self.ended = false;
                self.unit();
            }
        }
        self.take("AS");
        let mut alias = parts.last().map_or(String::new(), |p| p.0.clone());
        if self.peek(0).is_some_and(|t| t.shape == Shape::Quoted || t.shape == Shape::Word && !after_table(&t.up)) {
            alias = self.tokens[self.at].up.clone();
            self.at += 1;
        }
        let named = if known { parts.into_iter().map(|p| p.0).collect() } else { vec![] };
        self.file.areas[self.area].tables.push((alias, named));
        self.ended = false;
    }

    // ── Pro*C ──

    /// What follows `EXEC SQL`.
    fn precompiled(&mut self) {
        loop {
            match self.word() {
                // `AT :database`, `FOR :rows`
                "AT" | "FOR" => {
                    self.at += 1;
                    if self.peek(0).is_some_and(|t| t.shape == Shape::Host) { self.host() } else { self.at += 1 }
                }
                _ => break,
            }
        }
        let from = self.at;
        match self.word() {
            "INCLUDE" => {
                let Some(first) = self.peek(1) else { return };
                let last = &self.tokens[self.limit - 1];
                let (start, end) = (first.from, if last.up == ";" { self.tokens[self.limit - 2].to } else { last.to });
                let span = Span { start: first.span.start, end: (first.span.start.0, first.span.start.1 + (end - start) as u32) };
                let path = self.source[start..end].trim_matches(['"', '\'', '<', '>', ' ']).to_string();
                if path.rsplit('/').next().is_some_and(|n| n.contains('.')) {
                    self.file.refer(Target::Path, path, span);
                } else {
                    for end in ["h", "pc"] {
                        self.file.refer(Target::Path, format!("{path}.{end}"), span);
                    }
                }
            }
            "DECLARE" if self.is_name(1) => {
                let (name, span) = (self.tokens[from + 1].up.clone(), self.tokens[from + 1].span);
                self.at += 2;
                match self.word() {
                    "TABLE" => {
                        self.at += 1;
                        let def = self.define(span, Kind::Table, from, String::new());
                        // A copy of what the database has
                        self.file.declared.insert(def);
                        let outer = self.parent.replace(def);
                        if self.take("(") {
                            self.columns(&name);
                        }
                        self.parent = outer;
                        self.close(def);
                    }
                    "STATEMENT" | "DATABASE" => {}
                    _ => {
                        while !self.done() && !self.queries(0) && self.word() != "FOR" {
                            self.at += 1;
                        }
                        self.cursor(from, &name, span);
                        // `FOR statement_name`
                        let used = self.tokens[from..self.limit].iter().rposition(|t| t.up == "FOR").map(|i| from + i + 1);
                        if let Some(t) = used.and_then(|i| self.tokens.get(i)).filter(|t| matches!(t.shape, Shape::Word | Shape::Quoted) && !reserved(&t.up)) {
                            let parts = vec![(t.up.clone(), t.span)];
                            self.refer(Place::Name, parts);
                        }
                    }
                }
            }
            "PREPARE" if self.is_name(1) => {
                let (name, span) = (self.tokens[from + 1].up.clone(), self.tokens[from + 1].span);
                self.at += 2;
                let def = self.define(span, Kind::Cursor, from, String::new());
                self.know(&name, Local { def: Some(def), ..Default::default() });
                self.expression(&[";"]);
                self.close(def);
            }
            "EXECUTE" if matches!(self.word_at(1), "BEGIN" | "DECLARE") => {
                self.at += 1;
                self.block();
            }
            "WHENEVER" => {
                if let Some(i) = (from..self.limit).find(|i| self.tokens[*i].up == "DO").map(|i| i + 1) {
                    if let Some(t) = self.tokens.get(i).filter(|t| t.shape == Shape::Word && !matches!(t.up.as_str(), "BREAK" | "CONTINUE")) {
                        self.outside.calls.push(vec![(self.source[t.from..t.to].to_string(), t.span)]);
                    }
                }
            }
            "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" => {
                self.query();
                // `RETURNING … INTO :a:b` may leave something behind
                self.expression(&[";"]);
            }
            "LOCK" if self.word_at(1) == "TABLE" => {
                self.at += 2;
                let table = self.name();
                self.refer_table(table);
            }
            "TRUNCATE" => self.statement(),
            "CREATE" | "ALTER" | "DROP" | "GRANT" | "REVOKE" | "BEGIN" | "END" | "TYPE" | "VAR" => {}
            _ => {
                self.at += 1;
                while !self.done() {
                    self.unit();
                }
            }
        }
    }
}

/// Finds the `EXEC SQL` statements in C, and blanks them so that the rest can be parsed. The last `;` of each stays,
/// so that `if (x) EXEC SQL COMMIT; else` still reads as C.
pub fn cut(source: &str) -> (Vec<u8>, Vec<Piece>) {
    let s = source.as_bytes();
    let mut blank = s.to_vec();
    let mut out = vec![];
    let (mut i, mut line, mut line_start) = (0, 0, 0);
    // The end of a comment or a text in quotes at `i`, or `i`
    let past = |i: usize| -> usize {
        match (s[i], s.get(i + 1)) {
            (b'/', Some(b'*')) => source[i + 2..].find("*/").map_or(s.len(), |n| i + n + 4),
            (b'/', Some(b'/')) => s[i..].iter().position(|b| *b == b'\n').map_or(s.len(), |n| i + n),
            (q @ (b'"' | b'\''), _) => {
                let mut n = i + 1;
                while n < s.len() && s[n] != q && s[n] != b'\n' {
                    n += 1 + usize::from(s[n] == b'\\');
                }
                (n + 1).min(s.len())
            }
            _ => i,
        }
    };
    let word = |i: usize| -> (usize, usize) {
        let from = s[i..].iter().position(|b| !b.is_ascii_whitespace()).map_or(s.len(), |n| i + n);
        let to = s[from..].iter().position(|b| !named(*b)).map_or(s.len(), |n| from + n);
        (from, to)
    };
    let is = |(from, to): (usize, usize), what: &[&str]| what.iter().any(|w| s[from..to].eq_ignore_ascii_case(w.as_bytes()));
    while i < s.len() {
        let mut next = past(i).max(i + 1);
        if named(s[i]) {
            let first = word(i);
            let second = word(first.1);
            next = first.1;
            if is(first, &["EXEC"]) && is(second, &["SQL", "ORACLE", "TOOLS"]) {
                let mut at = word(second.1);
                if is(at, &["AT"]) {
                    at = word(word(at.1).0 + 1);
                    at = word(at.1);
                }
                let block = is(at, &["EXECUTE"]) && is(word(at.1), &["BEGIN", "DECLARE"]);
                let mut end = second.1;
                while end < s.len() {
                    // `--` starts a comment in SQL
                    if s[end] == b'-' && s.get(end + 1) == Some(&b'-') {
                        end = s[end..].iter().position(|b| *b == b'\n').map_or(s.len(), |n| end + n);
                        continue;
                    }
                    let over = if s[end] == b'\'' { quote(s, end, s.len()) } else { past(end) };
                    if over > end {
                        end = over;
                    } else if s[end] == b';' && !block {
                        break;
                    } else if block && s[end..].len() >= 8 && s[end..end + 8].eq_ignore_ascii_case(b"END-EXEC") {
                        end = s[end..].iter().position(|b| *b == b';').map_or(s.len(), |n| end + n);
                        break;
                    } else {
                        end += 1;
                    }
                }
                end = end.min(s.len());
                out.push(Piece { from: i, to: end, line, line_start });
                blank[i..end].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
                next = end;
            }
        }
        for n in (i..next.min(s.len())).filter(|n| s[*n] == b'\n') {
            line += 1;
            line_start = n + 1;
        }
        i = next;
    }
    (blank, out)
}
