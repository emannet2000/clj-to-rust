//! Built-in macros: forms rewritten into simpler forms before code
//! generation. They live here, inside the macro expander, so the Rust
//! compiler and the self-hosted compiler (which embeds the expander) share
//! them. A user macro with the same name takes precedence.
//!
//! Records, types, protocols, multimethods, reify, lazy seqs, delays and
//! interop rewrite to calls of `rt-*` runtime functions.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use crate::reader::{Form, K};

type R<T> = Result<T, String>;

thread_local! {
    static NS: RefCell<String> = RefCell::new("user".to_string());
    static TYPES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static COUNTER: RefCell<usize> = RefCell::new(0);
    /// Names that refer to clojure.spec.alpha: its aliases and full names.
    static SPEC_NAMES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static ASYNC_NAMES: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// Resets per-program state: the namespace name and the record and type
/// names, which are collected up front so `(Name. ...)` works anywhere.
pub fn start_program(forms: &[Form]) {
    let mut ns = "user".to_string();
    let mut types = HashSet::new();
    for f in forms {
        let K::List(xs) = &f.k else { continue };
        match xs.first().and_then(sym_name) {
            Some("ns") => {
                if let Some(n) = xs.get(1).and_then(sym_name) {
                    ns = n.to_string();
                }
            }
            Some("defrecord") | Some("deftype") => {
                if let Some(n) = xs.get(1).and_then(sym_name) {
                    types.insert(n.to_string());
                }
            }
            _ => {}
        }
    }
    NS.with(|n| *n.borrow_mut() = ns);
    TYPES.with(|t| *t.borrow_mut() = types);
    let mut spec_names: HashSet<String> = SPEC_LIBS.iter().map(|s| s.to_string()).collect();
    let mut async_names = HashMap::new();
    for r in crate::link::requires(forms) {
        if r.lib == "clojure.core.async" {
            for op in ["go", "go-loop", "thread", "alt!", "alt!!"] {
                if let Some(alias) = &r.alias {
                    async_names.insert(format!("{alias}/{op}"), op.to_string());
                }
                if r.refer_all || r.refers.iter().any(|referred| referred == op) {
                    async_names.insert(op.to_string(), op.to_string());
                }
            }
        }
        if SPEC_LIBS.contains(&r.lib.as_str()) {
            if let Some(a) = r.alias {
                spec_names.insert(a);
            }
        }
    }
    SPEC_NAMES.with(|n| *n.borrow_mut() = spec_names);
    ASYNC_NAMES.with(|n| *n.borrow_mut() = async_names);
    COUNTER.with(|c| *c.borrow_mut() = 0);
}

fn async_alt(b: &B, f: &Form, ops: &str, args: &[Form]) -> R<Form> {
    if args.len() % 2 != 0 {
        return err(f, "alt! and alt!! need pairs of port operations and result expressions");
    }
    let result = b.gensym("alt_result");
    let selected = b.gensym("alt_port");
    let mut bindings = Vec::new();
    let mut ports = Vec::new();
    let mut options = Vec::new();
    let mut branches = Vec::new();
    for pair in args.chunks_exact(2) {
        let [source, body] = pair else { unreachable!() };
        if matches!(&source.k, K::Kw(k) if k == "priority" || k == "default") {
            options.extend_from_slice(pair);
            continue;
        }
        let sources = match &source.k {
            K::Vector(sources) => sources.as_slice(),
            _ => std::slice::from_ref(source),
        };
        let mut tests = Vec::new();
        for source in sources {
            let port = b.gensym("alt_channel");
            if let K::Vector(put) = &source.k {
                let [channel, value] = put.as_slice() else { return err(source, "alt put needs a channel and value") };
                let item = b.gensym("alt_value");
                bindings.extend([port.clone(), channel.clone(), item.clone(), value.clone()]);
                ports.push(b.vec(vec![port.clone(), item]));
            } else {
                bindings.extend([port.clone(), source.clone()]);
                ports.push(port.clone());
            }
            tests.push(b.call("=", vec![selected.clone(), port]));
        }
        branches.push(b.call("or", tests));
        let body = match &body.k {
            K::List(parts) if matches!(parts.first().map(|f| &f.k), Some(K::Vector(_))) => {
                let mut inner = vec![b.vec(vec![parts[0].clone(), result.clone()])];
                inner.extend_from_slice(&parts[1..]);
                b.call("let", inner)
            }
            _ => body.clone(),
        };
        branches.push(body);
    }
    let mut selection = vec![b.vec(ports)];
    selection.extend(options);
    bindings.extend([
        result.clone(), b.call(ops, selection),
        selected, b.call("second", vec![result.clone()]),
    ]);
    branches.extend([b.kw("else"), b.call("first", vec![result])]);
    Ok(b.call("let", vec![b.vec(bindings), b.call("cond", branches)]))
}

fn sym_name(f: &Form) -> Option<&str> {
    match &f.k {
        K::Sym(s) => Some(s.as_str()),
        _ => None,
    }
}

fn err<T>(f: &Form, msg: impl AsRef<str>) -> R<T> {
    Err(format!("line {}: {}", f.line, msg.as_ref()))
}

struct B<'a> {
    at: &'a Form,
}

impl B<'_> {
    fn mk(&self, k: K) -> Form {
        Form { k, line: self.at.line, column: self.at.column }
    }
    fn sym(&self, s: &str) -> Form {
        self.mk(K::Sym(s.to_string()))
    }
    fn str(&self, s: &str) -> Form {
        self.mk(K::Str(s.to_string()))
    }
    fn kw(&self, s: &str) -> Form {
        self.mk(K::Kw(s.to_string()))
    }
    fn list(&self, xs: Vec<Form>) -> Form {
        self.mk(K::List(xs))
    }
    fn vec(&self, xs: Vec<Form>) -> Form {
        self.mk(K::Vector(xs))
    }
    fn call(&self, head: &str, args: Vec<Form>) -> Form {
        let mut xs = vec![self.sym(head)];
        xs.extend(args);
        self.list(xs)
    }
    fn gensym(&self, base: &str) -> Form {
        let n = COUNTER.with(|c| {
            *c.borrow_mut() += 1;
            *c.borrow()
        });
        self.sym(&format!("{}__d{}", base, n))
    }
}

fn ns() -> String {
    NS.with(|n| n.borrow().clone())
}

const SPEC_LIBS: &[&str] = &["clojure.spec.alpha", "cljs.spec.alpha"];

/// The operation of a clojure.spec.alpha call (`s/and` -> "and").
fn spec_op_name(name: &str) -> Option<&str> {
    let (ns, op) = name.split_once('/')?;
    SPEC_NAMES.with(|n| n.borrow().contains(ns)).then_some(op)
}

/// Which arguments of a spec operation are specs, so predicates there are
/// wrapped with their source form.
fn spec_pred_args(op: &str, n: usize) -> Vec<usize> {
    match op {
        "and" | "merge" | "tuple" | "&" => (0..n).collect(),
        "or" | "alt" | "cat" | "fspec" => (1..n).step_by(2).collect(),
        "nilable" | "*" | "+" | "?" | "spec" | "coll-of" | "every" | "valid?" | "conform" | "unform" | "explain"
        | "explain-str" | "explain-data" | "assert" | "gen" | "exercise" | "form" | "describe" | "with-gen" => vec![0],
        "map-of" | "every-kv" | "conformer" => vec![0, 1],
        "def" => vec![1],
        _ => Vec::new(),
    }
}

/// `p` as `(rt-spec-pred 'p p)`, unless it is a keyword, a literal, a spec
/// operation or already wrapped.
fn spec_pred(b: &B, p: &Form) -> Option<Form> {
    match &p.k {
        K::Kw(_) | K::Str(_) | K::Int(_) | K::Float(_) | K::Nil | K::Bool(_) => None,
        K::List(xs) => match xs.first().and_then(sym_name) {
            Some("rt-spec-pred") => None,
            Some(h) if spec_op_name(h).is_some() => None,
            _ => Some(b.call("rt-spec-pred", vec![b.list(vec![b.sym("quote"), p.clone()]), p.clone()])),
        },
        K::FnLit(body) => {
            let mut shown = crate::syntax::fn_literal_form(p, body);
            // #(f % x) is shown as (fn [%] (f % x)).
            if let K::List(parts) = &shown.k {
                if matches!(&parts[1].k, K::Vector(ps) if ps.len() == 1) {
                    shown = rename_sym(&shown, "%1", "%");
                }
            }
            Some(b.call("rt-spec-pred", vec![b.list(vec![b.sym("quote"), shown]), p.clone()]))
        }
        _ => Some(b.call("rt-spec-pred", vec![b.list(vec![b.sym("quote"), p.clone()]), p.clone()])),
    }
}

fn rename_sym(f: &Form, from: &str, to: &str) -> Form {
    let k = match &f.k {
        K::Sym(s) if s == from => K::Sym(to.to_string()),
        K::List(xs) => K::List(xs.iter().map(|x| rename_sym(x, from, to)).collect()),
        K::Vector(xs) => K::Vector(xs.iter().map(|x| rename_sym(x, from, to)).collect()),
        K::Map(xs) => K::Map(xs.iter().map(|x| rename_sym(x, from, to)).collect()),
        K::Set(xs) => K::Set(xs.iter().map(|x| rename_sym(x, from, to)).collect()),
        other => other.clone(),
    };
    Form { k, line: f.line, column: f.column }
}

/// Spec calls with their predicates' source forms; (s/fdef f ...) passes the
/// function itself.
fn spec_call(b: &B, f: &Form, name: &str, op: &str, args: &[Form]) -> R<Option<Form>> {
    if op == "assert" {
        let [spec, value] = args else { return err(f, "spec assert needs a spec and a value") };
        let (prefix, _) = name.split_once('/').unwrap();
        let spec = spec_pred(b, spec).unwrap_or_else(|| spec.clone());
        return Ok(Some(b.call("if", vec![
            b.call(&format!("{prefix}/check-asserts?"), Vec::new()),
            b.call(&format!("{prefix}/assert*"), vec![spec, value.clone()]),
            value.clone(),
        ])));
    }
    if op == "multi-spec" {
        let [multi, retag] = args else { return err(f, "multi-spec needs a multimethod and a retag") };
        return Ok(Some(b.call("rt-spec-multi-spec", vec![
            b.call("quote", vec![multi.clone()]), multi.clone(),
            retag.clone(), b.call("quote", vec![retag.clone()]),
        ])));
    }
    if matches!(op, "keys" | "keys*") {
        let mut out = vec![b.sym(name)];
        let mut changed = false;
        for pair in args.chunks(2) {
            out.push(pair[0].clone());
            if let Some(value) = pair.get(1) {
                let is_requirement = matches!(&pair[0].k, K::Kw(k) if k == "req" || k == "req-un");
                if is_requirement && matches!(&value.k, K::Vector(items)
                    if items.iter().any(|item| matches!(item.k, K::List(_))))
                {
                    out.push(b.call("quote", vec![value.clone()]));
                    changed = true;
                } else {
                    out.push(value.clone());
                }
            }
        }
        return Ok(changed.then(|| b.list(out)));
    }
    if op == "fdef" {
        let Some(fname) = args.first() else { return err(f, "fdef needs a function name") };
        let mut call = vec![b.list(vec![b.sym("quote"), fname.clone()]), fname.clone()];
        for pair in args[1..].chunks(2) {
            call.push(pair[0].clone());
            if let Some(v) = pair.get(1) {
                call.push(spec_pred(b, v).unwrap_or_else(|| v.clone()));
            }
        }
        return Ok(Some(b.call("rt-spec-fdef", call)));
    }
    let wrap = spec_pred_args(op, args.len());
    let mut changed = false;
    let mut out = vec![b.sym(name)];
    for (i, a) in args.iter().enumerate() {
        match wrap.contains(&i).then(|| spec_pred(b, a)).flatten() {
            Some(w) => {
                changed = true;
                out.push(w);
            }
            None => out.push(a.clone()),
        }
    }
    Ok(changed.then(|| b.list(out)))
}

/// Rewrites a built-in macro call; None when `name` is not one.
pub fn builtin(f: &Form, name: &str, xs: &[Form]) -> R<Option<Form>> {
    let b = B { at: f };
    let args = &xs[1..];
    let async_op = name.strip_prefix("clojure.core.async/").map(str::to_string)
        .or_else(|| ASYNC_NAMES.with(|names| names.borrow().get(name).cloned()));
    match async_op.as_deref() {
        Some("alt!") => return async_alt(&b, f, "clojure.core.async/alts!", args).map(Some),
        Some("alt!!") => return async_alt(&b, f, "clojure.core.async/alts!!", args).map(Some),
        _ => {}
    }
    let body = match async_op.as_deref() {
        Some("go" | "thread") => Some(args.to_vec()),
        Some("go-loop") => Some(vec![b.call("loop", args.to_vec())]),
        _ => None,
    };
    if let Some(body) = body {
        let mut closure = vec![b.sym("fn"), b.vec(Vec::new())];
        closure.extend(body);
        return Ok(Some(b.call("clojure.core.async/thread-call", vec![b.list(closure)])));
    }
    if let Some(op) = spec_op_name(name) {
        return spec_call(&b, f, name, op, args);
    }
    let out = match name {
        "letfn" => letfn(&b, f, args)?,
        "for" => for_form(&b, f, args)?,
        "while" => {
            let Some(test) = args.first() else { return err(f, "while needs a test") };
            let mut body = vec![b.sym("when"), test.clone()];
            body.extend(args[1..].iter().cloned());
            body.push(b.list(vec![b.sym("recur")]));
            b.list(vec![b.sym("loop"), b.vec(vec![]), b.list(body)])
        }
        "doto" => {
            let Some(x) = args.first() else { return err(f, "doto needs a value") };
            let g = b.gensym("doto");
            let mut body = vec![b.sym("let"), b.vec(vec![g.clone(), x.clone()])];
            for step in &args[1..] {
                body.push(thread_into(&b, step, g.clone(), true));
            }
            body.push(g);
            b.list(body)
        }
        "lazy-seq" => b.call("rt-lazy-seq", vec![thunk(&b, args)]),
        "delay" => b.call("rt-delay", vec![thunk(&b, args)]),
        "future" => b.call("rt-future", vec![thunk(&b, args)]),
        "dosync" => b.call("rt-dosync", vec![thunk(&b, args)]),
        "sync" if !args.is_empty() => b.call("rt-dosync", vec![thunk(&b, &args[1..])]),
        "io!" => {
            let (message, body) = match args.first().map(|f| &f.k) {
                Some(K::Str(message)) => (message.as_str(), &args[1..]),
                _ => ("I/O in transaction", args),
            };
            b.call("rt-io", vec![b.str(message), thunk(&b, body)])
        }
        "time" => b.call("do", args.to_vec()),
        "pvalues" => b.call("pcalls", args.iter().map(|x| thunk(&b, std::slice::from_ref(x))).collect()),
        "with-open" => {
            let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
                return err(f, "with-open needs a binding vector");
            };
            if bs.len() % 2 != 0 {
                return err(f, "with-open needs an even number of binding forms");
            }
            let mut body = b.call("do", args[1..].to_vec());
            for pair in bs.chunks(2).rev() {
                let close = b.call("finally", vec![b.call(".close", vec![pair[0].clone()])]);
                body = b.list(vec![
                    b.sym("let"),
                    b.vec(vec![pair[0].clone(), pair[1].clone()]),
                    b.call("try", vec![body, close]),
                ]);
            }
            body
        }
        "locking" => {
            let Some(x) = args.first() else { return err(f, "locking needs a value") };
            b.call("rt-locking", vec![x.clone(), thunk(&b, &args[1..])])
        }
        "assert" => {
            let Some(test) = args.first() else { return err(f, "assert needs a test") };
            let msg = match args.get(1) {
                Some(m) => b.call("str", vec![b.str("Assert failed: "), m.clone()]),
                None => b.str("Assert failed"),
            };
            b.call(
                "when-not",
                vec![test.clone(), b.call("throw", vec![b.call("ex-info", vec![msg, b.mk(K::Map(vec![]))])])],
            )
        }
        "if-some" | "when-some" => {
            let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
                return err(f, format!("{} needs a binding vector", name));
            };
            if bs.len() != 2 {
                return err(f, format!("{} takes one binding", name));
            }
            let g = b.gensym("some");
            let then = b.list(
                [b.sym("let"), b.vec(vec![bs[0].clone(), g.clone()])]
                    .into_iter()
                    .chain(if name == "if-some" { args.get(1).cloned().into_iter().collect::<Vec<_>>() } else { args[1..].to_vec() })
                    .collect(),
            );
            let els = if name == "if-some" { args.get(2).cloned().unwrap_or(b.mk(K::Nil)) } else { b.mk(K::Nil) };
            b.list(vec![
                b.sym("let"),
                b.vec(vec![g.clone(), bs[1].clone()]),
                b.list(vec![b.sym("if"), b.call("nil?", vec![g]), els, then]),
            ])
        }
        "when-first" => {
            let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
                return err(f, "when-first needs a binding vector");
            };
            if bs.len() != 2 {
                return err(f, "when-first takes one binding");
            }
            let g = b.gensym("xs");
            let mut inner = vec![b.sym("let"), b.vec(vec![bs[0].clone(), b.call("first", vec![g.clone()])])];
            inner.extend(args[1..].iter().cloned());
            b.list(vec![
                b.sym("let"),
                b.vec(vec![g.clone(), b.call("seq", vec![bs[1].clone()])]),
                b.call("when", vec![g, b.list(inner)]),
            ])
        }
        "cond->" | "cond->>" => {
            let Some(x) = args.first() else { return err(f, format!("{} needs a value", name)) };
            if (args.len() - 1) % 2 != 0 {
                return err(f, format!("{} needs test/form pairs", name));
            }
            let g = b.gensym("cond");
            let mut bindings = vec![g.clone(), x.clone()];
            for pair in args[1..].chunks(2) {
                let step = thread_into(&b, &pair[1], g.clone(), name == "cond->");
                bindings.push(g.clone());
                bindings.push(b.list(vec![b.sym("if"), pair[0].clone(), step, g.clone()]));
            }
            b.list(vec![b.sym("let"), b.vec(bindings), g])
        }
        "some->" | "some->>" => {
            let Some(x) = args.first() else { return err(f, format!("{} needs a value", name)) };
            let g = b.gensym("some");
            let mut bindings = vec![g.clone(), x.clone()];
            for step in &args[1..] {
                let next = thread_into(&b, step, g.clone(), name == "some->");
                bindings.push(g.clone());
                bindings.push(b.list(vec![b.sym("if"), b.call("nil?", vec![g.clone()]), b.mk(K::Nil), next]));
            }
            b.list(vec![b.sym("let"), b.vec(bindings), g])
        }
        "as->" => {
            if args.len() < 2 {
                return err(f, "as-> needs a value and a name");
            }
            let mut bindings = vec![args[1].clone(), args[0].clone()];
            for step in &args[2..] {
                bindings.push(args[1].clone());
                bindings.push(step.clone());
            }
            b.list(vec![b.sym("let"), b.vec(bindings), args[1].clone()])
        }
        "condp" => {
            if args.len() < 2 {
                return err(f, "condp needs a predicate and a value");
            }
            let (pred, expr) = (args[0].clone(), args[1].clone());
            let gv = b.gensym("v");
            let gp = b.gensym("pred");
            let clauses = &args[2..];
            let mut chain = if clauses.len() % 2 == 1 {
                clauses[clauses.len() - 1].clone()
            } else {
                b.call("throw", vec![b.call("ex-info", vec![b.str("No matching clause"), b.mk(K::Map(vec![]))])])
            };
            for pair in clauses[..clauses.len() - clauses.len() % 2].chunks(2).rev() {
                let test = b.list(vec![gp.clone(), pair[0].clone(), gv.clone()]);
                chain = b.list(vec![b.sym("if"), test, pair[1].clone(), chain]);
            }
            b.list(vec![b.sym("let"), b.vec(vec![gp, pred, gv, expr]), chain])
        }
        "defprotocol" | "definterface" => defprotocol(&b, f, args)?,
        "defrecord" | "deftype" => defrecord(&b, f, name == "defrecord", args)?,
        "extend-type" => {
            let Some(t) = args.first() else { return err(f, "extend-type needs a type") };
            let mut out = vec![b.sym("do")];
            out.extend(extend_methods(&b, &type_name(t), &args[1..], None)?);
            b.list(out)
        }
        "extend-protocol" => {
            let mut out = vec![b.sym("do")];
            let mut i = 1;
            while i < args.len() {
                let t = type_name(&args[i]);
                let mut j = i + 1;
                while j < args.len() && matches!(args[j].k, K::List(_)) {
                    j += 1;
                }
                out.extend(extend_methods(&b, &t, &args[i + 1..j], None)?);
                i = j;
            }
            b.list(out)
        }
        // (extend Type Proto {:m f ...} Proto2 {...})
        "extend" => {
            let Some(t) = args.first() else { return err(f, "extend needs a type") };
            let mut out = vec![b.sym("do")];
            for pair in args[1..].chunks(2) {
                if let Some(m) = pair.get(1) {
                    out.push(b.call("rt-extend-map!", vec![b.str(&type_name(t)), m.clone()]));
                }
            }
            b.list(out)
        }
        // (set! (.-field obj) v) and (set! (. obj -field) v); a deftype
        // method's own fields are handled in method_fn.
        "set!" if args.len() == 2 => {
            let target = match &args[0].k {
                K::List(parts) => match parts.first().and_then(sym_name) {
                    Some(m) if m.starts_with(".-") && parts.len() == 2 => Some((parts[1].clone(), &m[2..])),
                    Some(".") if parts.len() == 3 => match sym_name(&parts[2]) {
                        Some(fld) => Some((parts[1].clone(), fld.trim_start_matches('-'))),
                        None => None,
                    },
                    _ => None,
                },
                _ => None,
            };
            match target {
                Some((obj, fld)) => b.call("rt-set-field!", vec![obj, b.kw(fld), args[1].clone()]),
                None => return err(f, "set! target must be a deftype field or (.-field obj)"),
            }
        }
        "reify" => {
            let mut pairs = Vec::new();
            for (method, clauses) in group_methods(args)? {
                pairs.push(b.str(&method));
                pairs.push(method_fn(&b, &clauses, None));
            }
            b.call("rt-reify", vec![b.vec(pairs)])
        }
        "defmulti" => {
            let Some(n) = args.first().and_then(sym_name) else { return err(f, "defmulti needs a name") };
            let mut rest = &args[1..];
            if matches!(rest.first().map(|x| &x.k), Some(K::Str(_))) {
                rest = &rest[1..];
            }
            if matches!(rest.first().map(|x| &x.k), Some(K::Map(_))) {
                rest = &rest[1..];
            }
            let Some(dispatch) = rest.first() else { return err(f, "defmulti needs a dispatch function") };
            let mut default = b.kw("default");
            for opt in rest[1..].chunks(2) {
                if matches!(&opt[0].k, K::Kw(k) if k == "default") && opt.len() == 2 {
                    default = opt[1].clone();
                }
            }
            let qualified = format!("{}/{}", ns(), n);
            b.list(vec![
                b.sym("def"),
                b.sym(n),
                b.call("rt-multi", vec![b.str(&qualified), dispatch.clone(), default]),
            ])
        }
        "defmethod" => {
            let Some(n) = args.first().and_then(sym_name) else { return err(f, "defmethod needs a name") };
            if args.len() < 3 {
                return err(f, "defmethod needs a dispatch value and a body");
            }
            let qualified = format!("{}/{}", ns(), n);
            let mut fn_form = vec![b.sym("fn")];
            fn_form.extend(args[2..].iter().cloned());
            b.call("rt-defmethod!", vec![b.str(&qualified), args[1].clone(), b.list(fn_form)])
        }
        "try" => match try_form(&b, args)? {
            Some(x) => x,
            None => return Ok(None),
        },
        ".." => {
            let Some(mut cur) = args.first().cloned() else { return err(f, ".. needs a target") };
            for step in &args[1..] {
                let (m, rest) = match &step.k {
                    K::List(parts) if !parts.is_empty() => (parts[0].clone(), parts[1..].to_vec()),
                    _ => (step.clone(), Vec::new()),
                };
                let Some(m) = sym_name(&m) else { return err(step, ".. expects method names") };
                let mut call = vec![b.sym(&format!(".{}", m)), cur];
                call.extend(rest);
                cur = b.list(call);
            }
            cur
        }
        "new" => {
            let Some(class) = args.first().and_then(sym_name) else { return err(f, "new needs a class") };
            constructor(&b, f, class, &args[1..])?
        }
        _ if name.len() > 1 && name.starts_with('.') && name != ".." => {
            let Some(target) = args.first() else { return err(f, format!("{} needs a target", name)) };
            let mut call = vec![b.str(&name[1..]), target.clone()];
            call.extend(args[1..].iter().cloned());
            b.call("rt-invoke", call)
        }
        _ if name.len() > 1 && name.ends_with('.') => constructor(&b, f, &name[..name.len() - 1], args)?,
        _ if is_static_member(name) => {
            let mut call = vec![b.str(name)];
            call.extend(args.iter().cloned());
            b.call("rt-static", call)
        }
        _ => return Ok(None),
    };
    Ok(Some(out))
}

/// A `Class/FIELD` or `alias/Enum.value` symbol used as a value.
pub fn builtin_symbol(f: &Form, name: &str) -> Option<Form> {
    let member = match name.split_once('/') {
        Some((_, m)) => m,
        None => return None,
    };
    let enum_value = member.starts_with(|c: char| c.is_ascii_uppercase()) && member.contains('.');
    if !(is_static_member(name) || enum_value) || name.ends_with('.') {
        return None;
    }
    let b = B { at: f };
    Some(b.call("rt-static-field", vec![b.str(name)]))
}

/// `Class/member`, as opposed to `alias/name`.
fn is_static_member(name: &str) -> bool {
    match name.split_once('/') {
        Some((class, member)) => {
            !member.is_empty() && class.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        }
        None => false,
    }
}

fn constructor(b: &B, f: &Form, class: &str, args: &[Form]) -> R<Form> {
    if TYPES.with(|t| t.borrow().contains(class)) {
        return Ok(b.call(&format!("->{}", class), args.to_vec()));
    }
    let short = class.rsplit(['.', '/']).next().unwrap_or(class);
    let known = short.ends_with("Exception")
        || short.ends_with("Error")
        || matches!(
            short,
            "Throwable" | "ExceptionInfo" | "StringBuffer" | "StringBuilder" | "Date"
                | "Random" | "ArrayList" | "LinkedList" | "Vector" | "ArrayDeque" | "HashMap" | "LinkedHashMap"
                | "TreeMap" | "HashSet" | "LinkedHashSet" | "TreeSet" | "Object" | "Pattern"
        );
    if !known {
        return err(f, format!("interop constructor '{}.' is not supported", class));
    }
    let mut call = vec![b.str(short)];
    call.extend(args.iter().cloned());
    Ok(b.call("rt-new", call))
}

fn thunk(b: &B, body: &[Form]) -> Form {
    let mut xs = vec![b.sym("fn"), b.vec(vec![])];
    xs.extend(body.iter().cloned());
    b.list(xs)
}

/// `step` with `x` threaded in first (`->`) or last (`->>`).
fn thread_into(b: &B, step: &Form, x: Form, first: bool) -> Form {
    match &step.k {
        K::List(parts) if !parts.is_empty() => {
            let mut items = parts.clone();
            if first {
                items.insert(1, x);
            } else {
                items.push(x);
            }
            Form { k: K::List(items), line: step.line, column: step.column }
        }
        _ => b.list(vec![step.clone(), x]),
    }
}

/// `(letfn [(f [x] ...) ...] body)`: each function is reached through a cell
/// so the functions can call each other and themselves.
fn letfn(b: &B, f: &Form, args: &[Form]) -> R<Form> {
    let Some(K::Vector(specs)) = args.first().map(|x| &x.k) else {
        return err(f, "letfn needs a vector of function specs");
    };
    let mut bindings = Vec::new();
    let mut inits = Vec::new();
    for spec in specs {
        let K::List(parts) = &spec.k else { return err(spec, "letfn spec must be a list") };
        let Some(name) = parts.first().and_then(sym_name) else { return err(spec, "letfn spec needs a name") };
        let cell = b.gensym(&format!("{}_cell", name));
        let a = b.gensym("args");
        bindings.push(cell.clone());
        bindings.push(b.call("volatile!", vec![b.mk(K::Nil)]));
        bindings.push(b.sym(name));
        bindings.push(b.list(vec![
            b.sym("fn"),
            b.vec(vec![b.sym("&"), a.clone()]),
            b.call("apply", vec![b.call("deref", vec![cell.clone()]), a]),
        ]));
        let mut fn_form = vec![b.sym("fn")];
        fn_form.extend(parts[1..].iter().cloned());
        inits.push(b.call("vreset!", vec![cell, b.list(fn_form)]));
    }
    let mut out = vec![b.sym("let"), b.vec(bindings)];
    out.extend(inits);
    out.extend(args[1..].iter().cloned());
    Ok(b.list(out))
}

/// `(for [x xs :let [..] :when t :while t] body)` as nested `mapcat`s.
fn for_form(b: &B, f: &Form, args: &[Form]) -> R<Form> {
    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
        return err(f, "for needs a binding vector");
    };
    if bs.len() % 2 != 0 {
        return err(f, "for needs an even number of binding forms");
    }
    let body = match args.len() {
        2 => args[1].clone(),
        _ => b.call("do", args[1..].to_vec()),
    };
    // (pattern, coll, modifiers)
    let mut groups: Vec<(Form, Form, Vec<(String, Form)>)> = Vec::new();
    for pair in bs.chunks(2) {
        match &pair[0].k {
            K::Kw(k) => {
                let Some(g) = groups.last_mut() else { return err(&pair[0], "for modifier before a binding") };
                if !matches!(k.as_str(), "let" | "when" | "while") {
                    return err(&pair[0], format!("for modifier :{} is not supported", k));
                }
                g.2.push((k.clone(), pair[1].clone()));
            }
            _ => groups.push((pair[0].clone(), pair[1].clone(), Vec::new())),
        }
    }
    let mut result = b.call("list", vec![body]);
    for (pat, coll, mods) in groups.into_iter().rev() {
        let mut coll = coll;
        for (k, x) in mods.iter().rev() {
            result = match k.as_str() {
                "let" => b.list(vec![b.sym("let"), x.clone(), result]),
                "when" => b.list(vec![b.sym("if"), x.clone(), result, b.call("list", vec![])]),
                _ => result,
            };
        }
        // :while stops the iteration of its binding.
        for (k, x) in &mods {
            if k == "while" {
                let lets: Vec<Form> = mods
                    .iter()
                    .take_while(|(k2, _)| k2 != "while")
                    .filter(|(k2, _)| k2 == "let")
                    .map(|(_, v)| v.clone())
                    .collect();
                let mut test = x.clone();
                for l in lets.into_iter().rev() {
                    test = b.list(vec![b.sym("let"), l, test]);
                }
                coll = b.call("take-while", vec![b.list(vec![b.sym("fn"), b.vec(vec![pat.clone()]), test]), coll]);
            }
        }
        result = b.call("mapcat", vec![b.list(vec![b.sym("fn"), b.vec(vec![pat]), result]), coll]);
    }
    Ok(result)
}

fn defprotocol(b: &B, f: &Form, args: &[Form]) -> R<Form> {
    let Some(name) = args.first().and_then(sym_name) else { return err(f, "defprotocol needs a name") };
    let mut methods = Vec::new();
    for spec in &args[1..] {
        if let K::List(parts) = &spec.k {
            if let Some(m) = parts.first().and_then(sym_name) {
                methods.push(m.to_string());
            }
        }
    }
    let mut out = vec![b.sym("do")];
    out.push(b.list(vec![
        b.sym("def"),
        b.sym(name),
        b.call("rt-protocol", vec![b.str(name), b.vec(methods.iter().map(|m| b.str(m)).collect())]),
    ]));
    for m in &methods {
        let a = b.gensym("args");
        out.push(b.list(vec![
            b.sym("defn"),
            b.sym(m),
            b.vec(vec![b.sym("&"), a.clone()]),
            b.call("rt-dispatch", vec![b.str(name), b.str(m), a]),
        ]));
    }
    Ok(b.list(out))
}

fn defrecord(b: &B, f: &Form, record: bool, args: &[Form]) -> R<Form> {
    let Some(name) = args.first().and_then(sym_name) else { return err(f, "defrecord needs a name") };
    let Some(K::Vector(fields)) = args.get(1).map(|x| &x.k) else {
        return err(f, "defrecord needs a field vector");
    };
    let fields: Vec<String> = fields.iter().filter_map(sym_name).map(String::from).collect();
    let class = format!("{}.{}", ns(), name);
    let basis = b.vec(fields.iter().map(|x| b.kw(x)).collect());
    let ctor = if record { "rt-record" } else { "rt-deftype" };
    let mut out = vec![b.sym("do")];
    out.push(b.list(vec![b.sym("def"), b.sym(name), b.str(&class)]));
    out.push(b.list(vec![
        b.sym("defn"),
        b.sym(&format!("->{}", name)),
        b.vec(fields.iter().map(|x| b.sym(x)).collect()),
        b.call(ctor, vec![b.str(&class), basis.clone(), b.vec(fields.iter().map(|x| b.sym(x)).collect())]),
    ]));
    if record {
        let m = b.gensym("m");
        out.push(b.list(vec![
            b.sym("defn"),
            b.sym(&format!("map->{}", name)),
            b.vec(vec![m.clone()]),
            b.call(ctor, vec![b.str(&class), basis, m]),
        ]));
    }
    out.extend(extend_methods(b, &class, &args[2..], Some((&fields, !record)))?);
    Ok(b.list(out))
}

/// The name a type is registered under: `nil`, `String`, `ns.Rect`, ...
fn type_name(t: &Form) -> String {
    match &t.k {
        K::Nil => "nil".to_string(),
        K::Sym(s) => {
            let s = s.rsplit('/').next().unwrap_or(s);
            if TYPES.with(|ts| ts.borrow().contains(s)) {
                format!("{}.{}", ns(), s)
            } else {
                s.rsplit('.').next().unwrap_or(s).to_string()
            }
        }
        K::Kw(k) => k.clone(),
        _ => "Object".to_string(),
    }
}

/// Method lists grouped by name, in order: [(name, [(params, body)])].
fn group_methods(specs: &[Form]) -> R<Vec<(String, Vec<(Vec<Form>, Vec<Form>)>)>> {
    let mut out: Vec<(String, Vec<(Vec<Form>, Vec<Form>)>)> = Vec::new();
    for spec in specs {
        let K::List(parts) = &spec.k else { continue }; // protocol names
        let Some(m) = parts.first().and_then(sym_name) else { return err(spec, "method needs a name") };
        let mut clauses = Vec::new();
        match parts.get(1).map(|x| &x.k) {
            Some(K::Vector(params)) => clauses.push((params.clone(), parts[2..].to_vec())),
            Some(K::List(_)) => {
                for c in &parts[1..] {
                    let K::List(cp) = &c.k else { return err(c, "expected an arity clause") };
                    let Some(K::Vector(params)) = cp.first().map(|x| &x.k) else {
                        return err(c, "arity clause needs a parameter vector");
                    };
                    clauses.push((params.clone(), cp[1..].to_vec()));
                }
            }
            _ => return err(spec, "method needs a parameter vector"),
        }
        match out.iter_mut().find(|(n, _)| n == m) {
            Some((_, cs)) => cs.extend(clauses),
            None => out.push((m.to_string(), clauses)),
        }
    }
    Ok(out)
}

/// A multi-arity `fn` for one method. With `fields`, the record's fields are
/// bound from the first argument before the parameters; a deftype's fields
/// (`mutable`) are read from their cells, so `(set! field v)` works.
fn method_fn(b: &B, clauses: &[(Vec<Form>, Vec<Form>)], fields: Option<(&[String], bool)>) -> Form {
    let mut out = vec![b.sym("fn")];
    for (params, body) in clauses {
        let clause = match fields {
            None => {
                let mut c = vec![b.vec(params.clone())];
                c.extend(body.iter().cloned());
                b.list(c)
            }
            Some((fields, mutable)) => {
                let gs: Vec<Form> = params.iter().map(|_| b.gensym("p")).collect();
                let mut field_binds = Vec::new();
                let mut cells = HashMap::new();
                if let Some(this) = gs.first() {
                    for fld in fields {
                        if mutable {
                            let cell = b.gensym(&format!("{}-cell", fld));
                            field_binds.push(cell.clone());
                            field_binds.push(b.call("rt-field-cell", vec![this.clone(), b.kw(fld)]));
                            cells.insert(fld.clone(), cell);
                        } else {
                            field_binds.push(b.sym(fld));
                            field_binds.push(b.call("get", vec![this.clone(), b.kw(fld)]));
                        }
                    }
                }
                let mut param_binds = Vec::new();
                for (p, g) in params.iter().zip(gs.iter()) {
                    param_binds.push(p.clone());
                    param_binds.push(g.clone());
                }
                let mut inner = vec![b.sym("let"), b.vec(param_binds)];
                inner.extend(body.iter().cloned());
                let mut inner = b.list(inner);
                if mutable {
                    let no_renames = HashMap::new();
                    let r = crate::link::Renamer { map: &no_renames, cells: Some(&cells) };
                    inner = r.form(&inner, &Default::default());
                }
                b.list(vec![b.vec(gs), b.list(vec![b.sym("let"), b.vec(field_binds), inner])])
            }
        };
        out.push(clause);
    }
    b.list(out)
}

fn extend_methods(b: &B, type_key: &str, specs: &[Form], fields: Option<(&[String], bool)>) -> R<Vec<Form>> {
    let mut out = Vec::new();
    for (method, clauses) in group_methods(specs)? {
        out.push(b.call("rt-extend!", vec![b.str(type_key), b.str(&method), method_fn(b, &clauses, fields)]));
    }
    Ok(out)
}

/// Is `(catch X ...)` typed? `(catch e body)` is not.
fn typed_catch(x: &Form) -> bool {
    match &x.k {
        K::Kw(_) => true,
        K::Sym(s) => {
            s.starts_with(|c: char| c.is_ascii_uppercase())
                || s.contains('.')
                || s.contains('/')
                || s == "dynamic"
                || s == "default"
        }
        _ => false,
    }
}

const CATCH_ALL: &[&str] = &[":default", "default", "Object", "Throwable", "Exception", "Error", "dynamic", "js/Error"];

/// Several catch clauses, typed catches that do not catch everything, and
/// untyped catches become one catch-all clause that tests the type.
fn try_form(b: &B, args: &[Form]) -> R<Option<Form>> {
    let mut body = Vec::new();
    let mut catches: Vec<(String, Form, Vec<Form>)> = Vec::new();
    let mut finally = None;
    for a in args {
        match &a.k {
            K::List(xs) if xs.first().and_then(sym_name) == Some("catch") => {
                if xs.len() < 2 {
                    return err(a, "catch needs a binding");
                }
                if typed_catch(&xs[1]) && xs.len() >= 3 {
                    let t = match &xs[1].k {
                        K::Kw(k) => format!(":{}", k),
                        K::Sym(s) => s.clone(),
                        _ => unreachable!(),
                    };
                    catches.push((t, xs[2].clone(), xs[3..].to_vec()));
                } else {
                    catches.push((":untyped".to_string(), xs[1].clone(), xs[2..].to_vec()));
                }
            }
            K::List(xs) if xs.first().and_then(sym_name) == Some("finally") => finally = Some(a.clone()),
            _ => body.push(a.clone()),
        }
    }
    let simple = catches.len() <= 1
        && catches.iter().all(|(t, _, _)| CATCH_ALL.contains(&t.as_str()));
    if simple {
        return Ok(None);
    }
    let g = b.gensym("ex");
    let mut chain = b.call("throw", vec![g.clone()]);
    for (t, bind, handler) in catches.iter().rev() {
        let mut let_form = vec![b.sym("let"), b.vec(vec![bind.clone(), g.clone()])];
        let_form.extend(handler.iter().cloned());
        let handler = b.list(let_form);
        chain = if t == ":untyped" || CATCH_ALL.contains(&t.as_str()) {
            handler
        } else {
            b.list(vec![b.sym("if"), b.call("rt-catches?", vec![g.clone(), b.str(t)]), handler, chain])
        };
    }
    let mut out = vec![b.sym("try")];
    out.extend(body);
    out.push(b.list(vec![b.sym("catch"), b.kw("default"), g, chain]));
    out.extend(finally);
    Ok(Some(b.list(out)))
}
