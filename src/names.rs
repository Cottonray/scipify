//! Finds what a chain such as `a.b().c` names in the languages of `code`: by scope, import, module and owner.
//! Nothing is linked when several definitions fit equally well.

use crate::code::{CALL, STEP};
use crate::model::{File, Kind, Span, Use};
use crate::resolve::{Id, Link};
use std::collections::{HashMap, HashSet};

/// Where a chain has got to.
enum At {
    /// The members of a type, named in this file
    Type(String, usize),
    Module(Vec<usize>),
    /// A C++ namespace: the next name is looked up on its own
    Space,
    Unknown,
}

type Family = &'static str;

pub struct Names<'a> {
    files: &'a [File],
    globals: HashMap<(Family, &'a str), Vec<Id>>,
    members: HashMap<(Family, &'a str, &'a str), Vec<Id>>,
    supers: HashMap<(Family, &'a str), Vec<(usize, &'a str)>>,
    modules: HashMap<(Family, String), Vec<usize>>,
    /// Go modules, Rust crates and npm packages: name and folder
    packages: Vec<(Family, String, String)>,
}

/// Languages that see each other's names.
pub fn family(file: &File) -> Option<Family> {
    Some(match file.language {
        "C" | "C++" | "Pro*C" => "C",
        "TypeScript" => "JavaScript",
        "JavaScript" if file.module => "JavaScript",
        "C#" | "Go" | "PHP" | "Python" | "Ruby" | "Rust" | "Shell" | "Swift" => file.language,
        _ => return None,
    })
}

fn called(name: &str) -> bool {
    name.ends_with(CALL)
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// Applies `.` and `..`.
pub fn join(base: &str, path: &str) -> String {
    let mut out: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    out.join("/")
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let cut = [".d.ts", ".tsx", ".mts", ".cts", ".jsx", ".mjs", ".cjs", ".vue", ".ts", ".js", ".py", ".pyi", ".rs"].iter().find(|e| name.ends_with(*e)).map_or(0, |e| e.len());
    &path[..path.len() - cut]
}

/// The path other files import this one by.
fn module_path(family: Family, path: &str) -> String {
    if family == "Go" {
        return folder(path).to_string();
    }
    let whole = stem(path);
    let last = whole.rsplit('/').next().unwrap_or(whole);
    let holds = match family {
        "JavaScript" => last == "index",
        "Python" => last == "__init__",
        "Rust" => last == "mod" || matches!(last, "lib" | "main") && matches!(folder(whole).rsplit('/').next(), Some("src")),
        _ => false,
    };
    if holds { folder(whole).to_string() } else { whole.to_string() }
}

/// How many leading folders two paths share.
fn shared(a: &str, b: &str) -> usize {
    folder(a).split('/').zip(folder(b).split('/')).take_while(|(a, b)| a == b).count()
}

/// Go picks one of several files by their ending, as in `exec_linux.go`. Prefers the reader's own platform, then any.
fn platform(path: &str, from: &str) -> usize {
    const SYSTEMS: [&str; 12] = ["aix", "android", "darwin", "freebsd", "illumos", "js", "netbsd", "openbsd", "plan9", "solaris", "wasip1", "windows"];
    let system = |p: &str| p.rsplit('/').next().unwrap_or(p).trim_end_matches(".go").split('_').skip(1).find_map(|w| SYSTEMS.iter().position(|s| *s == w));
    match (system(path), system(from)) {
        (a, b) if a == b => 2,
        (None, _) => 1,
        _ => 0,
    }
}

fn crate_root(path: &str) -> &str {
    if path.starts_with("src/") {
        return "src";
    }
    path.rfind("/src/").map_or(folder(path), |i| &path[..i + 4])
}

impl<'a> Names<'a> {
    pub fn new(files: &'a [File]) -> Self {
        let mut n = Names {
            files,
            globals: HashMap::new(),
            members: HashMap::new(),
            supers: HashMap::new(),
            modules: HashMap::new(),
            packages: vec![],
        };
        for (f, file) in files.iter().enumerate() {
            let name = &file.defs[0].name;
            match (file.language, name.as_str()) {
                ("Go module", _) => n.packages.push(("Go", file.package.clone(), folder(&file.path).into())),
                ("Cargo", _) if !file.package.is_empty() => n.packages.push(("Rust", file.package.replace('-', "_"), join(folder(&file.path), "src"))),
                ("JSON", "package.json") => {
                    if let Some(d) = file.defs.iter().find(|d| d.name == "name") {
                        n.packages.push(("JavaScript", d.doc.trim_matches('"').into(), folder(&file.path).into()));
                    }
                }
                _ => {}
            }
            let Some(family) = family(file) else { continue };
            n.modules.entry((family, module_path(family, &file.path))).or_default().push(f);
            for (d, def) in file.defs.iter().enumerate().skip(1).filter(|(d, def)| !matches!(def.kind, Kind::Element | Kind::Key | Kind::Table | Kind::Cursor | Kind::Bridge) && !file.shared.contains(d)) {
                match file.owners.get(&d) {
                    Some(owner) => {
                        n.members.entry((family, owner, &def.name)).or_default().push((f, d));
                        // C enumerators are visible everywhere
                        if family == "C" && def.kind == Kind::Constant {
                            n.globals.entry((family, &def.name)).or_default().push((f, d));
                        }
                    }
                    None => n.globals.entry((family, &def.name)).or_default().push((f, d)),
                }
            }
            for (name, parent) in file.supers.iter().filter(|(a, b)| a != b && !b.is_empty()) {
                n.supers.entry((family, name)).or_default().push((f, parent));
            }
        }
        n
    }

    fn use_of(&self, file: usize, alias: &str) -> Option<&'a Use> {
        self.files[file].uses.iter().find(|u| u.alias == alias)
    }

    fn real(&self, id: &Id) -> bool {
        !self.files[id.0].declared.contains(&id.1)
    }

    /// The one that is nearest. None when two are equally near.
    fn nearest(&self, from: usize, found: &[Id]) -> Option<Id> {
        let near = |id: &Id| (id.0 == from, self.real(id), shared(&self.files[id.0].path, &self.files[from].path));
        let best = found.iter().max_by_key(|id| near(id))?;
        // Overloads in one file count as one
        (!found.iter().any(|id| id.0 != best.0 && near(id) == near(best))).then(|| *found.iter().find(|id| id.0 == best.0 && self.real(id) == self.real(best)).unwrap_or(best))
    }

    /// The files of a module named in an import.
    pub fn module(&self, from: usize, spec: &str) -> Vec<usize> {
        let Some(family) = family(&self.files[from]) else { return vec![] };
        let path = &self.files[from].path;
        let at = |p: String| self.modules.get(&(family, p)).cloned().unwrap_or_default();
        if spec.is_empty() {
            return vec![from];
        }
        match family {
            "Go" => {
                let inside = |(f, name, dir): &(Family, String, String)| {
                    let rest = spec.strip_prefix(name.as_str()).filter(|r| *f == "Go" && (r.is_empty() || r.starts_with('/')))?;
                    Some((name.len(), join(dir, rest)))
                };
                self.packages.iter().filter_map(inside).max().map_or(vec![], |(_, p)| at(p))
            }
            "Python" => {
                let bare = spec.trim_start_matches('.');
                let up = spec.len() - bare.len();
                let rest = bare.replace('.', "/");
                if up > 0 {
                    return at(join(folder(path), &format!("{}{rest}", "../".repeat(up - 1))));
                }
                // From the folder of the file up to the root, also trying `src`
                let mut base = Some(folder(path));
                while let Some(b) = base {
                    // Inside a package, an absolute import does not look next to the file
                    let package = at(b.to_string()).iter().any(|f| self.files[*f].path.contains("__init__."));
                    for p in [join(b, &rest), join(b, &format!("src/{rest}"))].into_iter().filter(|_| !package) {
                        let found = at(p);
                        if !found.is_empty() {
                            return found;
                        }
                    }
                    base = (!b.is_empty()).then(|| folder(b));
                }
                vec![]
            }
            "Rust" => {
                let mut parts = spec.split("::").peekable();
                let own = module_path(family, path);
                let base = match parts.peek().copied() {
                    Some("crate") => crate_root(path).to_string(),
                    Some("self") => own,
                    Some("super") => folder(&own).to_string(),
                    Some(first) => {
                        let child = join(&own, &spec.replace("::", "/"));
                        if self.modules.contains_key(&(family, child.clone())) {
                            return at(child);
                        }
                        match self.packages.iter().find(|p| p.0 == "Rust" && p.1 == first) {
                            Some(p) => p.2.clone(),
                            None => return vec![],
                        }
                    }
                    None => return vec![],
                };
                parts.next();
                let mut base = base;
                for p in parts {
                    base = if p == "super" { folder(&base).to_string() } else { join(&base, p) };
                }
                at(base)
            }
            "JavaScript" => {
                let known = |p: String| {
                    let found = at(module_path(family, &p));
                    if found.is_empty() { at(stem(&p).to_string()) } else { found }
                };
                if spec.starts_with('.') {
                    return known(join(folder(path), spec));
                }
                let package = self.packages.iter().filter(|p| p.0 == "JavaScript" && !p.1.is_empty()).find_map(|(_, name, dir)| {
                    let rest = spec.strip_prefix(name.as_str()).filter(|r| r.is_empty() || r.starts_with('/'))?;
                    [rest.to_string(), format!("src{rest}"), format!("src/{}", name.rsplit('/').next()?)].into_iter().map(|r| known(join(dir, &r))).find(|f| !f.is_empty())
                });
                if let Some(found) = package {
                    return found;
                }
                // Path aliases such as @/lib/api and ~/lib/api, or a path from the root
                let short = spec.trim_start_matches(['@', '~', '#', '$']).trim_start_matches('/');
                let aliased = spec.starts_with("@/") || spec.starts_with(['~', '#', '$']);
                let mut base = Some(folder(path)).filter(|_| aliased || spec.contains('/') && !spec.starts_with('@'));
                while let Some(b) = base {
                    for p in [join(b, short), join(b, &format!("src/{short}"))] {
                        let found = known(p);
                        if !found.is_empty() {
                            return found;
                        }
                    }
                    base = (!b.is_empty()).then(|| folder(b));
                }
                vec![]
            }
            _ => vec![],
        }
    }

    /// Rust modules inside others.
    fn below(&self, files: &[usize], name: &str) -> Vec<usize> {
        files.iter().flat_map(|f| self.module(*f, &format!("self::{name}"))).collect()
    }

    /// What a module offers under a name, following what it passes on from others.
    fn export(&self, family: Family, files: &[usize], name: &str, depth: usize) -> Option<Id> {
        if depth == 0 {
            return None;
        }
        let own = self.globals.get(&(family, name)).into_iter().flatten().filter(|id| files.contains(&id.0));
        // What an inline module holds comes after what the file itself holds
        let nested = |id: &&Id| (!self.real(id), self.files[id.0].defs[id.1].parent.is_some());
        if let Some(id) = own.min_by_key(nested) {
            // `mod sleep; pub use sleep::sleep;` offers the function
            let passed = files.iter().find_map(|f| self.use_of(*f, name)).filter(|_| self.files[id.0].defs[id.1].kind == Kind::Module);
            let beyond = passed.and_then(|u| self.export(family, &self.module(id.0, &u.module), u.name.as_deref()?, depth - 1));
            return beyond.or(Some(*id));
        }
        if family == "Go" {
            return None;
        }
        files.iter().find_map(|f| {
            if let Some(u) = self.use_of(*f, name) {
                let to = u.name.as_deref()?;
                return self.export(family, &self.module(*f, &u.module), to, if u.module.is_empty() && to == name { 0 } else { depth - 1 });
            }
            self.files[*f].uses.iter().filter(|u| u.alias == "*").find_map(|u| self.export(family, &self.module(*f, &u.module), name, depth - 1))
        })
    }

    /// A name that stands on its own.
    fn named(&self, from: usize, name: &str, visible: &HashSet<usize>) -> Option<Id> {
        let family = family(&self.files[from])?;
        let none = vec![];
        let found = self.globals.get(&(family, name)).unwrap_or(&none);
        let here: Vec<Id> = found.iter().filter(|id| id.0 == from).copied().collect();
        if let Some(id) = here.iter().min_by_key(|id| (!self.real(id), family == "Rust" && self.files[id.0].defs[id.1].parent.is_some())).filter(|id| self.real(id) || family != "C") {
            return Some(*id);
        }
        if let Some(u) = self.use_of(from, name) {
            let to = u.name.as_deref()?;
            if matches!(family, "PHP" | "C#") {
                return self.nearest(from, self.globals.get(&(family, to))?);
            }
            return self.export(family, &self.module(from, &u.module), to, 6);
        }
        let brought = self.files[from].uses.iter().filter(|u| u.alias == "*").find_map(|u| self.export(family, &self.module(from, &u.module), name, 6));
        if brought.is_some() {
            return brought;
        }
        let open: Vec<Id> = found.iter().filter(|id| id.0 == from || !self.files[id.0].hidden.contains(&id.1)).copied().collect();
        match family {
            "Go" => {
                let test = |f: usize| self.files[f].path.ends_with("_test.go");
                let here = open.into_iter().rev().filter(|id| folder(&self.files[id.0].path) == folder(&self.files[from].path) && (test(from) || !test(id.0)));
                here.max_by_key(|id| platform(&self.files[id.0].path, &self.files[from].path))
            }
            "Python" | "Rust" | "JavaScript" => None,
            "C" => {
                let real: Vec<Id> = open.iter().filter(|id| self.real(id)).copied().collect();
                if real.len() == 1 {
                    return Some(real[0]);
                }
                let seen: Vec<Id> = real.iter().filter(|id| visible.contains(&id.0)).copied().collect();
                // The source file next to a header that is included
                let headers: HashSet<&str> = visible.iter().map(|f| self.files[*f].stem()).collect();
                let beside: Vec<Id> = real.iter().filter(|id| headers.contains(self.files[id.0].stem())).copied().collect();
                self.nearest(from, &seen).or_else(|| self.nearest(from, &beside)).or_else(|| open.iter().find(|id| !self.real(id) && (id.0 == from || visible.contains(&id.0))).copied())
            }
            _ => {
                // A type inside another is only known by its short name in there
                let within = |id: &Id| self.files[id.0].defs[id.1].parent.map(|p| &self.files[id.0].defs[p]).filter(|p| p.kind.is_type() || family == "Ruby");
                let known = |id: &Id| within(id).is_none_or(|p| self.files[from].defs.iter().any(|d| d.name == p.name && (d.kind.is_type() || d.kind == Kind::Module)));
                self.nearest(from, &open.into_iter().filter(known).collect::<Vec<_>>())
            }
        }
    }

    /// A type inside another type or module.
    fn inner(&self, family: Family, owner: &str, name: &str, near: usize) -> Option<Id> {
        if matches!(family, "Go" | "JavaScript" | "Rust") {
            return None;
        }
        let inside = |id: &&Id| self.files[id.0].defs[id.1].parent.is_some_and(|p| self.files[id.0].defs[p].name == owner);
        self.nearest(near, &self.globals.get(&(family, name))?.iter().filter(inside).copied().collect::<Vec<_>>())
    }

    fn member(&self, family: Family, owner: &str, written: &str, near: usize, depth: usize) -> Option<Id> {
        let name = written.trim_end_matches(CALL);
        if let Some(found) = self.members.get(&(family, owner, name)) {
            let here = folder(&self.files[near].path);
            let beside = |id: &&Id| folder(&self.files[id.0].path) == here;
            // Types of the same name in other packages are other types
            let best = |id: &&Id| (self.real(id), id.0 == near, beside(id), platform(&self.files[id.0].path, &self.files[near].path), shared(&self.files[id.0].path, &self.files[near].path));
            if family == "Rust" {
                let method = |id: &&Id| self.files[id.0].defs[id.1].kind == Kind::Method;
                let mut fit = found.iter().filter(|id| method(id) == called(written));
                // Several traits may give a type a method of the same name
                return match (fit.next(), fit.next()) {
                    (Some(id), None) => Some(*id),
                    (None, _) if found.len() == 1 => Some(found[0]),
                    _ => None,
                };
            }
            let found = found.iter().rev().filter(|id| family != "Go" || beside(id)).max_by_key(best);
            if found.is_some() {
                return found.copied();
            }
        }
        if depth == 0 {
            return None;
        }
        let place = |f: usize| (f == near, shared(&self.files[f].path, &self.files[near].path));
        let mut supers: Vec<_> = self.supers.get(&(family, owner))?.iter().filter(|(f, _)| family != "Go" || folder(&self.files[*f].path) == folder(&self.files[near].path)).collect();
        supers.sort_by_key(|(f, _)| std::cmp::Reverse(place(*f)));
        supers.into_iter().find_map(|(f, parent)| self.member(family, parent, written, *f, depth - 1))
    }

    fn of(&self, id: Id, visible: &HashSet<usize>, depth: usize) -> At {
        let def = &self.files[id.0].defs[id.1];
        match def.kind {
            Kind::Module if self.files[id.0].language == "Ruby" => At::Type(def.name.clone(), id.0),
            k if k.is_type() => At::Type(def.name.clone(), id.0),
            Kind::Module => {
                let files = family(&self.files[id.0]).filter(|f| *f == "Rust").map_or(vec![], |_| self.module(id.0, &def.name));
                if files.is_empty() { At::Space } else { At::Module(files) }
            }
            _ => self.typed(id.0, self.files[id.0].owners.get(&id.1).map_or("", String::as_str), &def.ty, visible, depth),
        }
    }

    fn typed(&self, from: usize, owner: &str, ty: &str, visible: &HashSet<usize>, depth: usize) -> At {
        if ty.is_empty() || depth == 0 {
            return At::Unknown;
        }
        if let Some(chain) = ty.strip_prefix(STEP) {
            let names: Vec<&str> = chain.split(STEP).collect();
            return self.chain(from, owner, None, &names, visible, depth - 1, &mut |_, _| {});
        }
        // A type written in place has no name of its own
        if ty == owner || ty.contains('.') {
            return At::Type(ty.into(), from);
        }
        match self.named(from, ty, visible) {
            Some(id) => At::Type(ty.into(), id.0),
            None => At::Unknown,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn chain(&self, from: usize, owner: &str, local: Option<&str>, names: &[&str], visible: &HashSet<usize>, depth: usize, hit: &mut dyn FnMut(usize, Id)) -> At {
        let Some(family) = family(&self.files[from]) else { return At::Unknown };
        let mut next = 1;
        // A Rust module is its file, not the line that declares it
        let mut hit = |i: usize, id: Id| match self.files[id.0].defs[id.1].kind {
            Kind::Module if family == "Rust" => match self.module(id.0, &self.files[id.0].defs[id.1].name)[..] {
                [file] => hit(i, (file, 0)),
                _ => hit(i, id),
            },
            // A C++ namespace is opened in many places, none of them its definition
            Kind::Module if family == "C" => {}
            _ => hit(i, id),
        };
        let mut at = match (names[0].trim_end_matches(CALL), local) {
            (_, Some(ty)) => self.typed(from, owner, ty, visible, depth),
            ("this" | "self" | "Self" | "static" | "cls", _) if !owner.is_empty() => At::Type(owner.into(), from),
            ("this", _) if family == "Rust" => At::Module(vec![from]),
            ("base" | "parent", _) if !owner.is_empty() => match self.supers.get(&(family, owner)).and_then(|s| s.first()) {
                Some((f, parent)) => At::Type((*parent).into(), *f),
                None => At::Unknown,
            },
            ("crate" | "super", _) if family == "Rust" => At::Module(self.module(from, names[0])),
            (first, _) => {
                let implied = (matches!(family, "C" | "C#" | "Ruby" | "Swift") && !owner.is_empty()).then(|| self.member(family, owner, first, from, 5)).flatten();
                if let Some(id) = implied.or_else(|| self.named(from, first, visible)) {
                    hit(0, id);
                    self.of(id, visible, depth)
                } else {
                    // `import a.b` is used as a.b.name
                    let long = (1..names.len()).rev().find_map(|n| self.use_of(from, &names[..n].join(".")).filter(|u| u.name.is_none()).map(|u| (n, u)));
                    let files = match long {
                        Some((n, u)) => {
                            next = n;
                            self.module(from, &u.module)
                        }
                        // `from package import module`, or a Rust path that starts with a module or crate
                        None => match self.use_of(from, first) {
                            Some(Use { module, name: Some(name), .. }) => {
                                let between = if family == "Rust" { "::" } else if family == "JavaScript" { "/" } else { "." };
                                let whole = if module.is_empty() || module.ends_with('.') { format!("{module}{name}") } else { format!("{module}{between}{name}") };
                                self.module(from, &whole)
                            }
                            None if family == "Rust" && names.len() > 1 => self.module(from, first),
                            _ => vec![],
                        },
                    };
                    if files.is_empty() {
                        At::Unknown
                    } else {
                        if let [one] = files[..] {
                            hit(next - 1, (one, 0));
                        }
                        At::Module(files)
                    }
                }
            }
        };
        for (i, name) in names.iter().enumerate().skip(next) {
            let found = match &at {
                At::Type(owner, near) => self.member(family, owner, name, *near, 5).or_else(|| self.inner(family, owner, name, *near)),
                At::Module(files) if family == "Rust" && i + 1 < names.len() && !self.below(files, name).is_empty() => {
                    let below = self.below(files, name);
                    if let [one] = below[..] {
                        hit(i, (one, 0));
                    }
                    at = At::Module(below);
                    continue;
                }
                At::Module(files) => match self.export(family, files, name.trim_end_matches(CALL), 6) {
                    Some(id) => Some(id),
                    None if called(name) => return At::Unknown,
                    None => {
                        let below: Vec<usize> = match (family, *name) {
                            ("Rust", "super") => files.iter().flat_map(|f| self.module(*f, "super")).collect(),
                            ("Rust", _) => self.below(files, name),
                            ("Python", _) => files.iter().filter(|f| self.files[**f].path.ends_with("__init__.py")).flat_map(|f| self.module(*f, &format!(".{name}"))).collect(),
                            _ => vec![],
                        };
                        if below.is_empty() {
                            return At::Unknown;
                        }
                        at = At::Module(below);
                        continue;
                    }
                },
                At::Space => self.named(from, name.trim_end_matches(CALL), visible),
                // Any type could have a member of this name, so nothing after this point is linked
                At::Unknown => return At::Unknown,
            };
            let Some(id) = found else {
                at = At::Unknown;
                continue;
            };
            hit(i, id);
            at = self.of(id, visible, depth);
        }
        at
    }

    /// The method of a type named in `near`.
    pub fn method(&self, near: usize, owner: &str, name: &str) -> Option<Id> {
        self.member(family(&self.files[near])?, owner, name, near, 5)
    }

    pub fn links(&self, from: usize, owner: &str, local: &Option<String>, parts: &[(String, Span)], visible: &HashSet<usize>, out: &mut Vec<Link>) {
        let names: Vec<&str> = parts.iter().map(|p| p.0.as_str()).collect();
        self.chain(from, owner, local.as_deref(), &names, visible, 8, &mut |i, to| {
            if to != (from, 0) {
                out.push(Link { span: parts[i].1, to });
            }
        });
    }
}
