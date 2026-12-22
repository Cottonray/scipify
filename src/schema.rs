//! Finds what names in SQL stand for: aliases and columns of the queries around them, then the block, the package, and
//! last what the schema has.

use crate::model::{File, Kind, Local, Place, Span};
use crate::resolve::{Id, Link, common};
use std::collections::HashMap;

/// What the next name of a chain is looked up in.
#[derive(Clone, Copy)]
enum At<'a> {
    Table(Id),
    /// The rows of a query: file and area
    Query(usize, usize),
    /// A record or object type
    Type(Id),
    Package(&'a str),
    Unknown,
}

pub struct Schema<'a> {
    files: &'a [File],
    /// By name in upper case
    globals: HashMap<String, Vec<Id>>,
    members: HashMap<(&'a str, String), Vec<Id>>,
    /// What is defined inside a definition
    inner: HashMap<(Id, String), usize>,
}

/// Follows no more types than this.
const DEEPEST: usize = 8;

type Hit<'h> = &'h mut dyn FnMut(usize, Id);

impl<'a> Schema<'a> {
    pub fn new(files: &'a [File]) -> Self {
        let mut s = Schema { files, globals: HashMap::new(), members: HashMap::new(), inner: HashMap::new() };
        for (f, file) in files.iter().enumerate().filter(|(_, file)| !file.areas.is_empty()) {
            // The C side of Pro*C has no such area
            for d in (1..file.defs.len()).filter(|d| file.within.contains_key(d)) {
                let def = &file.defs[d];
                let name = def.name.to_uppercase();
                if let Some(owner) = file.owners.get(&d) {
                    s.members.entry((owner, name.clone())).or_default().push((f, d));
                } else if file.within[&d] == 0 && def.kind != Kind::Cursor {
                    s.globals.entry(name.clone()).or_default().push((f, d));
                }
                if let Some(p) = def.parent {
                    s.inner.entry(((f, p), name)).or_insert(d);
                }
            }
        }
        s
    }

    fn def(&self, id: Id) -> &'a crate::model::Def {
        &self.files[id.0].defs[id.1]
    }

    /// The nearest one, or none when two are equally near. A body wins over its specification.
    fn nearest(&self, from: usize, found: impl Iterator<Item = Id>) -> Option<Id> {
        let near = |id: &Id| (id.0 == from, !self.files[id.0].declared.contains(&id.1), common(&self.files[id.0].path, &self.files[from].path));
        let found: Vec<(Id, _)> = found.map(|id| (id, near(&id))).collect();
        let best = found.iter().map(|f| f.1).max()?;
        let mut same = found.iter().filter(|f| f.1 == best);
        let first = same.next()?.0;
        // Overloads in one file count as one
        same.all(|f| f.0.0 == first.0).then_some(first)
    }

    fn global(&self, from: usize, name: &str, kinds: &[Kind]) -> Option<Id> {
        self.nearest(from, self.globals.get(name)?.iter().copied().filter(|id| kinds.contains(&self.def(*id).kind)))
    }

    /// The table a name stands for, through synonyms.
    fn table(&self, from: usize, parts: &[&str], depth: usize) -> Option<Id> {
        let id = self.global(from, parts.last()?, &[Kind::Table, Kind::Object])?;
        let def = self.def(id);
        if def.kind == Kind::Table {
            return Some(id);
        }
        let target: Vec<&str> = def.ty.split('.').filter(|p| !p.is_empty()).collect();
        if depth == 0 || target.is_empty() { None } else { self.table(id.0, &target, depth - 1).or(Some(id)) }
    }

    fn member(&self, from: usize, owner: &'a str, name: &str) -> Option<Id> {
        self.nearest(from, self.members.get(&(owner, name.to_string()))?.iter().copied())
    }

    fn column(&self, table: Id, name: &str) -> Option<Id> {
        if let Some(d) = self.inner.get(&(table, name.to_string())) {
            return Some((table.0, *d));
        }
        // Added by ALTER TABLE
        let whole = self.def(table).name.to_uppercase();
        let (owner, _) = self.members.get_key_value(&(whole.as_str(), name.to_string()))?;
        self.nearest(table.0, self.members[owner].iter().copied().filter(|id| self.def(*id).kind == Kind::Field && self.def(*id).parent.is_none()))
    }

    /// A column that stands without its table. `Err` when a table of the query is not known, so that it may be there.
    fn bare(&self, f: usize, area: usize, name: &str) -> Result<Option<Id>, ()> {
        let a = &self.files[f].areas[area];
        let mut found = None;
        let mut sure = !a.opaque;
        for (_, parts) in &a.tables {
            let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
            match self.table(f, &parts, 3).filter(|_| !parts.is_empty()) {
                Some(t) => match (self.column(t, name), found) {
                    // Tables joined with USING share it
                    (Some(_), Some(_)) => return Ok(None),
                    (Some(id), None) => found = Some(id),
                    // Only columns written out are known
                    (None, _) => sure &= self.def(t).kind == Kind::Table && self.files[t.0].defs.iter().any(|d| d.parent == Some(t.1)),
                },
                None => sure = false,
            }
        }
        if found.is_none() && !sure { Err(()) } else { Ok(found) }
    }

    /// What a type written in `area` has inside.
    fn typed(&self, f: usize, area: usize, ty: &str, depth: usize) -> At<'a> {
        if ty.is_empty() || depth == 0 {
            return At::Unknown;
        }
        let parts: Vec<&str> = ty.split('%').next().unwrap_or("").split('.').collect();
        self.walk(f, area, Place::Type, &parts, depth - 1, &mut |_, _| {})
    }

    fn of(&self, id: Id, depth: usize) -> At<'a> {
        let (file, def) = (&self.files[id.0], self.def(id));
        let area = file.within.get(&id.1).copied().unwrap_or(0);
        match def.kind {
            Kind::Table => At::Table(id),
            Kind::Cursor => match file.queries.get(&id.1) {
                Some(q) => At::Query(id.0, *q),
                None => self.typed(id.0, area, &def.ty, depth),
            },
            Kind::Module => file.areas.iter().map(|a| a.package.as_str()).find(|p| p.eq_ignore_ascii_case(&def.name)).map_or(At::Unknown, At::Package),
            // Records and objects have members, collections have elements
            Kind::Class if def.ty.is_empty() => At::Type(id),
            _ => self.typed(id.0, area, &def.ty, depth),
        }
    }

    fn local(&self, f: usize, area: usize, local: &Local, depth: usize) -> At<'a> {
        match (local.query, local.def) {
            (Some(q), _) => At::Query(f, q),
            (_, Some(d)) => self.of((f, d), depth),
            _ => self.typed(f, area, &local.ty, depth),
        }
    }

    /// Looks up the first name of a chain, then each next one in what the last one stands for.
    fn walk(&self, f: usize, area: usize, place: Place, parts: &[&str], depth: usize, hit: Hit) -> At<'a> {
        let Some((at, next)) = self.start(f, area, place, parts, depth, hit) else { return At::Unknown };
        let mut at = at;
        for (i, name) in parts.iter().enumerate().skip(next) {
            let found = match at {
                At::Table(t) => self.column(t, name),
                At::Query(f, area) => {
                    let aliases = &self.files[f].areas[area].aliases;
                    match aliases.get(*name) {
                        Some(real) if real.is_empty() || depth == 0 => None,
                        Some(real) => {
                            let real: Vec<&str> = real.iter().map(String::as_str).collect();
                            let mut last = None;
                            let _ = self.column_of(f, area, &real, &mut |n, id| last = Some((n, id)));
                            last.filter(|l| l.0 + 1 == real.len()).map(|l| l.1)
                        }
                        None => self.bare(f, area, name).ok().flatten(),
                    }
                }
                At::Type(t) => {
                    let inner = self.inner.get(&(t, name.to_string())).map(|d| (t.0, *d));
                    let owner = self.def(t).name.to_uppercase();
                    inner.filter(|id| !self.files[id.0].declared.contains(&id.1)).or_else(|| {
                        let (key, _) = self.members.get_key_value(&(owner.as_str(), name.to_string()))?;
                        self.member(f, key.0, name)
                    })
                }
                At::Package(p) => self.member(f, p, name),
                At::Unknown => None,
            };
            let Some(id) = found else { return At::Unknown };
            hit(i, id);
            at = self.of(id, depth);
        }
        at
    }

    /// `table.column` or `column` in the tables of one query. True when it can be nothing else.
    fn column_of(&self, f: usize, area: usize, parts: &[&str], hit: Hit) -> Result<bool, ()> {
        let tables = &self.files[f].areas[area].tables;
        if let [name] = parts {
            let found = self.bare(f, area, name)?;
            found.into_iter().for_each(|id| hit(0, id));
            return Ok(found.is_some());
        }
        // `schema.table.column` as well
        for n in 0..(parts.len() - 1).min(2) {
            let Some((alias, real)) = tables.iter().find(|t| t.0 == parts[n]) else { continue };
            if n == 1 && real.first().is_none_or(|s| *s != parts[0]) {
                continue;
            }
            let real: Vec<&str> = real.iter().map(String::as_str).collect();
            if let Some(t) = self.table(f, &real, 3) {
                if real.last() == Some(&alias.as_str()) {
                    hit(n, t);
                }
                self.column(t, parts[n + 1]).into_iter().for_each(|id| hit(n + 1, id));
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Where a chain begins, and which name comes next. None when it is settled or not known.
    fn start(&self, f: usize, area: usize, place: Place, parts: &[&str], depth: usize, hit: Hit) -> Option<(At<'a>, usize)> {
        let first = *parts.first()?;
        if place == Place::Table {
            let id = self.table(f, parts, 3)?;
            hit(parts.len() - 1, id);
            return None;
        }
        // Whether a column of a table that is not known may have this name
        let mut maybe = false;
        let mut next = Some(area);
        while let Some(a) = next {
            let here = &self.files[f].areas[a];
            next = here.parent;
            if here.query {
                if place == Place::Type || place == Place::Call && parts.len() == 1 || maybe && parts.len() == 1 {
                    continue;
                }
                if let Some(real) = here.aliases.get(first).filter(|_| parts.len() == 1) {
                    // The name of a select item; the column behind it, if it is one
                    if real.len() == 1 && real[0] == first || real.is_empty() {
                        if self.column_of(f, a, parts, hit) == Ok(true) {
                            return None;
                        }
                    } else {
                        return None;
                    }
                }
                match self.column_of(f, a, parts, hit) {
                    Ok(true) => return None,
                    Ok(false) => {}
                    Err(()) => maybe = true,
                }
                continue;
            }
            if let Some(local) = here.names.get(first) {
                // `emp emp%ROWTYPE` is not its own type
                let itself = place == Place::Type && local.def.is_none() && local.ty.split(['%', '.']).next() == Some(first);
                if !itself {
                    local.def.into_iter().for_each(|d| hit(0, (f, d)));
                    return Some((self.local(f, a, local, depth), 1));
                }
            }
            if !here.package.is_empty() {
                if let Some(id) = self.member(f, &here.package, first) {
                    hit(0, id);
                    return Some((self.of(id, depth), 1));
                }
            }
        }
        // `schema.name` when that schema is seen elsewhere
        let known = parts.len() > 1 && self.files[f].schemas.contains(first);
        for (n, name) in parts.iter().enumerate().take(1 + usize::from(known)) {
            let last = n + 1 == parts.len();
            let kinds: &[Kind] = match place {
                Place::Type => &[Kind::Module, Kind::Class, Kind::Table, Kind::Object],
                Place::Call if last => &[Kind::Function, Kind::Class],
                // A name on its own may be a column of a table that is not known
                _ if last && maybe => &[],
                _ if last => &[Kind::Function],
                _ => &[Kind::Module, Kind::Object, Kind::Class, Kind::Function],
            };
            if let Some(id) = self.global(f, name, kinds) {
                let id = if self.def(id).kind == Kind::Object { self.table(f, &[name], 3).unwrap_or(id) } else { id };
                hit(n, id);
                return Some((self.of(id, depth), n + 1));
            }
        }
        None
    }

    pub fn links(&self, from: usize, area: usize, place: Place, parts: &[(String, Span)], out: &mut Vec<Link>) {
        let names: Vec<&str> = parts.iter().map(|p| p.0.as_str()).collect();
        self.walk(from, area, place, &names, DEEPEST, &mut |i, to| {
            if self.def(to).span != parts[i].1 || to.0 != from {
                out.push(Link { span: parts[i].1, to });
            }
        });
    }
}
