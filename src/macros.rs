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
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::link;

use crate::reader::{Form, K};
use crate::rt::{self, V};

type R<T> = Result<T, String>;
type Env = Vec<(String, V)>;
type Arity = (Vec<Form>, Vec<Form>);

thread_local! {
    static GLOBALS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());
    static MACROS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());
    static MACRO_DEFINITIONS: RefCell<HashMap<String, (PathBuf, usize)>> = RefCell::new(HashMap::new());
    static MACRO_TRACES: RefCell<Vec<MacroTrace>> = const { RefCell::new(Vec::new()) };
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
        K::Ratio(p, q) => crate::rt::ratio(i128::from(*p), i128::from(*q)),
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
        V::Ratio(p, q) => K::Ratio(*p, *q),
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
                "str" | "clojure.string" => "str_",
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
        K::Deref(x) => Ok(rt::c_deref(&[eval(x, env)?])),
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
                "if-not" => {
                    let test = eval(&args[0], env)?;
                    let branch = if rt::truthy(&test) { args.get(2) } else { args.get(1) };
                    return branch.map_or(Ok(V::Nil), |b| eval(b, env));
                }
                "when-not" => {
                    let test = eval(&args[0], env)?;
                    return if rt::truthy(&test) { Ok(V::Nil) } else { do_forms(&args[1..], env) };
                }
                "if-let" | "when-let" | "if-some" | "when-some" => {
                    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
                        return Err(format!("line {}: {} needs a binding vector", f.line, name));
                    };
                    if bs.len() != 2 {
                        return Err(format!("line {}: {} takes one binding", f.line, name));
                    }
                    let v = eval(&bs[1], env)?;
                    let ok = if name.ends_with("some") { !matches!(v, V::Nil) } else { rt::truthy(&v) };
                    let is_if = name.starts_with("if");
                    if ok {
                        let mut e2 = env.clone();
                        bind(&bs[0], v, &mut e2)?;
                        return if is_if { args.get(1).map_or(Ok(V::Nil), |b| eval(b, &e2)) } else { do_forms(&args[1..], &e2) };
                    }
                    return if is_if { args.get(2).map_or(Ok(V::Nil), |b| eval(b, env)) } else { Ok(V::Nil) };
                }
                "loop" => {
                    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
                        return Err(format!("line {}: loop needs a binding vector", f.line));
                    };
                    let mut e2 = env.clone();
                    let mut pats = Vec::new();
                    for pair in bs.chunks(2) {
                        let v = eval(&pair[1], &e2)?;
                        bind(&pair[0], v, &mut e2)?;
                        pats.push(pair[0].clone());
                    }
                    let base = env.clone();
                    let mut cur = e2;
                    loop {
                        match do_forms(&args[1..], &cur) {
                            Err(m) if m == RECUR => {
                                let vals = take_recur();
                                if vals.len() != pats.len() {
                                    return Err(format!("line {}: recur expects {} arguments", f.line, pats.len()));
                                }
                                cur = base.clone();
                                for (p, v) in pats.iter().zip(vals) {
                                    bind(p, v, &mut cur)?;
                                }
                            }
                            other => return other,
                        }
                    }
                }
                "recur" => {
                    let vals = eval_all(args, env)?;
                    RECUR_ARGS.with(|r| *r.borrow_mut() = Some(vals));
                    return Err(RECUR.to_string());
                }
                "->" | "->>" => {
                    let Some(first) = args.first() else { return Ok(V::Nil) };
                    let mut cur = first.clone();
                    for step in &args[1..] {
                        let items = match &step.k {
                            K::List(parts) if !parts.is_empty() => {
                                let mut items = parts.clone();
                                if name == "->" { items.insert(1, cur) } else { items.push(cur) }
                                items
                            }
                            _ => vec![step.clone(), cur],
                        };
                        cur = Form { k: K::List(items), line: step.line, column: step.column };
                    }
                    return eval(&cur, env);
                }
                "case" => {
                    let Some(e) = args.first() else { return Err(format!("line {}: case needs a value", f.line)) };
                    let v = eval(e, env)?;
                    let clauses = &args[1..];
                    let mut i = 0;
                    while i + 1 < clauses.len() {
                        let hit = match &clauses[i].k {
                            K::List(alts) => alts.iter().any(|a| rt::eq(&quote_data(a), &v)),
                            _ => rt::eq(&quote_data(&clauses[i]), &v),
                        };
                        if hit {
                            return eval(&clauses[i + 1], env);
                        }
                        i += 2;
                    }
                    if clauses.len() % 2 == 1 {
                        return eval(&clauses[clauses.len() - 1], env);
                    }
                    return Err(format!("line {}: no matching case clause for {}", f.line, rt::pr(&v, true)));
                }
                "doseq" | "dotimes" => {
                    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
                        return Err(format!("line {}: {} needs a binding vector", f.line, name));
                    };
                    if name == "dotimes" {
                        let n = rt::num(&eval(&bs[1], env)?) as i64;
                        for i in 0..n {
                            let mut e2 = env.clone();
                            bind(&bs[0], V::Int(i), &mut e2)?;
                            do_forms(&args[1..], &e2)?;
                        }
                        return Ok(V::Nil);
                    }
                    doseq_bindings(bs, &args[1..], env)?;
                    return Ok(V::Nil);
                }
                "throw" => {
                    let v = eval(&args[0], env)?;
                    rt::throw_val(v);
                }
                "try" => return eval_try(args, env),
                "comment" | "declare" => return Ok(V::Nil),
                _ => {}
            }
            // Built-in forms shared with the compiler (for, letfn, condp,
            // cond->, interop, ...) are rewritten and the result evaluated.
            if !MACROS.with(|m| m.borrow().contains_key(name)) {
                if let Some(out) = crate::desugar::builtin(f, name, xs)? {
                    return eval(&out, env);
                }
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

/// `recur` unwinds to its loop or function as this error, with its
/// arguments in RECUR_ARGS.
const RECUR: &str = "\u{0}recur";

thread_local! {
    static RECUR_ARGS: RefCell<Option<Vec<V>>> = const { RefCell::new(None) };
}

fn take_recur() -> Vec<V> {
    RECUR_ARGS.with(|r| r.borrow_mut().take()).unwrap_or_default()
}

fn doseq_bindings(bs: &[Form], body: &[Form], env: &Env) -> R<()> {
    let Some(first) = bs.first() else { return do_forms(body, env).map(|_| ()) };
    let Some(second) = bs.get(1) else { return Err(format!("line {}: doseq binding needs a value", first.line)) };
    match &first.k {
        K::Kw(k) if k == "let" => {
            let K::Vector(lets) = &second.k else { return Err(format!("line {}: :let needs a vector", first.line)) };
            let mut e2 = env.clone();
            for pair in lets.chunks(2) {
                let v = eval(&pair[1], &e2)?;
                bind(&pair[0], v, &mut e2)?;
            }
            doseq_bindings(&bs[2..], body, &e2)
        }
        K::Kw(k) if k == "when" => {
            if rt::truthy(&eval(second, env)?) { doseq_bindings(&bs[2..], body, env) } else { Ok(()) }
        }
        K::Kw(k) if k == "while" => {
            if rt::truthy(&eval(second, env)?) { doseq_bindings(&bs[2..], body, env) } else { Err(STOP.to_string()) }
        }
        _ => {
            let coll = eval(second, env)?;
            let mut cur = coll;
            while let Some((x, rest)) = rt::seq_step(&cur) {
                let mut e2 = env.clone();
                bind(first, x, &mut e2)?;
                match doseq_bindings(&bs[2..], body, &e2) {
                    Err(m) if m == STOP => break,
                    r => r?,
                }
                cur = rest;
            }
            Ok(())
        }
    }
}

/// Ends the innermost doseq collection for `:while`.
const STOP: &str = "\u{0}stop";

fn eval_try(args: &[Form], env: &Env) -> R<V> {
    let mut body = Vec::new();
    let mut catches = Vec::new();
    let mut finally = None;
    for a in args {
        match &a.k {
            K::List(parts) if parts.first().and_then(sym_name) == Some("catch") => catches.push(parts.clone()),
            K::List(parts) if parts.first().and_then(sym_name) == Some("finally") => finally = Some(parts[1..].to_vec()),
            _ => body.push(a.clone()),
        }
    }
    let env2 = env.clone();
    let result = rt::catch_clj(move || match do_forms(&body, &env2) {
        Ok(v) => v,
        Err(m) => rt::throw_val(rt::s(&m)),
    });
    let out = match result {
        Ok(v) => Ok(v),
        Err(ex) => {
            let mut handled = None;
            for c in &catches {
                if c.len() < 3 {
                    continue;
                }
                let class = match &c[1].k {
                    K::Sym(s) | K::Kw(s) | K::Str(s) => s.clone(),
                    _ => String::new(),
                };
                if rt::truthy(&rt::c_rt_catches_Q(&[ex.clone(), rt::s(&class)])) {
                    let mut e2 = env.clone();
                    bind(&c[2], ex.clone(), &mut e2)?;
                    handled = Some(do_forms(&c[3..], &e2));
                    break;
                }
            }
            match handled {
                Some(r) => r,
                None => rt::throw_val(ex),
            }
        }
    };
    if let Some(fin) = finally {
        do_forms(&fin, env)?;
    }
    out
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
            let mut n = 0;
            while i < pats.len() {
                if matches!(&pats[i].k, K::Kw(k) if k == "as") {
                    if let Some(p) = pats.get(i + 1) {
                        bind(p, v.clone(), env)?;
                    }
                    i += 2;
                    continue;
                }
                if sym_name(&pats[i]) == Some("&") {
                    let Some(rest) = pats.get(i + 1) else {
                        return Err(format!("line {}: '&' needs a binding", pat.line));
                    };
                    bind(rest, rt::drop_seq(&v, n), env)?;
                    i += 2;
                    continue;
                }
                bind(&pats[i], rt::nth_nil(&v, n), env)?;
                i += 1;
                n += 1;
            }
            Ok(())
        }
        K::Map(pairs) => {
            // A seq of key/value pairs (from `& {:keys ...}`) is a map.
            let m = match &v {
                V::List(_) | V::Lazy(_) => rt::c_apply(&[rt::fnv(rt::c_hash_map), v.clone()]),
                _ => v.clone(),
            };
            let defaults: Vec<(String, Form)> = pairs
                .chunks(2)
                .filter(|p| matches!(&p[0].k, K::Kw(k) if k == "or"))
                .filter_map(|p| match p.get(1).map(|x| &x.k) {
                    Some(K::Map(ds)) => Some(ds.clone()),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>()
                .chunks(2)
                .filter_map(|d| Some((sym_name(&d[0])?.to_string(), d.get(1)?.clone())))
                .collect();
            let get = |name: &str, key: V, env: &mut Env| -> R<()> {
                let mut val = rt::c_get(&[m.clone(), key]);
                if matches!(val, V::Nil) {
                    if let Some((_, d)) = defaults.iter().find(|(n, _)| n == name) {
                        val = eval(d, env)?;
                    }
                }
                env.push((name.to_string(), val));
                Ok(())
            };
            for pair in pairs.chunks(2) {
                let Some(target) = pair.get(1) else { continue };
                match &pair[0].k {
                    K::Kw(k) if k == "keys" || k == "strs" || k == "syms" => {
                        let K::Vector(names) = &target.k else {
                            return Err(format!("line {}: :{} needs a vector", pat.line, k));
                        };
                        for n in names {
                            let full = match &n.k {
                                K::Sym(x) | K::Kw(x) => x.clone(),
                                _ => return Err(format!("line {}: :{} entries must be symbols", n.line, k)),
                            };
                            let local = full.rsplit('/').next().unwrap_or(&full).to_string();
                            let key = match k.as_str() {
                                "keys" => rt::kw(&full),
                                "strs" => rt::s(&full),
                                _ => rt::sym(&full),
                            };
                            get(&local, key, env)?;
                        }
                    }
                    K::Kw(k) if k == "or" => {}
                    K::Kw(k) if k == "as" => bind(target, v.clone(), env)?,
                    K::Sym(name) => {
                        let key = eval(target, env)?;
                        get(name, key, env)?;
                    }
                    _ => {
                        let key = eval(target, env)?;
                        bind(&pair[0], rt::c_get(&[m.clone(), key]), env)?;
                    }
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
        let mut args: Vec<V> = args.to_vec();
        'call: loop {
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
                match do_forms(body, &e) {
                    Ok(v) => return v,
                    // recur in a function body runs it again with new arguments
                    // (a variadic arity takes its rest argument as one value).
                    Err(m) if m == RECUR => {
                        let mut vals = take_recur();
                        if amp.is_some() && vals.len() == fixed + 1 {
                            let rest = vals.pop().unwrap();
                            vals.extend(rt::items(&rest));
                        }
                        args = vals;
                        continue 'call;
                    }
                    Err(msg) => rt::throw_val(rt::s(&msg)),
                }
            }
            rt::throw_val(rt::s("Wrong number of args to macro function"))
        }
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
fn register(forms: &[Form], alias: Option<&str>, path: &Path) -> R<()> {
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
                MACRO_DEFINITIONS.with(|definitions| {
                    let mut definitions = definitions.borrow_mut();
                    let origin = (path.to_path_buf(), f.line);
                    definitions.insert(name.to_string(), origin.clone());
                    if let Some(alias) = alias {
                        definitions.insert(format!("{alias}/{name}"), origin);
                    }
                });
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

// The test shim only changes the outer form. Keep the original body forms so
// an assertion inside a multiline deftest or testing block retains its line.
fn test_body_form(f: &Form, name: &str, parts: &[Form], definition: &Path) -> Option<Form> {
    let workspace = definition.parent()?.parent()?;
    if !definition.ends_with("clojure/test.clj")
        || !workspace.file_name()?.to_str()?.starts_with("clj2rust-repl-")
    {
        return None;
    }
    let at = |k| Form { k, line: f.line, column: f.column };
    let mut items = match name.rsplit('/').next()? {
        "deftest" if matches!(parts.get(1).map(|x| &x.k), Some(K::Sym(_))) => vec![
            at(K::Sym("defn".into())),
            parts[1].clone(),
            at(K::Vector(Vec::new())),
        ],
        "testing" if parts.len() >= 2 => vec![at(K::Sym("do".into()))],
        _ => return None,
    };
    items.extend_from_slice(&parts[2..]);
    Some(at(K::List(items)))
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
                    let preserved = MACRO_DEFINITIONS.with(|definitions| {
                        let definitions = definitions.borrow();
                        let (path, _) = definitions.get(name)?;
                        test_body_form(f, name, xs, path)
                    });
                    if let Some(preserved) = preserved {
                        return expand(&preserved);
                    }
                    let note = MACRO_DEFINITIONS.with(|definitions| {
                        definitions.borrow().get(name).filter(|(path, _)| !path.as_os_str().is_empty()).map(|(path, line)| {
                            format!("macro {name} called at line {}:{}; defined at {}:{line}",
                                    f.line, f.column, path.display())
                        })
                    });
                    if let Some(note) = &note {
                        MACRO_TRACES.with(|traces| traces.borrow_mut().push(MacroTrace {
                            line: f.line, column: f.column, note: note.clone(),
                        }));
                    }
                    let argv: Vec<V> = xs[1..].iter().map(quote_data).collect();
                    return call_catching(&m, &argv, f.line, name)
                        .and_then(|out| value_to_form(&out, f.line, f.column))
                        .and_then(|expanded| expand(&expanded))
                        .map_err(|error| match note {
                            Some(note) => format!("{error}\n  {note}"),
                            None => error,
                        });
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

/// Registers every definition and macro, then expands macro calls in the
/// program. `defmacro` forms are removed from the result. Required
/// namespaces with a source file are linked in first (see link.rs).
pub fn expand_program(forms: Vec<Form>, base_dir: &Path) -> R<Vec<Form>> {
    let roots = link::source_roots(base_dir, link::ns_name(&forms).as_deref());
    Ok(expand_with_locations(forms, roots, None)?.0)
}

#[derive(Clone)]
pub struct MacroTrace {
    pub line: usize,
    pub column: usize,
    pub note: String,
}

pub struct SourceLocation {
    pub file: PathBuf,
    pub namespace: String,
    pub macro_traces: Vec<MacroTrace>,
}

pub fn expand_with_locations(
    forms: Vec<Form>, roots: Vec<PathBuf>, project_input: Option<&Path>,
) -> R<(Vec<Form>, Vec<SourceLocation>)> {
    let main_ns = link::ns_name(&forms);
    let project = project_input.is_some();
    let input = project_input.unwrap_or_else(|| Path::new(""));
    let namespace = main_ns.as_deref().unwrap_or("user");
    let context = |error| project_error(project, input, namespace, error);
    let forms = link::resolve_keywords(&forms).map_err(context)?;
    GLOBALS.with(|g| g.borrow_mut().clear());
    MACROS.with(|m| m.borrow_mut().clear());
    MACRO_DEFINITIONS.with(|m| m.borrow_mut().clear());
    GENSYM_N.with(|n| n.set(0));

    let mut linker = Linker {
        roots,
        project,
        locations: Vec::new(),
        done: HashSet::new(),
        exports: HashMap::new(),
        out: Vec::new(),
    };
    let reqs = link::requires(&forms);
    linker.require_all(&reqs, input, namespace)?;

    register(&forms, None, input).map_err(context)?;
    crate::desugar::start_program(&forms);
    let (expanded, traces) = expand_namespace(&forms).map_err(context)?;
    let map = link::renames(None, &reqs, &linker.exports);
    let mut out = linker.out;
    if project {
        linker.locations.extend(traces.into_iter().map(|macro_traces| SourceLocation {
            file: input.to_path_buf(), namespace: namespace.to_string(), macro_traces,
        }));
    }
    if map.is_empty() {
        out.extend(expanded);
    } else {
        let r = link::Renamer { map: &map, cells: None };
        out.extend(expanded.iter().map(|f| r.form(f, &HashSet::new())));
    }
    Ok((out, linker.locations))
}

fn project_error(project: bool, path: &Path, namespace: &str, error: String) -> String {
    if project {
        format!("{} (namespace {namespace}): {error}", path.display())
    } else {
        error
    }
}

fn expand_namespace(forms: &[Form]) -> R<(Vec<Form>, Vec<Vec<MacroTrace>>)> {
    let mut out = Vec::new();
    let mut origins = Vec::new();
    for f in forms {
        if let K::List(xs) = &f.k {
            if xs.first().and_then(sym_name) == Some("defmacro") {
                continue;
            }
        }
        MACRO_TRACES.with(|traces| traces.borrow_mut().clear());
        splice_top_level(expand(f)?, &mut out);
        let traces = MACRO_TRACES.with(|traces| std::mem::take(&mut *traces.borrow_mut()));
        origins.resize(out.len(), traces);
    }
    Ok((out, origins))
}

struct Linker {
    roots: Vec<PathBuf>,
    project: bool,
    locations: Vec<SourceLocation>,
    /// Namespaces linked or being linked (a cycle is cut there).
    done: HashSet<String>,
    exports: HashMap<String, Vec<String>>,
    out: Vec<Form>,
}

impl Linker {
    fn require_all(&mut self, reqs: &[link::Require], path: &Path, namespace: &str) -> R<()> {
        for r in reqs {
            let lookup = link::find_namespace(&r.lib, &self.roots, self.project)
                .map_err(|error| {
                    if self.project {
                        project_error(true, path, namespace, format!("line {}: {error}", r.line))
                    } else {
                        error
                    }
                })?;
            let Some((source_path, forms)) = lookup else { continue };
            let forms = link::resolve_keywords(&forms).map_err(|error| {
                if self.project {
                    project_error(true, &source_path, &r.lib, error)
                } else {
                    format!("{}: {}", source_path.display(), error)
                }
            })?;
            self.link(&r.lib, &source_path, &forms).map_err(|error| {
                if self.project {
                    format!("{error}\n  required by {namespace} ({}:{})", path.display(), r.line)
                } else {
                    error
                }
            })?;
            // The library's macros, usable as name and alias/name.
            register(&forms, r.alias.as_deref(), &source_path).map_err(|error| project_error(self.project, &source_path, &r.lib, error))?;
        }
        Ok(())
    }

    fn link(&mut self, lib: &str, path: &Path, forms: &[Form]) -> R<()> {
        if !self.done.insert(lib.to_string()) {
            return Ok(());
        }
        let reqs = link::requires(forms);
        self.require_all(&reqs, path, lib)?;
        register(forms, None, path).map_err(|error| project_error(self.project, path, lib, error))?;
        crate::desugar::start_program(forms);
        let in_file = |error| {
            if self.project {
                project_error(true, path, lib, error)
            } else {
                format!("{}: {}", path.display(), error)
            }
        };
        let (expanded, traces) = expand_namespace(forms).map_err(in_file)?;
        let names = link::defined_names(&expanded);
        let map = link::renames(Some((lib, &names)), &reqs, &self.exports);
        let r = link::Renamer { map: &map, cells: None };
        for (f, macro_traces) in expanded.iter().zip(traces) {
            if self.project {
                self.locations.push(SourceLocation {
                    file: path.to_path_buf(), namespace: lib.to_string(), macro_traces,
                });
            }
            let K::List(xs) = &f.k else {
                self.out.push(r.form(f, &HashSet::new()));
                continue;
            };
            if xs.first().and_then(sym_name) == Some("ns") {
                self.out.push(link::library_ns_form(f, &reqs));
            } else {
                self.out.push(r.form(f, &HashSet::new()));
            }
        }
        self.exports.insert(lib.to_string(), names);
        Ok(())
    }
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
