//! Writes what was read in the SCIP format.

use crate::model::{Def, File, Kind, Span};
use crate::resolve::Link;
use anyhow::Result;
use protobuf::{EnumOrUnknown, Message, MessageField};
use scip::types::{
    Document, Index, Metadata, Occurrence, PositionEncoding, ProtocolVersion, SymbolInformation, SymbolRole, TextEncoding, ToolInfo,
    symbol_information::Kind as Shape,
};
use std::collections::HashMap;
use std::path::Path;

fn range(s: Span) -> Vec<i32> {
    let ((a, b), (c, d)) = (s.start, s.end);
    if a == c { vec![a as i32, b as i32, d as i32] } else { vec![a as i32, b as i32, c as i32, d as i32] }
}

fn quoted(name: &str) -> String {
    if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "_+-$".contains(c)) {
        name.into()
    } else {
        format!("`{}`", name.replace('`', "``"))
    }
}

fn shape(kind: Kind) -> Shape {
    match kind {
        Kind::File => Shape::File,
        Kind::Class => Shape::Class,
        Kind::Interface => Shape::Interface,
        Kind::Enum => Shape::Enum,
        Kind::Object | Kind::Bridge => Shape::Object,
        Kind::Method => Shape::Method,
        Kind::Function => Shape::Function,
        Kind::Field => Shape::Field,
        Kind::Constant => Shape::Constant,
        Kind::Variable => Shape::Variable,
        Kind::Element => Shape::Property,
        Kind::Module => Shape::Module,
        // SCIP has no kind for these
        Kind::Table => Shape::Struct,
        Kind::Cursor => Shape::Variable,
        Kind::Resource | Kind::Key => Shape::Key,
    }
}

/// Labels unique within a file. Repeated names get (+1) for functions and a line number otherwise.
fn labels(file: &File, package: &str) -> Vec<String> {
    let root = format!("scipify . {package} . {}/", quoted(&file.path));
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<String> = vec![root];
    for def in &file.defs[1..] {
        let owner = out[def.parent.unwrap_or(0)].clone();
        // JavaScript member names already include their object
        let name = quoted(if def.kind == Kind::Resource { &def.name } else { def.name.rsplit('.').next().unwrap_or(&def.name) });
        let base = format!("{owner}{name}");
        let again = seen.entry(base.clone()).or_default();
        *again += 1;
        out.push(match def.kind {
            Kind::Method | Kind::Function if *again > 1 => format!("{base}(+{}).", *again - 1),
            Kind::Method | Kind::Function => format!("{base}()."),
            k if (k.is_type() || k == Kind::Table) && *again == 1 => format!("{base}#"),
            _ if *again == 1 => format!("{base}."),
            _ => format!("{owner}{}.", quoted(&format!("{name}@{}", def.span.start.0 + 1))),
        });
    }
    out
}

fn information(def: &Def, symbol: &str, owner: Option<&String>) -> SymbolInformation {
    SymbolInformation {
        symbol: symbol.into(),
        display_name: def.name.clone(),
        kind: EnumOrUnknown::new(shape(def.kind)),
        documentation: if def.doc.is_empty() { vec![] } else { vec![def.doc.clone()] },
        enclosing_symbol: owner.cloned().unwrap_or_default(),
        ..Default::default()
    }
}

pub fn write(files: &[File], links: &[Vec<Link>], package: &str, out: &Path) -> Result<()> {
    let package = package.replace(' ', "  ");
    let labels: Vec<Vec<String>> = files.iter().map(|f| self::labels(f, &package)).collect();
    let mut index = Index {
        metadata: MessageField::some(Metadata {
            version: EnumOrUnknown::new(ProtocolVersion::UnspecifiedProtocolVersion),
            tool_info: MessageField::some(ToolInfo { name: "scipify".into(), version: env!("CARGO_PKG_VERSION").into(), ..Default::default() }),
            project_root: "file:///".into(),
            text_document_encoding: EnumOrUnknown::new(TextEncoding::UTF8),
            ..Default::default()
        }),
        ..Default::default()
    };
    for (f, file) in files.iter().enumerate() {
        let mut document = Document {
            relative_path: file.path.clone(),
            language: file.language.into(),
            position_encoding: EnumOrUnknown::new(PositionEncoding::UTF8CodeUnitOffsetFromLineStart),
            ..Default::default()
        };
        for (d, def) in file.defs.iter().enumerate() {
            document.occurrences.push(Occurrence {
                range: range(def.span),
                symbol: labels[f][d].clone(),
                symbol_roles: SymbolRole::Definition as i32,
                enclosing_range: range(def.body),
                ..Default::default()
            });
            let owner = (d > 0).then(|| &labels[f][def.parent.unwrap_or(0)]);
            document.symbols.push(information(def, &labels[f][d], owner));
        }
        for link in &links[f] {
            document.occurrences.push(Occurrence { range: range(link.span), symbol: labels[link.to.0][link.to.1].clone(), ..Default::default() });
        }
        document.occurrences.sort_by_key(|o| (o.range[0], o.range[1]));
        index.documents.push(document);
    }
    std::fs::write(out, index.write_to_bytes()?)?;
    Ok(())
}
