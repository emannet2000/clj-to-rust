//! Compile-time evaluation for `defmacro`, and macro expansion.
//!
//! Macro bodies run in a small interpreter over the runtime values (`rt::V`),
//! so they can call the same core functions the generated program uses.
//! Macro arguments arrive as data (forms converted to values), and the value
//! a macro returns is converted back into a form that is then expanded again.
//!
//! Supported in macro code: literals, let, if, do, fn, when, and, or, cond,
//! quote, syntax-quote with ~ and ~@ (and auto-gensyms `x#`), vector and map
//! destructuring, helper functions defined with defn earlier in the same file
//! or in a required .clj namespace, gensym, and core functions.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;

use crate::reader::{Form, K};
use crate::rt::{self, V};

type R<T> = Result<T, String>;
type Env = Vec<(String, V)>;
type Arity = (Vec<Form>, Vec<Form>);

thread_local! {
    static GLOBALS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());
    static MACROS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());
    static GENSYM_N: Cell<usize> = Cell::new(0);
}

fn sym_name(f: &Form) -> Option<&str> {
    match &f.k {
        K::Sym(s) => Some(s.as_str()),
        _ => None,
    }
}

fn gensym(prefix: &str) -> String {
    GENSYM_N.with(|c| {
        let n = c.get() + 1;
        c.set(n);
        format!("{}__{}", prefix, n)
    })
}

/// Literal forms as values; None for forms that need evaluation.
fn literal(f: &Form) -> Option<V> {
    Some(match &f.k {
        K::Nil => V::Nil,
        K::Bool(b) => V::Bool(*b),
        K::Int(i) => V::Int(*i),
        K::Float(x) => V::Float(*x),
        K::Str(s) => rt::s(s),
        K::Char(c) => V::Char(*c),
        K::Kw(k) => rt::kw(k),
        _ => return None,
    })
}

/// A form as quoted data (no evaluation).
fn quote_data(f: &Form) -> V {
    if let Some(v) = literal(f) {
        return v;
    }
    match &f.k {
        K::Sym(s) => rt::sym(s),
        K::List(xs) => rt::listv(xs.iter().map(quote_data).collect()),
        K::Vector(xs) => rt::vecv(xs.iter().map(quote_data).collect()),
        K::Set(xs) => rt::setv(xs.iter().map(quote_data).collect()),
        K::Map(xs) => rt::mapv(xs.iter().map(quote_data).collect()),
        K::Quote(x) => rt::listv(vec![rt::sym("quote"), quote_data(x)]),
        K::Deref(x) => rt::listv(vec![rt::sym("deref"), quote_data(x)]),
        K::SyntaxQuote(x) => rt::listv(vec![rt::sym("syntax-quote"), quote_data(x)]),
        K::Unquote(x) => rt::listv(vec![rt::sym("unquote"), quote_data(x)]),
        K::UnquoteSplice(x) => rt::listv(vec![rt::sym("unquote-splicing"), quote_data(x)]),
        K::FnLit(body) => quote_data(&crate::syntax::fn_literal_form(f, body)),
        _ => rt::s("?"),
    }
}

/// A value returned by a macro, back into a form.
fn value_to_form(v: &V, line: usize, column: usize) -> R<Form> {
    let k = match v {
        V::Nil => K::Nil,
        V::Bool(b) => K::Bool(*b),
        V::Int(i) => K::Int(*i),
        V::Float(x) => K::Float(*x),
        V::Char(c) => K::Char(*c),
        V::Str(s) => K::Str(s.to_string()),
        V::Kw(k) => K::Kw(k.to_string()),
        V::Sym(s) => K::Sym(s.to_string()),
        V::List(xs) => K::List(seq_to_forms(xs, line, column)?),
        V::Vector(xs) => K::Vector(seq_to_forms(xs, line, column)?),
        V::Set(xs) => K::Set(seq_to_forms(&xs.iter().cloned().collect::<Vec<_>>(), line, column)?),
        V::Map(pairs) => {
            let mut out = Vec::new();
            for (k, v) in pairs.iter() {
                out.push(value_to_form(k, line, column)?);
                out.push(value_to_form(v, line, column)?);
            }
            K::Map(out)
        }
        other => return Err(format!("line {}: macro returned a non-data value: {}", line, rt::pr(other, true))),
    };
    Ok(Form { k, line, column })
}

fn seq_to_forms(xs: &[V], line: usize, column: usize) -> R<Vec<Form>> {
    xs.iter().map(|x| value_to_form(x, line, column)).collect()
}

/// `(fn name? ...)` arities: an optional docstring/attr-map, then either one
/// parameter vector and body, or several `([params] body...)` clauses.
fn parse_arities(f: &Form, tail: &[Form]) -> R<Vec<Arity>> {
    let mut tail = tail;
    if tail.len() > 1 && matches!(tail[0].k, K::Str(_)) {
        tail = &tail[1..];
    }
    if tail.len() > 1 && matches!(tail[0].k, K::Map(_)) {
        tail = &tail[1..];
    }
    match tail.first().map(|x| &x.k) {
        Some(K::Vector(params)) => Ok(vec![(params.clone(), tail[1..].to_vec())]),
        Some(K::List(_)) => {
            let mut out = Vec::new();
            for clause in tail {
                match &clause.k {
                    K::List(parts) => match parts.first().map(|x| &x.k) {
                        Some(K::Vector(params)) => out.push((params.clone(), parts[1..].to_vec())),
                        _ => return Err(format!("line {}: arity clause needs a parameter vector", clause.line)),
                    },
                    _ => return Err(format!("line {}: expected an arity clause", clause.line)),
                }
            }
            Ok(out)
        }
        _ => Err(format!("line {}: function needs a parameter vector", f.line)),
    }
}

fn lookup(name: &str, env: &Env) -> R<V> {
    if let Some((_, v)) = env.iter().rev().find(|(n, _)| n == name) {
        return Ok(v.clone());
    }
    if let Some(v) = GLOBALS.with(|g| g.borrow().get(name).cloned()) {
        return Ok(v);
    }
    if name == "gensym" {
        return Ok(rt::fnv(|a: &[V]| {
            let prefix = if a.is_empty() { "G".to_string() } else { rt::disp(&a[0]) };
            rt::sym(&gensym(&prefix))
        }));
    }
    let munged = crate::syntax::munge(name);
    let core = match name.split_once('/') {
        Some((ns, n)) => {
            let prefix = match ns {
                "str" | "clojure.string" | "cljd.string" => "str_",
                "math" => "math_",
                _ => return Err(format!("unable to resolve symbol '{}'", name)),
            };
            rt::core_fn(&format!("{}{}", prefix, crate::syntax::munge(n)))
        }
        None => rt::core_fn(&format!("c_{}", munged)),
    };
    match core {
        Some(f) => Ok(rt::fnv(f)),
        None => Err(format!("unable to resolve symbol '{}' in macro code", name)),
    }
}

/// Evaluates a form in a macro body.
pub fn eval(f: &Form, env: &Env) -> R<V> {
    if let Some(v) = literal(f) {
        return Ok(v);
    }
    match &f.k {
        K::Sym(name) => lookup(name, env),
        K::Vector(xs) => Ok(rt::vecv(eval_all(xs, env)?)),
        K::Set(xs) => Ok(rt::setv(eval_all(xs, env)?)),
        K::Map(xs) => Ok(rt::mapv(eval_all(xs, env)?)),
        K::Quote(x) => Ok(quote_data(x)),
        K::SyntaxQuote(x) => syntax_quote(x, env, &mut HashMap::new()),
        K::Unquote(_) | K::UnquoteSplice(_) => {
            Err(format!("line {}: unquote outside syntax-quote", f.line))
        }
        K::FnLit(body) => eval(&crate::syntax::fn_literal_form(f, body), env),
        K::Deref(_) => Err(format!("line {}: deref is not supported in macro code", f.line)),
        K::List(xs) => eval_list(f, xs, env),
        _ => Err(format!("line {}: unsupported form in macro code", f.line)),
    }
}

fn eval_all(xs: &[Form], env: &Env) -> R<Vec<V>> {
    xs.iter().map(|x| eval(x, env)).collect()
}

fn eval_list(f: &Form, xs: &[Form], env: &Env) -> R<V> {
    if xs.is_empty() {
        return Ok(rt::listv(Vec::new()));
    }
    let head = sym_name(&xs[0]);
    let args = &xs[1..];
    if let Some(name) = head {
        let shadowed = env.iter().any(|(n, _)| n == name);
        if !shadowed {
            match name {
                "quote" => return Ok(quote_data(&args[0])),
                "if" => {
                    let test = eval(&args[0], env)?;
                    let branch = if rt::truthy(&test) { args.get(1) } else { args.get(2) };
                    return match branch {
                        Some(b) => eval(b, env),
                        None => Ok(V::Nil),
                    };
                }
                "do" => return do_forms(args, env),
                "let" | "let*" => {
                    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
                        return Err(format!("line {}: let needs a binding vector", f.line));
                    };
                    let mut e2 = env.clone();
                    for pair in bs.chunks(2) {
                        let v = eval(&pair[1], &e2)?;
                        bind(&pair[0], v, &mut e2)?;
                    }
                    return do_forms(&args[1..], &e2);
                }
                "fn" | "fn*" => {
                    let arities = parse_arities(f, args)?;
                    return Ok(make_fn(arities, env.clone()));
                }
                "when" => {
                    let test = eval(&args[0], env)?;
                    return if rt::truthy(&test) { do_forms(&args[1..], env) } else { Ok(V::Nil) };
                }
                "and" => {
                    let mut last = V::Bool(true);
                    for a in args {
                        last = eval(a, env)?;
                        if !rt::truthy(&last) {
                            return Ok(last);
                        }
                    }
                    return Ok(last);
                }
                "or" => {
                    for a in args {
                        let v = eval(a, env)?;
                        if rt::truthy(&v) {
                            return Ok(v);
                        }
                    }
                    return Ok(V::Nil);
                }
                "cond" => {
                    let mut i = 0;
                    while i + 1 < args.len() {
                        if rt::truthy(&eval(&args[i], env)?) {
                            return eval(&args[i + 1], env);
                        }
                        i += 2;
                    }
                    return Ok(V::Nil);
                }
                _ => {}
            }
        }
    }
    // A macro used inside macro code: expand, then evaluate the result.
    if let Some(name) = head {
        if let Some(m) = MACROS.with(|m| m.borrow().get(name).cloned()) {
            let argv: Vec<V> = args.iter().map(quote_data).collect();
            let out = call_catching(&m, &argv, f.line, name)?;
            let expanded = value_to_form(&out, f.line, f.column)?;
            return eval(&expanded, env);
        }
    }
    let callee = eval(&xs[0], env)?;
    let argv = eval_all(args, env)?;
    call_catching(&callee, &argv, f.line, head.unwrap_or("call"))
}

fn call_catching(callee: &V, argv: &[V], line: usize, what: &str) -> R<V> {
    let callee = callee.clone();
    let argv = argv.to_vec();
    rt::catch_clj(move || rt::call(&callee, &argv))
        .map_err(|ex| format!("line {}: error in '{}': {}", line, what, rt::disp(&ex)))
}

fn do_forms(forms: &[Form], env: &Env) -> R<V> {
    let mut last = V::Nil;
    for f in forms {
        last = eval(f, env)?;
    }
    Ok(last)
}

/// Binds a destructuring pattern in a macro body.
fn bind(pat: &Form, v: V, env: &mut Env) -> R<()> {
    match &pat.k {
        K::Sym(n) if n == "_" => Ok(()),
        K::Sym(n) => {
            env.push((n.clone(), v));
            Ok(())
        }
        K::Vector(pats) => {
            let mut i = 0;
            while i < pats.len() {
                if sym_name(&pats[i]) == Some("&") {
                    let Some(rest) = pats.get(i + 1) else {
                        return Err(format!("line {}: '&' needs a binding", pat.line));
                    };
                    bind(rest, rt::drop_seq(&v, i), env)?;
                    break;
                }
                bind(&pats[i], rt::nth_nil(&v, i), env)?;
                i += 1;
            }
            Ok(())
        }
        K::Map(pairs) => {
            for pair in pairs.chunks(2) {
                match &pair[0].k {
                    K::Kw(k) if k == "keys" => {
                        let K::Vector(names) = &pair[1].k else {
                            return Err(format!("line {}: :keys needs a vector", pat.line));
                        };
                        for n in names {
                            let Some(name) = sym_name(n) else {
                                return Err(format!("line {}: :keys entries must be symbols", n.line));
                            };
                            let val = rt::c_get(&[v.clone(), rt::kw(name)]);
                            env.push((name.to_string(), val));
                        }
                    }
                    K::Kw(k) if k == "or" => {}
                    _ => return Err(format!("line {}: unsupported map destructuring in macro code", pat.line)),
                }
            }
            Ok(())
        }
        _ => Err(format!("line {}: unsupported binding in macro code", pat.line)),
    }
}

/// A closure value for `(fn ...)` in macro code.
fn make_fn(arities: Vec<Arity>, env: Env) -> V {
    rt::fnv(move |args: &[V]| -> V {
        for (params, body) in &arities {
            let amp = params.iter().position(|p| sym_name(p) == Some("&"));
            let fixed = amp.unwrap_or(params.len());
            let ok = match amp {
                Some(_) => args.len() >= fixed,
                None => args.len() == fixed,
            };
            if !ok {
                continue;
            }
            let mut e = env.clone();
            let mut bound: Result<(), String> = Ok(());
            for (i, p) in params[..fixed].iter().enumerate() {
                if let Err(e2) = bind(p, args[i].clone(), &mut e) {
                    bound = Err(e2);
                }
            }
            if let Some(i) = amp {
                if let Some(rest) = params.get(i + 1) {
                    if let Err(e2) = bind(rest, rt::rest_seq(&args[fixed..]), &mut e) {
                        bound = Err(e2);
                    }
                }
            }
            if let Err(msg) = bound {
                rt::throw_val(rt::s(&msg));
            }
            let mut last = V::Nil;
            for b in body {
                last = eval(b, &e).unwrap_or_else(|msg| rt::throw_val(rt::s(&msg)));
            }
            return last;
        }
        rt::throw_val(rt::s("Wrong number of args to macro function"))
    })
}

/// Syntax-quote: quoted data with ~ and ~@ evaluated and `x#` renamed.
fn syntax_quote(f: &Form, env: &Env, gs: &mut HashMap<String, String>) -> R<V> {
    match &f.k {
        K::Unquote(x) => eval(x, env),
        K::UnquoteSplice(_) => Err(format!("line {}: ~@ must be inside a list or vector", f.line)),
        K::List(xs) => Ok(rt::listv(sq_items(xs, env, gs)?)),
        K::Vector(xs) => Ok(rt::vecv(sq_items(xs, env, gs)?)),
        K::Set(xs) => Ok(rt::setv(sq_items(xs, env, gs)?)),
        K::Map(xs) => Ok(rt::mapv(sq_items(xs, env, gs)?)),
        K::Sym(n) if n.len() > 1 && n.ends_with('#') => {
            let base = n.trim_end_matches('#').to_string();
            let name = gs
                .entry(n.clone())
                .or_insert_with(|| gensym(&base))
                .clone();
            Ok(rt::sym(&name))
        }
        K::Sym(n) => Ok(rt::sym(n)),
        K::Quote(x) => Ok(rt::listv(vec![rt::sym("quote"), syntax_quote(x, env, gs)?])),
        _ => Ok(quote_data(f)),
    }
}

fn sq_items(xs: &[Form], env: &Env, gs: &mut HashMap<String, String>) -> R<Vec<V>> {
    let mut out = Vec::new();
    for x in xs {
        match &x.k {
            K::UnquoteSplice(inner) => {
                let v = eval(inner, env)?;
                out.extend(rt::items(&v));
            }
            _ => out.push(syntax_quote(x, env, gs)?),
        }
    }
    Ok(out)
}

/// Registers the macros and helper functions of one namespace's forms.
/// `prefix` is the alias (e.g. "m") under which macros are also reachable.
fn register(forms: &[Form], alias: Option<&str>) -> R<()> {
    for f in forms {
        let K::List(xs) = &f.k else { continue };
        let head = xs.first().and_then(sym_name);
        match head {
            Some("defmacro") => {
                let Some(name) = xs.get(1).and_then(sym_name) else {
                    return Err(format!("line {}: defmacro needs a name", f.line));
                };
                let arities = parse_arities(f, &xs[2..])?;
                let m = make_fn(arities, Vec::new());
                MACROS.with(|mm| {
                    let mut mm = mm.borrow_mut();
                    mm.insert(name.to_string(), m.clone());
                    if let Some(a) = alias {
                        mm.insert(format!("{}/{}", a, name), m);
                    }
                });
            }
            Some("defn") | Some("defn-") => {
                let Some(name) = xs.get(1).and_then(sym_name) else { continue };
                let arities = parse_arities(f, &xs[2..])?;
                let g = make_fn(arities, Vec::new());
                GLOBALS.with(|gl| gl.borrow_mut().insert(name.to_string(), g.clone()));
                if let Some(a) = alias {
                    GLOBALS.with(|gl| gl.borrow_mut().insert(format!("{}/{}", a, name), g));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Expands macro calls in one form, recursively.
fn expand(f: &Form) -> R<Form> {
    let k = match &f.k {
        K::List(xs) => {
            if let Some(name) = xs.first().and_then(sym_name) {
                if name == "quote" {
                    return Ok(f.clone());
                }
                if let Some(m) = MACROS.with(|mm| mm.borrow().get(name).cloned()) {
                    let argv: Vec<V> = xs[1..].iter().map(quote_data).collect();
                    let out = call_catching(&m, &argv, f.line, name)?;
                    let expanded = value_to_form(&out, f.line, f.column)?;
                    return expand(&expanded);
                }
                if let Some(expanded) = crate::desugar::builtin(f, name, xs)? {
                    return expand(&expanded);
                }
            }
            K::List(expand_all(xs)?)
        }
        K::Vector(xs) => K::Vector(expand_all(xs)?),
        K::Set(xs) => K::Set(expand_all(xs)?),
        K::Map(xs) => K::Map(expand_all(xs)?),
        K::FnLit(body) => K::FnLit(expand_all(body)?),
        K::Deref(x) => K::Deref(Box::new(expand(x)?)),
        K::Sym(name) => match crate::desugar::builtin_symbol(f, name) {
            Some(x) => return Ok(x),
            None => return Ok(f.clone()),
        },
        _ => return Ok(f.clone()),
    };
    Ok(Form { k, line: f.line, column: f.column })
}

fn expand_all(xs: &[Form]) -> R<Vec<Form>> {
    xs.iter().map(expand).collect()
}

/// Loads the macros and helper functions of a required namespace from
/// `<base>/<ns path>.clj` (or `.cljd`). Only definitions are loaded; the
/// namespace's code is not emitted.
fn load_namespace(lib: &str, base: &Path, alias: Option<&str>) -> R<()> {
    let rel = lib.replace('.', "/").replace('-', "_");
    for ext in ["clj", "cljd", "cljc"] {
        let path = base.join(format!("{}.{}", rel, ext));
        if let Ok(src) = std::fs::read_to_string(&path) {
            let mut reader = crate::reader::Reader::new(&src);
            let mut forms = Vec::new();
            while let Some(f) = reader.next_form()? {
                forms.push(f);
            }
            return register(&forms, alias);
        }
    }
    Ok(())
}

/// Registers every definition and macro, then expands macro calls in the
/// program. `defmacro` forms are removed from the result.
pub fn expand_program(forms: Vec<Form>, base_dir: &Path) -> R<Vec<Form>> {
    GLOBALS.with(|g| g.borrow_mut().clear());
    MACROS.with(|m| m.borrow_mut().clear());
    GENSYM_N.with(|n| n.set(0));

    // Required namespaces: macros are loaded for any namespace that has a
    // source file next to the input. Plain .cljd libraries are not linked.
    for f in &forms {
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
                    K::Vector(v) => match v.first().map(|x| &x.k) {
                        Some(K::Sym(s)) => (s.clone(), &v[1..]),
                        _ => continue,
                    },
                    K::Sym(s) => (s.clone(), &[]),
                    _ => continue,
                };
                if lib.starts_with("dart:") || lib.starts_with("clojure.") || lib.starts_with("cljd.") {
                    continue;
                }
                let mut alias = None;
                let mut i = 0;
                while i + 1 < rest.len() {
                    if let K::Kw(k) = &rest[i].k {
                        if k == "as" {
                            alias = sym_name(&rest[i + 1]).map(|s| s.to_string());
                        }
                    }
                    i += 1;
                }
                load_namespace(&lib, base_dir, alias.as_deref())?;
            }
        }
    }

    register(&forms, None)?;
    crate::desugar::start_program(&forms);

    let mut out = Vec::new();
    for f in &forms {
        if let K::List(xs) = &f.k {
            if xs.first().and_then(sym_name) == Some("defmacro") {
                continue;
            }
        }
        splice_top_level(expand(f)?, &mut out);
    }
    Ok(out)
}

/// Top-level `(do ...)` forms are spliced, so definitions that macros
/// produce inside a `do` stay top-level definitions.
fn splice_top_level(f: Form, out: &mut Vec<Form>) {
    if let K::List(xs) = &f.k {
        if xs.len() > 1 && xs.first().and_then(sym_name) == Some("do") {
            for x in xs[1..].iter().cloned() {
                splice_top_level(x, out);
            }
            return;
        }
    }
    out.push(f);
}
