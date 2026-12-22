//! YAML and JSON. Keys are definitions; values that name a file, a key or an anchor are references.

use crate::model::{Def, File, Kind, Target, brief};
use crate::syntax::{children, key, span, text};
use regex::Regex;
use std::sync::LazyLock;
use tree_sitter::Node;

/// Deeper keys, and the rest of larger files, are data rather than settings.
const DEEPEST: usize = 6;
const MOST: usize = 5000;

/// Values under such keys stay out of the index.
static SECRET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)passw|pwd|secret|token|credential|private|api[-_]?key|access[-_]?key").unwrap());

pub fn extract(file: &mut File, source: &[u8], root: Node) {
    walk(file, source, root, "", None, 0);
}

fn plain<'a>(node: Node, source: &'a [u8]) -> &'a str {
    text(node, source).trim_matches(['"', '\''])
}

fn walk(file: &mut File, source: &[u8], node: Node, path: &str, parent: Option<usize>, depth: usize) {
    match node.kind() {
        "pair" | "block_mapping_pair" | "flow_pair" => {
            let (Some(name), value) = (node.child_by_field_name("key"), node.child_by_field_name("value")) else { return };
            let short = plain(name, source);
            let full = if path.is_empty() { short.to_string() } else { format!("{path}.{short}") };
            let nested = value.is_some_and(|v| text(v, source).starts_with(['{', '[']) || find(v, "block_mapping").is_some() || find(v, "block_sequence").is_some());
            let mut def = parent;
            if depth < DEEPEST && file.defs.len() < MOST && !short.is_empty() {
                let doc = value.filter(|_| !nested && !SECRET.is_match(&full)).map_or(String::new(), |v| brief(text(v, source)));
                def = Some(file.define(Def { name: full.clone(), kind: Kind::Key, span: span(name), body: span(node), parent, ty: String::new(), doc }));
            }
            if let Some(v) = value {
                walk(file, source, v, &full, def, depth + 1);
            }
        }
        // Items of a list have no name, so their keys are not addressable
        "array" | "block_sequence" | "flow_sequence" => children(node).into_iter().for_each(|c| walk(file, source, c, path, parent, DEEPEST)),
        "anchor" => {
            let name = text(node, source).to_string();
            file.define(Def { name, kind: Kind::Key, span: span(node), body: span(node), parent: None, ty: String::new(), doc: String::new() });
        }
        "alias" => file.refer(Target::Key, text(node, source).replacen('*', "&", 1), span(node)),
        "string" | "string_scalar" | "double_quote_scalar" | "single_quote_scalar" => value(file, source, node),
        "comment" => {}
        _ => children(node).into_iter().for_each(|c| walk(file, source, c, path, parent, depth)),
    }
}

fn find<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|c| c.kind() == kind)
}

fn value(file: &mut File, source: &[u8], node: Node) {
    let whole = plain(node, source);
    let mut at = span(node);
    if text(node, source).starts_with(['"', '\'']) {
        at.start.1 += 1;
        at.end.1 = at.end.1.saturating_sub(1);
    }
    if whole.contains(['\n', ' ']) || at.start.0 != at.end.0 {
        return key(file, whole, at.start);
    }
    let (path, inner) = whole.split_once('#').unwrap_or((whole, ""));
    // JSON pointers, as in OpenAPI's $ref
    if path.is_empty() && inner.starts_with('/') {
        return file.refer(Target::Key, inner[1..].replace('/', "."), at);
    }
    let name = path.rsplit('/').next().unwrap_or("");
    let looks = name.rsplit_once('.').is_some_and(|(stem, end)| !stem.is_empty() && (1..=5).contains(&end.len()) && end.chars().all(|c| c.is_ascii_alphanumeric()));
    if looks && !path.contains("://") && !path.contains('*') {
        file.refer(Target::Path, path, at);
    }
    key(file, whole, at.start);
}
