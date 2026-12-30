//! JSP, HTML and XML. The Java and script parts of a JSP stay in place while the rest is blanked out, and each is read with its own grammar.
//! Lengths do not change, so positions match the original.

use crate::model::{Def, File, Kind, Span, Target, brief};
use crate::resolve::resource_folder;
use crate::syntax::parse;
use crate::{jvm, script};
use regex::Regex;
use std::sync::LazyLock;

/// Stands where a value known only at run time (`<%= … %>`) was.
const UNKNOWN: u8 = 1;

struct Lines(Vec<usize>);

impl Lines {
    fn new(text: &[u8]) -> Self {
        Lines(std::iter::once(0).chain(text.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1)).collect())
    }

    fn at(&self, offset: usize) -> (u32, u32) {
        let line = self.0.partition_point(|s| *s <= offset) - 1;
        (line as u32, (offset - self.0[line]) as u32)
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span { start: self.at(start), end: self.at(end) }
    }
}

struct Tag<'a> {
    name: &'a str,
    start: usize,
    end: usize,
    /// Name, value, offset of the value
    attrs: Vec<(&'a str, &'a str, usize)>,
}

impl Tag<'_> {
    fn attr(&self, name: &str) -> Option<(&str, usize)> {
        self.attrs.iter().find(|a| a.0.eq_ignore_ascii_case(name)).map(|a| (a.1, a.2))
    }
}

static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<([A-Za-z][\w:.-]*)((?:[^<>"']|"[^"]*"|'[^']*')*)>"#).unwrap());
static ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([\w:@.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
/// The description in a Korean file header; the escapes spell the Korean word for "description".
static ABOUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x{C124}\s*\x{BA85}\s*:\s*([^\r\n*<]+)").unwrap());

fn tag_at(text: &str, from: usize) -> Option<Tag<'_>> {
    let m = TAG.captures_at(text, from)?;
    let (whole, rest) = (m.get(0)?, m.get(2)?);
    let attrs = ATTR
        .captures_iter(rest.as_str())
        .filter_map(|a| {
            let value = a.get(2).or_else(|| a.get(3))?;
            Some((a.get(1)?.as_str(), value.as_str(), rest.start() + value.start()))
        })
        .collect();
    Some(Tag { name: m.get(1)?.as_str(), start: whole.start(), end: whole.end(), attrs })
}

fn find(text: &str, from: usize, what: &str) -> Option<usize> {
    text.get(from..)?.find(what).map(|i| from + i)
}

fn blank(bytes: &mut [u8]) {
    bytes.iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
}

pub fn describe(file: &mut File) {
    let head: String = file.text.chars().take(3000).collect();
    if let Some(m) = ABOUT.captures(&head) {
        file.defs[0].doc = brief(m[1].trim_end_matches(['-', '%', '>', ' ']));
    }
}

pub fn page(file: &mut File) -> Vec<u8> {
    let text = std::mem::take(&mut file.text);
    let lines = Lines::new(text.as_bytes());
    let mut html = text.clone().into_bytes();
    let mut java = text.clone().into_bytes();
    blank(&mut java);
    let mut has_java = false;

    // Take out the Java parts
    let mut from = 0;
    while let Some(start) = find(&text, from, "<%") {
        let comment = text[start..].starts_with("<%--");
        let closing = if comment { "--%>" } else { "%>" };
        // An unclosed part runs to the end of the file
        let (stop, end) = find(&text, start + 2, closing).map_or((text.len(), text.len()), |e| (e, e + closing.len()));
        let inner = &text[start + 2..stop];
        blank(&mut html[start..end]);
        match inner.as_bytes().first() {
            _ if comment => {}
            Some(b'@') => {
                for a in ATTR.captures_iter(inner) {
                    let Some(value) = a.get(2).or_else(|| a.get(3)) else { continue };
                    let at = start + 2 + value.start();
                    match &a[1] {
                        "file" => file.refer(Target::Path, value.as_str(), lines.span(at, at + value.len())),
                        "import" => file.imports.extend(value.as_str().split(',').map(|i| i.trim().to_string())),
                        _ => {}
                    }
                }
            }
            first => {
                has_java = true;
                let value = first == Some(&b'=');
                let skip = usize::from(value || first == Some(&b'!'));
                java[start + 2 + skip..stop].copy_from_slice(&text.as_bytes()[start + 2 + skip..stop]);
                if value {
                    // Make a bare expression read as a statement
                    java[start..start + 3].copy_from_slice(b"_ =");
                    if stop < end {
                        java[stop] = b';';
                    }
                    html[start] = UNKNOWN;
                }
            }
        }
        from = end;
    }

    let mut html = String::from_utf8(html).expect("whole characters were replaced");
    // Tags in comments are not on the page. Leave <!-- inside scripts alone
    let mut from = 0;
    while let Some(start) = find(&html, from, "<!--") {
        if html[..start].rfind("<script").is_some_and(|s| !html[s..start].contains("</script")) {
            from = start + 4;
            continue;
        }
        let end = find(&html, start, "-->").map_or(html.len(), |e| e + 3);
        let mut bytes = html.into_bytes();
        blank(&mut bytes[start..end]);
        html = String::from_utf8(bytes).expect("whole characters were replaced");
        from = end;
    }

    let mut js = html.clone().into_bytes();
    blank(&mut js);
    let copy = |js: &mut Vec<u8>, start: usize, end: usize| {
        for i in start..end {
            js[i] = if html.as_bytes()[i] == UNKNOWN { b'0' } else { html.as_bytes()[i] };
        }
    };
    let mut from = 0;
    while let Some(tag) = tag_at(&html, from) {
        from = tag.end;
        if let Some((id, at)) = tag.attr("id").filter(|(id, _)| !id.is_empty() && !id.contains([' ', UNKNOWN as char])) {
            let doc = brief(&format!("<{}> {}", tag.name, label(&html, &tag)));
            let span = lines.span(at, at + id.len());
            let body = lines.span(tag.start, tag.end);
            file.define(Def { name: format!("#{id}"), kind: Kind::Element, span, body, parent: Some(0), ty: String::new(), doc });
        }
        for (name, value, at) in &tag.attrs {
            if name.len() > 4 && name[..2].eq_ignore_ascii_case("on") {
                copy(&mut js, *at, at + value.len());
                js[at + value.len()] = b';';
            }
        }
        if tag.name.eq_ignore_ascii_case("script") {
            if let Some((src, at)) = tag.attr("src") {
                let path = src.split(['?', UNKNOWN as char]).next().unwrap_or("");
                file.refer(Target::Path, path, lines.span(at, at + path.len()));
            }
            let end = html[tag.end..].find("</script").map_or(html.len(), |e| tag.end + e);
            let kind = tag.attr("type").map_or("", |t| t.0);
            if kind.is_empty() || kind.contains("javascript") || kind == "module" {
                copy(&mut js, tag.end, end);
            }
            from = end;
        } else if tag.name.eq_ignore_ascii_case("jsp:include") {
            if let Some((page, at)) = tag.attr("page") {
                file.refer(Target::Path, page, lines.span(at, at + page.len()));
            }
        }
    }
    if let Some(tree) = parse(tree_sitter_javascript::LANGUAGE.into(), &js).filter(|_| js.iter().any(|b| !b.is_ascii_whitespace())) {
        crate::syntax::broken(file, tree.root_node());
        script::extract(file, &js, tree.root_node());
    }
    if let Some(tree) = parse(tree_sitter_java::LANGUAGE.into(), &java).filter(|_| has_java) {
        crate::syntax::broken(file, tree.root_node());
        jvm::extract(file, &java, tree.root_node());
    }
    file.text = text;
    js
}

/// Visible text of an element: its placeholder or title, else the first text inside the tag.
fn label(html: &str, tag: &Tag) -> String {
    for name in ["placeholder", "title", "aria-label", "alt", "value"] {
        if let Some((v, _)) = tag.attr(name).filter(|(v, _)| !v.trim().is_empty() && !v.contains(UNKNOWN as char)) {
            return v.to_string();
        }
    }
    if ["input", "select", "img", "script", "form"].iter().any(|n| tag.name.eq_ignore_ascii_case(n)) {
        return String::new();
    }
    let mut at = tag.end;
    for _ in 0..4 {
        let Some(open) = find(html, at, "<") else { break };
        let text = html[at..open].trim();
        if !text.is_empty() {
            return text.replace(UNKNOWN as char, "");
        }
        if html[open..].starts_with(&format!("</{}", tag.name)) {
            break;
        }
        let Some(close) = find(html, open, ">") else { break };
        at = close + 1;
    }
    String::new()
}

static STRINGS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<(string|integer|dimen|color|bool)\s+name="([\w.]+)"[^>]*>(.*?)</"#).unwrap());
static RESOURCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^@(\+?)(\w+)/([\w.]+)$").unwrap());
static CDATA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(id|class|name)>\s*(?:<!\[CDATA\[)?([^\]<]*)").unwrap());

pub fn xml(file: &mut File) {
    let text = std::mem::take(&mut file.text);
    let lines = Lines::new(text.as_bytes());
    let head = &text[..text.char_indices().nth(400).map_or(text.len(), |c| c.0)];
    if head.contains("<jex>") {
        // A JEX service definition. <class> is the JSP that actually runs
        for m in CDATA.captures_iter(&text) {
            let value = m.get(2).expect("the group always matches");
            match &m[1] {
                "class" if !value.is_empty() => file.refer(Target::Unit, value.as_str(), lines.span(value.start(), value.end())),
                "name" if file.defs[0].doc.is_empty() => file.defs[0].doc = brief(value.as_str()),
                _ => {}
            }
        }
    } else if file.path.contains("/res/") || resource_folder(&file.path).is_some() || file.path.ends_with("AndroidManifest.xml") {
        if file.path.contains("/values") {
            for m in STRINGS.captures_iter(&text) {
                let (whole, name) = (m.get(0).expect("whole match"), m.get(2).expect("name"));
                let (span, body) = (lines.span(name.start(), name.end()), lines.span(whole.start(), whole.end()));
                let doc = brief(&m[3]);
                file.define(Def { name: format!("{}/{}", &m[1], &m[2]), kind: Kind::Resource, span, body, parent: Some(0), ty: String::new(), doc });
            }
        }
        let mut from = 0;
        while let Some(tag) = tag_at(&text, from) {
            from = tag.end;
            if tag.name.contains('.') {
                file.refer(Target::Type, tag.name, lines.span(tag.start + 1, tag.start + 1 + tag.name.len()));
            }
            for (name, value, at) in &tag.attrs {
                let span = lines.span(*at, at + value.len());
                if let Some(r) = RESOURCE.captures(value) {
                    let resource = format!("{}/{}", &r[2], &r[3]);
                    if &r[1] == "+" && *name == "android:id" {
                        let shown = tag.attr("android:text").or_else(|| tag.attr("android:hint")).map_or("", |t| t.0);
                        let doc = brief(&format!("<{}> {shown}", tag.name));
                        let body = lines.span(tag.start, tag.end);
                        file.define(Def { name: resource, kind: Kind::Resource, span, body, parent: Some(0), ty: String::new(), doc });
                    } else {
                        file.refer(Target::Resource, resource, span);
                    }
                } else if *name == "android:name" && ["activity", "service", "receiver", "application", "provider", "fragment"].contains(&tag.name) {
                    file.refer(Target::Type, *value, span);
                }
            }
        }
    }
    file.text = text;
}
