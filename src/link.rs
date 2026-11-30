//! Linking required namespaces into one program.
//!
//! A `(:require [my.lib :as l])` whose source is a `.clj` or `.cljc` file
//! under the source root is compiled into the same Rust file, ahead of the
//! namespace that requires it (dependencies first, each namespace once).
//!
//! The compiler sees a single namespace, so names are made unique here,
//! after macro expansion: a library's top-level definition `f` in `my.lib`
//! becomes `my.lib$f`, and references to it are rewritten, whether written
//! `f` inside the library, `l/f` or `my.lib/f` through an alias, or `f`
//! after `:refer [f]`. Local bindings shadow these names as usual. Aliases
//! of runtime libraries (clojure.string and so on) are rewritten to their
//! full library name, so each namespace keeps its own aliases.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::reader::{Form, K};

type R<T> = Result<T, String>;

/// Runtime libraries the compiler maps to function prefixes. Must match
/// `lib_prefix` in compiler.rs.
const RUNTIME_LIBS: &[&str] = &[
    "clojure.math",
    "clojure.string",
    "clojure.core.async",
    "clojure.spec.alpha",
    "cljs.spec.alpha",
    "clojure.spec.gen.alpha",
    "cljs.spec.gen.alpha",
    "clojure.spec.test.alpha",
    "cljs.spec.test.alpha",
];

pub struct Require {
    pub line: usize,
    pub lib: String,
    pub alias: Option<String>,
    pub refers: Vec<String>,
    pub refer_all: bool,
}

fn sym_name(f: &Form) -> Option<&str> {
    match &f.k {
        K::Sym(s) => Some(s.as_str()),
        _ => None,
    }
}

fn head(f: &Form) -> Option<&str> {
    match &f.k {
        K::List(xs) => xs.first().and_then(sym_name),
        _ => None,
    }
}

/// The name in a file's `(ns ...)` form.
pub fn ns_name(forms: &[Form]) -> Option<String> {
    forms.iter().find(|f| head(f) == Some("ns")).and_then(|f| match &f.k {
        K::List(xs) => xs.get(1).and_then(sym_name).map(String::from),
        _ => None,
    })
}

/// Resolves auto-resolved keywords (read as ":name" or ":alias/name") to
/// `ns/name` and `lib/name`.
pub fn resolve_keywords(forms: &[Form]) -> R<Vec<Form>> {
    let ns = ns_name(forms).unwrap_or_else(|| "user".to_string());
    let aliases: HashMap<String, String> =
        requires(forms).into_iter().filter_map(|r| Some((r.alias?, r.lib))).collect();
    fn walk(f: &Form, ns: &str, aliases: &HashMap<String, String>) -> R<Form> {
        let all = |xs: &[Form]| xs.iter().map(|x| walk(x, ns, aliases)).collect::<R<Vec<_>>>();
        let k = match &f.k {
            K::Kw(k) if k.starts_with(':') => {
                let name = &k[1..];
                match name.split_once('/') {
                    Some((a, n)) => match aliases.get(a) {
                        Some(lib) => K::Kw(format!("{}/{}", lib, n)),
                        None => return Err(format!("line {}: invalid keyword ::{}: no alias '{}'", f.line, name, a)),
                    },
                    None => K::Kw(format!("{}/{}", ns, name)),
                }
            }
            K::List(xs) => K::List(all(xs)?),
            K::Vector(xs) => K::Vector(all(xs)?),
            K::Map(xs) => K::Map(all(xs)?),
            K::Set(xs) => K::Set(all(xs)?),
            K::FnLit(xs) => K::FnLit(all(xs)?),
            K::Quote(x) => K::Quote(Box::new(walk(x, ns, aliases)?)),
            K::SyntaxQuote(x) => K::SyntaxQuote(Box::new(walk(x, ns, aliases)?)),
            K::Unquote(x) => K::Unquote(Box::new(walk(x, ns, aliases)?)),
            K::UnquoteSplice(x) => K::UnquoteSplice(Box::new(walk(x, ns, aliases)?)),
            K::Deref(x) => K::Deref(Box::new(walk(x, ns, aliases)?)),
            other => other.clone(),
        };
        Ok(Form { k, line: f.line, column: f.column })
    }
    forms.iter().map(|f| walk(f, &ns, &aliases)).collect()
}

/// The `:require` entries of a file's `(ns ...)` form.
pub fn requires(forms: &[Form]) -> Vec<Require> {
    let mut out = Vec::new();
    for f in forms {
        let K::List(xs) = &f.k else { continue };
        if xs.first().and_then(sym_name) != Some("ns") {
            continue;
        }
        for clause in xs.iter().skip(2) {
            let K::List(parts) = &clause.k else { continue };
            if !matches!(parts.first().map(|p| &p.k), Some(K::Kw(k)) if k == "require") {
                continue;
            }
            for spec in parts.iter().skip(1) {
                let (lib, rest): (String, &[Form]) = match &spec.k {
                    K::Vector(v) | K::List(v) => match v.first().map(|x| &x.k) {
                        Some(K::Sym(s)) | Some(K::Str(s)) => (s.clone(), &v[1..]),
                        _ => continue,
                    },
                    K::Sym(s) => (s.clone(), &[]),
                    _ => continue,
                };
                let mut req = Require { line: spec.line, lib, alias: None, refers: Vec::new(), refer_all: false };
                let mut i = 0;
                while i + 1 < rest.len() {
                    match (&rest[i].k, &rest[i + 1].k) {
                        (K::Kw(k), K::Sym(a)) if k == "as" => req.alias = Some(a.clone()),
                        (K::Kw(k), K::Vector(names)) if k == "refer" => {
                            req.refers.extend(names.iter().filter_map(sym_name).map(String::from))
                        }
                        (K::Kw(k), K::Kw(all)) if k == "refer" && all == "all" => req.refer_all = true,
                        _ => {}
                    }
                    i += 2;
                }
                out.push(req);
            }
        }
    }
    out
}

/// The directories a namespace's file may be under: next to the main file,
/// and the source root implied by the main file's own namespace (for
/// src/app/core.clj with `(ns app.core)`, that is src/).
pub fn source_roots(base_dir: &Path, main_ns: Option<&str>) -> Vec<PathBuf> {
    let mut roots = vec![base_dir.to_path_buf()];
    if let Some(ns) = main_ns {
        let depth = ns.matches('.').count();
        let mut root = base_dir.to_path_buf();
        let mut ok = true;
        for _ in 0..depth {
            ok &= root.pop();
        }
        if ok && depth > 0 && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// Finds a namespace's source: (path, forms).
pub fn find_namespace(lib: &str, roots: &[PathBuf], project: bool) -> R<Option<(PathBuf, Vec<Form>)>> {
    if RUNTIME_LIBS.contains(&lib) {
        return Ok(None);
    }
    let rel = lib.replace('.', "/").replace('-', "_");
    let mut found: Option<(PathBuf, String)> = None;
    for root in roots {
        for ext in ["clj", "cljc"] {
            let path = root.join(format!("{rel}.{ext}"));
            let source = match std::fs::read_to_string(&path) {
                Ok(source) => source,
                Err(error) if !project || error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("{} (namespace {lib}): {error}", path.display())),
            };
            if let Some((first, _)) = &found {
                let same_file = std::fs::canonicalize(first).ok()
                    .zip(std::fs::canonicalize(&path).ok())
                    .is_some_and(|(a, b)| a == b);
                if !same_file {
                    return Err(format!("duplicate namespace {lib}: {} and {}", first.display(), path.display()));
                }
            } else {
                found = Some((path, source));
            }
            if !project { break; }
        }
        if found.is_some() && !project { break; }
    }
    let Some((path, source)) = found else {
        if project {
            let searched = roots.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(", ");
            return Err(format!("missing namespace {lib}; searched: {searched}"));
        }
        return Ok(None);
    };
    let mut reader = crate::reader::Reader::new(&source);
    let mut forms = Vec::new();
    while let Some(form) = reader.next_form().map_err(|error| format!("{} (namespace {lib}): {error}", path.display()))? {
        forms.push(form);
    }
    if project && ns_name(&forms).as_deref() != Some(lib) {
        return Err(format!("{} (namespace {lib}): line 1: expected namespace {lib}", path.display()));
    }
    Ok(Some((path, forms)))
}

/// The names a namespace defines at the top level (after expansion).
pub fn defined_names(forms: &[Form]) -> Vec<String> {
    let mut out = Vec::new();
    for f in forms {
        if let Some("def" | "defonce" | "defn" | "defn-") = head(f) {
            if let K::List(xs) = &f.k {
                if let Some(n) = xs.get(1).and_then(sym_name) {
                    out.push(n.to_string());
                }
            }
        }
    }
    out
}

pub fn linked_name(ns: &str, name: &str) -> String {
    format!("{}${}", ns, name)
}

/// The renames for one namespace. `own` is Some((ns, names)) for a linked
/// library, whose own definitions are renamed; `exports` lists the names
/// of each linked library.
pub fn renames(
    own: Option<(&str, &[String])>,
    reqs: &[Require],
    exports: &HashMap<String, Vec<String>>,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some((ns, names)) = own {
        for n in names {
            map.insert(n.clone(), linked_name(ns, n));
        }
    }
    for r in reqs {
        if RUNTIME_LIBS.contains(&r.lib.as_str()) {
            // Only a library's own code needs rewriting: there the compiler
            // would otherwise see another namespace's aliases.
            if own.is_some() {
                if let Some(a) = &r.alias {
                    map.insert(format!("{}/*", a), r.lib.clone());
                }
                for n in &r.refers {
                    map.insert(n.clone(), format!("{}/{}", r.lib, n));
                }
            }
            continue;
        }
        let Some(names) = exports.get(&r.lib) else { continue };
        for n in names {
            let target = linked_name(&r.lib, n);
            map.insert(format!("{}/{}", r.lib, n), target.clone());
            if let Some(a) = &r.alias {
                map.insert(format!("{}/{}", a, n), target.clone());
            }
            if r.refer_all || r.refers.contains(n) {
                map.insert(n.clone(), target);
            }
        }
    }
    map
}

/// The `ns` form of a linked library: only the runtime libraries it uses,
/// each under its full name (see `renames`).
pub fn library_ns_form(f: &Form, reqs: &[Require]) -> Form {
    let at = |k| Form { k, line: f.line, column: f.column };
    let mut clause = vec![at(K::Kw("require".into()))];
    for r in reqs {
        if RUNTIME_LIBS.contains(&r.lib.as_str()) {
            clause.push(at(K::Vector(vec![
                at(K::Sym(r.lib.clone())),
                at(K::Kw("as".into())),
                at(K::Sym(r.lib.clone())),
            ])));
        }
    }
    let name = match &f.k {
        K::List(xs) => xs.get(1).cloned().unwrap_or_else(|| at(K::Nil)),
        _ => at(K::Nil),
    };
    at(K::List(vec![at(K::Sym("ns".into())), name, at(K::List(clause))]))
}

// ---- renaming ------------------------------------------------------------------

pub struct Renamer<'a> {
    pub map: &'a HashMap<String, String>,
    /// Mutable deftype fields in a method body: the field symbol reads its
    /// cell, and `(set! field v)` writes it.
    pub cells: Option<&'a HashMap<String, Form>>,
}

type Locals = HashSet<String>;

impl Renamer<'_> {
    fn sym(&self, s: &str, locals: &Locals) -> Option<String> {
        if locals.contains(s) {
            return None;
        }
        if let Some(t) = self.map.get(s) {
            return Some(t.clone());
        }
        // alias/x of a runtime library -> full.library/x
        let (ns, n) = s.split_once('/')?;
        if n.is_empty() {
            return None;
        }
        self.map.get(&format!("{}/*", ns)).map(|lib| format!("{}/{}", lib, n))
    }

    fn with(&self, f: &Form, k: K) -> Form {
        Form { k, line: f.line, column: f.column }
    }

    fn all(&self, xs: &[Form], locals: &Locals) -> Vec<Form> {
        xs.iter().map(|x| self.form(x, locals)).collect()
    }

    pub fn form(&self, f: &Form, locals: &Locals) -> Form {
        match &f.k {
            K::Sym(s) if !locals.contains(s) && self.cells.is_some_and(|c| c.contains_key(s)) => {
                let cell = self.cells.unwrap()[s].clone();
                self.with(f, K::List(vec![self.with(f, K::Sym("deref".into())), cell]))
            }
            K::Sym(s) => match self.sym(s, locals) {
                Some(t) => self.with(f, K::Sym(t)),
                None => f.clone(),
            },
            K::Vector(xs) => self.with(f, K::Vector(self.all(xs, locals))),
            K::Map(xs) => self.with(f, K::Map(self.all(xs, locals))),
            K::Set(xs) => self.with(f, K::Set(self.all(xs, locals))),
            K::Deref(x) => self.with(f, K::Deref(Box::new(self.form(x, locals)))),
            K::FnLit(xs) => self.with(f, K::FnLit(self.all(xs, locals))),
            K::List(xs) => self.list(f, xs, locals),
            _ => f.clone(),
        }
    }

    fn list(&self, f: &Form, xs: &[Form], locals: &Locals) -> Form {
        let name = xs.first().and_then(sym_name).filter(|n| !locals.contains(*n));
        let k = match name {
            Some("quote") => return f.clone(),
            Some("set!") if xs.len() == 3 => match (sym_name(&xs[1]), self.cells) {
                (Some(field), Some(cells)) if !locals.contains(field) && cells.contains_key(field) => K::List(vec![
                    self.with(&xs[0], K::Sym("reset!".into())),
                    cells[field].clone(),
                    self.form(&xs[2], locals),
                ]),
                _ => K::List(self.all(xs, locals)),
            },
            Some("fn" | "fn*") => {
                let mut inner = locals.clone();
                let mut out = vec![xs[0].clone()];
                let mut rest = &xs[1..];
                if let Some(n) = rest.first().and_then(sym_name) {
                    inner.insert(n.to_string());
                    out.push(rest[0].clone());
                    rest = &rest[1..];
                }
                out.extend(self.arities(rest, &inner));
                K::List(out)
            }
            Some("defn" | "defn-" | "def" | "defonce") if xs.len() > 1 => {
                let mut out = vec![xs[0].clone(), self.form(&xs[1], locals)];
                if name == Some("defn") || name == Some("defn-") {
                    out.extend(self.arities(&xs[2..], locals));
                } else {
                    out.extend(self.all(&xs[2..], locals));
                }
                K::List(out)
            }
            Some(
                "let" | "let*" | "loop" | "when-let" | "if-let" | "when-some" | "if-some" | "when-first"
                | "doseq" | "dotimes" | "for",
            ) if matches!(xs.get(1).map(|x| &x.k), Some(K::Vector(_))) => {
                let K::Vector(binds) = &xs[1].k else { unreachable!() };
                let mut inner = locals.clone();
                let binds = self.bindings(binds, &mut inner);
                let mut out = vec![xs[0].clone(), self.with(&xs[1], K::Vector(binds))];
                out.extend(self.all(&xs[2..], &inner));
                K::List(out)
            }
            Some("binding") if matches!(xs.get(1).map(|x| &x.k), Some(K::Vector(_))) => {
                // The names are globals, not new locals.
                let K::Vector(binds) = &xs[1].k else { unreachable!() };
                let mut out = vec![xs[0].clone(), self.with(&xs[1], K::Vector(self.all(binds, locals)))];
                out.extend(self.all(&xs[2..], locals));
                K::List(out)
            }
            Some("letfn") if matches!(xs.get(1).map(|x| &x.k), Some(K::Vector(_))) => {
                let K::Vector(fns) = &xs[1].k else { unreachable!() };
                let mut inner = locals.clone();
                for g in fns {
                    if let K::List(parts) = &g.k {
                        if let Some(n) = parts.first().and_then(sym_name) {
                            inner.insert(n.to_string());
                        }
                    }
                }
                let fns: Vec<Form> = fns
                    .iter()
                    .map(|g| match &g.k {
                        K::List(parts) if !parts.is_empty() => {
                            let mut out = vec![parts[0].clone()];
                            out.extend(self.arities(&parts[1..], &inner));
                            self.with(g, K::List(out))
                        }
                        _ => g.clone(),
                    })
                    .collect();
                let mut out = vec![xs[0].clone(), self.with(&xs[1], K::Vector(fns))];
                out.extend(self.all(&xs[2..], &inner));
                K::List(out)
            }
            Some("catch") if xs.len() > 2 => {
                let mut inner = locals.clone();
                if let Some(n) = sym_name(&xs[2]) {
                    inner.insert(n.to_string());
                }
                let mut out = vec![xs[0].clone(), xs[1].clone(), xs[2].clone()];
                out.extend(self.all(&xs[3..], &inner));
                K::List(out)
            }
            Some("case") if xs.len() > 1 => {
                // Test constants are literals.
                let mut out = vec![xs[0].clone(), self.form(&xs[1], locals)];
                let clauses = &xs[2..];
                for (i, c) in clauses.iter().enumerate() {
                    let is_result = i % 2 == 1 || (clauses.len() % 2 == 1 && i == clauses.len() - 1);
                    out.push(if is_result { self.form(c, locals) } else { c.clone() });
                }
                K::List(out)
            }
            _ => K::List(self.all(xs, locals)),
        };
        self.with(f, k)
    }

    /// `[params] body...` or `([params] body...)...`, with an optional
    /// docstring and attribute map first.
    fn arities(&self, xs: &[Form], locals: &Locals) -> Vec<Form> {
        if let Some(i) = xs.iter().position(|x| matches!(x.k, K::Vector(_))) {
            let mut out = self.all(&xs[..i], locals);
            let mut inner = locals.clone();
            out.push(self.pattern(&xs[i], locals, &mut inner));
            out.extend(self.all(&xs[i + 1..], &inner));
            return out;
        }
        xs.iter()
            .map(|x| match &x.k {
                K::List(parts) if matches!(parts.first().map(|p| &p.k), Some(K::Vector(_))) => {
                    self.with(x, K::List(self.arity(parts, locals)))
                }
                _ => self.form(x, locals),
            })
            .collect()
    }

    fn arity(&self, parts: &[Form], locals: &Locals) -> Vec<Form> {
        let mut inner = locals.clone();
        let mut out = vec![self.pattern(&parts[0], locals, &mut inner)];
        out.extend(self.all(&parts[1..], &inner));
        out
    }

    /// A let-style binding vector, binding sequentially. Keyword modifiers
    /// (`:let`, `:when`, `:while`) of doseq and for are handled too.
    fn bindings(&self, xs: &[Form], scope: &mut Locals) -> Vec<Form> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < xs.len() {
            let Some(v) = xs.get(i + 1) else {
                out.push(xs[i].clone());
                break;
            };
            match &xs[i].k {
                K::Kw(k) if k == "let" => {
                    let inner = match &v.k {
                        K::Vector(bs) => self.with(v, K::Vector(self.bindings(bs, scope))),
                        _ => self.form(v, scope),
                    };
                    out.push(xs[i].clone());
                    out.push(inner);
                }
                K::Kw(_) => {
                    out.push(xs[i].clone());
                    out.push(self.form(v, scope));
                }
                _ => {
                    let value = self.form(v, scope);
                    let before = scope.clone();
                    let pat = self.pattern(&xs[i], &before, scope);
                    out.push(pat);
                    out.push(value);
                }
            }
            i += 2;
        }
        out
    }

    /// A destructuring pattern: adds the names it binds to `scope`, and
    /// renames inside its `:or` defaults (evaluated in `outer`).
    fn pattern(&self, p: &Form, outer: &Locals, scope: &mut Locals) -> Form {
        match &p.k {
            K::Sym(s) => {
                if s != "&" {
                    scope.insert(s.clone());
                }
                p.clone()
            }
            K::Vector(xs) => {
                let mut out = Vec::new();
                let mut i = 0;
                while i < xs.len() {
                    if matches!(&xs[i].k, K::Kw(k) if k == "as") {
                        out.push(xs[i].clone());
                        if let Some(n) = xs.get(i + 1) {
                            out.push(self.pattern(n, outer, scope));
                        }
                        i += 2;
                        continue;
                    }
                    out.push(self.pattern(&xs[i], outer, scope));
                    i += 1;
                }
                self.with(p, K::Vector(out))
            }
            K::Map(xs) => {
                let mut out = Vec::new();
                for pair in xs.chunks(2) {
                    let (k, v) = (&pair[0], pair.get(1));
                    let Some(v) = v else {
                        out.push(k.clone());
                        continue;
                    };
                    match &k.k {
                        K::Kw(kw) if kw == "keys" || kw == "strs" || kw == "syms" => {
                            if let K::Vector(names) = &v.k {
                                for n in names {
                                    let name = match &n.k {
                                        K::Sym(s) | K::Kw(s) => s.rsplit('/').next().unwrap_or(s),
                                        _ => continue,
                                    };
                                    scope.insert(name.to_string());
                                }
                            }
                            out.push(k.clone());
                            out.push(v.clone());
                        }
                        K::Kw(kw) if kw == "as" => {
                            out.push(k.clone());
                            out.push(self.pattern(v, outer, scope));
                        }
                        K::Kw(kw) if kw == "or" => {
                            out.push(k.clone());
                            out.push(self.form(v, outer));
                        }
                        _ => {
                            out.push(self.pattern(k, outer, scope));
                            out.push(v.clone());
                        }
                    }
                }
                self.with(p, K::Map(out))
            }
            _ => p.clone(),
        }
    }
}
