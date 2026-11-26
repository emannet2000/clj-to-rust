(ns selfhost
  "The self-hosted cljd2rust: a ClojureDart -> Rust transpiler written in the
  portable Clojure subset that cljd2rust itself compiles."
  (:require [cljd.string :as str]))
(def runtime-source "// ---------------------------------------------------------------------------\n// cljd2rust runtime. This file is embedded verbatim at the top of every\n// generated program, so it must not refer to anything outside itself.\n// Functions named c_*, str_* and math_* are the callable core library; the\n// transpiler discovers them by scanning this file (see build.rs).\n// ---------------------------------------------------------------------------\n\nuse std::borrow::Cow;\nuse std::cell::RefCell;\nuse std::cmp::Ordering;\nuse std::io::Write;\nuse std::panic::{self, AssertUnwindSafe};\nuse std::rc::Rc;\n\n#[derive(Clone)]\npub enum V {\n    Nil,\n    Bool(bool),\n    Int(i64),\n    Float(f64),\n    Char(char),\n    Str(Rc<str>),\n    Kw(Rc<str>),\n    Sym(Rc<str>),\n    Vector(Rc<Vec<V>>),\n    List(Rc<Vec<V>>),\n    Map(Rc<Vec<(V, V)>>),\n    Set(Rc<Vec<V>>),\n    Fn(Rc<dyn Fn(&[V]) -> V>),\n    Atom(Rc<RefCell<V>>),\n    Lazy(Rc<LazySeq>),\n    Obj(Rc<Obj>),\n}\n\n// A lazy sequence: an unrealized step or its cached result, where a step is\n// None (empty) or Some((first, rest)).\npub struct LazySeq {\n    state: RefCell<LazyState>,\n}\n\nenum LazyState {\n    Pending(Box<dyn FnOnce() -> Option<(V, V)>>),\n    Done(Option<(V, V)>),\n}\n\n#[derive(Clone, Copy, PartialEq)]\npub enum ObjKind {\n    Record,\n    Type,\n    Reify,\n    Exception,\n    Protocol,\n    Reduced,\n    Delay,\n}\n\n// Records, deftypes, reify instances, exceptions and other tagged values.\n// `fields` is an ordered map; `basis` lists a record's declared fields;\n// `methods` holds a reify's own protocol methods.\npub struct Obj {\n    pub kind: ObjKind,\n    pub class: Rc<str>,\n    pub fields: Rc<Vec<(V, V)>>,\n    pub basis: Rc<Vec<V>>,\n    pub methods: Rc<Vec<(Rc<str>, V)>>,\n}\n\n// ---- exceptions -----------------------------------------------------------\n// A thrown value is parked in CUR_EX and unwinds with a unit marker, because\n// panic payloads must be Send and V is not.\n\npub struct CljThrow;\n\nthread_local! {\n    static CUR_EX: RefCell<Option<V>> = RefCell::new(None);\n}\n\npub fn throw_val(v: V) -> ! {\n    CUR_EX.with(|c| *c.borrow_mut() = Some(v));\n    panic::panic_any(CljThrow)\n}\n\nfn take_ex() -> V {\n    CUR_EX.with(|c| c.borrow_mut().take()).unwrap_or(V::Nil)\n}\n\nfn fail(msg: &str) -> ! {\n    throw_val(V::Str(Rc::from(msg)))\n}\n\nthread_local! {\n    static TRY_RECUR: RefCell<Option<Vec<V>>> = RefCell::new(None);\n}\n\n// `recur` inside a `try` body parks its arguments here; the code after the\n// `try` takes them and continues the loop.\npub fn set_try_recur(args: Vec<V>) {\n    TRY_RECUR.with(|r| *r.borrow_mut() = Some(args));\n}\n\npub fn take_try_recur() -> Option<Vec<V>> {\n    TRY_RECUR.with(|r| r.borrow_mut().take())\n}\n\npub fn catch_clj<F: FnOnce() -> V>(f: F) -> Result<V, V> {\n    match panic::catch_unwind(AssertUnwindSafe(f)) {\n        Ok(v) => Ok(v),\n        Err(p) => {\n            if p.is::<CljThrow>() {\n                Err(take_ex())\n            } else {\n                panic::resume_unwind(p)\n            }\n        }\n    }\n}\n\n// ---- constructors ---------------------------------------------------------\n\npub fn s(x: &str) -> V {\n    V::Str(Rc::from(x))\n}\n\npub fn kw(x: &str) -> V {\n    V::Kw(Rc::from(x))\n}\n\npub fn sym(x: &str) -> V {\n    V::Sym(Rc::from(x))\n}\n\npub fn vecv(xs: Vec<V>) -> V {\n    V::Vector(Rc::new(xs))\n}\n\npub fn listv(xs: Vec<V>) -> V {\n    V::List(Rc::new(xs))\n}\n\npub fn setv(xs: Vec<V>) -> V {\n    let mut out: Vec<V> = Vec::new();\n    for x in xs {\n        if !out.iter().any(|y| eq(&x, y)) {\n            out.push(x);\n        }\n    }\n    V::Set(Rc::new(out))\n}\n\n// Flat key/value list, later keys win.\npub fn mapv(xs: Vec<V>) -> V {\n    let mut out: Vec<(V, V)> = Vec::new();\n    let mut it = xs.into_iter();\n    while let Some(k) = it.next() {\n        let v = it.next().unwrap_or_else(|| fail(\"No value supplied for key\"));\n        match out.iter().position(|(kk, _)| eq(kk, &k)) {\n            Some(i) => out[i].1 = v,\n            None => out.push((k, v)),\n        }\n    }\n    V::Map(Rc::new(out))\n}\n\npub fn fnv<F: Fn(&[V]) -> V + 'static>(f: F) -> V {\n    V::Fn(Rc::new(f))\n}\n\n// ---- predicates and conversions -------------------------------------------\n\npub fn truthy(v: &V) -> bool {\n    !matches!(v, V::Nil | V::Bool(false))\n}\n\npub fn eq(a: &V, b: &V) -> bool {\n    match (a, b) {\n        (V::Nil, V::Nil) => true,\n        (V::Bool(x), V::Bool(y)) => x == y,\n        (V::Int(x), V::Int(y)) => x == y,\n        (V::Int(_), V::Float(_)) | (V::Float(_), V::Int(_)) | (V::Float(_), V::Float(_)) => {\n            num(a) == num(b)\n        }\n        (V::Char(x), V::Char(y)) => x == y,\n        (V::Str(x), V::Str(y)) => x == y,\n        (V::Kw(x), V::Kw(y)) => x == y,\n        (V::Sym(x), V::Sym(y)) => x == y,\n        (V::Vector(x), V::Vector(y))\n        | (V::List(x), V::List(y))\n        | (V::Vector(x), V::List(y))\n        | (V::List(x), V::Vector(y)) => {\n            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| eq(p, q))\n        }\n        (V::Set(x), V::Set(y)) => {\n            x.len() == y.len() && x.iter().all(|p| y.iter().any(|q| eq(p, q)))\n        }\n        (V::Map(x), V::Map(y)) => {\n            x.len() == y.len()\n                && x.iter()\n                    .all(|(k, v)| y.iter().any(|(k2, v2)| eq(k, k2) && eq(v, v2)))\n        }\n        (V::Fn(x), V::Fn(y)) => Rc::ptr_eq(x, y),\n        (V::Atom(x), V::Atom(y)) => Rc::ptr_eq(x, y),\n        (V::Lazy(_), V::Lazy(_) | V::Vector(_) | V::List(_))\n        | (V::Vector(_) | V::List(_), V::Lazy(_)) => {\n            let (x, y) = (realize(a), realize(b));\n            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| eq(p, q))\n        }\n        (V::Obj(x), V::Obj(y)) => {\n            Rc::ptr_eq(x, y)\n                || x.kind == ObjKind::Record\n                    && y.kind == ObjKind::Record\n                    && x.class == y.class\n                    && eq(&V::Map(x.fields.clone()), &V::Map(y.fields.clone()))\n        }\n        _ => false,\n    }\n}\n\npub fn num(v: &V) -> f64 {\n    match v {\n        V::Int(i) => *i as f64,\n        V::Float(f) => *f,\n        _ => fail(\"Not a number\"),\n    }\n}\n\nfn to_i64(v: &V) -> i64 {\n    match v {\n        V::Int(i) => *i,\n        V::Float(f) => *f as i64,\n        _ => fail(\"Not an integer\"),\n    }\n}\n\n// Seq view: borrowed for vectors/lists/sets, materialized otherwise.\nfn seq_cow(v: &V) -> Cow<'_, [V]> {\n    match v {\n        V::Nil => Cow::Owned(Vec::new()),\n        V::Vector(x) | V::List(x) | V::Set(x) => Cow::Borrowed(&x[..]),\n        V::Map(m) => Cow::Owned(\n            m.iter()\n                .map(|(k, v)| vecv(vec![k.clone(), v.clone()]))\n                .collect(),\n        ),\n        V::Str(s) => Cow::Owned(s.chars().map(V::Char).collect()),\n        V::Lazy(_) => Cow::Owned(realize(v)),\n        V::Obj(o) if o.kind == ObjKind::Record => Cow::Owned(\n            o.fields\n                .iter()\n                .map(|(k, v)| vecv(vec![k.clone(), v.clone()]))\n                .collect(),\n        ),\n        V::Atom(c) => Cow::Owned(items(&c.borrow())),\n        _ => fail(\"Don't know how to create ISeq from value\"),\n    }\n}\n\npub fn items(v: &V) -> Vec<V> {\n    seq_cow(v).into_owned()\n}\n\n// Clojure's `rest` on a slice: nil when nothing is left (destructuring).\npub fn rest_seq(xs: &[V]) -> V {\n    if xs.is_empty() {\n        V::Nil\n    } else {\n        listv(xs.to_vec())\n    }\n}\n\n// Used by vector destructuring: nth, or nil when out of range.\npub fn nth_nil(v: &V, i: usize) -> V {\n    let xs = seq_cow(v);\n    xs.get(i).cloned().unwrap_or(V::Nil)\n}\n\n// Used by vector destructuring: the rest of a seq from index i, or nil.\npub fn drop_seq(v: &V, i: usize) -> V {\n    let xs = seq_cow(v);\n    rest_seq(if i < xs.len() { &xs[i..] } else { &[] })\n}\n\n// ---- printing -------------------------------------------------------------\n\npub fn pr(v: &V, readably: bool) -> String {\n    match v {\n        V::Nil => \"nil\".to_string(),\n        V::Bool(b) => b.to_string(),\n        V::Int(i) => i.to_string(),\n        V::Float(f) => format!(\"{:?}\", f),\n        V::Char(c) => {\n            if readably {\n                format!(\"\\\\{}\", c)\n            } else {\n                c.to_string()\n            }\n        }\n        V::Str(s) => {\n            if readably {\n                let mut out = String::from(\"\\\"\");\n                for c in s.chars() {\n                    match c {\n                        '\"' => out.push_str(\"\\\\\\\"\"),\n                        '\\\\' => out.push_str(\"\\\\\\\\\"),\n                        '\\n' => out.push_str(\"\\\\n\"),\n                        '\\t' => out.push_str(\"\\\\t\"),\n                        '\\r' => out.push_str(\"\\\\r\"),\n                        _ => out.push(c),\n                    }\n                }\n                out.push('\"');\n                out\n            } else {\n                s.to_string()\n            }\n        }\n        V::Kw(k) => format!(\":{}\", k),\n        V::Sym(k) => k.to_string(),\n        // Elements of a collection always print readably (strings quoted).\n        V::Vector(xs) => format!(\"[{}]\", join_pr(xs, true, \" \")),\n        V::List(xs) => format!(\"({})\", join_pr(xs, true, \" \")),\n        V::Set(xs) => format!(\"#{{{}}}\", join_pr(xs, true, \" \")),\n        V::Map(m) => {\n            let parts: Vec<String> = m\n                .iter()\n                .map(|(k, v)| format!(\"{} {}\", pr(k, true), pr(v, true)))\n                .collect();\n            format!(\"{{{}}}\", parts.join(\", \"))\n        }\n        V::Fn(_) => \"#object[fn]\".to_string(),\n        V::Atom(a) => format!(\"#atom[{}]\", pr(&a.borrow(), readably)),\n        V::Lazy(_) => format!(\"({})\", join_pr(&items(v), true, \" \")),\n        V::Obj(o) => pr_obj(o, readably),\n    }\n}\n\nfn join_pr(xs: &[V], readably: bool, sep: &str) -> String {\n    xs.iter()\n        .map(|x| pr(x, readably))\n        .collect::<Vec<_>>()\n        .join(sep)\n}\n\n// `str` / print form: strings unquoted, nil empty.\npub fn disp(v: &V) -> String {\n    match v {\n        V::Nil => String::new(),\n        _ => pr(v, false),\n    }\n}\n\n// ---- invoking values as functions -----------------------------------------\n\npub fn call(f: &V, args: &[V]) -> V {\n    match f {\n        V::Fn(g) => (&**g)(args),\n        // `(:k m)` and `(:k m default)` look the keyword up in their first\n        // argument.\n        V::Kw(_) => match args.first() {\n            Some(m) => {\n                let mut all = vec![m.clone(), f.clone()];\n                if let Some(d) = args.get(1) {\n                    all.push(d.clone());\n                }\n                c_get(&all)\n            }\n            None => V::Nil,\n        },\n        // `(m k)` / `(v i)`, with an optional default, look the argument up\n        // in the collection.\n        V::Map(_) | V::Vector(_) => match args.first() {\n            Some(k) => {\n                let mut all = vec![f.clone(), k.clone()];\n                if let Some(d) = args.get(1) {\n                    all.push(d.clone());\n                }\n                c_get(&all)\n            }\n            None => V::Nil,\n        },\n        V::Set(_) => get_in(f, &args[0]).unwrap_or_else(|| args.get(1).cloned().unwrap_or(V::Nil)),\n        _ => fail(\"Value is not callable\"),\n    }\n}\n\n// ---- arithmetic -----------------------------------------------------------\n\nfn arith(a: &V, b: &V, op: char) -> V {\n    match (a, b) {\n        (V::Int(x), V::Int(y)) => V::Int(match op {\n            '+' => x.wrapping_add(*y),\n            '-' => x.wrapping_sub(*y),\n            _ => x.wrapping_mul(*y),\n        }),\n        _ => {\n            let x = num(a);\n            let y = num(b);\n            V::Float(match op {\n                '+' => x + y,\n                '-' => x - y,\n                _ => x * y,\n            })\n        }\n    }\n}\n\npub fn c__PL(a: &[V]) -> V {\n    a.iter().fold(V::Int(0), |acc, x| arith(&acc, x, '+'))\n}\n\npub fn c__(a: &[V]) -> V {\n    if a.len() == 1 {\n        return arith(&V::Int(0), &a[0], '-');\n    }\n    a[1..].iter().fold(a[0].clone(), |acc, x| arith(&acc, x, '-'))\n}\n\npub fn c__ST(a: &[V]) -> V {\n    a.iter().fold(V::Int(1), |acc, x| arith(&acc, x, '*'))\n}\n\npub fn c__SL(a: &[V]) -> V {\n    let div = |x: &V, y: &V| -> V {\n        match (x, y) {\n            (V::Int(p), V::Int(q)) => {\n                if *q == 0 {\n                    fail(\"Divide by zero\")\n                } else if p % q == 0 {\n                    V::Int(p / q)\n                } else {\n                    V::Float(*p as f64 / *q as f64)\n                }\n            }\n            _ => V::Float(num(x) / num(y)),\n        }\n    };\n    if a.len() == 1 {\n        return div(&V::Int(1), &a[0]);\n    }\n    a[1..].iter().fold(a[0].clone(), |acc, x| div(&acc, x))\n}\n\npub fn c_inc(a: &[V]) -> V {\n    arith(&a[0], &V::Int(1), '+')\n}\n\npub fn c_dec(a: &[V]) -> V {\n    arith(&a[0], &V::Int(1), '-')\n}\n\npub fn c_quot(a: &[V]) -> V {\n    let q = to_i64(&a[1]);\n    if q == 0 {\n        fail(\"Divide by zero\")\n    }\n    V::Int(to_i64(&a[0]) / q)\n}\n\npub fn c_rem(a: &[V]) -> V {\n    let q = to_i64(&a[1]);\n    if q == 0 {\n        fail(\"Divide by zero\")\n    }\n    V::Int(to_i64(&a[0]) % q)\n}\n\npub fn c_mod(a: &[V]) -> V {\n    let q = to_i64(&a[1]);\n    if q == 0 {\n        fail(\"Divide by zero\")\n    }\n    V::Int(to_i64(&a[0]).rem_euclid(q))\n}\n\npub fn c_abs(a: &[V]) -> V {\n    match &a[0] {\n        V::Int(i) => V::Int(i.abs()),\n        v => V::Float(num(v).abs()),\n    }\n}\n\nfn pick(a: &[V], want: Ordering) -> V {\n    let mut best = a[0].clone();\n    for x in &a[1..] {\n        if num(x).partial_cmp(&num(&best)) == Some(want) {\n            best = x.clone();\n        }\n    }\n    best\n}\n\npub fn c_max(a: &[V]) -> V {\n    pick(a, Ordering::Greater)\n}\n\npub fn c_min(a: &[V]) -> V {\n    pick(a, Ordering::Less)\n}\n\npub fn c_zero_Q(a: &[V]) -> V {\n    V::Bool(num(&a[0]) == 0.0)\n}\n\npub fn c_pos_Q(a: &[V]) -> V {\n    V::Bool(num(&a[0]) > 0.0)\n}\n\npub fn c_neg_Q(a: &[V]) -> V {\n    V::Bool(num(&a[0]) < 0.0)\n}\n\npub fn c_even_Q(a: &[V]) -> V {\n    V::Bool(to_i64(&a[0]) % 2 == 0)\n}\n\npub fn c_odd_Q(a: &[V]) -> V {\n    V::Bool(to_i64(&a[0]) % 2 != 0)\n}\n\n// ---- comparison -----------------------------------------------------------\n\nfn compare(a: &V, b: &V) -> Ordering {\n    match (a, b) {\n        (V::Str(x), V::Str(y)) => x.cmp(y),\n        (V::Kw(x), V::Kw(y)) | (V::Sym(x), V::Sym(y)) => x.cmp(y),\n        (V::Char(x), V::Char(y)) => x.cmp(y),\n        _ => num(a).partial_cmp(&num(b)).unwrap_or(Ordering::Equal),\n    }\n}\n\npub fn c__EQ(a: &[V]) -> V {\n    V::Bool(a.windows(2).all(|w| eq(&w[0], &w[1])))\n}\n\npub fn c_not_EQ(a: &[V]) -> V {\n    V::Bool(!truthy(&c__EQ(a)))\n}\n\nfn chain(a: &[V], ok: fn(Ordering) -> bool) -> V {\n    V::Bool(a.windows(2).all(|w| ok(compare(&w[0], &w[1]))))\n}\n\npub fn c__LT(a: &[V]) -> V {\n    chain(a, |o| o == Ordering::Less)\n}\n\npub fn c__GT(a: &[V]) -> V {\n    chain(a, |o| o == Ordering::Greater)\n}\n\npub fn c__LT_EQ(a: &[V]) -> V {\n    chain(a, |o| o != Ordering::Greater)\n}\n\npub fn c__GT_EQ(a: &[V]) -> V {\n    chain(a, |o| o != Ordering::Less)\n}\n\npub fn c_not(a: &[V]) -> V {\n    V::Bool(!truthy(&a[0]))\n}\n\npub fn c_boolean(a: &[V]) -> V {\n    V::Bool(truthy(&a[0]))\n}\n\n// ---- type predicates ------------------------------------------------------\n\npub fn c_nil_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Nil))\n}\n\npub fn c_some_Q(a: &[V]) -> V {\n    V::Bool(!matches!(a[0], V::Nil))\n}\n\npub fn c_true_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Bool(true)))\n}\n\npub fn c_false_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Bool(false)))\n}\n\npub fn c_number_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(_) | V::Float(_)))\n}\n\npub fn c_integer_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(_)))\n}\n\npub fn c_string_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Str(_)))\n}\n\npub fn c_keyword_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Kw(_)))\n}\n\npub fn c_symbol_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Sym(_)))\n}\n\npub fn c_map_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Map(_)) || is_record(&a[0]))\n}\n\npub fn c_vector_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Vector(_)))\n}\n\npub fn c_list_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::List(_)))\n}\n\npub fn c_set_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Set(_)))\n}\n\npub fn c_coll_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Vector(_) | V::List(_) | V::Set(_) | V::Map(_) | V::Lazy(_)) || is_record(&a[0]))\n}\n\npub fn c_seq_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::List(_) | V::Lazy(_)))\n}\n\npub fn c_fn_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Fn(_)))\n}\n\npub fn c_empty_Q(a: &[V]) -> V {\n    if is_lazy(&a[0]) {\n        return V::Bool(seq_step(&a[0]).is_none());\n    }\n    V::Bool(seq_cow(&a[0]).is_empty())\n}\n\n// ---- printing functions ---------------------------------------------------\n\npub fn c_str(a: &[V]) -> V {\n    V::Str(Rc::from(a.iter().map(disp).collect::<String>()))\n}\n\nfn print_joined(a: &[V], readably: bool) -> String {\n    a.iter()\n        .map(|x| if readably { pr(x, true) } else { disp(x) })\n        .collect::<Vec<_>>()\n        .join(\" \")\n}\n\npub fn c_print(a: &[V]) -> V {\n    print!(\"{}\", print_joined(a, false));\n    V::Nil\n}\n\npub fn c_println(a: &[V]) -> V {\n    println!(\"{}\", print_joined(a, false));\n    V::Nil\n}\n\npub fn c_pr_str(a: &[V]) -> V {\n    s(&print_joined(a, true))\n}\n\npub fn c_prn(a: &[V]) -> V {\n    println!(\"{}\", print_joined(a, true));\n    V::Nil\n}\n\npub fn c_identity(a: &[V]) -> V {\n    a[0].clone()\n}\n\n// ---- keywords and names ---------------------------------------------------\n\npub fn c_keyword(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) | V::Sym(x) | V::Kw(x) => V::Kw(x.clone()),\n        _ => fail(\"keyword expects a string or symbol\"),\n    }\n}\n\npub fn c_name(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) | V::Sym(x) | V::Kw(x) => {\n            let t = x.rsplit('/').next().unwrap_or(\"\");\n            s(t)\n        }\n        _ => fail(\"name expects a string, symbol or keyword\"),\n    }\n}\n\n// ---- collections ----------------------------------------------------------\n\npub fn c_vector(a: &[V]) -> V {\n    vecv(a.to_vec())\n}\n\npub fn c_vec(a: &[V]) -> V {\n    vecv(items(&a[0]))\n}\n\npub fn c_list(a: &[V]) -> V {\n    listv(a.to_vec())\n}\n\npub fn c_hash_map(a: &[V]) -> V {\n    mapv(a.to_vec())\n}\n\npub fn c_hash_set(a: &[V]) -> V {\n    setv(a.to_vec())\n}\n\npub fn c_set(a: &[V]) -> V {\n    setv(items(&a[0]))\n}\n\npub fn c_cons(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return cons_cell(a[0].clone(), a[1].clone());\n    }\n    let mut xs = vec![a[0].clone()];\n    xs.extend(items(&a[1]));\n    listv(xs)\n}\n\nfn get_in(m: &V, k: &V) -> Option<V> {\n    match m {\n        V::Map(xs) => xs.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone()),\n        V::Vector(xs) | V::List(xs) => match k {\n            V::Int(i) if *i >= 0 && (*i as usize) < xs.len() => Some(xs[*i as usize].clone()),\n            _ => None,\n        },\n        V::Set(xs) => xs.iter().find(|x| eq(x, k)).cloned(),\n        V::Obj(o) if matches!(o.kind, ObjKind::Record | ObjKind::Type) => {\n            o.fields.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone())\n        }\n        V::Atom(c) if matches!(&*c.borrow(), V::Map(_) | V::Vector(_) | V::Set(_)) => {\n            get_in(&c.borrow(), k)\n        }\n        V::Str(st) => match k {\n            V::Int(i) if *i >= 0 => st.chars().nth(*i as usize).map(V::Char),\n            _ => None,\n        },\n        _ => None,\n    }\n}\n\npub fn c_get(a: &[V]) -> V {\n    match get_in(&a[0], &a[1]) {\n        Some(v) => v,\n        None => a.get(2).cloned().unwrap_or(V::Nil),\n    }\n}\n\npub fn c_get_in(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    for k in items(&a[1]) {\n        match get_in(&cur, &k) {\n            Some(v) => cur = v,\n            None => return a.get(2).cloned().unwrap_or(V::Nil),\n        }\n    }\n    cur\n}\n\npub fn c_contains_Q(a: &[V]) -> V {\n    V::Bool(match &a[0] {\n        V::Vector(xs) => matches!(a[1], V::Int(i) if i >= 0 && (i as usize) < xs.len()),\n        _ => get_in(&a[0], &a[1]).is_some(),\n    })\n}\n\nfn map_put(m: &V, k: V, v: V) -> V {\n    if let V::Obj(o) = m {\n        if o.kind == ObjKind::Record {\n            let mut xs = (*o.fields).clone();\n            match xs.iter().position(|(kk, _)| eq(kk, &k)) {\n                Some(i) => xs[i].1 = v,\n                None => xs.push((k, v)),\n            }\n            return with_fields(o, xs);\n        }\n    }\n    let mut xs: Vec<(V, V)> = match m {\n        V::Map(x) => (**x).clone(),\n        V::Nil => Vec::new(),\n        _ => fail(\"assoc expects a map\"),\n    };\n    match xs.iter().position(|(kk, _)| eq(kk, &k)) {\n        Some(i) => xs[i].1 = v,\n        None => xs.push((k, v)),\n    }\n    V::Map(Rc::new(xs))\n}\n\npub fn c_assoc(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    let mut i = 1;\n    while i < a.len() {\n        let k = a[i].clone();\n        let v = a.get(i + 1).cloned().unwrap_or_else(|| fail(\"assoc expects key/value pairs\"));\n        cur = match &cur {\n            V::Vector(xs) => {\n                let idx = to_i64(&k) as usize;\n                let mut ys = (**xs).clone();\n                if idx < ys.len() {\n                    ys[idx] = v;\n                } else if idx == ys.len() {\n                    ys.push(v);\n                } else {\n                    fail(\"Index out of bounds\");\n                }\n                vecv(ys)\n            }\n            _ => map_put(&cur, k, v),\n        };\n        i += 2;\n    }\n    cur\n}\n\npub fn c_dissoc(a: &[V]) -> V {\n    match &a[0] {\n        V::Map(xs) => {\n            let ys: Vec<(V, V)> = xs\n                .iter()\n                .filter(|(k, _)| !a[1..].iter().any(|x| eq(k, x)))\n                .cloned()\n                .collect();\n            V::Map(Rc::new(ys))\n        }\n        // Removing a declared field turns a record into a plain map.\n        V::Obj(o) if o.kind == ObjKind::Record => {\n            let ys: Vec<(V, V)> = o\n                .fields\n                .iter()\n                .filter(|(k, _)| !a[1..].iter().any(|x| eq(k, x)))\n                .cloned()\n                .collect();\n            if a[1..].iter().any(|x| o.basis.iter().any(|b| eq(b, x))) {\n                V::Map(Rc::new(ys))\n            } else {\n                with_fields(o, ys)\n            }\n        }\n        other => other.clone(),\n    }\n}\n\npub fn c_disj(a: &[V]) -> V {\n    match &a[0] {\n        V::Set(xs) => {\n            let ys: Vec<V> = xs\n                .iter()\n                .filter(|x| !a[1..].iter().any(|y| eq(x, y)))\n                .cloned()\n                .collect();\n            V::Set(Rc::new(ys))\n        }\n        other => other.clone(),\n    }\n}\n\npub fn c_conj(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    for x in &a[1..] {\n        cur = match &cur {\n            V::Vector(xs) => {\n                let mut ys = (**xs).clone();\n                ys.push(x.clone());\n                vecv(ys)\n            }\n            V::List(xs) => {\n                let mut ys = vec![x.clone()];\n                ys.extend(xs.iter().cloned());\n                listv(ys)\n            }\n            V::Set(xs) => {\n                if xs.iter().any(|y| eq(y, x)) {\n                    cur.clone()\n                } else {\n                    let mut ys = (**xs).clone();\n                    ys.push(x.clone());\n                    V::Set(Rc::new(ys))\n                }\n            }\n            V::Map(_) => {\n                let kv = items(x);\n                map_put(&cur, kv[0].clone(), kv[1].clone())\n            }\n            V::Nil => listv(vec![x.clone()]),\n            V::Lazy(_) => cons_cell(x.clone(), cur.clone()),\n            V::Obj(o) if o.kind == ObjKind::Record => {\n                let kv = items(x);\n                map_put(&cur, kv[0].clone(), kv[1].clone())\n            }\n            V::Atom(c) => {\n                let new = c_conj(&[c.borrow().clone(), x.clone()]);\n                *c.borrow_mut() = new;\n                cur.clone()\n            }\n            _ => fail(\"conj expects a collection\"),\n        };\n    }\n    cur\n}\n\npub fn c_into(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    for x in items(&a[1]) {\n        cur = c_conj(&[cur, x]);\n    }\n    cur\n}\n\npub fn c_count(a: &[V]) -> V {\n    V::Int(match &a[0] {\n        V::Str(st) => st.chars().count(),\n        other => seq_cow(other).len(),\n    } as i64)\n}\n\npub fn c_first(a: &[V]) -> V {\n    if is_lazy(&a[0]) {\n        return seq_step(&a[0]).map_or(V::Nil, |(x, _)| x);\n    }\n    seq_cow(&a[0]).first().cloned().unwrap_or(V::Nil)\n}\n\npub fn c_second(a: &[V]) -> V {\n    if is_lazy(&a[0]) {\n        return c_first(&[c_rest(a)]);\n    }\n    seq_cow(&a[0]).get(1).cloned().unwrap_or(V::Nil)\n}\n\npub fn c_last(a: &[V]) -> V {\n    seq_cow(&a[0]).last().cloned().unwrap_or(V::Nil)\n}\n\npub fn c_rest(a: &[V]) -> V {\n    if is_lazy(&a[0]) {\n        return seq_step(&a[0]).map_or(listv(Vec::new()), |(_, r)| r);\n    }\n    let xs = seq_cow(&a[0]);\n    listv(if xs.is_empty() { Vec::new() } else { xs[1..].to_vec() })\n}\n\npub fn c_next(a: &[V]) -> V {\n    if is_lazy(&a[0]) {\n        return c_seq(&[c_rest(a)]);\n    }\n    let xs = seq_cow(&a[0]);\n    if xs.len() <= 1 {\n        V::Nil\n    } else {\n        listv(xs[1..].to_vec())\n    }\n}\n\npub fn c_nth(a: &[V]) -> V {\n    let i = to_i64(&a[1]);\n    if is_lazy(&a[0]) {\n        let mut cur = a[0].clone();\n        let mut n = i;\n        while let Some((x, rest)) = seq_step(&cur) {\n            if n == 0 {\n                return x;\n            }\n            n -= 1;\n            cur = rest;\n        }\n        return a.get(2).cloned().unwrap_or_else(|| fail(\"Index out of bounds\"));\n    }\n    let xs = seq_cow(&a[0]);\n    if i >= 0 && (i as usize) < xs.len() {\n        xs[i as usize].clone()\n    } else if let Some(d) = a.get(2) {\n        d.clone()\n    } else {\n        fail(\"Index out of bounds\")\n    }\n}\n\npub fn c_seq(a: &[V]) -> V {\n    if is_lazy(&a[0]) {\n        return match seq_step(&a[0]) {\n            Some(_) => a[0].clone(),\n            None => V::Nil,\n        };\n    }\n    let xs = seq_cow(&a[0]);\n    if xs.is_empty() {\n        V::Nil\n    } else {\n        listv(xs.into_owned())\n    }\n}\n\npub fn c_keys(a: &[V]) -> V {\n    match map_entries(&a[0]) {\n        Some(m) if !m.is_empty() => listv(m.iter().map(|(k, _)| k.clone()).collect()),\n        _ => V::Nil,\n    }\n}\n\npub fn c_vals(a: &[V]) -> V {\n    match map_entries(&a[0]) {\n        Some(m) if !m.is_empty() => listv(m.iter().map(|(_, v)| v.clone()).collect()),\n        _ => V::Nil,\n    }\n}\n\npub fn c_merge(a: &[V]) -> V {\n    let mut cur = V::Nil;\n    for m in a {\n        if let V::Nil = m {\n            continue;\n        }\n        cur = match &cur {\n            V::Nil => m.clone(),\n            _ => {\n                let mut acc = cur.clone();\n                for (k, v) in items(m).iter().map(|e| {\n                    let kv = items(e);\n                    (kv[0].clone(), kv[1].clone())\n                }) {\n                    acc = map_put(&acc, k, v);\n                }\n                acc\n            }\n        };\n    }\n    cur\n}\n\npub fn c_reverse(a: &[V]) -> V {\n    let mut xs = items(&a[0]);\n    xs.reverse();\n    listv(xs)\n}\n\npub fn c_sort(a: &[V]) -> V {\n    let mut xs = items(&a[0]);\n    xs.sort_by(compare);\n    listv(xs)\n}\n\npub fn c_sort_by(a: &[V]) -> V {\n    let mut xs = items(&a[1]);\n    let mut keyed: Vec<(V, V)> = xs.drain(..).map(|x| (call(&a[0], &[x.clone()]), x)).collect();\n    keyed.sort_by(|p, q| compare(&p.0, &q.0));\n    listv(keyed.into_iter().map(|(_, x)| x).collect())\n}\n\npub fn c_range(a: &[V]) -> V {\n    let (start, end, step) = match a.len() {\n        0 => return lazy_range(0, 1),\n        1 => (0, to_i64(&a[0]), 1),\n        2 => (to_i64(&a[0]), to_i64(&a[1]), 1),\n        _ => (to_i64(&a[0]), to_i64(&a[1]), to_i64(&a[2])),\n    };\n    let mut out = Vec::new();\n    let mut i = start;\n    if step > 0 {\n        while i < end {\n            out.push(V::Int(i));\n            i += step;\n        }\n    } else if step < 0 {\n        while i > end {\n            out.push(V::Int(i));\n            i += step;\n        }\n    }\n    listv(out)\n}\n\npub fn c_map(a: &[V]) -> V {\n    if any_lazy(&a[1..]) {\n        return lazy_map(a[0].clone(), a[1..].to_vec());\n    }\n    if a.len() == 2 {\n        return listv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect());\n    }\n    let cols: Vec<Vec<V>> = a[1..].iter().map(items).collect();\n    let n = cols.iter().map(|c| c.len()).min().unwrap_or(0);\n    listv(\n        (0..n)\n            .map(|i| {\n                let args: Vec<V> = cols.iter().map(|c| c[i].clone()).collect();\n                call(&a[0], &args)\n            })\n            .collect(),\n    )\n}\n\npub fn c_mapv(a: &[V]) -> V {\n    vecv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect())\n}\n\npub fn c_filter(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_filter(a[0].clone(), a[1].clone(), false, false);\n    }\n    listv(\n        items(&a[1])\n            .into_iter()\n            .filter(|x| truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_remove(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_filter(a[0].clone(), a[1].clone(), true, false);\n    }\n    listv(\n        items(&a[1])\n            .into_iter()\n            .filter(|x| !truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_reduce(a: &[V]) -> V {\n    if a.len() == 2 {\n        return match seq_step(&a[1]) {\n            Some((x, rest)) => reduce_from(&a[0], x, &rest),\n            None => call(&a[0], &[]),\n        };\n    }\n    reduce_from(&a[0], a[1].clone(), &a[2])\n}\n\npub fn c_take(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_take(to_i64(&a[0]), a[1].clone());\n    }\n    let n = to_i64(&a[0]).max(0) as usize;\n    listv(items(&a[1]).into_iter().take(n).collect())\n}\n\npub fn c_drop(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_drop(to_i64(&a[0]), a[1].clone());\n    }\n    let n = to_i64(&a[0]).max(0) as usize;\n    listv(items(&a[1]).into_iter().skip(n).collect())\n}\n\npub fn c_concat(a: &[V]) -> V {\n    if any_lazy(a) {\n        return lazy_concat(a.to_vec(), 0, V::Nil);\n    }\n    let mut out = Vec::new();\n    for c in a {\n        out.extend(items(c));\n    }\n    listv(out)\n}\n\npub fn c_apply(a: &[V]) -> V {\n    let mut args: Vec<V> = a[1..a.len() - 1].to_vec();\n    args.extend(items(&a[a.len() - 1]));\n    call(&a[0], &args)\n}\n\npub fn c_some(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        let mut cur = a[1].clone();\n        while let Some((x, rest)) = seq_step(&cur) {\n            let r = call(&a[0], &[x]);\n            if truthy(&r) {\n                return r;\n            }\n            cur = rest;\n        }\n        return V::Nil;\n    }\n    for x in items(&a[1]) {\n        let r = call(&a[0], &[x]);\n        if truthy(&r) {\n            return r;\n        }\n    }\n    V::Nil\n}\n\npub fn c_every_Q(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        let mut cur = a[1].clone();\n        while let Some((x, rest)) = seq_step(&cur) {\n            if !truthy(&call(&a[0], &[x])) {\n                return V::Bool(false);\n            }\n            cur = rest;\n        }\n        return V::Bool(true);\n    }\n    V::Bool(items(&a[1]).into_iter().all(|x| truthy(&call(&a[0], &[x]))))\n}\n\npub fn c_partial(a: &[V]) -> V {\n    let f = a[0].clone();\n    let bound: Vec<V> = a[1..].to_vec();\n    fnv(move |xs: &[V]| {\n        let mut all = bound.clone();\n        all.extend_from_slice(xs);\n        call(&f, &all)\n    })\n}\n\npub fn c_comp(a: &[V]) -> V {\n    let fs: Vec<V> = a.to_vec();\n    fnv(move |xs: &[V]| {\n        let mut acc = if fs.is_empty() {\n            xs[0].clone()\n        } else {\n            call(&fs[fs.len() - 1], xs)\n        };\n        for f in fs.iter().rev().skip(1) {\n            acc = call(f, &[acc]);\n        }\n        acc\n    })\n}\n\n// ---- atoms ----------------------------------------------------------------\n\npub fn c_atom(a: &[V]) -> V {\n    V::Atom(Rc::new(RefCell::new(a[0].clone())))\n}\n\npub fn c_deref(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => c.borrow().clone(),\n        V::Obj(o) if o.kind == ObjKind::Delay => force_delay(o),\n        V::Obj(o) if o.kind == ObjKind::Reduced => obj_field(o, \"val\"),\n        _ => fail(\"deref expects an atom\"),\n    }\n}\n\npub fn c_reset_B(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => {\n            *c.borrow_mut() = a[1].clone();\n            a[1].clone()\n        }\n        _ => fail(\"reset! expects an atom\"),\n    }\n}\n\npub fn c_swap_B(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => {\n            let old = c.borrow().clone();\n            let mut args = vec![old];\n            args.extend_from_slice(&a[2..]);\n            let new = call(&a[1], &args);\n            *c.borrow_mut() = new.clone();\n            new\n        }\n        _ => fail(\"swap! expects an atom\"),\n    }\n}\n\n// ---- strings --------------------------------------------------------------\n\npub fn str_join(a: &[V]) -> V {\n    let (sep, coll) = if a.len() == 1 {\n        (String::new(), &a[0])\n    } else {\n        (disp(&a[0]), &a[1])\n    };\n    s(&items(coll).iter().map(disp).collect::<Vec<_>>().join(&sep))\n}\n\npub fn str_upper_case(a: &[V]) -> V {\n    s(&disp(&a[0]).to_uppercase())\n}\n\npub fn str_lower_case(a: &[V]) -> V {\n    s(&disp(&a[0]).to_lowercase())\n}\n\npub fn str_trim(a: &[V]) -> V {\n    s(disp(&a[0]).trim())\n}\n\npub fn str_blank_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).trim().is_empty())\n}\n\npub fn str_starts_with_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).starts_with(&disp(&a[1])))\n}\n\npub fn str_ends_with_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).ends_with(&disp(&a[1])))\n}\n\npub fn str_includes_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).contains(&disp(&a[1])))\n}\n\npub fn str_split(a: &[V]) -> V {\n    let sep = disp(&a[1]);\n    listv(disp(&a[0]).split(sep.as_str()).map(s).collect())\n}\n\n// ---- dart:math ------------------------------------------------------------\n\npub fn math_sqrt(a: &[V]) -> V {\n    V::Float(num(&a[0]).sqrt())\n}\n\npub fn math_pow(a: &[V]) -> V {\n    V::Float(num(&a[0]).powf(num(&a[1])))\n}\n\npub fn math_sin(a: &[V]) -> V {\n    V::Float(num(&a[0]).sin())\n}\n\npub fn math_cos(a: &[V]) -> V {\n    V::Float(num(&a[0]).cos())\n}\n\npub fn math_max(a: &[V]) -> V {\n    V::Float(num(&a[0]).max(num(&a[1])))\n}\n\npub fn math_min(a: &[V]) -> V {\n    V::Float(num(&a[0]).min(num(&a[1])))\n}\n\n\n// ---- more core functions --------------------------------------------------\n\npub fn c_empty(a: &[V]) -> V {\n    match &a[0] {\n        V::Vector(_) => vecv(Vec::new()),\n        V::Map(_) => V::Map(Rc::new(Vec::new())),\n        V::Set(_) => V::Set(Rc::new(Vec::new())),\n        V::List(_) => listv(Vec::new()),\n        V::Str(_) => s(\"\"),\n        _ => V::Nil,\n    }\n}\n\npub fn c_int_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(_)))\n}\n\nfn update_in_rec(m: &V, ks: &[V], f: &V, extra: &[V]) -> V {\n    if ks.is_empty() {\n        let mut args = vec![m.clone()];\n        args.extend_from_slice(extra);\n        return call(f, &args);\n    }\n    let cur = c_get(&[m.clone(), ks[0].clone()]);\n    let nv = update_in_rec(&cur, &ks[1..], f, extra);\n    c_assoc(&[m.clone(), ks[0].clone(), nv])\n}\n\npub fn c_update(a: &[V]) -> V {\n    update_in_rec(&a[0], &a[1..2], &a[2], &a[3..])\n}\n\npub fn c_update_in(a: &[V]) -> V {\n    update_in_rec(&a[0], &items(&a[1]), &a[2], &a[3..])\n}\n\nfn assoc_in_rec(m: &V, ks: &[V], v: &V) -> V {\n    if ks.is_empty() {\n        return v.clone();\n    }\n    let cur = c_get(&[m.clone(), ks[0].clone()]);\n    let nv = assoc_in_rec(&cur, &ks[1..], v);\n    c_assoc(&[m.clone(), ks[0].clone(), nv])\n}\n\npub fn c_assoc_in(a: &[V]) -> V {\n    assoc_in_rec(&a[0], &items(&a[1]), &a[2])\n}\n\nfn hash_of(v: &V) -> i64 {\n    use std::hash::{Hash, Hasher};\n    let mut h = std::collections::hash_map::DefaultHasher::new();\n    match v {\n        V::Vector(xs) | V::List(xs) => {\n            \"seq\".hash(&mut h);\n            for x in xs.iter() {\n                hash_of(x).hash(&mut h);\n            }\n        }\n        V::Lazy(_) => {\n            \"seq\".hash(&mut h);\n            for x in realize(v).iter() {\n                hash_of(x).hash(&mut h);\n            }\n        }\n        _ => pr(v, true).hash(&mut h),\n    }\n    h.finish() as i64\n}\n\npub fn c_hash(a: &[V]) -> V {\n    V::Int(hash_of(&a[0]))\n}\n\npub fn c_partition_by(a: &[V]) -> V {\n    let mut groups: Vec<V> = Vec::new();\n    let mut cur: Vec<V> = Vec::new();\n    let mut last: Option<V> = None;\n    for x in items(&a[1]) {\n        let k = call(&a[0], &[x.clone()]);\n        if let Some(prev) = &last {\n            if !eq(prev, &k) {\n                groups.push(listv(std::mem::take(&mut cur)));\n            }\n        }\n        cur.push(x);\n        last = Some(k);\n    }\n    if !cur.is_empty() {\n        groups.push(listv(cur));\n    }\n    listv(groups)\n}\n\npub fn c_keep(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_filter(a[0].clone(), a[1].clone(), false, true);\n    }\n    listv(\n        items(&a[1])\n            .into_iter()\n            .map(|x| call(&a[0], &[x]))\n            .filter(|r| !matches!(r, V::Nil))\n            .collect(),\n    )\n}\n\n\npub fn c_map_indexed(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_map_indexed(a[0].clone(), 0, a[1].clone());\n    }\n    listv(\n        items(&a[1])\n            .into_iter()\n            .enumerate()\n            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))\n            .collect(),\n    )\n}\n\npub fn c_keep_indexed(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .enumerate()\n            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))\n            .filter(|r| !matches!(r, V::Nil))\n            .collect(),\n    )\n}\n\npub fn c_take_while(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_take_while(a[0].clone(), a[1].clone());\n    }\n    listv(\n        items(&a[1])\n            .into_iter()\n            .take_while(|x| truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_drop_while(a: &[V]) -> V {\n    if is_lazy(&a[1]) {\n        return lazy_drop_while(a[0].clone(), a[1].clone());\n    }\n    listv(\n        items(&a[1])\n            .into_iter()\n            .skip_while(|x| truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_mapcat(a: &[V]) -> V {\n    if a.len() > 2 {\n        return c_apply(&[fnv(c_concat), c_map(a)]);\n    }\n    if is_lazy(&a[1]) {\n        return lazy_mapcat(a[0].clone(), a[1].clone(), V::Nil);\n    }\n    let mut out = Vec::new();\n    for x in items(&a[1]) {\n        out.extend(items(&call(&a[0], &[x])));\n    }\n    listv(out)\n}\n\npub fn c_juxt(a: &[V]) -> V {\n    let fs: Vec<V> = a.to_vec();\n    fnv(move |xs: &[V]| vecv(fs.iter().map(|f| call(f, xs)).collect()))\n}\n\npub fn c_complement(a: &[V]) -> V {\n    let f = a[0].clone();\n    fnv(move |xs: &[V]| V::Bool(!truthy(&call(&f, xs))))\n}\n\npub fn c_constantly(a: &[V]) -> V {\n    let v = a[0].clone();\n    fnv(move |_xs: &[V]| v.clone())\n}\n\npub fn c_group_by(a: &[V]) -> V {\n    let mut out: Vec<(V, V)> = Vec::new();\n    for x in items(&a[1]) {\n        let k = call(&a[0], &[x.clone()]);\n        match out.iter().position(|(kk, _)| eq(kk, &k)) {\n            Some(i) => {\n                if let V::Vector(xs) = &out[i].1 {\n                    let mut ys = (**xs).clone();\n                    ys.push(x);\n                    out[i].1 = vecv(ys);\n                }\n            }\n            None => out.push((k, vecv(vec![x]))),\n        }\n    }\n    V::Map(Rc::new(out))\n}\n\npub fn c_frequencies(a: &[V]) -> V {\n    let mut out: Vec<(V, V)> = Vec::new();\n    for x in items(&a[0]) {\n        match out.iter().position(|(kk, _)| eq(kk, &x)) {\n            Some(i) => {\n                let n = to_i64(&out[i].1) + 1;\n                out[i].1 = V::Int(n);\n            }\n            None => out.push((x, V::Int(1))),\n        }\n    }\n    V::Map(Rc::new(out))\n}\n\npub fn c_zipmap(a: &[V]) -> V {\n    let ks = items(&a[0]);\n    let vs = items(&a[1]);\n    let mut out: Vec<(V, V)> = Vec::new();\n    for (k, v) in ks.into_iter().zip(vs.into_iter()) {\n        out.push((k, v));\n    }\n    mapv(out.into_iter().flat_map(|(k, v)| vec![k, v]).collect())\n}\n\npub fn c_partition(a: &[V]) -> V {\n    let n = to_i64(&a[0]).max(1) as usize;\n    let (step, pad, coll) = match a.len() {\n        2 => (n, None, &a[1]),\n        3 => (to_i64(&a[1]).max(1) as usize, None, &a[2]),\n        _ => (to_i64(&a[1]).max(1) as usize, Some(a[2].clone()), &a[3]),\n    };\n    let out = lazy_partition(n, step, pad, coll.clone());\n    if is_lazy(coll) { out } else { listv(realize(&out)) }\n}\n\n\npub fn c_distinct(a: &[V]) -> V {\n    if is_lazy(&a[0]) {\n        return lazy_distinct(a[0].clone(), Rc::new(Vec::new()));\n    }\n    let mut out: Vec<V> = Vec::new();\n    for x in items(&a[0]) {\n        if !out.iter().any(|y| eq(y, &x)) {\n            out.push(x);\n        }\n    }\n    listv(out)\n}\n\n// Volatiles behave like atoms here (single-threaded runtime).\npub fn c_volatile_B(a: &[V]) -> V {\n    c_atom(a)\n}\n\npub fn c_vreset_B(a: &[V]) -> V {\n    c_reset_B(a)\n}\n\npub fn c_vswap_B(a: &[V]) -> V {\n    c_swap_B(a)\n}\n\n// Transients are ordinary values in this runtime: conj!/assoc! return new values.\n// Transients are mutable boxes; conj!/assoc!/dissoc! update them in place and\n// also accept plain collections (returning the new value).\npub fn c_transient(a: &[V]) -> V {\n    c_atom(a)\n}\n\npub fn c_persistent_B(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => c.borrow().clone(),\n        other => other.clone(),\n    }\n}\n\nfn transient_update(a: &[V], f: fn(&[V]) -> V) -> V {\n    match &a[0] {\n        V::Atom(c) => {\n            let mut args = vec![c.borrow().clone()];\n            args.extend_from_slice(&a[1..]);\n            let new = f(&args);\n            *c.borrow_mut() = new;\n            a[0].clone()\n        }\n        _ => f(a),\n    }\n}\n\npub fn c_conj_B(a: &[V]) -> V {\n    transient_update(a, c_conj)\n}\n\npub fn c_assoc_B(a: &[V]) -> V {\n    transient_update(a, c_assoc)\n}\n\npub fn c_dissoc_B(a: &[V]) -> V {\n    transient_update(a, c_dissoc)\n}\n\npub fn c_disj_B(a: &[V]) -> V {\n    transient_update(a, c_disj)\n}\n\npub fn c_pop_B(a: &[V]) -> V {\n    transient_update(a, c_pop)\n}\n\npub fn c_pop(a: &[V]) -> V {\n    match &a[0] {\n        V::Vector(xs) if !xs.is_empty() => vecv(xs[..xs.len() - 1].to_vec()),\n        V::List(xs) if !xs.is_empty() => listv(xs[1..].to_vec()),\n        _ => fail(\"Can't pop empty collection\"),\n    }\n}\n\npub fn c_peek(a: &[V]) -> V {\n    match &a[0] {\n        V::Vector(xs) => xs.last().cloned().unwrap_or(V::Nil),\n        V::List(xs) => xs.first().cloned().unwrap_or(V::Nil),\n        _ => V::Nil,\n    }\n}\n\n\nfn flatten_into(x: &V, out: &mut Vec<V>) {\n    match x {\n        V::Vector(_) | V::List(_) => {\n            for y in items(x) {\n                flatten_into(&y, out);\n            }\n        }\n        _ => out.push(x.clone()),\n    }\n}\n\npub fn c_flatten(a: &[V]) -> V {\n    if is_lazy(&a[0]) || items(&a[0]).iter().any(is_lazy) {\n        return lazy_flatten(vec![a[0].clone()]);\n    }\n    let mut out = Vec::new();\n    for x in items(&a[0]) {\n        flatten_into(&x, &mut out);\n    }\n    listv(out)\n}\n\n// ---- self-hosting helpers -------------------------------------------------\n// Used by the self-hosted transpiler (selfhost/). They are ordinary core\n// functions, so generated programs can use them too.\n\npub fn c_slurp(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(p) => match std::fs::read_to_string(p.as_ref()) {\n            Ok(x) => s(&x),\n            Err(e) => fail(&format!(\"{}: {}\", p, e)),\n        },\n        _ => fail(\"slurp expects a path string\"),\n    }\n}\n\npub fn c_spit(a: &[V]) -> V {\n    match (&a[0], &a[1]) {\n        (V::Str(p), v) => {\n            let text = match v {\n                V::Str(x) => x.to_string(),\n                _ => pr(v, false),\n            };\n            match std::fs::write(p.as_ref(), text) {\n                Ok(_) => V::Nil,\n                Err(e) => fail(&format!(\"{}: {}\", p, e)),\n            }\n        }\n        _ => fail(\"spit expects a path and a value\"),\n    }\n}\n\npub fn c_argv(_a: &[V]) -> V {\n    vecv(std::env::args().skip(1).map(|x| s(&x)).collect())\n}\n\npub fn c_stdin_slurp(_a: &[V]) -> V {\n    let mut out = String::new();\n    match std::io::Read::read_to_string(&mut std::io::stdin(), &mut out) {\n        Ok(_) => V::Str(Rc::from(out)),\n        Err(e) => fail(&format!(\"reading stdin: {}\", e)),\n    }\n}\n\npub fn c_exit(a: &[V]) -> V {\n    let code = match a.first() {\n        Some(V::Int(i)) => *i as i32,\n        _ => 0,\n    };\n    std::process::exit(code)\n}\n\npub fn c_parse_number(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => {\n            if let Ok(i) = x.parse::<i64>() {\n                V::Int(i)\n            } else if let Ok(f) = x.parse::<f64>() {\n                V::Float(f)\n            } else {\n                V::Nil\n            }\n        }\n        _ => V::Nil,\n    }\n}\n\npub fn c_char_from_code(a: &[V]) -> V {\n    match &a[0] {\n        V::Int(i) => match char::from_u32(*i as u32) {\n            Some(c) => s(&c.to_string()),\n            None => V::Nil,\n        },\n        _ => V::Nil,\n    }\n}\n\n/// Rust `{:?}` for a string, including the surrounding quotes.\npub fn c_rust_str(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => s(&format!(\"{:?}\", x.as_ref())),\n        _ => s(\"\"),\n    }\n}\n\n/// Rust `{:?}` for a char (the value is a one-character string).\npub fn c_rust_char(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => match x.chars().next() {\n            Some(c) => s(&format!(\"{:?}\", c)),\n            None => s(\"\"),\n        },\n        _ => s(\"\"),\n    }\n}\n\n/// Rust `{:?}` for an f64, so generated float literals round-trip.\npub fn c_rust_float(a: &[V]) -> V {\n    match &a[0] {\n        V::Float(f) => s(&format!(\"{:?}\", f)),\n        V::Int(i) => s(&format!(\"{}.0\", i)),\n        _ => s(\"\"),\n    }\n}\n\npub fn c_rust_hex(a: &[V]) -> V {\n    match &a[0] {\n        V::Int(i) => s(&format!(\"{:x}\", i)),\n        _ => s(\"\"),\n    }\n}\n\npub fn c_subs(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => {\n            let chars: Vec<char> = x.chars().collect();\n            let start = to_i64(&a[1]).max(0) as usize;\n            let end = if a.len() > 2 {\n                to_i64(&a[2]).max(0) as usize\n            } else {\n                chars.len()\n            };\n            let end = end.min(chars.len());\n            let start = start.min(end);\n            s(&chars[start..end].iter().collect::<String>())\n        }\n        _ => s(\"\"),\n    }\n}\n\n/// Characters of a string as one-character strings.\npub fn c_chars(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => vecv(x.chars().map(|c| s(&c.to_string())).collect()),\n        _ => vecv(vec![]),\n    }\n}\n\npub fn c_eprintln(a: &[V]) -> V {\n    eprintln!(\"{}\", print_joined(a, false));\n    V::Nil\n}\n\npub fn c_char_code(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => match x.chars().next() {\n            Some(c) => V::Int(c as i64),\n            None => V::Nil,\n        },\n        _ => V::Nil,\n    }\n}\n\npub fn c_parse_hex(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => match u32::from_str_radix(x, 16) {\n            Ok(n) => V::Int(n as i64),\n            Err(_) => V::Nil,\n        },\n        _ => V::Nil,\n    }\n}\n\npub fn str_replace(a: &[V]) -> V {\n    match (&a[0], &a[1], &a[2]) {\n        (V::Str(s), V::Str(from), V::Str(to)) => {\n            V::Str(Rc::from(s.replace(from.as_ref(), to.as_ref())))\n        }\n        _ => a[0].clone(),\n    }\n}\n\n// ---- entry point helpers --------------------------------------------------\n\npub fn run_main(body: fn()) {\n    cljd_run_main(body, false);\n}\n\npub fn run_repl_main(body: fn()) {\n    cljd_run_main(body, true);\n}\n\nfn cljd_run_main(body: fn(), repl: bool) {\n    panic::set_hook(Box::new(|info| {\n        if info.payload().downcast_ref::<CljThrow>().is_none() {\n            eprintln!(\"{}\", info);\n        }\n    }));\n    if let Err(p) = panic::catch_unwind(AssertUnwindSafe(body)) {\n        if p.is::<CljThrow>() {\n            let _ = std::io::stdout().flush();\n            eprintln!(\"Uncaught exception: {}\", pr(&take_ex(), true));\n            if repl && std::env::var_os(\"CLJD2RUST_REPL_REDEFINE\").is_none() {\n                cljd_commit_repl_state();\n            }\n            std::process::exit(1);\n        }\n        panic::resume_unwind(p);\n    }\n    let _ = std::io::stdout().flush();\n    if repl {\n        cljd_commit_repl_state();\n    }\n}\n\nfn cljd_commit_repl_state() {\n    if let Err(error) = cljd_save_repl_state() {\n        eprintln!(\"cljd2rust: could not save REPL state: {error}\");\n        std::process::exit(1);\n    }\n}\n\n// ---- compiler REPL --------------------------------------------------------\n\nstruct ReplDirectory(std::path::PathBuf);\n\nimpl ReplDirectory {\n    fn create() -> std::io::Result<Self> {\n        for attempt in 0..100 {\n            let path = std::env::temp_dir().join(format!(\n                \"cljd2rust-repl-{}-{attempt}\", std::process::id()\n            ));\n            let mut builder = std::fs::DirBuilder::new();\n            #[cfg(unix)]\n            {\n                use std::os::unix::fs::DirBuilderExt;\n                builder.mode(0o700);\n            }\n            match builder.create(&path) {\n                Ok(()) => return Ok(Self(path)),\n                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,\n                Err(e) => return Err(e),\n            }\n        }\n        Err(std::io::Error::new(\n            std::io::ErrorKind::AlreadyExists, \"could not create a REPL workspace\",\n        ))\n    }\n}\n\nimpl Drop for ReplDirectory {\n    fn drop(&mut self) {\n        let _ = std::fs::remove_dir_all(&self.0);\n    }\n}\n\n#[derive(Clone)]\nstruct ReplForm {\n    text: String,\n    line: usize,\n    column: usize,\n}\n\nfn append_repl_form(source: &mut String, origins: &mut Vec<(usize, usize)>, form: &ReplForm) {\n    for (index, _) in form.text.split('\\n').enumerate() {\n        origins.push((form.line + index, if index == 0 { form.column } else { 1 }));\n    }\n    source.push_str(&form.text);\n    source.push('\\n');\n}\n\nfn repl_error_location(error: &str, origins: &[(usize, usize)]) -> String {\n    let Some(rest) = error.strip_prefix(\"line \") else {\n        return error.to_string();\n    };\n    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();\n    let Ok(line) = rest[..digits].parse::<usize>() else {\n        return error.to_string();\n    };\n    match line.checked_sub(1).and_then(|i| origins.get(i)) {\n        Some((original, _)) => format!(\"line {original}{}\", &rest[digits..]),\n        None => error.to_string(),\n    }\n}\n\npub fn cljd_repl(\n    read: impl Fn(&str) -> Result<Vec<(String, String, String)>, String>,\n    compile: impl Fn(&str) -> Result<String, String>,\n) -> Result<(), String> {\n    use std::io::{BufRead, IsTerminal};\n    use std::process::{Command, Stdio};\n\n    let stdin = std::io::stdin();\n    let interactive = stdin.is_terminal();\n    let mut stdin = stdin.lock();\n    let dir = ReplDirectory::create().map_err(|e| e.to_string())?;\n    let rust = dir.0.join(\"session.rs\");\n    let state = dir.0.join(\"state\");\n    let exe = dir.0.join(format!(\"session{}\", std::env::consts::EXE_SUFFIX));\n    let mut definitions = Vec::<(String, ReplForm)>::new();\n    let mut pending = String::new();\n    let mut incomplete = None;\n    let mut input_line = 0;\n    let mut pending_line = 1;\n\n    if interactive {\n        println!(\"cljd2rust REPL (:help for commands)\");\n    }\n    loop {\n        if interactive {\n            print!(\"{}\", if pending.is_empty() { \"user=> \" } else { \"... \" });\n            std::io::stdout().flush().map_err(|e| e.to_string())?;\n        }\n        let mut line = String::new();\n        if stdin.read_line(&mut line).map_err(|e| e.to_string())? == 0 {\n            return match incomplete {\n                Some(error) => Err(error),\n                None => Ok(()),\n            };\n        }\n        input_line += 1;\n        if line.trim() == \":quit\" {\n            return Ok(());\n        }\n        if pending.is_empty() && line.trim() == \":help\" {\n            println!(\"Enter Clojure forms. :reset clears definitions; :quit exits.\");\n            continue;\n        }\n        if pending.is_empty() && line.trim() == \":reset\" {\n            definitions.clear();\n            match std::fs::remove_file(&state) {\n                Ok(()) => {}\n                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}\n                Err(error) => return Err(error.to_string()),\n            }\n            continue;\n        }\n        if pending.is_empty() {\n            pending_line = input_line;\n        }\n        pending.push_str(&line);\n\n        let forms = match read(&pending) {\n            Ok(forms) => forms,\n            Err(error) if error.contains(\": unexpected end of input\")\n                || error.contains(\": unterminated string\") =>\n            {\n                incomplete = Some(error);\n                continue;\n            }\n            Err(error) => {\n                eprintln!(\"cljd2rust: {error}\");\n                pending.clear();\n                incomplete = None;\n                continue;\n            }\n        };\n        pending.clear();\n        incomplete = None;\n\n        let mut line = pending_line;\n        let mut column = 1;\n        for (text, kind, name) in forms {\n            let form = ReplForm { text, line, column };\n            for ch in form.text.chars() {\n                if ch == '\\n' {\n                    line += 1;\n                    column = 1;\n                } else {\n                    column += 1;\n                }\n            }\n            let mut next = definitions.clone();\n            if !kind.is_empty() {\n                // Unnamed definitions (methods, extensions) are keyed by their text.\n                let key = match kind.as_str() {\n                    \"ns\" => \":ns\".to_string(),\n                    \"defmethod\" | \"extend-type\" | \"extend-protocol\" | \"derive\" => {\n                        format!(\"{kind} {}\", form.text.trim())\n                    }\n                    _ => name.clone(),\n                };\n                if let Some((_, previous)) = next.iter_mut().find(|(k, _)| *k == key) {\n                    if kind == \"defonce\" {\n                        println!(\"{name}\");\n                        continue;\n                    }\n                    *previous = form.clone();\n                } else {\n                    next.push((key, form.clone()));\n                }\n            }\n            let mut source = String::new();\n            let mut origins = Vec::new();\n            for (_, definition) in &next {\n                append_repl_form(&mut source, &mut origins, definition);\n            }\n            if kind.is_empty() {\n                source.push_str(\"(prn\\n\");\n                origins.push((form.line, form.column));\n                append_repl_form(&mut source, &mut origins, &form);\n                source.push(')');\n            } else if matches!(kind.as_str(), \"def\" | \"defonce\") {\n                source.push_str(&format!(\"(do {name})\"));\n                origins.push((form.line, form.column));\n            }\n            let program = match compile(&source) {\n                Ok(program) => program,\n                Err(error) => {\n                    eprintln!(\"cljd2rust: {}\", repl_error_location(&error, &origins));\n                    continue;\n                }\n            };\n            std::fs::write(&rust, &program).map_err(|e| e.to_string())?;\n            if !cljd_rustc(&rust, &exe, \"<repl>\", &source, &program, &origins)? {\n                continue;\n            }\n            let mut child = Command::new(&exe);\n            child.env(\"CLJD2RUST_REPL_STATE\", &state);\n            child.env_remove(\"CLJD2RUST_REPL_REDEFINE\");\n            if !name.is_empty() {\n                child.env(\"CLJD2RUST_REPL_REDEFINE\", &name);\n            }\n            let status = child\n                .stdin(Stdio::null())\n                .status()\n                .map_err(|e| format!(\"could not run REPL form: {e}\"))?;\n            if status.success() {\n                definitions = next;\n                if !kind.is_empty() && !name.is_empty() {\n                    println!(\"{name}\");\n                }\n            }\n        }\n    }\n}\n\npub fn c_cljd_repl(args: &[V]) -> V {\n    let invoke = |callback: &V, source: &str| {\n        let result = call(callback, &[s(source)]);\n        let fields = items(&result);\n        match fields.as_slice() {\n            [V::Nil, value] => Ok(value.clone()),\n            [error, _] => Err(pr(error, false)),\n            _ => unreachable!(\"REPL callback must return [error value]\"),\n        }\n    };\n    let result = cljd_repl(\n        |source| {\n            Ok(items(&invoke(&args[0], source)?)\n                .iter()\n                .map(|form| {\n                    let fields = items(form);\n                    (pr(&fields[0], false), pr(&fields[1], false), pr(&fields[2], false))\n                })\n                .collect())\n        },\n        |source| invoke(&args[1], source).map(|program| pr(&program, false)),\n    );\n    match result {\n        Ok(()) => V::Nil,\n        Err(error) => fail(&error),\n    }\n}\n\n// Generated expressions carry nested location comments in mapped builds.\n#[derive(Clone, Copy)]\nstruct CljdSpan {\n    start: (usize, usize),\n    end: (usize, usize),\n    source: (usize, usize),\n}\n\nfn cljd_spans(program: &str) -> Vec<CljdSpan> {\n    let mut open = Vec::new();\n    let mut spans = Vec::new();\n    for (index, text) in program.lines().enumerate() {\n        let line = index + 1;\n        let Some(marker) = text.strip_prefix(\"/*@cljd:\") else { continue };\n        let Some((location, _)) = marker.split_once(\"*/\") else { continue };\n        if location == \"end\" {\n            if let Some((start, source)) = open.pop() {\n                spans.push(CljdSpan { start, end: (line, 1), source });\n            }\n        } else if let Some((ln, col)) = location.split_once(':') {\n            if let (Ok(ln), Ok(col)) = (ln.parse(), col.parse()) {\n                open.push(((line, location.len() + 11), (ln, col)));\n            }\n        }\n    }\n    spans.sort_by_key(|span| span.start);\n    spans\n}\n\nfn cljd_json_string(text: &str) -> String {\n    let mut result = String::from(\"\\\"\");\n    for ch in text.chars() {\n        match ch {\n            '\"' => result.push_str(\"\\\\\\\"\"),\n            '\\\\' => result.push_str(\"\\\\\\\\\"),\n            ch if ch.is_control() => result.push_str(&format!(\"\\\\u{:04x}\", ch as u32)),\n            ch => result.push(ch),\n        }\n    }\n    result.push('\"');\n    result\n}\n\npub fn cljd_write_rust(\n    input: &str, source: &str, output: &str, program: &str, mapped: bool, build: bool,\n) -> Result<(), String> {\n    std::fs::write(output, program).map_err(|e| format!(\"{output}: {e}\"))?;\n    if mapped || build {\n        let path = format!(\"{output}.map\");\n        let mut map = format!(\"{{\\\"version\\\":1,\\\"source\\\":{},\\\"spans\\\":[\\n\", cljd_json_string(input));\n        for (index, span) in cljd_spans(program).iter().enumerate() {\n            if index != 0 {\n                map.push_str(\",\\n\");\n            }\n            let (start_line, start_col) = span.start;\n            let (end_line, end_col) = span.end;\n            let (line, column) = span.source;\n            map.push_str(&format!(\n                \"  {{\\\"generatedStart\\\":[{start_line},{start_col}],\\\"generatedEnd\\\":[{end_line},{end_col}],\\\"original\\\":[{line},{column}]}}\"\n            ));\n        }\n        map.push_str(\"\\n]}\\n\");\n        std::fs::write(&path, map).map_err(|e| format!(\"{path}: {e}\"))?;\n    }\n    if build {\n        let exe = format!(\"{output}.bin{}\", std::env::consts::EXE_SUFFIX);\n        if !cljd_rustc(std::path::Path::new(output), std::path::Path::new(&exe), input, source, program, &[])? {\n            return Err(\"rustc failed\".to_string());\n        }\n    }\n    Ok(())\n}\n\nfn cljd_rustc(\n    rust: &std::path::Path, exe: &std::path::Path, input: &str, source: &str, program: &str,\n    origins: &[(usize, usize)],\n) -> Result<bool, String> {\n    use std::process::{Command, Stdio};\n    let rustc = std::env::var_os(\"RUSTC\").unwrap_or_else(|| \"rustc\".into());\n    let result = Command::new(rustc)\n        .args([\"--edition=2021\", \"--color=never\", \"--crate-name\", \"cljd_program\", \"-o\"])\n        .arg(exe)\n        .arg(rust)\n        .stdin(Stdio::null())\n        .output()\n        .map_err(|e| format!(\"could not run rustc: {e}\"))?;\n    let spans = cljd_spans(program);\n    let diagnostics = String::from_utf8_lossy(&result.stderr);\n    let rust_path = rust.to_string_lossy();\n    let source_lines: Vec<_> = source.lines().collect();\n    for diagnostic in diagnostics.lines() {\n        eprintln!(\"{diagnostic}\");\n        let trimmed = diagnostic.trim_start();\n        let Some(location) = trimmed.strip_prefix(\"--> \").or_else(|| trimmed.strip_prefix(\"::: \")) else {\n            continue;\n        };\n        let Some(location) = location.strip_prefix(rust_path.as_ref()).and_then(|p| p.strip_prefix(':')) else {\n            continue;\n        };\n        let Some((line, column)) = location.split_once(':') else { continue };\n        let (Ok(line), Ok(column)) = (line.parse(), column.parse()) else { continue };\n        if let Some(span) = spans.iter().rev().find(|span| span.start <= (line, column) && (line, column) < span.end) {\n            let (line, column) = span.source;\n            let (original_line, original_column) = origins.get(line.saturating_sub(1))\n                .map_or((line, column), |&(line, start_column)| (line, start_column + column - 1));\n            eprintln!(\"  Clojure source: {input}:{original_line}:{original_column}\");\n            if let Some(text) = source_lines.get(line.saturating_sub(1)) {\n                eprintln!(\"  | {text}\");\n                eprintln!(\"  | {}^\", \" \".repeat(column.saturating_sub(1)));\n            }\n        }\n    }\n    Ok(result.status.success())\n}\n\npub fn c_write_rust(args: &[V]) -> V {\n    match cljd_write_rust(\n        &pr(&args[0], false), &pr(&args[1], false), &pr(&args[2], false), &pr(&args[3], false),\n        matches!(args[4], V::Bool(true)), matches!(args[5], V::Bool(true)),\n    ) {\n        Ok(()) => V::Nil,\n        Err(error) => fail(&error),\n    }\n}\n\n// Convert the shared macro interpreter's forms to the self-hosted compiler's AST.\nfn cljd_form_value(form: &crate::reader::Form) -> V {\n    use crate::reader::K;\n\n    let seq = |forms: &[crate::reader::Form]| vecv(forms.iter().map(cljd_form_value).collect());\n    let (kind, value) = match &form.k {\n        K::Nil => (\"nil\", V::Nil),\n        K::Bool(v) => (\"bool\", V::Bool(*v)),\n        K::Int(v) => (\"int\", V::Int(*v)),\n        K::Float(v) => (\"float\", V::Float(*v)),\n        K::Str(v) => (\"str\", s(v)),\n        K::Char(v) => (\"char\", s(&v.to_string())),\n        K::Kw(v) => (\"kw\", s(v)),\n        K::Sym(v) => (\"sym\", s(v)),\n        K::List(v) => (\"list\", seq(v)),\n        K::Vector(v) => (\"vector\", seq(v)),\n        K::Set(v) => (\"set\", seq(v)),\n        K::Map(v) => (\"map\", seq(v)),\n        K::FnLit(v) => (\"fnlit\", seq(v)),\n        K::Quote(v) => (\"quote\", cljd_form_value(v)),\n        K::Deref(v) => (\"deref\", cljd_form_value(v)),\n        K::SyntaxQuote(v) => (\"syntax-quote\", cljd_form_value(v)),\n        K::Unquote(v) => (\"unquote\", cljd_form_value(v)),\n        K::UnquoteSplice(v) => (\"unquote-splice\", cljd_form_value(v)),\n    };\n    mapv(vec![\n        kw(\"k\"), kw(kind), kw(\"v\"), value,\n        kw(\"line\"), V::Int(form.line as i64),\n        kw(\"column\"), V::Int(form.column as i64),\n    ])\n}\n\npub fn c_expand_macros(args: &[V]) -> V {\n    let source = pr(&args[0], false);\n    let input = pr(&args[1], false);\n    let base = std::path::Path::new(&input).parent()\n        .filter(|parent| !parent.as_os_str().is_empty())\n        .unwrap_or_else(|| std::path::Path::new(\".\"));\n    let mut reader = crate::reader::Reader::new(&source);\n    let mut forms = Vec::new();\n    loop {\n        match reader.next_form() {\n            Ok(Some(form)) => forms.push(form),\n            Ok(None) => break,\n            Err(error) => fail(&error),\n        }\n    }\n    match crate::macros::expand_program(forms, base) {\n        Ok(forms) => vecv(forms.iter().map(cljd_form_value).collect()),\n        Err(error) => fail(&error),\n    }\n}\n\ntype CljdGlobals = std::collections::BTreeMap<String, V>;\n\nthread_local! {\n    static CLJD_REPL_GLOBALS: RefCell<CljdGlobals> = RefCell::new(cljd_load_repl_state());\n}\n\nfn cljd_repl_global(name: &str, initialize: impl FnOnce() -> V) -> V {\n    if let Some(value) = CLJD_REPL_GLOBALS.with(|state| state.borrow().get(name).cloned()) {\n        return value;\n    }\n    let value = initialize();\n    CLJD_REPL_GLOBALS.with(|state| state.borrow_mut().insert(name.to_string(), value.clone()));\n    value\n}\n\nfn cljd_load_repl_state() -> CljdGlobals {\n    let mut globals = CljdGlobals::new();\n    if let Some(path) = std::env::var_os(\"CLJD2RUST_REPL_STATE\") {\n        if let Ok(data) = std::fs::read(path) {\n            let mut bytes = data.as_slice();\n            let mut atoms = Vec::new();\n            while !bytes.is_empty() {\n                let entry = cljd_read_string(&mut bytes)\n                    .and_then(|name| cljd_read_value(&mut bytes, &mut atoms).map(|value| (name, value)));\n                let Some((name, value)) = entry else { fail(\"invalid REPL state\") };\n                globals.insert(name, value);\n            }\n        }\n    }\n    if let Ok(name) = std::env::var(\"CLJD2RUST_REPL_REDEFINE\") {\n        globals.remove(&name);\n    }\n    globals\n}\n\nfn cljd_save_repl_state() -> std::io::Result<()> {\n    let Some(path) = std::env::var_os(\"CLJD2RUST_REPL_STATE\") else { return Ok(()) };\n    let path = std::path::PathBuf::from(path);\n    let mut bytes = Vec::new();\n    let mut atoms = std::collections::HashMap::new();\n    CLJD_REPL_GLOBALS.with(|state| {\n        for (name, value) in state.borrow().iter() {\n            let start = bytes.len();\n            let atom_count = atoms.len();\n            cljd_write_string(&mut bytes, name);\n            if !cljd_write_value(&mut bytes, &mut atoms, value) {\n                // Functions are executable code and are rebuilt from their definitions.\n                bytes.truncate(start);\n                atoms.retain(|_, index| *index < atom_count);\n            }\n        }\n    });\n    let temporary = path.with_extension(\"new\");\n    std::fs::write(&temporary, bytes)?;\n    std::fs::rename(temporary, path)\n}\n\nfn cljd_write_string(bytes: &mut Vec<u8>, text: &str) {\n    bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());\n    bytes.extend_from_slice(text.as_bytes());\n}\n\nfn cljd_write_value(\n    bytes: &mut Vec<u8>, atoms: &mut std::collections::HashMap<*const RefCell<V>, usize>, value: &V,\n) -> bool {\n    match value {\n        V::Nil => bytes.push(b'n'),\n        V::Bool(value) => bytes.push(if *value { b't' } else { b'f' }),\n        V::Int(value) => {\n            bytes.push(b'i');\n            bytes.extend_from_slice(&value.to_le_bytes());\n        }\n        V::Float(value) => {\n            bytes.push(b'd');\n            bytes.extend_from_slice(&value.to_le_bytes());\n        }\n        V::Char(value) => {\n            bytes.push(b'c');\n            bytes.extend_from_slice(&(*value as u64).to_le_bytes());\n        }\n        V::Str(text) | V::Kw(text) | V::Sym(text) => {\n            bytes.push(match value { V::Str(_) => b's', V::Kw(_) => b'k', _ => b'y' });\n            cljd_write_string(bytes, text);\n        }\n        V::Vector(values) | V::List(values) | V::Set(values) => {\n            bytes.push(match value { V::Vector(_) => b'v', V::List(_) => b'l', _ => b'e' });\n            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());\n            return values.iter().all(|value| cljd_write_value(bytes, atoms, value));\n        }\n        V::Map(values) => {\n            bytes.push(b'm');\n            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());\n            return values.iter().all(|(key, value)| {\n                cljd_write_value(bytes, atoms, key) && cljd_write_value(bytes, atoms, value)\n            });\n        }\n        // Lazy seqs may be infinite and objects may hold code, so both are\n        // rebuilt from their definitions like functions.\n        V::Lazy(_) | V::Obj(_) => return false,\n        V::Atom(atom) => {\n            let ptr = Rc::as_ptr(atom);\n            if let Some(index) = atoms.get(&ptr) {\n                bytes.push(b'r');\n                bytes.extend_from_slice(&(*index as u64).to_le_bytes());\n            } else {\n                atoms.insert(ptr, atoms.len());\n                bytes.push(b'a');\n                return cljd_write_value(bytes, atoms, &atom.borrow());\n            }\n        }\n        V::Fn(_) => return false,\n    }\n    true\n}\n\nfn cljd_read_word(bytes: &mut &[u8]) -> Option<[u8; 8]> {\n    let (word, rest) = bytes.split_at_checked(8)?;\n    *bytes = rest;\n    word.try_into().ok()\n}\n\nfn cljd_read_string(bytes: &mut &[u8]) -> Option<String> {\n    let length = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;\n    let (text, rest) = bytes.split_at_checked(length)?;\n    *bytes = rest;\n    std::str::from_utf8(text).ok().map(str::to_owned)\n}\n\nfn cljd_read_value(bytes: &mut &[u8], atoms: &mut Vec<Rc<RefCell<V>>>) -> Option<V> {\n    let (&tag, rest) = bytes.split_first()?;\n    *bytes = rest;\n    Some(match tag {\n        b'n' => V::Nil,\n        b't' => V::Bool(true),\n        b'f' => V::Bool(false),\n        b'i' => V::Int(i64::from_le_bytes(cljd_read_word(bytes)?)),\n        b'd' => V::Float(f64::from_le_bytes(cljd_read_word(bytes)?)),\n        b'c' => V::Char(char::from_u32(u32::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?)?),\n        b's' => s(&cljd_read_string(bytes)?),\n        b'k' => kw(&cljd_read_string(bytes)?),\n        b'y' => sym(&cljd_read_string(bytes)?),\n        b'v' | b'l' | b'e' | b'm' => {\n            let length = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;\n            let length = if tag == b'm' { length.checked_mul(2)? } else { length };\n            if length > bytes.len() { return None; }\n            let values = (0..length).map(|_| cljd_read_value(bytes, atoms)).collect::<Option<Vec<_>>>()?;\n            match tag {\n                b'v' => vecv(values),\n                b'l' => listv(values),\n                b'e' => setv(values),\n                _ => mapv(values),\n            }\n        }\n        b'a' => {\n            let atom = Rc::new(RefCell::new(V::Nil));\n            atoms.push(atom.clone());\n            *atom.borrow_mut() = cljd_read_value(bytes, atoms)?;\n            V::Atom(atom)\n        }\n        b'r' => {\n            let index = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;\n            V::Atom(atoms.get(index)?.clone())\n        }\n        _ => return None,\n    })\n}\n\n// ---- lazy sequences -------------------------------------------------------\n// Functions that take sequences stay eager for vectors, lists, maps and sets,\n// and become lazy when one of their sequence arguments is a lazy seq.\n\nfn lazy_step(f: impl FnOnce() -> Option<(V, V)> + 'static) -> V {\n    V::Lazy(Rc::new(LazySeq { state: RefCell::new(LazyState::Pending(Box::new(f))) }))\n}\n\nfn cons_cell(first: V, rest: V) -> V {\n    V::Lazy(Rc::new(LazySeq { state: RefCell::new(LazyState::Done(Some((first, rest)))) }))\n}\n\nfn force(l: &LazySeq) -> Option<(V, V)> {\n    let pending = {\n        let mut st = l.state.borrow_mut();\n        match &*st {\n            LazyState::Done(r) => return r.clone(),\n            LazyState::Pending(_) => std::mem::replace(&mut *st, LazyState::Done(None)),\n        }\n    };\n    let LazyState::Pending(f) = pending else { unreachable!() };\n    let r = f();\n    *l.state.borrow_mut() = LazyState::Done(r.clone());\n    r\n}\n\nfn slice_seq(xs: Rc<Vec<V>>, i: usize) -> V {\n    if i >= xs.len() {\n        return V::Nil;\n    }\n    lazy_step(move || slice_step(&xs, i))\n}\n\nfn slice_step(xs: &Rc<Vec<V>>, i: usize) -> Option<(V, V)> {\n    xs.get(i).map(|x| (x.clone(), slice_seq(xs.clone(), i + 1)))\n}\n\n// One step of any seqable value: None when empty, else (first, rest).\npub fn seq_step(v: &V) -> Option<(V, V)> {\n    match v {\n        V::Nil => None,\n        V::Lazy(l) => force(l),\n        V::Vector(x) | V::List(x) | V::Set(x) => slice_step(x, 0),\n        other => slice_step(&Rc::new(items(other)), 0),\n    }\n}\n\nfn is_lazy(v: &V) -> bool {\n    matches!(v, V::Lazy(_))\n}\n\nfn any_lazy(xs: &[V]) -> bool {\n    xs.iter().any(is_lazy)\n}\n\nfn realize(v: &V) -> Vec<V> {\n    let mut out = Vec::new();\n    let mut cur = v.clone();\n    while let Some((x, rest)) = seq_step(&cur) {\n        out.push(x);\n        cur = rest;\n    }\n    out\n}\n\npub fn c_rt_lazy_seq(a: &[V]) -> V {\n    let f = a[0].clone();\n    lazy_step(move || seq_step(&call(&f, &[])))\n}\n\nfn lazy_take(n: i64, coll: V) -> V {\n    lazy_step(move || {\n        if n <= 0 {\n            return None;\n        }\n        seq_step(&coll).map(|(x, rest)| (x, lazy_take(n - 1, rest)))\n    })\n}\n\nfn lazy_drop(n: i64, coll: V) -> V {\n    lazy_step(move || {\n        let mut cur = coll;\n        for _ in 0..n.max(0) {\n            match seq_step(&cur) {\n                Some((_, rest)) => cur = rest,\n                None => return None,\n            }\n        }\n        seq_step(&cur)\n    })\n}\n\nfn lazy_take_while(f: V, coll: V) -> V {\n    lazy_step(move || match seq_step(&coll) {\n        Some((x, rest)) if truthy(&call(&f, &[x.clone()])) => Some((x, lazy_take_while(f, rest))),\n        _ => None,\n    })\n}\n\nfn lazy_drop_while(f: V, coll: V) -> V {\n    lazy_step(move || {\n        let mut cur = coll;\n        loop {\n            match seq_step(&cur) {\n                Some((x, rest)) if truthy(&call(&f, &[x.clone()])) => cur = rest,\n                Some(step) => return Some(step),\n                None => return None,\n            }\n        }\n    })\n}\n\nfn lazy_map(f: V, colls: Vec<V>) -> V {\n    lazy_step(move || {\n        let mut firsts = Vec::new();\n        let mut rests = Vec::new();\n        for c in &colls {\n            let (x, rest) = seq_step(c)?;\n            firsts.push(x);\n            rests.push(rest);\n        }\n        Some((call(&f, &firsts), lazy_map(f, rests)))\n    })\n}\n\nfn lazy_map_indexed(f: V, i: i64, coll: V) -> V {\n    lazy_step(move || {\n        let (x, rest) = seq_step(&coll)?;\n        Some((call(&f, &[V::Int(i), x]), lazy_map_indexed(f, i + 1, rest)))\n    })\n}\n\n// Keeps x when (f x) is truthy (keep_result=false) or keeps the non-nil\n// result of (f x) (keep_result=true); `negate` flips the test for `remove`.\nfn lazy_filter(f: V, coll: V, negate: bool, keep_result: bool) -> V {\n    lazy_step(move || {\n        let mut cur = coll;\n        loop {\n            let (x, rest) = seq_step(&cur)?;\n            let r = call(&f, &[x.clone()]);\n            if keep_result {\n                if !matches!(r, V::Nil) {\n                    return Some((r, lazy_filter(f, rest, negate, keep_result)));\n                }\n            } else if truthy(&r) != negate {\n                return Some((x, lazy_filter(f, rest, negate, keep_result)));\n            }\n            cur = rest;\n        }\n    })\n}\n\nfn lazy_concat(colls: Vec<V>, i: usize, cur: V) -> V {\n    lazy_step(move || {\n        let mut i = i;\n        let mut cur = cur;\n        loop {\n            if let Some((x, rest)) = seq_step(&cur) {\n                return Some((x, lazy_concat(colls, i, rest)));\n            }\n            if i >= colls.len() {\n                return None;\n            }\n            cur = colls[i].clone();\n            i += 1;\n        }\n    })\n}\n\nfn lazy_mapcat(f: V, coll: V, cur: V) -> V {\n    lazy_step(move || {\n        let mut coll = coll;\n        let mut cur = cur;\n        loop {\n            if let Some((x, rest)) = seq_step(&cur) {\n                return Some((x, lazy_mapcat(f, coll, rest)));\n            }\n            let (x, more) = seq_step(&coll)?;\n            cur = call(&f, &[x]);\n            coll = more;\n        }\n    })\n}\n\nfn lazy_distinct(coll: V, seen: Rc<Vec<V>>) -> V {\n    lazy_step(move || {\n        let mut cur = coll;\n        loop {\n            let (x, rest) = seq_step(&cur)?;\n            if !seen.iter().any(|y| eq(y, &x)) {\n                let mut more = (*seen).clone();\n                more.push(x.clone());\n                return Some((x, lazy_distinct(rest, Rc::new(more))));\n            }\n            cur = rest;\n        }\n    })\n}\n\nfn lazy_partition(n: usize, step: usize, pad: Option<V>, coll: V) -> V {\n    lazy_step(move || {\n        let mut chunk = Vec::new();\n        let mut cur = coll.clone();\n        while chunk.len() < n {\n            match seq_step(&cur) {\n                Some((x, rest)) => {\n                    chunk.push(x);\n                    cur = rest;\n                }\n                None => break,\n            }\n        }\n        if chunk.is_empty() {\n            return None;\n        }\n        if chunk.len() < n {\n            let pad = pad.as_ref()?;\n            chunk.extend(realize(pad).into_iter().take(n - chunk.len()));\n            return Some((listv(chunk), V::Nil));\n        }\n        let next = lazy_drop(step as i64, coll);\n        Some((listv(chunk), lazy_partition(n, step, pad, next)))\n    })\n}\n\nfn lazy_flatten(stack: Vec<V>) -> V {\n    lazy_step(move || {\n        let mut stack = stack;\n        while let Some(top) = stack.pop() {\n            if let Some((x, rest)) = seq_step(&top) {\n                stack.push(rest);\n                if matches!(x, V::Vector(_) | V::List(_) | V::Lazy(_)) {\n                    stack.push(x);\n                } else {\n                    return Some((x, lazy_flatten(stack)));\n                }\n            }\n        }\n        None\n    })\n}\n\nfn lazy_iterate(f: V, x: V) -> V {\n    let x2 = x.clone();\n    cons_cell(x, lazy_step(move || {\n        let next = call(&f, &[x2]);\n        seq_step(&lazy_iterate(f, next))\n    }))\n}\n\nfn lazy_repeatedly(f: V) -> V {\n    lazy_step(move || Some((call(&f, &[]), lazy_repeatedly(f))))\n}\n\nfn lazy_repeat(x: V) -> V {\n    lazy_step(move || Some((x.clone(), lazy_repeat(x))))\n}\n\nfn lazy_range(start: i64, step: i64) -> V {\n    lazy_step(move || Some((V::Int(start), lazy_range(start + step, step))))\n}\n\nfn lazy_cycle(coll: V, cur: V) -> V {\n    lazy_step(move || match seq_step(&cur) {\n        Some((x, rest)) => Some((x, lazy_cycle(coll, rest))),\n        None => {\n            let (x, rest) = seq_step(&coll)?;\n            Some((x, lazy_cycle(coll, rest)))\n        }\n    })\n}\n\npub fn c_iterate(a: &[V]) -> V {\n    lazy_iterate(a[0].clone(), a[1].clone())\n}\n\npub fn c_repeatedly(a: &[V]) -> V {\n    if a.len() == 1 {\n        return lazy_repeatedly(a[0].clone());\n    }\n    listv((0..to_i64(&a[0]).max(0)).map(|_| call(&a[1], &[])).collect())\n}\n\npub fn c_repeat(a: &[V]) -> V {\n    if a.len() == 1 {\n        return lazy_repeat(a[0].clone());\n    }\n    listv((0..to_i64(&a[0]).max(0)).map(|_| a[1].clone()).collect())\n}\n\npub fn c_cycle(a: &[V]) -> V {\n    lazy_cycle(a[0].clone(), V::Nil)\n}\n\npub fn c_realized_Q(a: &[V]) -> V {\n    match &a[0] {\n        V::Lazy(l) => V::Bool(matches!(&*l.state.borrow(), LazyState::Done(_))),\n        V::Obj(o) if o.kind == ObjKind::Delay => match obj_field(o, \"state\") {\n            V::Atom(c) => V::Bool(matches!(&*c.borrow(), V::Vector(xs) if truthy(&xs[0]))),\n            _ => V::Bool(false),\n        },\n        _ => V::Bool(true),\n    }\n}\n\npub fn c_doall(a: &[V]) -> V {\n    let v = a.last().cloned().unwrap_or(V::Nil);\n    realize(&v);\n    v\n}\n\npub fn c_dorun(a: &[V]) -> V {\n    c_doall(a);\n    V::Nil\n}\n\n// ---- objects: records, types, reify, exceptions ---------------------------\n\nfn obj(kind: ObjKind, class: &str, fields: Vec<(V, V)>, basis: Vec<V>, methods: Vec<(Rc<str>, V)>) -> V {\n    V::Obj(Rc::new(Obj {\n        kind,\n        class: Rc::from(class),\n        fields: Rc::new(fields),\n        basis: Rc::new(basis),\n        methods: Rc::new(methods),\n    }))\n}\n\nfn obj_field(o: &Obj, name: &str) -> V {\n    o.fields\n        .iter()\n        .find(|(k, _)| matches!(k, V::Kw(n) if &**n == name))\n        .map(|(_, v)| v.clone())\n        .unwrap_or(V::Nil)\n}\n\nfn is_record(v: &V) -> bool {\n    matches!(v, V::Obj(o) if o.kind == ObjKind::Record)\n}\n\n// Map entries of a map or a record.\nfn map_entries(v: &V) -> Option<&Rc<Vec<(V, V)>>> {\n    match v {\n        V::Map(m) => Some(m),\n        V::Obj(o) if o.kind == ObjKind::Record => Some(&o.fields),\n        _ => None,\n    }\n}\n\nfn with_fields(o: &Obj, fields: Vec<(V, V)>) -> V {\n    V::Obj(Rc::new(Obj {\n        kind: o.kind,\n        class: o.class.clone(),\n        fields: Rc::new(fields),\n        basis: o.basis.clone(),\n        methods: o.methods.clone(),\n    }))\n}\n\nfn pr_obj(o: &Obj, readably: bool) -> String {\n    match o.kind {\n        ObjKind::Record => {\n            let parts: Vec<String> = o\n                .fields\n                .iter()\n                .map(|(k, v)| format!(\"{} {}\", pr(k, true), pr(v, true)))\n                .collect();\n            format!(\"#{}{{{}}}\", o.class, parts.join(\", \"))\n        }\n        ObjKind::Exception => {\n            let msg = obj_field(o, \"message\");\n            if matches!(msg, V::Nil) {\n                o.class.to_string()\n            } else {\n                format!(\"{}: {}\", o.class, disp(&msg))\n            }\n        }\n        ObjKind::Reduced => format!(\"#reduced[{}]\", pr(&obj_field(o, \"val\"), readably)),\n        _ => format!(\"#object[{}]\", o.class),\n    }\n}\n\n// (rt-record \"ns.Rect\" [:w :h] [w h]) and (rt-record \"ns.Rect\" [:w :h] m)\npub fn c_rt_record(a: &[V]) -> V {\n    let class = disp(&a[0]);\n    let basis = items(&a[1]);\n    let mut fields: Vec<(V, V)> = Vec::new();\n    match &a[2] {\n        V::Vector(vals) => {\n            for (k, v) in basis.iter().zip(vals.iter()) {\n                fields.push((k.clone(), v.clone()));\n            }\n        }\n        m => {\n            let entries = map_entries(m).map(|e| (**e).clone()).unwrap_or_default();\n            for k in &basis {\n                let v = entries.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone());\n                fields.push((k.clone(), v.unwrap_or(V::Nil)));\n            }\n            for (k, v) in entries {\n                if !basis.iter().any(|b| eq(b, &k)) {\n                    fields.push((k, v));\n                }\n            }\n        }\n    }\n    obj(ObjKind::Record, &class, fields, basis, Vec::new())\n}\n\n// (rt-deftype \"ns.Pt\" [:x :y] [x y])\npub fn c_rt_deftype(a: &[V]) -> V {\n    let basis = items(&a[1]);\n    let fields = basis.iter().cloned().zip(items(&a[2])).collect();\n    obj(ObjKind::Type, &disp(&a[0]), fields, basis, Vec::new())\n}\n\n// (rt-reify [\"area\" f \"scale\" g])\npub fn c_rt_reify(a: &[V]) -> V {\n    let xs = items(&a[0]);\n    let methods = xs.chunks(2).map(|c| (Rc::from(disp(&c[0]).as_str()), c[1].clone())).collect();\n    obj(ObjKind::Reify, \"reify\", Vec::new(), Vec::new(), methods)\n}\n\npub fn c_record_Q(a: &[V]) -> V {\n    V::Bool(is_record(&a[0]))\n}\n\npub fn c_instance_Q(a: &[V]) -> V {\n    let class = disp(&a[0]);\n    V::Bool(type_keys(&a[1]).iter().any(|k| *k == class))\n}\n\n// ---- protocols ------------------------------------------------------------\n\nthread_local! {\n    // (method name, type key) -> implementation\n    static IMPLS: RefCell<std::collections::HashMap<(String, String), V>> =\n        RefCell::new(std::collections::HashMap::new());\n}\n\n// Names a value answers to when dispatching protocol methods, most specific first.\nfn type_keys(v: &V) -> Vec<String> {\n    let names: Vec<&str> = match v {\n        V::Nil => return vec![\"nil\".into(), \"Null\".into()],\n        V::Bool(_) => vec![\"bool\", \"Boolean\"],\n        V::Int(_) => vec![\"int\", \"Integer\", \"Long\", \"num\", \"Number\"],\n        V::Float(_) => vec![\"double\", \"Double\", \"num\", \"Number\"],\n        V::Char(_) => vec![\"Character\", \"char\"],\n        V::Str(_) => vec![\"String\", \"string\"],\n        V::Kw(_) => vec![\"Keyword\"],\n        V::Sym(_) => vec![\"Symbol\"],\n        V::Vector(_) => vec![\"PersistentVector\", \"IPersistentVector\", \"Vector\", \"List\", \"Sequential\"],\n        V::List(_) => vec![\"PersistentList\", \"IPersistentList\", \"ISeq\", \"Sequential\"],\n        V::Lazy(_) => vec![\"LazySeq\", \"ISeq\", \"Sequential\"],\n        V::Map(_) => vec![\"PersistentHashMap\", \"IPersistentMap\", \"Map\"],\n        V::Set(_) => vec![\"PersistentHashSet\", \"IPersistentSet\", \"Set\"],\n        V::Fn(_) => vec![\"Fn\", \"IFn\", \"Function\"],\n        V::Atom(_) => vec![\"Atom\"],\n        V::Obj(o) => {\n            let short = o.class.rsplit('.').next().unwrap_or(&o.class).to_string();\n            let mut out = vec![o.class.to_string()];\n            if short != *o.class {\n                out.push(short);\n            }\n            if o.kind == ObjKind::Record {\n                out.push(\"IPersistentMap\".into());\n            }\n            if o.kind == ObjKind::Exception {\n                out.push(\"Exception\".into());\n            }\n            out.push(\"Object\".into());\n            out.push(\"default\".into());\n            return out;\n        }\n    };\n    let mut out: Vec<String> = names.into_iter().map(String::from).collect();\n    out.push(\"Object\".into());\n    out.push(\"default\".into());\n    out\n}\n\nfn find_impl(method: &str, v: &V) -> Option<V> {\n    if let V::Obj(o) = v {\n        if let Some((_, f)) = o.methods.iter().find(|(n, _)| &**n == method) {\n            return Some(f.clone());\n        }\n    }\n    IMPLS.with(|t| {\n        let t = t.borrow();\n        type_keys(v)\n            .into_iter()\n            .find_map(|k| t.get(&(method.to_string(), k)).cloned())\n    })\n}\n\n// (rt-protocol \"Shape\" [\"area\" \"scale\"])\npub fn c_rt_protocol(a: &[V]) -> V {\n    obj(\n        ObjKind::Protocol,\n        &disp(&a[0]),\n        vec![(kw(\"methods\"), a[1].clone())],\n        Vec::new(),\n        Vec::new(),\n    )\n}\n\n// (rt-extend! \"String\" \"area\" f)\npub fn c_rt_extend_B(a: &[V]) -> V {\n    IMPLS.with(|t| t.borrow_mut().insert((disp(&a[1]), disp(&a[0])), a[2].clone()));\n    V::Nil\n}\n\n// (rt-dispatch \"Shape\" \"area\" args)\npub fn c_rt_dispatch(a: &[V]) -> V {\n    let method = disp(&a[1]);\n    let args = items(&a[2]);\n    let target = args.first().cloned().unwrap_or(V::Nil);\n    match find_impl(&method, &target) {\n        Some(f) => call(&f, &args),\n        None => fail(&format!(\n            \"No implementation of method: {} of protocol: {} found for: {}\",\n            method,\n            disp(&a[0]),\n            type_keys(&target)[0]\n        )),\n    }\n}\n\npub fn c_satisfies_Q(a: &[V]) -> V {\n    let V::Obj(p) = &a[0] else { return V::Bool(false) };\n    let methods = items(&obj_field(p, \"methods\"));\n    V::Bool(methods.iter().any(|m| find_impl(&disp(m), &a[1]).is_some()))\n}\n\npub fn c_extends_Q(a: &[V]) -> V {\n    c_satisfies_Q(a)\n}\n\n// ---- multimethods and hierarchies -----------------------------------------\n\nthread_local! {\n    static MULTI: RefCell<std::collections::HashMap<String, Vec<(V, V)>>> =\n        RefCell::new(std::collections::HashMap::new());\n    static HIERARCHY: RefCell<Vec<(V, V)>> = RefCell::new(Vec::new());\n}\n\nfn isa(child: &V, parent: &V) -> bool {\n    if eq(child, parent) {\n        return true;\n    }\n    if let (V::Vector(xs), V::Vector(ys)) = (child, parent) {\n        return xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| isa(x, y));\n    }\n    let parents: Vec<V> = HIERARCHY.with(|h| {\n        h.borrow().iter().filter(|(c, _)| eq(c, child)).map(|(_, p)| p.clone()).collect()\n    });\n    parents.iter().any(|p| isa(p, parent))\n}\n\npub fn c_derive(a: &[V]) -> V {\n    HIERARCHY.with(|h| h.borrow_mut().push((a[0].clone(), a[1].clone())));\n    V::Nil\n}\n\npub fn c_isa_Q(a: &[V]) -> V {\n    V::Bool(isa(&a[0], &a[1]))\n}\n\npub fn c_parents(a: &[V]) -> V {\n    let ps: Vec<V> = HIERARCHY.with(|h| {\n        h.borrow().iter().filter(|(c, _)| eq(c, &a[0])).map(|(_, p)| p.clone()).collect()\n    });\n    if ps.is_empty() { V::Nil } else { setv(ps) }\n}\n\npub fn c_ancestors(a: &[V]) -> V {\n    let mut out: Vec<V> = Vec::new();\n    let mut todo = vec![a[0].clone()];\n    while let Some(x) = todo.pop() {\n        for p in items(&c_parents(&[x])) {\n            if !out.iter().any(|y| eq(y, &p)) {\n                out.push(p.clone());\n                todo.push(p);\n            }\n        }\n    }\n    if out.is_empty() { V::Nil } else { setv(out) }\n}\n\n// (rt-multi \"ns/name\" dispatch-fn default-value)\npub fn c_rt_multi(a: &[V]) -> V {\n    let name = disp(&a[0]);\n    let dispatch = a[1].clone();\n    let default = a.get(2).cloned().unwrap_or_else(|| kw(\"default\"));\n    MULTI.with(|m| {\n        m.borrow_mut().entry(name.clone()).or_default();\n    });\n    fnv(move |args: &[V]| {\n        let dv = call(&dispatch, args);\n        let methods = MULTI.with(|m| m.borrow().get(&name).cloned().unwrap_or_default());\n        let found = methods\n            .iter()\n            .find(|(k, _)| eq(k, &dv))\n            .or_else(|| methods.iter().find(|(k, _)| isa(&dv, k)))\n            .or_else(|| methods.iter().find(|(k, _)| eq(k, &default)));\n        match found {\n            Some((_, f)) => call(f, args),\n            None => fail(&format!(\n                \"No method in multimethod '{}' for dispatch value: {}\",\n                name,\n                pr(&dv, true)\n            )),\n        }\n    })\n}\n\n// (rt-defmethod! \"ns/name\" dispatch-value f)\npub fn c_rt_defmethod_B(a: &[V]) -> V {\n    let name = disp(&a[0]);\n    MULTI.with(|m| {\n        let mut m = m.borrow_mut();\n        let methods = m.entry(name).or_default();\n        match methods.iter().position(|(k, _)| eq(k, &a[1])) {\n            Some(i) => methods[i].1 = a[2].clone(),\n            None => methods.push((a[1].clone(), a[2].clone())),\n        }\n    });\n    V::Nil\n}\n\n// ---- exceptions -------------------------------------------------------------\n\nfn exception(class: &str, message: V, data: V, cause: V) -> V {\n    obj(\n        ObjKind::Exception,\n        class,\n        vec![(kw(\"message\"), message), (kw(\"data\"), data), (kw(\"cause\"), cause)],\n        Vec::new(),\n        Vec::new(),\n    )\n}\n\npub fn c_ex_info(a: &[V]) -> V {\n    exception(\n        \"ExceptionInfo\",\n        a[0].clone(),\n        a.get(1).cloned().unwrap_or(V::Nil),\n        a.get(2).cloned().unwrap_or(V::Nil),\n    )\n}\n\npub fn c_ex_message(a: &[V]) -> V {\n    match &a[0] {\n        V::Obj(o) if o.kind == ObjKind::Exception => obj_field(o, \"message\"),\n        V::Str(_) => a[0].clone(),\n        _ => V::Nil,\n    }\n}\n\npub fn c_ex_data(a: &[V]) -> V {\n    match &a[0] {\n        V::Obj(o) if o.kind == ObjKind::Exception => obj_field(o, \"data\"),\n        _ => V::Nil,\n    }\n}\n\npub fn c_ex_cause(a: &[V]) -> V {\n    match &a[0] {\n        V::Obj(o) if o.kind == ObjKind::Exception => obj_field(o, \"cause\"),\n        _ => V::Nil,\n    }\n}\n\n// Exception classes that catch every thrown value.\nconst CATCH_ALL: &[&str] = &[\n    \":default\", \"default\", \"Object\", \"Throwable\", \"Exception\", \"Error\", \"dynamic\",\n    \"js/Error\", \"RuntimeException\",\n];\n\n// (rt-catches? ex \"Type\")\npub fn c_rt_catches_Q(a: &[V]) -> V {\n    let class = disp(&a[1]);\n    if CATCH_ALL.contains(&class.as_str()) {\n        return V::Bool(true);\n    }\n    V::Bool(match &a[0] {\n        V::Obj(o) if o.kind == ObjKind::Exception => {\n            *o.class == *class || o.class.rsplit('.').next() == Some(class.as_str())\n        }\n        V::Obj(_) => type_keys(&a[0]).contains(&class),\n        // Runtime errors are thrown as strings; any exception type catches them.\n        _ => class != \"ExceptionInfo\",\n    })\n}\n\n// ---- interop ------------------------------------------------------------------\n\n// (rt-new \"Exception\" args...) for `(Exception. ...)` and `(new Exception ...)`.\npub fn c_rt_new(a: &[V]) -> V {\n    let class = disp(&a[0]);\n    let args = &a[1..];\n    match class.as_str() {\n        \"Uri\" => {\n            let opts = mapv(args.to_vec());\n            let get = |k: &str| disp(&c_get(&[opts.clone(), kw(k)]));\n            let mut out = String::new();\n            let scheme = get(\"scheme\");\n            if !scheme.is_empty() {\n                out.push_str(&scheme);\n                out.push_str(\"://\");\n            }\n            out.push_str(&get(\"host\"));\n            out.push_str(&get(\"path\"));\n            s(&out)\n        }\n        \"StringBuffer\" | \"StringBuilder\" => c_atom(&[s(&args.iter().map(disp).collect::<String>())]),\n        \"File\" => obj(ObjKind::Type, \"File\", vec![(kw(\"path\"), args[0].clone())], Vec::new(), Vec::new()),\n        _ => exception(\n            &class,\n            args.first().cloned().unwrap_or(V::Nil),\n            V::Nil,\n            args.get(1).cloned().unwrap_or(V::Nil),\n        ),\n    }\n}\n\n// (rt-static-field \"Math/PI\"), (rt-static-field \"io/FileMode.write\")\npub fn c_rt_static_field(a: &[V]) -> V {\n    let name = disp(&a[0]);\n    let member = name.split_once('/').map_or(name.as_str(), |(_, m)| m);\n    match member {\n        \"PI\" => V::Float(std::f64::consts::PI),\n        \"E\" => V::Float(std::f64::consts::E),\n        \"MAX_VALUE\" => V::Int(i64::MAX),\n        \"MIN_VALUE\" => V::Int(i64::MIN),\n        _ if member.contains('.') => s(member),\n        _ => fail(&format!(\"interop field '{}' is not supported\", name)),\n    }\n}\n\nfn file_path(target: &V) -> String {\n    match target {\n        V::Obj(o) => disp(&obj_field(o, \"path\")),\n        other => disp(other),\n    }\n}\n\n// dart:io File and RandomAccessFile methods.\nfn file_method(method: &str, target: &V, args: &[V]) -> Option<V> {\n    let V::Obj(o) = target else { return None };\n    let path = file_path(target);\n    let io = |r: std::io::Result<()>| {\n        if let Err(e) = r {\n            fail(&format!(\"{}: {}\", path, e));\n        }\n    };\n    Some(match (&*o.class, method) {\n        (\"File\", \"openSync\") => {\n            let opts = mapv(args.to_vec());\n            let mode = disp(&c_get(&[opts, kw(\"mode\")]));\n            if mode.ends_with(\"write\") || mode.ends_with(\"writeOnly\") {\n                io(std::fs::write(&path, \"\"));\n            }\n            obj(ObjKind::Type, \"RandomAccessFile\", vec![(kw(\"path\"), s(&path))], Vec::new(), Vec::new())\n        }\n        (\"File\", \"readAsStringSync\") => c_slurp(&[s(&path)]),\n        (\"File\", \"writeAsStringSync\") => {\n            io(std::fs::write(&path, disp(&args[0])));\n            target.clone()\n        }\n        (\"File\", \"existsSync\") => V::Bool(std::path::Path::new(&path).exists()),\n        (\"File\", \"lengthSync\") => match std::fs::metadata(&path) {\n            Ok(m) => V::Int(m.len() as i64),\n            Err(e) => fail(&format!(\"{}: {}\", path, e)),\n        },\n        (\"File\", \"deleteSync\") => {\n            io(std::fs::remove_file(&path));\n            V::Nil\n        }\n        (\"RandomAccessFile\", \"writeStringSync\") => {\n            let mut f = std::fs::OpenOptions::new()\n                .append(true)\n                .create(true)\n                .open(&path)\n                .unwrap_or_else(|e| fail(&format!(\"{}: {}\", path, e)));\n            io(f.write_all(disp(&args[0]).as_bytes()));\n            target.clone()\n        }\n        (_, \"close\" | \"closeSync\") => V::Nil,\n        _ => return None,\n    })\n}\n\n// (rt-static \"List/generate\" args...)\npub fn c_rt_static(a: &[V]) -> V {\n    let name = disp(&a[0]);\n    let args = &a[1..];\n    match name.as_str() {\n        \"List/generate\" => vecv((0..to_i64(&args[0])).map(|i| call(&args[1], &[V::Int(i)])).collect()),\n        \"List/filled\" => vecv((0..to_i64(&args[0])).map(|_| args[1].clone()).collect()),\n        \"Math/sqrt\" | \"math/sqrt\" => math_sqrt(args),\n        \"Math/pow\" => math_pow(args),\n        \"Math/abs\" => c_abs(args),\n        \"Math/floor\" => V::Float(num(&args[0]).floor()),\n        \"Math/ceil\" => V::Float(num(&args[0]).ceil()),\n        \"Math/round\" => V::Int(num(&args[0]).round() as i64),\n        \"Integer/parseInt\" | \"Long/parseLong\" | \"int/parse\" => c_parse_long(args),\n        \"Double/parseDouble\" | \"double/parse\" => c_parse_double(args),\n        \"String/valueOf\" => s(&disp(&args[0])),\n        \"System/currentTimeMillis\" => V::Int(\n            std::time::SystemTime::now()\n                .duration_since(std::time::UNIX_EPOCH)\n                .map(|d| d.as_millis() as i64)\n                .unwrap_or(0),\n        ),\n        _ => fail(&format!(\"interop '{}' is not supported\", name)),\n    }\n}\n\n// (rt-invoke \"method\" target args...) for `(.method target args...)`.\npub fn c_rt_invoke(a: &[V]) -> V {\n    let method = disp(&a[0]);\n    let target = &a[1];\n    let args = &a[2..];\n    if let Some(field) = method.strip_prefix('-') {\n        return c_get(&[target.clone(), kw(field)]);\n    }\n    if let Some(r) = file_method(&method, target, args) {\n        return r;\n    }\n    if method == \"close\" || method == \"closeSync\" {\n        return V::Nil;\n    }\n    if let V::Obj(o) = target {\n        if let Some((_, f)) = o.methods.iter().find(|(n, _)| **n == *method) {\n            let mut all = vec![target.clone()];\n            all.extend_from_slice(args);\n            return call(f, &all);\n        }\n        if let Some(f) = find_impl(&method, target) {\n            let mut all = vec![target.clone()];\n            all.extend_from_slice(args);\n            return call(&f, &all);\n        }\n        if args.is_empty() && o.fields.iter().any(|(k, _)| matches!(k, V::Kw(n) if **n == *method)) {\n            return obj_field(o, &method);\n        }\n        if method == \"toString\" {\n            return s(&disp(target));\n        }\n        if method == \"getMessage\" {\n            return c_ex_message(&[target.clone()]);\n        }\n    }\n    let arg = |i: usize| args.get(i).cloned().unwrap_or(V::Nil);\n    match (method.as_str(), target) {\n        (\"toString\", V::Atom(c)) => s(&disp(&c.borrow())),\n        (\"toString\", _) => s(&disp(target)),\n        (\"trim\", V::Str(_)) => str_trim(&[target.clone()]),\n        (\"toUpperCase\", V::Str(_)) => str_upper_case(&[target.clone()]),\n        (\"toLowerCase\", V::Str(_)) => str_lower_case(&[target.clone()]),\n        (\"length\", V::Str(st)) => V::Int(st.chars().count() as i64),\n        (\"isEmpty\", _) => c_empty_Q(&[target.clone()]),\n        (\"isNotEmpty\", _) => V::Bool(!truthy(&c_empty_Q(&[target.clone()]))),\n        (\"contains\" | \"includes\", V::Str(_)) => str_includes_Q(&[target.clone(), arg(0)]),\n        (\"startsWith\", V::Str(_)) => str_starts_with_Q(&[target.clone(), arg(0)]),\n        (\"endsWith\", V::Str(_)) => str_ends_with_Q(&[target.clone(), arg(0)]),\n        (\"split\", V::Str(_)) => vecv(items(&str_split(&[target.clone(), arg(0)]))),\n        (\"substring\", V::Str(_)) => c_subs(&[target.clone(), arg(0)]\n            .into_iter()\n            .chain(args.get(1).cloned())\n            .collect::<Vec<_>>()),\n        (\"indexOf\", V::Str(st)) => {\n            let needle = disp(&arg(0));\n            match st.find(needle.as_str()) {\n                Some(i) => V::Int(st[..i].chars().count() as i64),\n                None => V::Int(-1),\n            }\n        }\n        (\"replaceAll\", V::Str(_)) => str_replace(&[target.clone(), arg(0), arg(1)]),\n        (\"length\", _) => c_count(&[target.clone()]),\n        (\"map\", _) => listv(items(target).into_iter().map(|x| call(&arg(0), &[x])).collect()),\n        (\"where\" | \"filter\", _) => c_filter(&[arg(0), target.clone()]),\n        (\"forEach\", _) => {\n            for x in items(target) {\n                call(&arg(0), &[x]);\n            }\n            V::Nil\n        }\n        (\"toList\", _) => vecv(items(target)),\n        (\"toSet\", _) => setv(items(target)),\n        (\"join\", _) => str_join(&[if args.is_empty() { s(\"\") } else { arg(0) }, target.clone()]),\n        (\"contains\", _) => V::Bool(items(target).iter().any(|x| eq(x, &arg(0)))),\n        (\"first\", _) => c_first(&[target.clone()]),\n        (\"last\", _) => c_last(&[target.clone()]),\n        (\"reversed\", _) => c_reverse(&[target.clone()]),\n        (\"add\" | \"append\", V::Atom(c)) => {\n            let old = c.borrow().clone();\n            let new = match &old {\n                V::Str(st) => s(&format!(\"{}{}\", st, disp(&arg(0)))),\n                other => c_conj(&[other.clone(), arg(0)]),\n            };\n            *c.borrow_mut() = new;\n            target.clone()\n        }\n        (\"write\", V::Atom(_)) => c_rt_invoke(&[s(\"add\"), target.clone(), arg(0)]),\n        (\"abs\", _) => c_abs(&[target.clone()]),\n        (\"floor\", _) => V::Int(num(target).floor() as i64),\n        (\"ceil\", _) => V::Int(num(target).ceil() as i64),\n        (\"round\", _) => V::Int(num(target).round() as i64),\n        (\"toInt\", _) => V::Int(to_i64(target)),\n        (\"toDouble\", _) => V::Float(num(target)),\n        _ => fail(&format!(\"interop method '.{}' is not supported\", method)),\n    }\n}\n\n// ---- reduced, delays and other reference types ---------------------------\n\npub fn c_reduced(a: &[V]) -> V {\n    obj(ObjKind::Reduced, \"Reduced\", vec![(kw(\"val\"), a[0].clone())], Vec::new(), Vec::new())\n}\n\npub fn c_reduced_Q(a: &[V]) -> V {\n    V::Bool(matches!(&a[0], V::Obj(o) if o.kind == ObjKind::Reduced))\n}\n\npub fn c_unreduced(a: &[V]) -> V {\n    match &a[0] {\n        V::Obj(o) if o.kind == ObjKind::Reduced => obj_field(o, \"val\"),\n        other => other.clone(),\n    }\n}\n\npub fn c_ensure_reduced(a: &[V]) -> V {\n    if truthy(&c_reduced_Q(a)) { a[0].clone() } else { c_reduced(a) }\n}\n\nfn reduce_from(f: &V, init: V, coll: &V) -> V {\n    let mut acc = init;\n    let mut cur = coll.clone();\n    if !is_lazy(coll) {\n        for x in items(coll) {\n            acc = call(f, &[acc, x]);\n            if let V::Obj(o) = &acc {\n                if o.kind == ObjKind::Reduced {\n                    return obj_field(o, \"val\");\n                }\n            }\n        }\n        return acc;\n    }\n    while let Some((x, rest)) = seq_step(&cur) {\n        acc = call(f, &[acc, x]);\n        if let V::Obj(o) = &acc {\n            if o.kind == ObjKind::Reduced {\n                return obj_field(o, \"val\");\n            }\n        }\n        cur = rest;\n    }\n    acc\n}\n\n// (rt-delay f)\npub fn c_rt_delay(a: &[V]) -> V {\n    let state = c_atom(&[vecv(vec![V::Bool(false), a[0].clone()])]);\n    obj(ObjKind::Delay, \"Delay\", vec![(kw(\"state\"), state)], Vec::new(), Vec::new())\n}\n\nfn force_delay(o: &Obj) -> V {\n    let V::Atom(c) = obj_field(o, \"state\") else { return V::Nil };\n    let st = items(&c.borrow());\n    if truthy(&st[0]) {\n        return st[1].clone();\n    }\n    let v = call(&st[1], &[]);\n    *c.borrow_mut() = vecv(vec![V::Bool(true), v.clone()]);\n    v\n}\n\npub fn c_force(a: &[V]) -> V {\n    match &a[0] {\n        V::Obj(o) if o.kind == ObjKind::Delay => force_delay(o),\n        other => other.clone(),\n    }\n}\n\npub fn c_delay_Q(a: &[V]) -> V {\n    V::Bool(matches!(&a[0], V::Obj(o) if o.kind == ObjKind::Delay))\n}\n\n// Refs, agents, promises and futures run synchronously on one thread.\npub fn c_ref(a: &[V]) -> V {\n    c_atom(a)\n}\n\npub fn c_alter(a: &[V]) -> V {\n    c_swap_B(a)\n}\n\npub fn c_commute(a: &[V]) -> V {\n    c_swap_B(a)\n}\n\npub fn c_ref_set(a: &[V]) -> V {\n    c_reset_B(a)\n}\n\npub fn c_agent(a: &[V]) -> V {\n    c_atom(a)\n}\n\npub fn c_send(a: &[V]) -> V {\n    c_swap_B(a);\n    a[0].clone()\n}\n\npub fn c_send_off(a: &[V]) -> V {\n    c_send(a)\n}\n\npub fn c_agent_await(a: &[V]) -> V {\n    c_deref(a)\n}\n\npub fn c_await(a: &[V]) -> V {\n    a.first().cloned().unwrap_or(V::Nil)\n}\n\npub fn c_promise(_a: &[V]) -> V {\n    c_atom(&[V::Nil])\n}\n\npub fn c_deliver(a: &[V]) -> V {\n    c_reset_B(a);\n    a[0].clone()\n}\n\npub fn c_rt_future(a: &[V]) -> V {\n    c_atom(&[call(&a[0], &[])])\n}\n\n// ---- more core functions ------------------------------------------------------\n\npub fn c_trampoline(a: &[V]) -> V {\n    let mut r = call(&a[0], &a[1..]);\n    while let V::Fn(_) = r {\n        r = call(&r, &[]);\n    }\n    r\n}\n\npub fn c_some_fn(a: &[V]) -> V {\n    let fs = a.to_vec();\n    fnv(move |xs: &[V]| {\n        let mut last = V::Nil;\n        for x in xs {\n            for f in &fs {\n                last = call(f, &[x.clone()]);\n                if truthy(&last) {\n                    return last;\n                }\n            }\n        }\n        last\n    })\n}\n\npub fn c_every_pred(a: &[V]) -> V {\n    let fs = a.to_vec();\n    fnv(move |xs: &[V]| V::Bool(xs.iter().all(|x| fs.iter().all(|f| truthy(&call(f, &[x.clone()]))))))\n}\n\npub fn c_fnil(a: &[V]) -> V {\n    let f = a[0].clone();\n    let defaults = a[1..].to_vec();\n    fnv(move |xs: &[V]| {\n        let args: Vec<V> = xs\n            .iter()\n            .enumerate()\n            .map(|(i, x)| match (x, defaults.get(i)) {\n                (V::Nil, Some(d)) => d.clone(),\n                _ => x.clone(),\n            })\n            .collect();\n        call(&f, &args)\n    })\n}\n\nfn key_extreme(a: &[V], want: Ordering) -> V {\n    let mut best = a[1].clone();\n    let mut best_k = call(&a[0], &[best.clone()]);\n    for x in &a[2..] {\n        let k = call(&a[0], &[x.clone()]);\n        let o = compare(&k, &best_k);\n        if o == want || o == Ordering::Equal {\n            best = x.clone();\n            best_k = k;\n        }\n    }\n    best\n}\n\npub fn c_max_key(a: &[V]) -> V {\n    key_extreme(a, Ordering::Greater)\n}\n\npub fn c_min_key(a: &[V]) -> V {\n    key_extreme(a, Ordering::Less)\n}\n\npub fn c_reductions(a: &[V]) -> V {\n    let (mut acc, xs) = if a.len() == 2 {\n        let xs = items(&a[1]);\n        if xs.is_empty() {\n            return listv(vec![call(&a[0], &[])]);\n        }\n        (xs[0].clone(), xs[1..].to_vec())\n    } else {\n        (a[1].clone(), items(&a[2]))\n    };\n    let mut out = vec![acc.clone()];\n    for x in xs {\n        acc = call(&a[0], &[acc, x]);\n        if truthy(&c_reduced_Q(&[acc.clone()])) {\n            out.push(c_unreduced(&[acc]));\n            return listv(out);\n        }\n        out.push(acc.clone());\n    }\n    listv(out)\n}\n\npub fn c_dedupe(a: &[V]) -> V {\n    let mut out: Vec<V> = Vec::new();\n    for x in items(&a[0]) {\n        if out.last().map_or(true, |y| !eq(y, &x)) {\n            out.push(x);\n        }\n    }\n    listv(out)\n}\n\npub fn c_take_last(a: &[V]) -> V {\n    let xs = items(&a[1]);\n    let n = (to_i64(&a[0]).max(0) as usize).min(xs.len());\n    if n == 0 { V::Nil } else { listv(xs[xs.len() - n..].to_vec()) }\n}\n\npub fn c_drop_last(a: &[V]) -> V {\n    let (n, coll) = if a.len() == 1 { (1, &a[0]) } else { (to_i64(&a[0]).max(0) as usize, &a[1]) };\n    let xs = items(coll);\n    listv(xs[..xs.len().saturating_sub(n)].to_vec())\n}\n\npub fn c_butlast(a: &[V]) -> V {\n    let xs = items(&a[0]);\n    if xs.len() <= 1 { V::Nil } else { listv(xs[..xs.len() - 1].to_vec()) }\n}\n\npub fn c_rseq(a: &[V]) -> V {\n    let xs = items(&a[0]);\n    if xs.is_empty() { V::Nil } else { c_reverse(a) }\n}\n\npub fn c_subvec(a: &[V]) -> V {\n    let xs = items(&a[0]);\n    let start = to_i64(&a[1]).max(0) as usize;\n    let end = a.get(2).map_or(xs.len(), |e| to_i64(e).max(0) as usize);\n    if start > end || end > xs.len() {\n        fail(\"Index out of bounds\");\n    }\n    vecv(xs[start..end].to_vec())\n}\n\npub fn c_run_B(a: &[V]) -> V {\n    let mut cur = a[1].clone();\n    while let Some((x, rest)) = seq_step(&cur) {\n        call(&a[0], &[x]);\n        cur = rest;\n    }\n    V::Nil\n}\n\npub fn c_sorted_map(a: &[V]) -> V {\n    let mut pairs: Vec<(V, V)> = Vec::new();\n    for c in a.chunks(2) {\n        let v = c.get(1).cloned().unwrap_or(V::Nil);\n        match pairs.iter().position(|(k, _)| eq(k, &c[0])) {\n            Some(i) => pairs[i].1 = v,\n            None => pairs.push((c[0].clone(), v)),\n        }\n    }\n    pairs.sort_by(|p, q| compare(&p.0, &q.0));\n    V::Map(Rc::new(pairs))\n}\n\npub fn c_sorted_set(a: &[V]) -> V {\n    let mut xs = items(&setv(a.to_vec()));\n    xs.sort_by(compare);\n    V::Set(Rc::new(xs))\n}\n\npub fn c_reversible_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Vector(_)))\n}\n\npub fn c_seqable_Q(a: &[V]) -> V {\n    V::Bool(matches!(\n        a[0],\n        V::Nil | V::Str(_) | V::Vector(_) | V::List(_) | V::Map(_) | V::Set(_) | V::Lazy(_)\n    ) || is_record(&a[0]))\n}\n\npub fn c_associative_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Map(_) | V::Vector(_)) || is_record(&a[0]))\n}\n\npub fn c_counted_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Map(_) | V::Vector(_) | V::List(_) | V::Set(_)) || is_record(&a[0]))\n}\n\npub fn c_sequential_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Vector(_) | V::List(_) | V::Lazy(_)))\n}\n\npub fn c_ifn_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Fn(_) | V::Kw(_) | V::Sym(_) | V::Map(_) | V::Set(_) | V::Vector(_)))\n}\n\npub fn c_bit_and(a: &[V]) -> V {\n    V::Int(a.iter().map(to_i64).fold(-1, |x, y| x & y))\n}\n\npub fn c_bit_or(a: &[V]) -> V {\n    V::Int(a.iter().map(to_i64).fold(0, |x, y| x | y))\n}\n\npub fn c_bit_xor(a: &[V]) -> V {\n    V::Int(a.iter().map(to_i64).fold(0, |x, y| x ^ y))\n}\n\npub fn c_bit_not(a: &[V]) -> V {\n    V::Int(!to_i64(&a[0]))\n}\n\npub fn c_bit_shift_left(a: &[V]) -> V {\n    V::Int(to_i64(&a[0]).wrapping_shl(to_i64(&a[1]) as u32))\n}\n\npub fn c_bit_shift_right(a: &[V]) -> V {\n    V::Int(to_i64(&a[0]).wrapping_shr(to_i64(&a[1]) as u32))\n}\n\npub fn c_long(a: &[V]) -> V {\n    V::Int(to_i64(&a[0]))\n}\n\npub fn c_int(a: &[V]) -> V {\n    match &a[0] {\n        V::Char(c) => V::Int(*c as i64),\n        other => V::Int(to_i64(other)),\n    }\n}\n\npub fn c_double(a: &[V]) -> V {\n    V::Float(num(&a[0]))\n}\n\npub fn c_float(a: &[V]) -> V {\n    V::Float(num(&a[0]))\n}\n\npub fn c_parse_long(a: &[V]) -> V {\n    disp(&a[0]).trim().parse::<i64>().map(V::Int).unwrap_or(V::Nil)\n}\n\npub fn c_parse_double(a: &[V]) -> V {\n    disp(&a[0]).trim().parse::<f64>().map(V::Float).unwrap_or(V::Nil)\n}\n\npub fn c_parse_boolean(a: &[V]) -> V {\n    match disp(&a[0]).as_str() {\n        \"true\" => V::Bool(true),\n        \"false\" => V::Bool(false),\n        _ => V::Nil,\n    }\n}\n\nthread_local! {\n    static RNG: std::cell::Cell<u64> = std::cell::Cell::new({\n        let t = std::time::SystemTime::now()\n            .duration_since(std::time::UNIX_EPOCH)\n            .map(|d| d.as_nanos() as u64)\n            .unwrap_or(0);\n        t ^ 0x9E37_79B9_7F4A_7C15 ^ (std::process::id() as u64).rotate_left(32)\n    });\n}\n\nfn next_random() -> u64 {\n    RNG.with(|r| {\n        // xorshift64*\n        let mut x = r.get();\n        if x == 0 {\n            x = 0x2545_F491_4F6C_DD1D;\n        }\n        x ^= x >> 12;\n        x ^= x << 25;\n        x ^= x >> 27;\n        r.set(x);\n        x.wrapping_mul(0x2545_F491_4F6C_DD1D)\n    })\n}\n\npub fn c_rand(a: &[V]) -> V {\n    let x = (next_random() >> 11) as f64 / (1u64 << 53) as f64;\n    V::Float(if a.is_empty() { x } else { x * num(&a[0]) })\n}\n\npub fn c_rand_int(a: &[V]) -> V {\n    let n = to_i64(&a[0]);\n    if n <= 0 {\n        return V::Int(0);\n    }\n    V::Int((next_random() % n as u64) as i64)\n}\n\npub fn c_rand_nth(a: &[V]) -> V {\n    let xs = items(&a[0]);\n    if xs.is_empty() {\n        fail(\"rand-nth of an empty collection\");\n    }\n    xs[(next_random() % xs.len() as u64) as usize].clone()\n}\n\npub fn c_shuffle(a: &[V]) -> V {\n    let mut xs = items(&a[0]);\n    for i in (1..xs.len()).rev() {\n        let j = (next_random() % (i as u64 + 1)) as usize;\n        xs.swap(i, j);\n    }\n    vecv(xs)\n}\n\npub fn c_random_uuid(_a: &[V]) -> V {\n    let hi = next_random();\n    let lo = next_random();\n    let hex = format!(\"{:016x}{:016x}\", hi, lo);\n    s(&format!(\n        \"{}-{}-4{}-{}{}-{}\",\n        &hex[0..8],\n        &hex[8..12],\n        &hex[13..16],\n        [\"8\", \"9\", \"a\", \"b\"][(lo % 4) as usize],\n        &hex[17..20],\n        &hex[20..32]\n    ))\n}\n\n// Arrays are mutable vectors held in an atom.\npub fn c_into_array(a: &[V]) -> V {\n    c_atom(&[vecv(items(a.last().unwrap_or(&V::Nil)))])\n}\n\npub fn c_make_array(a: &[V]) -> V {\n    let n = to_i64(a.last().unwrap_or(&V::Int(0))).max(0);\n    c_atom(&[vecv((0..n).map(|_| V::Nil).collect())])\n}\n\npub fn c_aget(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    for i in &a[1..] {\n        let xs = match &cur {\n            V::Atom(c) => c.borrow().clone(),\n            other => other.clone(),\n        };\n        cur = c_nth(&[xs, i.clone()]);\n    }\n    cur\n}\n\npub fn c_aset(a: &[V]) -> V {\n    let target = if a.len() > 3 { c_aget(&a[..a.len() - 2]) } else { a[0].clone() };\n    let i = a[a.len() - 2].clone();\n    let v = a[a.len() - 1].clone();\n    match &target {\n        V::Atom(c) => {\n            let new = c_assoc(&[c.borrow().clone(), i, v.clone()]);\n            *c.borrow_mut() = new;\n            v\n        }\n        _ => fail(\"aset expects an array\"),\n    }\n}\n\npub fn c_alength(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => c_count(&[c.borrow().clone()]),\n        other => c_count(&[other.clone()]),\n    }\n}\n\npub fn c_re_pattern(a: &[V]) -> V {\n    a[0].clone()\n}\n\n// Regular expressions support literals, classes (\\d \\w \\s [..] .), and the\n// quantifiers * + ? on single atoms, matched by backtracking.\n#[derive(Clone)]\nenum ReAtom {\n    Lit(char),\n    Any,\n    Class(Vec<(char, char)>, bool),\n}\n\nfn re_parse(p: &str) -> Vec<(ReAtom, char)> {\n    let cs: Vec<char> = p.chars().collect();\n    let mut out = Vec::new();\n    let mut i = 0;\n    let class_of = |c: char| -> ReAtom {\n        match c {\n            'd' => ReAtom::Class(vec![('0', '9')], false),\n            'D' => ReAtom::Class(vec![('0', '9')], true),\n            'w' => ReAtom::Class(vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')], false),\n            'W' => ReAtom::Class(vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')], true),\n            's' => ReAtom::Class(vec![(' ', ' '), ('\\t', '\\t'), ('\\n', '\\n'), ('\\r', '\\r')], false),\n            'S' => ReAtom::Class(vec![(' ', ' '), ('\\t', '\\t'), ('\\n', '\\n'), ('\\r', '\\r')], true),\n            'n' => ReAtom::Lit('\\n'),\n            't' => ReAtom::Lit('\\t'),\n            other => ReAtom::Lit(other),\n        }\n    };\n    while i < cs.len() {\n        let atom = match cs[i] {\n            '\\\\' if i + 1 < cs.len() => {\n                i += 1;\n                class_of(cs[i])\n            }\n            '.' => ReAtom::Any,\n            '[' => {\n                let mut j = i + 1;\n                let neg = cs.get(j) == Some(&'^');\n                if neg {\n                    j += 1;\n                }\n                let mut ranges = Vec::new();\n                while j < cs.len() && cs[j] != ']' {\n                    let c = if cs[j] == '\\\\' && j + 1 < cs.len() {\n                        j += 1;\n                        if let ReAtom::Class(rs, false) = class_of(cs[j]) {\n                            ranges.extend(rs);\n                            j += 1;\n                            continue;\n                        }\n                        cs[j]\n                    } else {\n                        cs[j]\n                    };\n                    if j + 2 < cs.len() && cs[j + 1] == '-' && cs[j + 2] != ']' {\n                        ranges.push((c, cs[j + 2]));\n                        j += 3;\n                    } else {\n                        ranges.push((c, c));\n                        j += 1;\n                    }\n                }\n                i = j;\n                ReAtom::Class(ranges, neg)\n            }\n            c => ReAtom::Lit(c),\n        };\n        i += 1;\n        let q = match cs.get(i) {\n            Some(&c) if c == '*' || c == '+' || c == '?' => {\n                i += 1;\n                c\n            }\n            _ => ' ',\n        };\n        out.push((atom, q));\n    }\n    out\n}\n\nfn re_atom_matches(a: &ReAtom, c: char) -> bool {\n    match a {\n        ReAtom::Lit(x) => *x == c,\n        ReAtom::Any => c != '\\n',\n        ReAtom::Class(rs, neg) => rs.iter().any(|(lo, hi)| *lo <= c && c <= *hi) != *neg,\n    }\n}\n\nfn re_match_here(re: &[(ReAtom, char)], s: &[char], i: usize) -> Option<usize> {\n    let Some(((atom, q), rest)) = re.split_first() else { return Some(i) };\n    match q {\n        '*' | '+' => {\n            let mut j = i;\n            while j < s.len() && re_atom_matches(atom, s[j]) {\n                j += 1;\n            }\n            let min = if *q == '+' { i + 1 } else { i };\n            loop {\n                if j < min {\n                    return None;\n                }\n                if let Some(e) = re_match_here(rest, s, j) {\n                    return Some(e);\n                }\n                if j == 0 {\n                    return None;\n                }\n                j -= 1;\n            }\n        }\n        '?' => {\n            if i < s.len() && re_atom_matches(atom, s[i]) {\n                if let Some(e) = re_match_here(rest, s, i + 1) {\n                    return Some(e);\n                }\n            }\n            re_match_here(rest, s, i)\n        }\n        _ => {\n            if i < s.len() && re_atom_matches(atom, s[i]) {\n                re_match_here(rest, s, i + 1)\n            } else {\n                None\n            }\n        }\n    }\n}\n\nfn re_find_all(pattern: &str, text: &str) -> Vec<String> {\n    let re = re_parse(pattern);\n    let cs: Vec<char> = text.chars().collect();\n    let mut out = Vec::new();\n    let mut i = 0;\n    while i <= cs.len() {\n        match re_match_here(&re, &cs, i) {\n            Some(e) => {\n                out.push(cs[i..e].iter().collect());\n                i = if e > i { e } else { i + 1 };\n            }\n            None => i += 1,\n        }\n    }\n    out\n}\n\npub fn c_re_seq(a: &[V]) -> V {\n    let ms = re_find_all(&disp(&a[0]), &disp(&a[1]));\n    if ms.is_empty() { V::Nil } else { listv(ms.iter().map(|m| s(m)).collect()) }\n}\n\npub fn c_re_find(a: &[V]) -> V {\n    re_find_all(&disp(&a[0]), &disp(&a[1])).first().map_or(V::Nil, |m| s(m))\n}\n\npub fn c_re_matches(a: &[V]) -> V {\n    let re = re_parse(&disp(&a[0]));\n    let cs: Vec<char> = disp(&a[1]).chars().collect();\n    match re_match_here(&re, &cs, 0) {\n        Some(e) if e == cs.len() => a[1].clone(),\n        _ => V::Nil,\n    }\n}\n\npub fn c_namespace_munge(a: &[V]) -> V {\n    s(&disp(&a[0]).replace('-', \"_\"))\n}\n\npub fn c_namespace(a: &[V]) -> V {\n    match &a[0] {\n        V::Kw(x) | V::Sym(x) => match x.rsplit_once('/') {\n            Some((ns, _)) => s(ns),\n            None => V::Nil,\n        },\n        _ => V::Nil,\n    }\n}\n\npub fn c_interleave(a: &[V]) -> V {\n    let cols: Vec<Vec<V>> = a.iter().map(items).collect();\n    let n = cols.iter().map(|c| c.len()).min().unwrap_or(0);\n    let mut out = Vec::new();\n    for i in 0..n {\n        for c in &cols {\n            out.push(c[i].clone());\n        }\n    }\n    listv(out)\n}\n\npub fn c_interpose(a: &[V]) -> V {\n    let mut out = Vec::new();\n    for (i, x) in items(&a[1]).into_iter().enumerate() {\n        if i > 0 {\n            out.push(a[0].clone());\n        }\n        out.push(x);\n    }\n    listv(out)\n}\n\npub fn c_not_any_Q(a: &[V]) -> V {\n    V::Bool(!truthy(&c_some(a)))\n}\n\npub fn c_not_every_Q(a: &[V]) -> V {\n    V::Bool(!truthy(&c_every_Q(a)))\n}\n\npub fn c_select_keys(a: &[V]) -> V {\n    let mut out = Vec::new();\n    for k in items(&a[1]) {\n        if let Some(v) = get_in(&a[0], &k) {\n            out.push(k);\n            out.push(v);\n        }\n    }\n    mapv(out)\n}\n\npub fn c_find(a: &[V]) -> V {\n    match get_in(&a[0], &a[1]) {\n        Some(v) if !matches!(a[0], V::Set(_)) => vecv(vec![a[1].clone(), v]),\n        _ => V::Nil,\n    }\n}\n\npub fn c_key(a: &[V]) -> V {\n    c_first(a)\n}\n\npub fn c_val(a: &[V]) -> V {\n    c_second(a)\n}\n\npub fn c_merge_with(a: &[V]) -> V {\n    let mut cur = V::Nil;\n    for m in &a[1..] {\n        let Some(entries) = map_entries(m) else { continue };\n        if matches!(cur, V::Nil) {\n            cur = V::Map(Rc::new(Vec::new()));\n        }\n        for (k, v) in entries.iter() {\n            let nv = match get_in(&cur, k) {\n                Some(old) => call(&a[0], &[old, v.clone()]),\n                None => v.clone(),\n            };\n            cur = map_put(&cur, k.clone(), nv);\n        }\n    }\n    cur\n}\n\npub fn c_update_keys(a: &[V]) -> V {\n    let mut out = Vec::new();\n    for (k, v) in map_entries(&a[0]).map(|e| (**e).clone()).unwrap_or_default() {\n        out.push(call(&a[1], &[k]));\n        out.push(v);\n    }\n    mapv(out)\n}\n\npub fn c_update_vals(a: &[V]) -> V {\n    let mut out = Vec::new();\n    for (k, v) in map_entries(&a[0]).map(|e| (**e).clone()).unwrap_or_default() {\n        out.push(k);\n        out.push(call(&a[1], &[v]));\n    }\n    mapv(out)\n}\n\npub fn c_compare(a: &[V]) -> V {\n    V::Int(match compare(&a[0], &a[1]) {\n        Ordering::Less => -1,\n        Ordering::Equal => 0,\n        Ordering::Greater => 1,\n    })\n}\n\npub fn c_nthnext(a: &[V]) -> V {\n    c_seq(&[c_drop(&[a[1].clone(), a[0].clone()])])\n}\n\npub fn c_nthrest(a: &[V]) -> V {\n    c_drop(&[a[1].clone(), a[0].clone()])\n}\n\npub fn c_split_at(a: &[V]) -> V {\n    vecv(vec![c_take(a), c_drop(a)])\n}\n\npub fn c_split_with(a: &[V]) -> V {\n    vecv(vec![c_take_while(a), c_drop_while(a)])\n}\n\npub fn c_partition_all(a: &[V]) -> V {\n    let n = to_i64(&a[0]).max(1) as usize;\n    let (step, coll) = if a.len() > 2 { (to_i64(&a[1]).max(1) as usize, &a[2]) } else { (n, &a[1]) };\n    let xs = items(coll);\n    let mut out = Vec::new();\n    let mut i = 0;\n    while i < xs.len() {\n        out.push(listv(xs[i..(i + n).min(xs.len())].to_vec()));\n        i += step;\n    }\n    listv(out)\n}\n\npub fn c_last_index_of(a: &[V]) -> V {\n    let xs = items(&a[0]);\n    V::Int(xs.iter().rposition(|x| eq(x, &a[1])).map_or(-1, |i| i as i64))\n}\n\npub fn c_mapcat_indexed(a: &[V]) -> V {\n    c_apply(&[fnv(c_concat), c_map_indexed(a)])\n}\n\npub fn c_type(a: &[V]) -> V {\n    s(&type_keys(&a[0])[0])\n}\n\npub fn c_gensym(a: &[V]) -> V {\n    thread_local!(static N: std::cell::Cell<u64> = std::cell::Cell::new(0));\n    let n = N.with(|c| {\n        c.set(c.get() + 1);\n        c.get()\n    });\n    let prefix = a.first().map_or(\"G__\".to_string(), disp);\n    sym(&format!(\"{}{}\", prefix, n))\n}\n\npub fn c_print_str(a: &[V]) -> V {\n    s(&a.iter().map(|x| pr(x, false)).collect::<Vec<_>>().join(\" \"))\n}\n\npub fn c_println_str(a: &[V]) -> V {\n    s(&format!(\"{}\\n\", disp(&c_print_str(a))))\n}\n\npub fn c_prn_str(a: &[V]) -> V {\n    s(&format!(\"{}\\n\", disp(&c_pr_str(a))))\n}\n\npub fn c_newline(_a: &[V]) -> V {\n    println!();\n    V::Nil\n}\n\npub fn c_flush(_a: &[V]) -> V {\n    let _ = std::io::stdout().flush();\n    V::Nil\n}\n\npub fn c_char(a: &[V]) -> V {\n    match &a[0] {\n        V::Char(_) => a[0].clone(),\n        other => char::from_u32(to_i64(other) as u32).map_or(V::Nil, V::Char),\n    }\n}\n\npub fn c_char_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Char(_)))\n}\n\npub fn c_boolean_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Bool(_)))\n}\n\npub fn c_double_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Float(_)))\n}\n\npub fn c_float_Q(a: &[V]) -> V {\n    c_double_Q(a)\n}\n\npub fn c_nat_int_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(i) if i >= 0))\n}\n\npub fn c_pos_int_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(i) if i > 0))\n}\n\npub fn c_neg_int_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(i) if i < 0))\n}\n\npub fn c_any_Q(_a: &[V]) -> V {\n    V::Bool(true)\n}\n\npub fn c_distinct_Q(a: &[V]) -> V {\n    V::Bool(seq_cow(&setv(a.to_vec())).len() == a.len())\n}\n\n// ---- clojure.spec.alpha (a small subset) -------------------------------------\n// Specs are predicates (functions or sets), registered keywords, or tagged\n// maps built by spec_and, spec_or, spec_keys, spec_nilable and spec_coll_of.\n\nthread_local! {\n    static SPECS: RefCell<Vec<(V, V)>> = RefCell::new(Vec::new());\n}\n\nfn spec_resolve(spec: &V) -> V {\n    if let V::Kw(_) = spec {\n        if let Some(v) = SPECS.with(|r| r.borrow().iter().find(|(k, _)| eq(k, spec)).map(|(_, v)| v.clone())) {\n            return spec_resolve(&v);\n        }\n        fail(&format!(\"Unable to resolve spec: {}\", pr(spec, true)));\n    }\n    spec.clone()\n}\n\nfn spec_tag(spec: &V) -> Option<String> {\n    match spec {\n        V::Map(_) => match get_in(spec, &kw(\"clojure.spec.alpha/op\")) {\n            Some(V::Kw(op)) => Some(op.to_string()),\n            _ => None,\n        },\n        _ => None,\n    }\n}\n\nfn spec_invalid() -> V {\n    kw(\"clojure.spec.alpha/invalid\")\n}\n\nfn spec_conform_value(spec: &V, x: &V) -> V {\n    let spec = spec_resolve(spec);\n    let field = |k: &str| c_get(&[spec.clone(), kw(k)]);\n    match spec_tag(&spec).as_deref() {\n        Some(\"and\") => {\n            let mut cur = x.clone();\n            for p in items(&field(\"specs\")) {\n                cur = spec_conform_value(&p, &cur);\n                if eq(&cur, &spec_invalid()) {\n                    return cur;\n                }\n            }\n            cur\n        }\n        Some(\"or\") => {\n            let parts = items(&field(\"specs\"));\n            for pair in parts.chunks(2) {\n                let r = spec_conform_value(&pair[1], x);\n                if !eq(&r, &spec_invalid()) {\n                    return vecv(vec![pair[0].clone(), r]);\n                }\n            }\n            spec_invalid()\n        }\n        Some(\"nilable\") => {\n            if matches!(x, V::Nil) { V::Nil } else { spec_conform_value(&field(\"spec\"), x) }\n        }\n        Some(\"coll-of\") => {\n            if !matches!(x, V::Vector(_) | V::List(_) | V::Set(_) | V::Lazy(_) | V::Nil) {\n                return spec_invalid();\n            }\n            for item in items(x) {\n                if eq(&spec_conform_value(&field(\"spec\"), &item), &spec_invalid()) {\n                    return spec_invalid();\n                }\n            }\n            x.clone()\n        }\n        Some(\"keys\") => {\n            if map_entries(x).is_none() {\n                return spec_invalid();\n            }\n            for k in items(&field(\"req\")) {\n                match get_in(x, &k) {\n                    Some(v) => {\n                        let registered = SPECS.with(|r| r.borrow().iter().any(|(kk, _)| eq(kk, &k)));\n                        if registered && eq(&spec_conform_value(&k, &v), &spec_invalid()) {\n                            return spec_invalid();\n                        }\n                    }\n                    None => return spec_invalid(),\n                }\n            }\n            for k in items(&field(\"opt\")) {\n                if let Some(v) = get_in(x, &k) {\n                    let registered = SPECS.with(|r| r.borrow().iter().any(|(kk, _)| eq(kk, &k)));\n                    if registered && eq(&spec_conform_value(&k, &v), &spec_invalid()) {\n                        return spec_invalid();\n                    }\n                }\n            }\n            x.clone()\n        }\n        _ => {\n            if truthy(&call(&spec, &[x.clone()])) { x.clone() } else { spec_invalid() }\n        }\n    }\n}\n\nfn spec_name(spec: &V) -> String {\n    match spec_tag(spec) {\n        Some(op) => op,\n        None => match spec {\n            V::Kw(_) => pr(spec, true),\n            _ => \"pred\".to_string(),\n        },\n    }\n}\n\nfn spec_op(op: &str, rest: Vec<V>) -> V {\n    let mut xs = vec![kw(\"clojure.spec.alpha/op\"), kw(op)];\n    xs.extend(rest);\n    mapv(xs)\n}\n\npub fn spec_def(a: &[V]) -> V {\n    SPECS.with(|r| {\n        let mut r = r.borrow_mut();\n        match r.iter().position(|(k, _)| eq(k, &a[0])) {\n            Some(i) => r[i].1 = a[1].clone(),\n            None => r.push((a[0].clone(), a[1].clone())),\n        }\n    });\n    a[0].clone()\n}\n\npub fn spec_and(a: &[V]) -> V {\n    spec_op(\"and\", vec![kw(\"specs\"), vecv(a.to_vec())])\n}\n\npub fn spec_or(a: &[V]) -> V {\n    spec_op(\"or\", vec![kw(\"specs\"), vecv(a.to_vec())])\n}\n\npub fn spec_nilable(a: &[V]) -> V {\n    spec_op(\"nilable\", vec![kw(\"spec\"), a[0].clone()])\n}\n\npub fn spec_coll_of(a: &[V]) -> V {\n    spec_op(\"coll-of\", vec![kw(\"spec\"), a[0].clone()])\n}\n\npub fn spec_keys(a: &[V]) -> V {\n    let opts = mapv(a.to_vec());\n    let get = |k: &str| {\n        let mut out = items(&c_get(&[opts.clone(), kw(k)]));\n        out.extend(items(&c_get(&[opts.clone(), kw(&format!(\"{}-un\", k))])));\n        vecv(out)\n    };\n    spec_op(\"keys\", vec![kw(\"req\"), get(\"req\"), kw(\"opt\"), get(\"opt\")])\n}\n\npub fn spec_valid_Q(a: &[V]) -> V {\n    V::Bool(!eq(&spec_conform_value(&a[0], &a[1]), &spec_invalid()))\n}\n\npub fn spec_conform(a: &[V]) -> V {\n    spec_conform_value(&a[0], &a[1])\n}\n\npub fn spec_explain_str(a: &[V]) -> V {\n    if truthy(&spec_valid_Q(a)) {\n        return s(\"Success!\\n\");\n    }\n    let spec = spec_resolve(&a[0]);\n    s(&format!(\"{} - failed: {}\\n\", pr(&a[1], true), spec_name(&spec)))\n}\n\npub fn spec_explain(a: &[V]) -> V {\n    print!(\"{}\", disp(&spec_explain_str(a)));\n    V::Nil\n}\n\npub fn spec_assert(a: &[V]) -> V {\n    if truthy(&spec_valid_Q(a)) {\n        a[1].clone()\n    } else {\n        throw_val(c_ex_info(&[spec_explain_str(a), V::Nil]))\n    }\n}\n\nmod rt { pub use super::*; }\npub fn core_fn(name: &str) -> Option<fn(&[V]) -> V> {\n    match name {\n        \"c__PL\" => Some(c__PL),\n        \"c__\" => Some(c__),\n        \"c__ST\" => Some(c__ST),\n        \"c__SL\" => Some(c__SL),\n        \"c_inc\" => Some(c_inc),\n        \"c_dec\" => Some(c_dec),\n        \"c_quot\" => Some(c_quot),\n        \"c_rem\" => Some(c_rem),\n        \"c_mod\" => Some(c_mod),\n        \"c_abs\" => Some(c_abs),\n        \"c_max\" => Some(c_max),\n        \"c_min\" => Some(c_min),\n        \"c_zero_Q\" => Some(c_zero_Q),\n        \"c_pos_Q\" => Some(c_pos_Q),\n        \"c_neg_Q\" => Some(c_neg_Q),\n        \"c_even_Q\" => Some(c_even_Q),\n        \"c_odd_Q\" => Some(c_odd_Q),\n        \"c__EQ\" => Some(c__EQ),\n        \"c_not_EQ\" => Some(c_not_EQ),\n        \"c__LT\" => Some(c__LT),\n        \"c__GT\" => Some(c__GT),\n        \"c__LT_EQ\" => Some(c__LT_EQ),\n        \"c__GT_EQ\" => Some(c__GT_EQ),\n        \"c_not\" => Some(c_not),\n        \"c_boolean\" => Some(c_boolean),\n        \"c_nil_Q\" => Some(c_nil_Q),\n        \"c_some_Q\" => Some(c_some_Q),\n        \"c_true_Q\" => Some(c_true_Q),\n        \"c_false_Q\" => Some(c_false_Q),\n        \"c_number_Q\" => Some(c_number_Q),\n        \"c_integer_Q\" => Some(c_integer_Q),\n        \"c_string_Q\" => Some(c_string_Q),\n        \"c_keyword_Q\" => Some(c_keyword_Q),\n        \"c_symbol_Q\" => Some(c_symbol_Q),\n        \"c_map_Q\" => Some(c_map_Q),\n        \"c_vector_Q\" => Some(c_vector_Q),\n        \"c_list_Q\" => Some(c_list_Q),\n        \"c_set_Q\" => Some(c_set_Q),\n        \"c_coll_Q\" => Some(c_coll_Q),\n        \"c_seq_Q\" => Some(c_seq_Q),\n        \"c_fn_Q\" => Some(c_fn_Q),\n        \"c_empty_Q\" => Some(c_empty_Q),\n        \"c_str\" => Some(c_str),\n        \"c_print\" => Some(c_print),\n        \"c_println\" => Some(c_println),\n        \"c_pr_str\" => Some(c_pr_str),\n        \"c_prn\" => Some(c_prn),\n        \"c_identity\" => Some(c_identity),\n        \"c_keyword\" => Some(c_keyword),\n        \"c_name\" => Some(c_name),\n        \"c_vector\" => Some(c_vector),\n        \"c_vec\" => Some(c_vec),\n        \"c_list\" => Some(c_list),\n        \"c_hash_map\" => Some(c_hash_map),\n        \"c_hash_set\" => Some(c_hash_set),\n        \"c_set\" => Some(c_set),\n        \"c_cons\" => Some(c_cons),\n        \"c_get\" => Some(c_get),\n        \"c_get_in\" => Some(c_get_in),\n        \"c_contains_Q\" => Some(c_contains_Q),\n        \"c_assoc\" => Some(c_assoc),\n        \"c_dissoc\" => Some(c_dissoc),\n        \"c_disj\" => Some(c_disj),\n        \"c_conj\" => Some(c_conj),\n        \"c_into\" => Some(c_into),\n        \"c_count\" => Some(c_count),\n        \"c_first\" => Some(c_first),\n        \"c_second\" => Some(c_second),\n        \"c_last\" => Some(c_last),\n        \"c_rest\" => Some(c_rest),\n        \"c_next\" => Some(c_next),\n        \"c_nth\" => Some(c_nth),\n        \"c_seq\" => Some(c_seq),\n        \"c_keys\" => Some(c_keys),\n        \"c_vals\" => Some(c_vals),\n        \"c_merge\" => Some(c_merge),\n        \"c_reverse\" => Some(c_reverse),\n        \"c_sort\" => Some(c_sort),\n        \"c_sort_by\" => Some(c_sort_by),\n        \"c_range\" => Some(c_range),\n        \"c_map\" => Some(c_map),\n        \"c_mapv\" => Some(c_mapv),\n        \"c_filter\" => Some(c_filter),\n        \"c_remove\" => Some(c_remove),\n        \"c_reduce\" => Some(c_reduce),\n        \"c_take\" => Some(c_take),\n        \"c_drop\" => Some(c_drop),\n        \"c_concat\" => Some(c_concat),\n        \"c_apply\" => Some(c_apply),\n        \"c_some\" => Some(c_some),\n        \"c_every_Q\" => Some(c_every_Q),\n        \"c_partial\" => Some(c_partial),\n        \"c_comp\" => Some(c_comp),\n        \"c_atom\" => Some(c_atom),\n        \"c_deref\" => Some(c_deref),\n        \"c_reset_B\" => Some(c_reset_B),\n        \"c_swap_B\" => Some(c_swap_B),\n        \"str_join\" => Some(str_join),\n        \"str_upper_case\" => Some(str_upper_case),\n        \"str_lower_case\" => Some(str_lower_case),\n        \"str_trim\" => Some(str_trim),\n        \"str_blank_Q\" => Some(str_blank_Q),\n        \"str_starts_with_Q\" => Some(str_starts_with_Q),\n        \"str_ends_with_Q\" => Some(str_ends_with_Q),\n        \"str_includes_Q\" => Some(str_includes_Q),\n        \"str_split\" => Some(str_split),\n        \"math_sqrt\" => Some(math_sqrt),\n        \"math_pow\" => Some(math_pow),\n        \"math_sin\" => Some(math_sin),\n        \"math_cos\" => Some(math_cos),\n        \"math_max\" => Some(math_max),\n        \"math_min\" => Some(math_min),\n        \"c_empty\" => Some(c_empty),\n        \"c_int_Q\" => Some(c_int_Q),\n        \"c_update\" => Some(c_update),\n        \"c_update_in\" => Some(c_update_in),\n        \"c_assoc_in\" => Some(c_assoc_in),\n        \"c_hash\" => Some(c_hash),\n        \"c_partition_by\" => Some(c_partition_by),\n        \"c_keep\" => Some(c_keep),\n        \"c_map_indexed\" => Some(c_map_indexed),\n        \"c_keep_indexed\" => Some(c_keep_indexed),\n        \"c_take_while\" => Some(c_take_while),\n        \"c_drop_while\" => Some(c_drop_while),\n        \"c_mapcat\" => Some(c_mapcat),\n        \"c_juxt\" => Some(c_juxt),\n        \"c_complement\" => Some(c_complement),\n        \"c_constantly\" => Some(c_constantly),\n        \"c_group_by\" => Some(c_group_by),\n        \"c_frequencies\" => Some(c_frequencies),\n        \"c_zipmap\" => Some(c_zipmap),\n        \"c_partition\" => Some(c_partition),\n        \"c_distinct\" => Some(c_distinct),\n        \"c_volatile_B\" => Some(c_volatile_B),\n        \"c_vreset_B\" => Some(c_vreset_B),\n        \"c_vswap_B\" => Some(c_vswap_B),\n        \"c_transient\" => Some(c_transient),\n        \"c_persistent_B\" => Some(c_persistent_B),\n        \"c_conj_B\" => Some(c_conj_B),\n        \"c_assoc_B\" => Some(c_assoc_B),\n        \"c_dissoc_B\" => Some(c_dissoc_B),\n        \"c_disj_B\" => Some(c_disj_B),\n        \"c_pop_B\" => Some(c_pop_B),\n        \"c_pop\" => Some(c_pop),\n        \"c_peek\" => Some(c_peek),\n        \"c_flatten\" => Some(c_flatten),\n        \"c_slurp\" => Some(c_slurp),\n        \"c_spit\" => Some(c_spit),\n        \"c_argv\" => Some(c_argv),\n        \"c_stdin_slurp\" => Some(c_stdin_slurp),\n        \"c_exit\" => Some(c_exit),\n        \"c_parse_number\" => Some(c_parse_number),\n        \"c_char_from_code\" => Some(c_char_from_code),\n        \"c_rust_str\" => Some(c_rust_str),\n        \"c_rust_char\" => Some(c_rust_char),\n        \"c_rust_float\" => Some(c_rust_float),\n        \"c_rust_hex\" => Some(c_rust_hex),\n        \"c_subs\" => Some(c_subs),\n        \"c_chars\" => Some(c_chars),\n        \"c_eprintln\" => Some(c_eprintln),\n        \"c_char_code\" => Some(c_char_code),\n        \"c_parse_hex\" => Some(c_parse_hex),\n        \"str_replace\" => Some(str_replace),\n        \"c_cljd_repl\" => Some(c_cljd_repl),\n        \"c_write_rust\" => Some(c_write_rust),\n        \"c_expand_macros\" => Some(c_expand_macros),\n        \"c_rt_lazy_seq\" => Some(c_rt_lazy_seq),\n        \"c_iterate\" => Some(c_iterate),\n        \"c_repeatedly\" => Some(c_repeatedly),\n        \"c_repeat\" => Some(c_repeat),\n        \"c_cycle\" => Some(c_cycle),\n        \"c_realized_Q\" => Some(c_realized_Q),\n        \"c_doall\" => Some(c_doall),\n        \"c_dorun\" => Some(c_dorun),\n        \"c_rt_record\" => Some(c_rt_record),\n        \"c_rt_deftype\" => Some(c_rt_deftype),\n        \"c_rt_reify\" => Some(c_rt_reify),\n        \"c_record_Q\" => Some(c_record_Q),\n        \"c_instance_Q\" => Some(c_instance_Q),\n        \"c_rt_protocol\" => Some(c_rt_protocol),\n        \"c_rt_extend_B\" => Some(c_rt_extend_B),\n        \"c_rt_dispatch\" => Some(c_rt_dispatch),\n        \"c_satisfies_Q\" => Some(c_satisfies_Q),\n        \"c_extends_Q\" => Some(c_extends_Q),\n        \"c_derive\" => Some(c_derive),\n        \"c_isa_Q\" => Some(c_isa_Q),\n        \"c_parents\" => Some(c_parents),\n        \"c_ancestors\" => Some(c_ancestors),\n        \"c_rt_multi\" => Some(c_rt_multi),\n        \"c_rt_defmethod_B\" => Some(c_rt_defmethod_B),\n        \"c_ex_info\" => Some(c_ex_info),\n        \"c_ex_message\" => Some(c_ex_message),\n        \"c_ex_data\" => Some(c_ex_data),\n        \"c_ex_cause\" => Some(c_ex_cause),\n        \"c_rt_catches_Q\" => Some(c_rt_catches_Q),\n        \"c_rt_new\" => Some(c_rt_new),\n        \"c_rt_static_field\" => Some(c_rt_static_field),\n        \"c_rt_static\" => Some(c_rt_static),\n        \"c_rt_invoke\" => Some(c_rt_invoke),\n        \"c_reduced\" => Some(c_reduced),\n        \"c_reduced_Q\" => Some(c_reduced_Q),\n        \"c_unreduced\" => Some(c_unreduced),\n        \"c_ensure_reduced\" => Some(c_ensure_reduced),\n        \"c_rt_delay\" => Some(c_rt_delay),\n        \"c_force\" => Some(c_force),\n        \"c_delay_Q\" => Some(c_delay_Q),\n        \"c_ref\" => Some(c_ref),\n        \"c_alter\" => Some(c_alter),\n        \"c_commute\" => Some(c_commute),\n        \"c_ref_set\" => Some(c_ref_set),\n        \"c_agent\" => Some(c_agent),\n        \"c_send\" => Some(c_send),\n        \"c_send_off\" => Some(c_send_off),\n        \"c_agent_await\" => Some(c_agent_await),\n        \"c_await\" => Some(c_await),\n        \"c_promise\" => Some(c_promise),\n        \"c_deliver\" => Some(c_deliver),\n        \"c_rt_future\" => Some(c_rt_future),\n        \"c_trampoline\" => Some(c_trampoline),\n        \"c_some_fn\" => Some(c_some_fn),\n        \"c_every_pred\" => Some(c_every_pred),\n        \"c_fnil\" => Some(c_fnil),\n        \"c_max_key\" => Some(c_max_key),\n        \"c_min_key\" => Some(c_min_key),\n        \"c_reductions\" => Some(c_reductions),\n        \"c_dedupe\" => Some(c_dedupe),\n        \"c_take_last\" => Some(c_take_last),\n        \"c_drop_last\" => Some(c_drop_last),\n        \"c_butlast\" => Some(c_butlast),\n        \"c_rseq\" => Some(c_rseq),\n        \"c_subvec\" => Some(c_subvec),\n        \"c_run_B\" => Some(c_run_B),\n        \"c_sorted_map\" => Some(c_sorted_map),\n        \"c_sorted_set\" => Some(c_sorted_set),\n        \"c_reversible_Q\" => Some(c_reversible_Q),\n        \"c_seqable_Q\" => Some(c_seqable_Q),\n        \"c_associative_Q\" => Some(c_associative_Q),\n        \"c_counted_Q\" => Some(c_counted_Q),\n        \"c_sequential_Q\" => Some(c_sequential_Q),\n        \"c_ifn_Q\" => Some(c_ifn_Q),\n        \"c_bit_and\" => Some(c_bit_and),\n        \"c_bit_or\" => Some(c_bit_or),\n        \"c_bit_xor\" => Some(c_bit_xor),\n        \"c_bit_not\" => Some(c_bit_not),\n        \"c_bit_shift_left\" => Some(c_bit_shift_left),\n        \"c_bit_shift_right\" => Some(c_bit_shift_right),\n        \"c_long\" => Some(c_long),\n        \"c_int\" => Some(c_int),\n        \"c_double\" => Some(c_double),\n        \"c_float\" => Some(c_float),\n        \"c_parse_long\" => Some(c_parse_long),\n        \"c_parse_double\" => Some(c_parse_double),\n        \"c_parse_boolean\" => Some(c_parse_boolean),\n        \"c_rand\" => Some(c_rand),\n        \"c_rand_int\" => Some(c_rand_int),\n        \"c_rand_nth\" => Some(c_rand_nth),\n        \"c_shuffle\" => Some(c_shuffle),\n        \"c_random_uuid\" => Some(c_random_uuid),\n        \"c_into_array\" => Some(c_into_array),\n        \"c_make_array\" => Some(c_make_array),\n        \"c_aget\" => Some(c_aget),\n        \"c_aset\" => Some(c_aset),\n        \"c_alength\" => Some(c_alength),\n        \"c_re_pattern\" => Some(c_re_pattern),\n        \"c_re_seq\" => Some(c_re_seq),\n        \"c_re_find\" => Some(c_re_find),\n        \"c_re_matches\" => Some(c_re_matches),\n        \"c_namespace_munge\" => Some(c_namespace_munge),\n        \"c_namespace\" => Some(c_namespace),\n        \"c_interleave\" => Some(c_interleave),\n        \"c_interpose\" => Some(c_interpose),\n        \"c_not_any_Q\" => Some(c_not_any_Q),\n        \"c_not_every_Q\" => Some(c_not_every_Q),\n        \"c_select_keys\" => Some(c_select_keys),\n        \"c_find\" => Some(c_find),\n        \"c_key\" => Some(c_key),\n        \"c_val\" => Some(c_val),\n        \"c_merge_with\" => Some(c_merge_with),\n        \"c_update_keys\" => Some(c_update_keys),\n        \"c_update_vals\" => Some(c_update_vals),\n        \"c_compare\" => Some(c_compare),\n        \"c_nthnext\" => Some(c_nthnext),\n        \"c_nthrest\" => Some(c_nthrest),\n        \"c_split_at\" => Some(c_split_at),\n        \"c_split_with\" => Some(c_split_with),\n        \"c_partition_all\" => Some(c_partition_all),\n        \"c_last_index_of\" => Some(c_last_index_of),\n        \"c_mapcat_indexed\" => Some(c_mapcat_indexed),\n        \"c_type\" => Some(c_type),\n        \"c_gensym\" => Some(c_gensym),\n        \"c_print_str\" => Some(c_print_str),\n        \"c_println_str\" => Some(c_println_str),\n        \"c_prn_str\" => Some(c_prn_str),\n        \"c_newline\" => Some(c_newline),\n        \"c_flush\" => Some(c_flush),\n        \"c_char\" => Some(c_char),\n        \"c_char_Q\" => Some(c_char_Q),\n        \"c_boolean_Q\" => Some(c_boolean_Q),\n        \"c_double_Q\" => Some(c_double_Q),\n        \"c_float_Q\" => Some(c_float_Q),\n        \"c_nat_int_Q\" => Some(c_nat_int_Q),\n        \"c_pos_int_Q\" => Some(c_pos_int_Q),\n        \"c_neg_int_Q\" => Some(c_neg_int_Q),\n        \"c_any_Q\" => Some(c_any_Q),\n        \"c_distinct_Q\" => Some(c_distinct_Q),\n        \"spec_def\" => Some(spec_def),\n        \"spec_and\" => Some(spec_and),\n        \"spec_or\" => Some(spec_or),\n        \"spec_nilable\" => Some(spec_nilable),\n        \"spec_coll_of\" => Some(spec_coll_of),\n        \"spec_keys\" => Some(spec_keys),\n        \"spec_valid_Q\" => Some(spec_valid_Q),\n        \"spec_conform\" => Some(spec_conform),\n        \"spec_explain_str\" => Some(spec_explain_str),\n        \"spec_explain\" => Some(spec_explain),\n        \"spec_assert\" => Some(spec_assert),\n        _ => None,\n    }\n}\n\nmod reader {\n//! Reader: ClojureDart source text -> forms with line numbers.\n\n#[derive(Clone, Debug)]\npub struct Form {\n    pub k: K,\n    pub line: usize,\n    pub column: usize,\n}\n\n#[derive(Clone, Debug)]\npub enum K {\n    Nil,\n    Bool(bool),\n    Int(i64),\n    Float(f64),\n    Str(String),\n    Char(char),\n    Kw(String),\n    Sym(String),\n    List(Vec<Form>),\n    Vector(Vec<Form>),\n    Map(Vec<Form>),\n    Set(Vec<Form>),\n    Quote(Box<Form>),\n    Deref(Box<Form>),\n    /// `#( ... )` anonymous function shorthand; holds the body forms.\n    FnLit(Vec<Form>),\n    /// `` `x `` (only meaningful inside macro bodies).\n    SyntaxQuote(Box<Form>),\n    /// `~x`\n    Unquote(Box<Form>),\n    /// `~@x`\n    UnquoteSplice(Box<Form>),\n}\n\npub struct Reader {\n    chars: Vec<char>,\n    pos: usize,\n    line: usize,\n    column: usize,\n}\n\nfn is_delim(c: char) -> bool {\n    c.is_whitespace() || matches!(c, ',' | '(' | ')' | '[' | ']' | '{' | '}' | '\"' | ';')\n}\n\nimpl Reader {\n    pub fn new(src: &str) -> Self {\n        Reader {\n            chars: src.chars().collect(),\n            pos: 0,\n            line: 1,\n            column: 1,\n        }\n    }\n\n    fn peek(&self) -> Option<char> {\n        self.chars.get(self.pos).copied()\n    }\n\n    fn bump(&mut self) -> Option<char> {\n        let c = self.chars.get(self.pos).copied();\n        if let Some(ch) = c {\n            self.pos += 1;\n            if ch == '\\n' {\n                self.line += 1;\n                self.column = 1;\n            } else {\n                self.column += 1;\n            }\n        }\n        c\n    }\n\n    fn err<T>(&self, msg: &str) -> Result<T, String> {\n        Err(format!(\"line {}: {}\", self.line, msg))\n    }\n\n    fn skip_ws(&mut self) {\n        while let Some(c) = self.peek() {\n            if c.is_whitespace() || c == ',' {\n                self.bump();\n            } else if c == ';' {\n                while let Some(c) = self.peek() {\n                    if c == '\\n' {\n                        break;\n                    }\n                    self.bump();\n                }\n            } else {\n                break;\n            }\n        }\n    }\n\n    /// Next top-level form, or None at end of input.\n    pub fn next_form(&mut self) -> Result<Option<Form>, String> {\n        self.skip_ws();\n        if self.peek().is_none() {\n            return Ok(None);\n        }\n        self.read().map(Some)\n    }\n\n    pub fn position(&self) -> usize {\n        self.pos\n    }\n\n    fn read_seq(&mut self, close: char) -> Result<Vec<Form>, String> {\n        let mut out = Vec::new();\n        loop {\n            self.skip_ws();\n            match self.peek() {\n                None => return self.err(&format!(\"unexpected end of input, expected '{}'\", close)),\n                Some(c) if c == close => {\n                    self.bump();\n                    return Ok(out);\n                }\n                Some(_) => out.push(self.read()?),\n            }\n        }\n    }\n\n    fn read(&mut self) -> Result<Form, String> {\n        self.skip_ws();\n        let line = self.line;\n        let column = self.column;\n        let c = match self.peek() {\n            None => return self.err(\"unexpected end of input\"),\n            Some(c) => c,\n        };\n        let k = match c {\n            '(' => {\n                self.bump();\n                K::List(self.read_seq(')')?)\n            }\n            '[' => {\n                self.bump();\n                K::Vector(self.read_seq(']')?)\n            }\n            '{' => {\n                self.bump();\n                let xs = self.read_seq('}')?;\n                if xs.len() % 2 != 0 {\n                    return self.err(\"map literal must contain an even number of forms\");\n                }\n                K::Map(xs)\n            }\n            ')' | ']' | '}' => return self.err(&format!(\"unmatched '{}'\", c)),\n            '\"' => {\n                self.bump();\n                K::Str(self.read_string()?)\n            }\n            '\\'' => {\n                self.bump();\n                K::Quote(Box::new(self.read()?))\n            }\n            '@' => {\n                self.bump();\n                K::Deref(Box::new(self.read()?))\n            }\n            '^' => {\n                // Metadata is accepted and ignored.\n                self.bump();\n                let _meta = self.read()?;\n                return self.read();\n            }\n            '`' => {\n                self.bump();\n                K::SyntaxQuote(Box::new(self.read()?))\n            }\n            '~' => {\n                self.bump();\n                if self.peek() == Some('@') {\n                    self.bump();\n                    K::UnquoteSplice(Box::new(self.read()?))\n                } else {\n                    K::Unquote(Box::new(self.read()?))\n                }\n            }\n            '#' => {\n                self.bump();\n                match self.peek() {\n                    Some('(') => {\n                        self.bump();\n                        // The body is one call form: #(f a b) == (fn [...] (f a b)).\n                        let body = K::List(self.read_seq(')')?);\n                        K::FnLit(vec![Form { k: body, line, column }])\n                    }\n                    Some('{') => {\n                        self.bump();\n                        K::Set(self.read_seq('}')?)\n                    }\n                    Some('_') => {\n                        self.bump();\n                        let _ = self.read()?;\n                        return self.read();\n                    }\n                    _ => return self.err(\"unsupported dispatch form '#'\"),\n                }\n            }\n            '\\\\' => {\n                self.bump();\n                let mut tok = String::new();\n                while let Some(c) = self.peek() {\n                    if is_delim(c) && !tok.is_empty() {\n                        break;\n                    }\n                    tok.push(c);\n                    self.bump();\n                    if tok.chars().count() == 1 && !tok.chars().next().unwrap().is_alphabetic() {\n                        break;\n                    }\n                }\n                K::Char(match tok.as_str() {\n                    \"space\" => ' ',\n                    \"newline\" => '\\n',\n                    \"tab\" => '\\t',\n                    \"return\" => '\\r',\n                    t if t.chars().count() == 1 => t.chars().next().unwrap(),\n                    _ => return self.err(&format!(\"unsupported character \\\\{}\", tok)),\n                })\n            }\n            _ => {\n                let tok = self.read_token();\n                return Ok(Form {\n                    k: parse_atom(&tok).map_err(|m| format!(\"line {}: {}\", line, m))?,\n                    line,\n                    column,\n                });\n            }\n        };\n        Ok(Form { k, line, column })\n    }\n\n    fn read_token(&mut self) -> String {\n        let mut tok = String::new();\n        while let Some(c) = self.peek() {\n            if is_delim(c) || (matches!(c, '\\'' | '`' | '~' | '@' | '^') && !tok.is_empty()) {\n                break;\n            }\n            tok.push(c);\n            self.bump();\n        }\n        tok\n    }\n\n    fn read_string(&mut self) -> Result<String, String> {\n        let mut out = String::new();\n        loop {\n            match self.bump() {\n                None => return self.err(\"unterminated string\"),\n                Some('\"') => return Ok(out),\n                Some('\\\\') => match self.bump() {\n                    Some('n') => out.push('\\n'),\n                    Some('t') => out.push('\\t'),\n                    Some('r') => out.push('\\r'),\n                    Some('\"') => out.push('\"'),\n                    Some('\\\\') => out.push('\\\\'),\n                    Some('u') => {\n                        let mut hex = String::new();\n                        for _ in 0..4 {\n                            match self.bump() {\n                                Some(h) => hex.push(h),\n                                None => return self.err(\"bad unicode escape\"),\n                            }\n                        }\n                        match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {\n                            Some(ch) => out.push(ch),\n                            None => return self.err(\"bad unicode escape\"),\n                        }\n                    }\n                    Some(other) => return self.err(&format!(\"unsupported escape \\\\{}\", other)),\n                    None => return self.err(\"unterminated string\"),\n                },\n                Some(c) => out.push(c),\n            }\n        }\n    }\n}\n\nfn parse_atom(tok: &str) -> Result<K, String> {\n    match tok {\n        \"nil\" => return Ok(K::Nil),\n        \"true\" => return Ok(K::Bool(true)),\n        \"false\" => return Ok(K::Bool(false)),\n        _ => {}\n    }\n    if let Some(rest) = tok.strip_prefix(':') {\n        if rest.is_empty() || rest.starts_with(':') {\n            return Err(format!(\"unsupported keyword {}\", tok));\n        }\n        return Ok(K::Kw(rest.to_string()));\n    }\n    let first = tok.chars().next().unwrap_or(' ');\n    let numeric_start = first.is_ascii_digit()\n        || ((first == '-' || first == '+')\n            && tok.chars().nth(1).map_or(false, |c| c.is_ascii_digit()));\n    if numeric_start {\n        if let Ok(i) = tok.parse::<i64>() {\n            return Ok(K::Int(i));\n        }\n        if let Ok(f) = tok.parse::<f64>() {\n            return Ok(K::Float(f));\n        }\n        return Err(format!(\"unsupported number {}\", tok));\n    }\n    Ok(K::Sym(tok.to_string()))\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn reads_nested_forms_with_lines() {\n        let mut r = Reader::new(\"(a [1 2.5]\\n  {:k \\\"v\\\"})\");\n        let f = r.next_form().unwrap().unwrap();\n        assert_eq!(f.line, 1);\n        match f.k {\n            K::List(xs) => {\n                assert_eq!(xs.len(), 3);\n                assert_eq!(xs[2].line, 2);\n            }\n            _ => panic!(\"expected list\"),\n        }\n        assert!(r.next_form().unwrap().is_none());\n    }\n}\n\n}\n\nmod syntax {\nuse crate::reader::{Form, K};\n\n/// Turns a ClojureDart name into a Rust identifier fragment.\npub fn munge(name: &str) -> String {\n    let mut out = String::new();\n    for c in name.chars() {\n        match c {\n            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => out.push(c),\n            '-' => out.push('_'),\n            '?' => out.push_str(\"_Q\"),\n            '!' => out.push_str(\"_B\"),\n            '>' => out.push_str(\"_GT\"),\n            '<' => out.push_str(\"_LT\"),\n            '=' => out.push_str(\"_EQ\"),\n            '*' => out.push_str(\"_ST\"),\n            '+' => out.push_str(\"_PL\"),\n            '/' => out.push_str(\"_SL\"),\n            '.' => out.push_str(\"_DT\"),\n            '&' => out.push_str(\"_AMP\"),\n            '%' => out.push_str(\"_PCT\"),\n            other => out.push_str(&format!(\"_x{:x}_\", other as u32)),\n        }\n    }\n    out\n}\n\nfn form(k: K, line: usize) -> Form {\n    Form { k, line, column: 1 }\n}\n\n/// Rewrites `%`, `%N` and `%&` symbols in a #() body.\n/// `#(...)` as an ordinary `(fn [%1 .. & %&] body)` form.\npub fn fn_literal_form(f: &Form, body: &[Form]) -> Form {\n    let mut max = 0usize;\n    let mut rest = false;\n    let body: Vec<Form> = body\n        .iter()\n        .map(|b| subst_percent(b, &mut max, &mut rest))\n        .collect();\n    let mut params = Vec::new();\n    for i in 1..=max {\n        params.push(form(K::Sym(format!(\"%{}\", i)), f.line));\n    }\n    if rest {\n        params.push(form(K::Sym(\"&\".to_string()), f.line));\n        params.push(form(K::Sym(\"%&\".to_string()), f.line));\n    }\n    let mut items = vec![form(K::Sym(\"fn\".to_string()), f.line), form(K::Vector(params), f.line)];\n    items.extend(body);\n    Form { k: K::List(items), line: f.line, column: f.column }\n}\n\nfn subst_percent(f: &Form, max: &mut usize, rest: &mut bool) -> Form {\n    let k = match &f.k {\n        K::Sym(s) if s == \"%\" => {\n            *max = (*max).max(1);\n            K::Sym(\"%1\".to_string())\n        }\n        K::Sym(s) if s == \"%&\" => {\n            *rest = true;\n            K::Sym(\"%&\".to_string())\n        }\n        K::Sym(s) if s.starts_with('%') && s[1..].chars().all(|c| c.is_ascii_digit()) && s.len() > 1 => {\n            let n: usize = s[1..].parse().unwrap_or(1);\n            *max = (*max).max(n);\n            K::Sym(s.clone())\n        }\n        K::List(xs) => K::List(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Vector(xs) => K::Vector(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Map(xs) => K::Map(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Set(xs) => K::Set(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Quote(x) => K::Quote(Box::new(subst_percent(x, max, rest))),\n        K::Deref(x) => K::Deref(Box::new(subst_percent(x, max, rest))),\n        K::SyntaxQuote(x) => K::SyntaxQuote(Box::new(subst_percent(x, max, rest))),\n        K::Unquote(x) => K::Unquote(Box::new(subst_percent(x, max, rest))),\n        K::UnquoteSplice(x) => K::UnquoteSplice(Box::new(subst_percent(x, max, rest))),\n        other => other.clone(),\n    };\n    Form { k, line: f.line, column: f.column }\n}\n\n\n}\n\nmod desugar {\n//! Built-in macros: forms rewritten into simpler forms before code\n//! generation. They live here, inside the macro expander, so the Rust\n//! compiler and the self-hosted compiler (which embeds the expander) share\n//! them. A user macro with the same name takes precedence.\n//!\n//! Records, types, protocols, multimethods, reify, lazy seqs, delays and\n//! interop rewrite to calls of `rt-*` runtime functions.\n\nuse std::cell::RefCell;\nuse std::collections::HashSet;\n\nuse crate::reader::{Form, K};\n\ntype R<T> = Result<T, String>;\n\nthread_local! {\n    static NS: RefCell<String> = RefCell::new(\"user\".to_string());\n    static TYPES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());\n    static COUNTER: RefCell<usize> = RefCell::new(0);\n}\n\n/// Resets per-program state: the namespace name and the record and type\n/// names, which are collected up front so `(Name. ...)` works anywhere.\npub fn start_program(forms: &[Form]) {\n    let mut ns = \"user\".to_string();\n    let mut types = HashSet::new();\n    for f in forms {\n        let K::List(xs) = &f.k else { continue };\n        match xs.first().and_then(sym_name) {\n            Some(\"ns\") => {\n                if let Some(n) = xs.get(1).and_then(sym_name) {\n                    ns = n.to_string();\n                }\n            }\n            Some(\"defrecord\") | Some(\"deftype\") => {\n                if let Some(n) = xs.get(1).and_then(sym_name) {\n                    types.insert(n.to_string());\n                }\n            }\n            _ => {}\n        }\n    }\n    NS.with(|n| *n.borrow_mut() = ns);\n    TYPES.with(|t| *t.borrow_mut() = types);\n    COUNTER.with(|c| *c.borrow_mut() = 0);\n}\n\nfn sym_name(f: &Form) -> Option<&str> {\n    match &f.k {\n        K::Sym(s) => Some(s.as_str()),\n        _ => None,\n    }\n}\n\nfn err<T>(f: &Form, msg: impl AsRef<str>) -> R<T> {\n    Err(format!(\"line {}: {}\", f.line, msg.as_ref()))\n}\n\nstruct B<'a> {\n    at: &'a Form,\n}\n\nimpl B<'_> {\n    fn mk(&self, k: K) -> Form {\n        Form { k, line: self.at.line, column: self.at.column }\n    }\n    fn sym(&self, s: &str) -> Form {\n        self.mk(K::Sym(s.to_string()))\n    }\n    fn str(&self, s: &str) -> Form {\n        self.mk(K::Str(s.to_string()))\n    }\n    fn kw(&self, s: &str) -> Form {\n        self.mk(K::Kw(s.to_string()))\n    }\n    fn list(&self, xs: Vec<Form>) -> Form {\n        self.mk(K::List(xs))\n    }\n    fn vec(&self, xs: Vec<Form>) -> Form {\n        self.mk(K::Vector(xs))\n    }\n    fn call(&self, head: &str, args: Vec<Form>) -> Form {\n        let mut xs = vec![self.sym(head)];\n        xs.extend(args);\n        self.list(xs)\n    }\n    fn gensym(&self, base: &str) -> Form {\n        let n = COUNTER.with(|c| {\n            *c.borrow_mut() += 1;\n            *c.borrow()\n        });\n        self.sym(&format!(\"{}__d{}\", base, n))\n    }\n}\n\nfn ns() -> String {\n    NS.with(|n| n.borrow().clone())\n}\n\n/// Rewrites a built-in macro call; None when `name` is not one.\npub fn builtin(f: &Form, name: &str, xs: &[Form]) -> R<Option<Form>> {\n    let b = B { at: f };\n    let args = &xs[1..];\n    let out = match name {\n        \"letfn\" => letfn(&b, f, args)?,\n        \"for\" => for_form(&b, f, args)?,\n        \"while\" => {\n            let Some(test) = args.first() else { return err(f, \"while needs a test\") };\n            let mut body = vec![b.sym(\"when\"), test.clone()];\n            body.extend(args[1..].iter().cloned());\n            body.push(b.list(vec![b.sym(\"recur\")]));\n            b.list(vec![b.sym(\"loop\"), b.vec(vec![]), b.list(body)])\n        }\n        \"doto\" => {\n            let Some(x) = args.first() else { return err(f, \"doto needs a value\") };\n            let g = b.gensym(\"doto\");\n            let mut body = vec![b.sym(\"let\"), b.vec(vec![g.clone(), x.clone()])];\n            for step in &args[1..] {\n                body.push(thread_into(&b, step, g.clone(), true));\n            }\n            body.push(g);\n            b.list(body)\n        }\n        \"lazy-seq\" => b.call(\"rt-lazy-seq\", vec![thunk(&b, args)]),\n        \"delay\" => b.call(\"rt-delay\", vec![thunk(&b, args)]),\n        \"future\" => b.call(\"rt-future\", vec![thunk(&b, args)]),\n        \"dosync\" | \"time\" => b.call(\"do\", args.to_vec()),\n        \"with-open\" => {\n            let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {\n                return err(f, \"with-open needs a binding vector\");\n            };\n            if bs.len() % 2 != 0 {\n                return err(f, \"with-open needs an even number of binding forms\");\n            }\n            let mut body = b.call(\"do\", args[1..].to_vec());\n            for pair in bs.chunks(2).rev() {\n                let close = b.call(\"finally\", vec![b.call(\".close\", vec![pair[0].clone()])]);\n                body = b.list(vec![\n                    b.sym(\"let\"),\n                    b.vec(vec![pair[0].clone(), pair[1].clone()]),\n                    b.call(\"try\", vec![body, close]),\n                ]);\n            }\n            body\n        }\n        \"locking\" => b.call(\"do\", args.get(1..).unwrap_or(&[]).to_vec()),\n        \"assert\" => {\n            let Some(test) = args.first() else { return err(f, \"assert needs a test\") };\n            let msg = match args.get(1) {\n                Some(m) => b.call(\"str\", vec![b.str(\"Assert failed: \"), m.clone()]),\n                None => b.str(\"Assert failed\"),\n            };\n            b.call(\n                \"when-not\",\n                vec![test.clone(), b.call(\"throw\", vec![b.call(\"ex-info\", vec![msg, b.mk(K::Map(vec![]))])])],\n            )\n        }\n        \"if-some\" | \"when-some\" => {\n            let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {\n                return err(f, format!(\"{} needs a binding vector\", name));\n            };\n            if bs.len() != 2 {\n                return err(f, format!(\"{} takes one binding\", name));\n            }\n            let g = b.gensym(\"some\");\n            let then = b.list(\n                [b.sym(\"let\"), b.vec(vec![bs[0].clone(), g.clone()])]\n                    .into_iter()\n                    .chain(if name == \"if-some\" { args.get(1).cloned().into_iter().collect::<Vec<_>>() } else { args[1..].to_vec() })\n                    .collect(),\n            );\n            let els = if name == \"if-some\" { args.get(2).cloned().unwrap_or(b.mk(K::Nil)) } else { b.mk(K::Nil) };\n            b.list(vec![\n                b.sym(\"let\"),\n                b.vec(vec![g.clone(), bs[1].clone()]),\n                b.list(vec![b.sym(\"if\"), b.call(\"nil?\", vec![g]), els, then]),\n            ])\n        }\n        \"when-first\" => {\n            let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {\n                return err(f, \"when-first needs a binding vector\");\n            };\n            if bs.len() != 2 {\n                return err(f, \"when-first takes one binding\");\n            }\n            let g = b.gensym(\"xs\");\n            let mut inner = vec![b.sym(\"let\"), b.vec(vec![bs[0].clone(), b.call(\"first\", vec![g.clone()])])];\n            inner.extend(args[1..].iter().cloned());\n            b.list(vec![\n                b.sym(\"let\"),\n                b.vec(vec![g.clone(), b.call(\"seq\", vec![bs[1].clone()])]),\n                b.call(\"when\", vec![g, b.list(inner)]),\n            ])\n        }\n        \"cond->\" | \"cond->>\" => {\n            let Some(x) = args.first() else { return err(f, format!(\"{} needs a value\", name)) };\n            if (args.len() - 1) % 2 != 0 {\n                return err(f, format!(\"{} needs test/form pairs\", name));\n            }\n            let g = b.gensym(\"cond\");\n            let mut bindings = vec![g.clone(), x.clone()];\n            for pair in args[1..].chunks(2) {\n                let step = thread_into(&b, &pair[1], g.clone(), name == \"cond->\");\n                bindings.push(g.clone());\n                bindings.push(b.list(vec![b.sym(\"if\"), pair[0].clone(), step, g.clone()]));\n            }\n            b.list(vec![b.sym(\"let\"), b.vec(bindings), g])\n        }\n        \"some->\" | \"some->>\" => {\n            let Some(x) = args.first() else { return err(f, format!(\"{} needs a value\", name)) };\n            let g = b.gensym(\"some\");\n            let mut bindings = vec![g.clone(), x.clone()];\n            for step in &args[1..] {\n                let next = thread_into(&b, step, g.clone(), name == \"some->\");\n                bindings.push(g.clone());\n                bindings.push(b.list(vec![b.sym(\"if\"), b.call(\"nil?\", vec![g.clone()]), b.mk(K::Nil), next]));\n            }\n            b.list(vec![b.sym(\"let\"), b.vec(bindings), g])\n        }\n        \"as->\" => {\n            if args.len() < 2 {\n                return err(f, \"as-> needs a value and a name\");\n            }\n            let mut bindings = vec![args[1].clone(), args[0].clone()];\n            for step in &args[2..] {\n                bindings.push(args[1].clone());\n                bindings.push(step.clone());\n            }\n            b.list(vec![b.sym(\"let\"), b.vec(bindings), args[1].clone()])\n        }\n        \"condp\" => {\n            if args.len() < 2 {\n                return err(f, \"condp needs a predicate and a value\");\n            }\n            let (pred, expr) = (args[0].clone(), args[1].clone());\n            let gv = b.gensym(\"v\");\n            let gp = b.gensym(\"pred\");\n            let clauses = &args[2..];\n            let mut chain = if clauses.len() % 2 == 1 {\n                clauses[clauses.len() - 1].clone()\n            } else {\n                b.call(\"throw\", vec![b.call(\"ex-info\", vec![b.str(\"No matching clause\"), b.mk(K::Map(vec![]))])])\n            };\n            for pair in clauses[..clauses.len() - clauses.len() % 2].chunks(2).rev() {\n                let test = b.list(vec![gp.clone(), pair[0].clone(), gv.clone()]);\n                chain = b.list(vec![b.sym(\"if\"), test, pair[1].clone(), chain]);\n            }\n            b.list(vec![b.sym(\"let\"), b.vec(vec![gp, pred, gv, expr]), chain])\n        }\n        \"defprotocol\" | \"definterface\" => defprotocol(&b, f, args)?,\n        \"defrecord\" | \"deftype\" => defrecord(&b, f, name == \"defrecord\", args)?,\n        \"extend-type\" => {\n            let Some(t) = args.first() else { return err(f, \"extend-type needs a type\") };\n            let mut out = vec![b.sym(\"do\")];\n            out.extend(extend_methods(&b, &type_name(t), &args[1..], None)?);\n            b.list(out)\n        }\n        \"extend-protocol\" => {\n            let mut out = vec![b.sym(\"do\")];\n            let mut i = 1;\n            while i < args.len() {\n                let t = type_name(&args[i]);\n                let mut j = i + 1;\n                while j < args.len() && matches!(args[j].k, K::List(_)) {\n                    j += 1;\n                }\n                out.extend(extend_methods(&b, &t, &args[i + 1..j], None)?);\n                i = j;\n            }\n            b.list(out)\n        }\n        \"reify\" => {\n            let mut pairs = Vec::new();\n            for (method, clauses) in group_methods(args)? {\n                pairs.push(b.str(&method));\n                pairs.push(method_fn(&b, &clauses, None));\n            }\n            b.call(\"rt-reify\", vec![b.vec(pairs)])\n        }\n        \"defmulti\" => {\n            let Some(n) = args.first().and_then(sym_name) else { return err(f, \"defmulti needs a name\") };\n            let mut rest = &args[1..];\n            if matches!(rest.first().map(|x| &x.k), Some(K::Str(_))) {\n                rest = &rest[1..];\n            }\n            if matches!(rest.first().map(|x| &x.k), Some(K::Map(_))) {\n                rest = &rest[1..];\n            }\n            let Some(dispatch) = rest.first() else { return err(f, \"defmulti needs a dispatch function\") };\n            let mut default = b.kw(\"default\");\n            for opt in rest[1..].chunks(2) {\n                if matches!(&opt[0].k, K::Kw(k) if k == \"default\") && opt.len() == 2 {\n                    default = opt[1].clone();\n                }\n            }\n            let qualified = format!(\"{}/{}\", ns(), n);\n            b.list(vec![\n                b.sym(\"def\"),\n                b.sym(n),\n                b.call(\"rt-multi\", vec![b.str(&qualified), dispatch.clone(), default]),\n            ])\n        }\n        \"defmethod\" => {\n            let Some(n) = args.first().and_then(sym_name) else { return err(f, \"defmethod needs a name\") };\n            if args.len() < 3 {\n                return err(f, \"defmethod needs a dispatch value and a body\");\n            }\n            let qualified = format!(\"{}/{}\", ns(), n);\n            let mut fn_form = vec![b.sym(\"fn\")];\n            fn_form.extend(args[2..].iter().cloned());\n            b.call(\"rt-defmethod!\", vec![b.str(&qualified), args[1].clone(), b.list(fn_form)])\n        }\n        \"try\" => match try_form(&b, args)? {\n            Some(x) => x,\n            None => return Ok(None),\n        },\n        \"..\" => {\n            let Some(mut cur) = args.first().cloned() else { return err(f, \".. needs a target\") };\n            for step in &args[1..] {\n                let (m, rest) = match &step.k {\n                    K::List(parts) if !parts.is_empty() => (parts[0].clone(), parts[1..].to_vec()),\n                    _ => (step.clone(), Vec::new()),\n                };\n                let Some(m) = sym_name(&m) else { return err(step, \".. expects method names\") };\n                let mut call = vec![b.sym(&format!(\".{}\", m)), cur];\n                call.extend(rest);\n                cur = b.list(call);\n            }\n            cur\n        }\n        \"new\" => {\n            let Some(class) = args.first().and_then(sym_name) else { return err(f, \"new needs a class\") };\n            constructor(&b, f, class, &args[1..])?\n        }\n        _ if name.len() > 1 && name.starts_with('.') && name != \"..\" => {\n            let Some(target) = args.first() else { return err(f, format!(\"{} needs a target\", name)) };\n            let mut call = vec![b.str(&name[1..]), target.clone()];\n            call.extend(args[1..].iter().cloned());\n            b.call(\"rt-invoke\", call)\n        }\n        _ if name.len() > 1 && name.ends_with('.') => constructor(&b, f, &name[..name.len() - 1], args)?,\n        _ if is_static_member(name) => {\n            let mut call = vec![b.str(name)];\n            call.extend(args.iter().cloned());\n            b.call(\"rt-static\", call)\n        }\n        _ => return Ok(None),\n    };\n    Ok(Some(out))\n}\n\n/// A `Class/FIELD` or `alias/Enum.value` symbol used as a value.\npub fn builtin_symbol(f: &Form, name: &str) -> Option<Form> {\n    let member = match name.split_once('/') {\n        Some((_, m)) => m,\n        None => return None,\n    };\n    let enum_value = member.starts_with(|c: char| c.is_ascii_uppercase()) && member.contains('.');\n    if !(is_static_member(name) || enum_value) || name.ends_with('.') {\n        return None;\n    }\n    let b = B { at: f };\n    Some(b.call(\"rt-static-field\", vec![b.str(name)]))\n}\n\n/// `Class/member`, as opposed to `alias/name`.\nfn is_static_member(name: &str) -> bool {\n    match name.split_once('/') {\n        Some((class, member)) => {\n            !member.is_empty() && class.chars().next().is_some_and(|c| c.is_ascii_uppercase())\n        }\n        None => false,\n    }\n}\n\nfn constructor(b: &B, f: &Form, class: &str, args: &[Form]) -> R<Form> {\n    if TYPES.with(|t| t.borrow().contains(class)) {\n        return Ok(b.call(&format!(\"->{}\", class), args.to_vec()));\n    }\n    let short = class.rsplit(['.', '/']).next().unwrap_or(class);\n    let known = short.ends_with(\"Exception\")\n        || short.ends_with(\"Error\")\n        || matches!(short, \"Throwable\" | \"ExceptionInfo\" | \"Uri\" | \"StringBuffer\" | \"StringBuilder\" | \"File\");\n    if !known {\n        return err(f, format!(\"interop constructor '{}.' is not supported\", class));\n    }\n    let mut call = vec![b.str(short)];\n    call.extend(args.iter().cloned());\n    Ok(b.call(\"rt-new\", call))\n}\n\nfn thunk(b: &B, body: &[Form]) -> Form {\n    let mut xs = vec![b.sym(\"fn\"), b.vec(vec![])];\n    xs.extend(body.iter().cloned());\n    b.list(xs)\n}\n\n/// `step` with `x` threaded in first (`->`) or last (`->>`).\nfn thread_into(b: &B, step: &Form, x: Form, first: bool) -> Form {\n    match &step.k {\n        K::List(parts) if !parts.is_empty() => {\n            let mut items = parts.clone();\n            if first {\n                items.insert(1, x);\n            } else {\n                items.push(x);\n            }\n            Form { k: K::List(items), line: step.line, column: step.column }\n        }\n        _ => b.list(vec![step.clone(), x]),\n    }\n}\n\n/// `(letfn [(f [x] ...) ...] body)`: each function is reached through a cell\n/// so the functions can call each other and themselves.\nfn letfn(b: &B, f: &Form, args: &[Form]) -> R<Form> {\n    let Some(K::Vector(specs)) = args.first().map(|x| &x.k) else {\n        return err(f, \"letfn needs a vector of function specs\");\n    };\n    let mut bindings = Vec::new();\n    let mut inits = Vec::new();\n    for spec in specs {\n        let K::List(parts) = &spec.k else { return err(spec, \"letfn spec must be a list\") };\n        let Some(name) = parts.first().and_then(sym_name) else { return err(spec, \"letfn spec needs a name\") };\n        let cell = b.gensym(&format!(\"{}_cell\", name));\n        let a = b.gensym(\"args\");\n        bindings.push(cell.clone());\n        bindings.push(b.call(\"volatile!\", vec![b.mk(K::Nil)]));\n        bindings.push(b.sym(name));\n        bindings.push(b.list(vec![\n            b.sym(\"fn\"),\n            b.vec(vec![b.sym(\"&\"), a.clone()]),\n            b.call(\"apply\", vec![b.call(\"deref\", vec![cell.clone()]), a]),\n        ]));\n        let mut fn_form = vec![b.sym(\"fn\")];\n        fn_form.extend(parts[1..].iter().cloned());\n        inits.push(b.call(\"vreset!\", vec![cell, b.list(fn_form)]));\n    }\n    let mut out = vec![b.sym(\"let\"), b.vec(bindings)];\n    out.extend(inits);\n    out.extend(args[1..].iter().cloned());\n    Ok(b.list(out))\n}\n\n/// `(for [x xs :let [..] :when t :while t] body)` as nested `mapcat`s.\nfn for_form(b: &B, f: &Form, args: &[Form]) -> R<Form> {\n    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {\n        return err(f, \"for needs a binding vector\");\n    };\n    if bs.len() % 2 != 0 {\n        return err(f, \"for needs an even number of binding forms\");\n    }\n    let body = match args.len() {\n        2 => args[1].clone(),\n        _ => b.call(\"do\", args[1..].to_vec()),\n    };\n    // (pattern, coll, modifiers)\n    let mut groups: Vec<(Form, Form, Vec<(String, Form)>)> = Vec::new();\n    for pair in bs.chunks(2) {\n        match &pair[0].k {\n            K::Kw(k) => {\n                let Some(g) = groups.last_mut() else { return err(&pair[0], \"for modifier before a binding\") };\n                if !matches!(k.as_str(), \"let\" | \"when\" | \"while\") {\n                    return err(&pair[0], format!(\"for modifier :{} is not supported\", k));\n                }\n                g.2.push((k.clone(), pair[1].clone()));\n            }\n            _ => groups.push((pair[0].clone(), pair[1].clone(), Vec::new())),\n        }\n    }\n    let mut result = b.call(\"list\", vec![body]);\n    for (pat, coll, mods) in groups.into_iter().rev() {\n        let mut coll = coll;\n        for (k, x) in mods.iter().rev() {\n            result = match k.as_str() {\n                \"let\" => b.list(vec![b.sym(\"let\"), x.clone(), result]),\n                \"when\" => b.list(vec![b.sym(\"if\"), x.clone(), result, b.call(\"list\", vec![])]),\n                _ => result,\n            };\n        }\n        // :while stops the iteration of its binding.\n        for (k, x) in &mods {\n            if k == \"while\" {\n                let lets: Vec<Form> = mods\n                    .iter()\n                    .take_while(|(k2, _)| k2 != \"while\")\n                    .filter(|(k2, _)| k2 == \"let\")\n                    .map(|(_, v)| v.clone())\n                    .collect();\n                let mut test = x.clone();\n                for l in lets.into_iter().rev() {\n                    test = b.list(vec![b.sym(\"let\"), l, test]);\n                }\n                coll = b.call(\"take-while\", vec![b.list(vec![b.sym(\"fn\"), b.vec(vec![pat.clone()]), test]), coll]);\n            }\n        }\n        result = b.call(\"mapcat\", vec![b.list(vec![b.sym(\"fn\"), b.vec(vec![pat]), result]), coll]);\n    }\n    Ok(result)\n}\n\nfn defprotocol(b: &B, f: &Form, args: &[Form]) -> R<Form> {\n    let Some(name) = args.first().and_then(sym_name) else { return err(f, \"defprotocol needs a name\") };\n    let mut methods = Vec::new();\n    for spec in &args[1..] {\n        if let K::List(parts) = &spec.k {\n            if let Some(m) = parts.first().and_then(sym_name) {\n                methods.push(m.to_string());\n            }\n        }\n    }\n    let mut out = vec![b.sym(\"do\")];\n    out.push(b.list(vec![\n        b.sym(\"def\"),\n        b.sym(name),\n        b.call(\"rt-protocol\", vec![b.str(name), b.vec(methods.iter().map(|m| b.str(m)).collect())]),\n    ]));\n    for m in &methods {\n        let a = b.gensym(\"args\");\n        out.push(b.list(vec![\n            b.sym(\"defn\"),\n            b.sym(m),\n            b.vec(vec![b.sym(\"&\"), a.clone()]),\n            b.call(\"rt-dispatch\", vec![b.str(name), b.str(m), a]),\n        ]));\n    }\n    Ok(b.list(out))\n}\n\nfn defrecord(b: &B, f: &Form, record: bool, args: &[Form]) -> R<Form> {\n    let Some(name) = args.first().and_then(sym_name) else { return err(f, \"defrecord needs a name\") };\n    let Some(K::Vector(fields)) = args.get(1).map(|x| &x.k) else {\n        return err(f, \"defrecord needs a field vector\");\n    };\n    let fields: Vec<String> = fields.iter().filter_map(sym_name).map(String::from).collect();\n    let class = format!(\"{}.{}\", ns(), name);\n    let basis = b.vec(fields.iter().map(|x| b.kw(x)).collect());\n    let ctor = if record { \"rt-record\" } else { \"rt-deftype\" };\n    let mut out = vec![b.sym(\"do\")];\n    out.push(b.list(vec![b.sym(\"def\"), b.sym(name), b.str(&class)]));\n    out.push(b.list(vec![\n        b.sym(\"defn\"),\n        b.sym(&format!(\"->{}\", name)),\n        b.vec(fields.iter().map(|x| b.sym(x)).collect()),\n        b.call(ctor, vec![b.str(&class), basis.clone(), b.vec(fields.iter().map(|x| b.sym(x)).collect())]),\n    ]));\n    if record {\n        let m = b.gensym(\"m\");\n        out.push(b.list(vec![\n            b.sym(\"defn\"),\n            b.sym(&format!(\"map->{}\", name)),\n            b.vec(vec![m.clone()]),\n            b.call(ctor, vec![b.str(&class), basis, m]),\n        ]));\n    }\n    out.extend(extend_methods(b, &class, &args[2..], Some(&fields))?);\n    Ok(b.list(out))\n}\n\n/// The name a type is registered under: `nil`, `String`, `ns.Rect`, ...\nfn type_name(t: &Form) -> String {\n    match &t.k {\n        K::Nil => \"nil\".to_string(),\n        K::Sym(s) => {\n            let s = s.rsplit('/').next().unwrap_or(s);\n            if TYPES.with(|ts| ts.borrow().contains(s)) {\n                format!(\"{}.{}\", ns(), s)\n            } else {\n                s.rsplit('.').next().unwrap_or(s).to_string()\n            }\n        }\n        K::Kw(k) => k.clone(),\n        _ => \"Object\".to_string(),\n    }\n}\n\n/// Method lists grouped by name, in order: [(name, [(params, body)])].\nfn group_methods(specs: &[Form]) -> R<Vec<(String, Vec<(Vec<Form>, Vec<Form>)>)>> {\n    let mut out: Vec<(String, Vec<(Vec<Form>, Vec<Form>)>)> = Vec::new();\n    for spec in specs {\n        let K::List(parts) = &spec.k else { continue }; // protocol names\n        let Some(m) = parts.first().and_then(sym_name) else { return err(spec, \"method needs a name\") };\n        let mut clauses = Vec::new();\n        match parts.get(1).map(|x| &x.k) {\n            Some(K::Vector(params)) => clauses.push((params.clone(), parts[2..].to_vec())),\n            Some(K::List(_)) => {\n                for c in &parts[1..] {\n                    let K::List(cp) = &c.k else { return err(c, \"expected an arity clause\") };\n                    let Some(K::Vector(params)) = cp.first().map(|x| &x.k) else {\n                        return err(c, \"arity clause needs a parameter vector\");\n                    };\n                    clauses.push((params.clone(), cp[1..].to_vec()));\n                }\n            }\n            _ => return err(spec, \"method needs a parameter vector\"),\n        }\n        match out.iter_mut().find(|(n, _)| n == m) {\n            Some((_, cs)) => cs.extend(clauses),\n            None => out.push((m.to_string(), clauses)),\n        }\n    }\n    Ok(out)\n}\n\n/// A multi-arity `fn` for one method. With `fields`, the record's fields are\n/// bound from the first argument before the parameters.\nfn method_fn(b: &B, clauses: &[(Vec<Form>, Vec<Form>)], fields: Option<&[String]>) -> Form {\n    let mut out = vec![b.sym(\"fn\")];\n    for (params, body) in clauses {\n        let clause = match fields {\n            None => {\n                let mut c = vec![b.vec(params.clone())];\n                c.extend(body.iter().cloned());\n                b.list(c)\n            }\n            Some(fields) => {\n                let gs: Vec<Form> = params.iter().map(|_| b.gensym(\"p\")).collect();\n                let mut bindings = Vec::new();\n                if let Some(this) = gs.first() {\n                    for fld in fields {\n                        bindings.push(b.sym(fld));\n                        bindings.push(b.call(\"get\", vec![this.clone(), b.kw(fld)]));\n                    }\n                }\n                for (p, g) in params.iter().zip(gs.iter()) {\n                    bindings.push(p.clone());\n                    bindings.push(g.clone());\n                }\n                let mut let_form = vec![b.sym(\"let\"), b.vec(bindings)];\n                let_form.extend(body.iter().cloned());\n                b.list(vec![b.vec(gs), b.list(let_form)])\n            }\n        };\n        out.push(clause);\n    }\n    b.list(out)\n}\n\nfn extend_methods(b: &B, type_key: &str, specs: &[Form], fields: Option<&[String]>) -> R<Vec<Form>> {\n    let mut out = Vec::new();\n    for (method, clauses) in group_methods(specs)? {\n        out.push(b.call(\"rt-extend!\", vec![b.str(type_key), b.str(&method), method_fn(b, &clauses, fields)]));\n    }\n    Ok(out)\n}\n\n/// Is `(catch X ...)` typed? `(catch e body)` (ClojureDart) is not.\nfn typed_catch(x: &Form) -> bool {\n    match &x.k {\n        K::Kw(_) => true,\n        K::Sym(s) => {\n            s.starts_with(|c: char| c.is_ascii_uppercase())\n                || s.contains('.')\n                || s.contains('/')\n                || s == \"dynamic\"\n                || s == \"default\"\n        }\n        _ => false,\n    }\n}\n\nconst CATCH_ALL: &[&str] = &[\":default\", \"default\", \"Object\", \"Throwable\", \"Exception\", \"Error\", \"dynamic\", \"js/Error\"];\n\n/// Several catch clauses, typed catches that do not catch everything, and\n/// untyped catches become one catch-all clause that tests the type.\nfn try_form(b: &B, args: &[Form]) -> R<Option<Form>> {\n    let mut body = Vec::new();\n    let mut catches: Vec<(String, Form, Vec<Form>)> = Vec::new();\n    let mut finally = None;\n    for a in args {\n        match &a.k {\n            K::List(xs) if xs.first().and_then(sym_name) == Some(\"catch\") => {\n                if xs.len() < 2 {\n                    return err(a, \"catch needs a binding\");\n                }\n                if typed_catch(&xs[1]) && xs.len() >= 3 {\n                    let t = match &xs[1].k {\n                        K::Kw(k) => format!(\":{}\", k),\n                        K::Sym(s) => s.clone(),\n                        _ => unreachable!(),\n                    };\n                    catches.push((t, xs[2].clone(), xs[3..].to_vec()));\n                } else {\n                    catches.push((\":untyped\".to_string(), xs[1].clone(), xs[2..].to_vec()));\n                }\n            }\n            K::List(xs) if xs.first().and_then(sym_name) == Some(\"finally\") => finally = Some(a.clone()),\n            _ => body.push(a.clone()),\n        }\n    }\n    let simple = catches.len() <= 1\n        && catches.iter().all(|(t, _, _)| CATCH_ALL.contains(&t.as_str()));\n    if simple {\n        return Ok(None);\n    }\n    let g = b.gensym(\"ex\");\n    let mut chain = b.call(\"throw\", vec![g.clone()]);\n    for (t, bind, handler) in catches.iter().rev() {\n        let mut let_form = vec![b.sym(\"let\"), b.vec(vec![bind.clone(), g.clone()])];\n        let_form.extend(handler.iter().cloned());\n        let handler = b.list(let_form);\n        chain = if t == \":untyped\" || CATCH_ALL.contains(&t.as_str()) {\n            handler\n        } else {\n            b.list(vec![b.sym(\"if\"), b.call(\"rt-catches?\", vec![g.clone(), b.str(t)]), handler, chain])\n        };\n    }\n    let mut out = vec![b.sym(\"try\")];\n    out.extend(body);\n    out.push(b.list(vec![b.sym(\"catch\"), b.kw(\"default\"), g, chain]));\n    out.extend(finally);\n    Ok(Some(b.list(out)))\n}\n\n}\n\nmod macros {\n//! Compile-time evaluation for `defmacro`, and macro expansion.\n//!\n//! Macro bodies run in a small interpreter over the runtime values (`rt::V`),\n//! so they can call the same core functions the generated program uses.\n//! Macro arguments arrive as data (forms converted to values), and the value\n//! a macro returns is converted back into a form that is then expanded again.\n//!\n//! Supported in macro code: literals, let, if, do, fn, when, and, or, cond,\n//! quote, syntax-quote with ~ and ~@ (and auto-gensyms `x#`), vector and map\n//! destructuring, helper functions defined with defn earlier in the same file\n//! or in a required .clj namespace, gensym, and core functions.\n\nuse std::cell::{Cell, RefCell};\nuse std::collections::HashMap;\nuse std::path::Path;\n\nuse crate::reader::{Form, K};\nuse crate::rt::{self, V};\n\ntype R<T> = Result<T, String>;\ntype Env = Vec<(String, V)>;\ntype Arity = (Vec<Form>, Vec<Form>);\n\nthread_local! {\n    static GLOBALS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());\n    static MACROS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());\n    static GENSYM_N: Cell<usize> = Cell::new(0);\n}\n\nfn sym_name(f: &Form) -> Option<&str> {\n    match &f.k {\n        K::Sym(s) => Some(s.as_str()),\n        _ => None,\n    }\n}\n\nfn gensym(prefix: &str) -> String {\n    GENSYM_N.with(|c| {\n        let n = c.get() + 1;\n        c.set(n);\n        format!(\"{}__{}\", prefix, n)\n    })\n}\n\n/// Literal forms as values; None for forms that need evaluation.\nfn literal(f: &Form) -> Option<V> {\n    Some(match &f.k {\n        K::Nil => V::Nil,\n        K::Bool(b) => V::Bool(*b),\n        K::Int(i) => V::Int(*i),\n        K::Float(x) => V::Float(*x),\n        K::Str(s) => rt::s(s),\n        K::Char(c) => V::Char(*c),\n        K::Kw(k) => rt::kw(k),\n        _ => return None,\n    })\n}\n\n/// A form as quoted data (no evaluation).\nfn quote_data(f: &Form) -> V {\n    if let Some(v) = literal(f) {\n        return v;\n    }\n    match &f.k {\n        K::Sym(s) => rt::sym(s),\n        K::List(xs) => rt::listv(xs.iter().map(quote_data).collect()),\n        K::Vector(xs) => rt::vecv(xs.iter().map(quote_data).collect()),\n        K::Set(xs) => rt::setv(xs.iter().map(quote_data).collect()),\n        K::Map(xs) => rt::mapv(xs.iter().map(quote_data).collect()),\n        K::Quote(x) => rt::listv(vec![rt::sym(\"quote\"), quote_data(x)]),\n        K::Deref(x) => rt::listv(vec![rt::sym(\"deref\"), quote_data(x)]),\n        K::SyntaxQuote(x) => rt::listv(vec![rt::sym(\"syntax-quote\"), quote_data(x)]),\n        K::Unquote(x) => rt::listv(vec![rt::sym(\"unquote\"), quote_data(x)]),\n        K::UnquoteSplice(x) => rt::listv(vec![rt::sym(\"unquote-splicing\"), quote_data(x)]),\n        K::FnLit(body) => quote_data(&crate::syntax::fn_literal_form(f, body)),\n        _ => rt::s(\"?\"),\n    }\n}\n\n/// A value returned by a macro, back into a form.\nfn value_to_form(v: &V, line: usize, column: usize) -> R<Form> {\n    let k = match v {\n        V::Nil => K::Nil,\n        V::Bool(b) => K::Bool(*b),\n        V::Int(i) => K::Int(*i),\n        V::Float(x) => K::Float(*x),\n        V::Char(c) => K::Char(*c),\n        V::Str(s) => K::Str(s.to_string()),\n        V::Kw(k) => K::Kw(k.to_string()),\n        V::Sym(s) => K::Sym(s.to_string()),\n        V::List(xs) => K::List(seq_to_forms(xs, line, column)?),\n        V::Vector(xs) => K::Vector(seq_to_forms(xs, line, column)?),\n        V::Set(xs) => K::Set(seq_to_forms(xs, line, column)?),\n        V::Map(pairs) => {\n            let mut out = Vec::new();\n            for (k, v) in pairs.iter() {\n                out.push(value_to_form(k, line, column)?);\n                out.push(value_to_form(v, line, column)?);\n            }\n            K::Map(out)\n        }\n        other => return Err(format!(\"line {}: macro returned a non-data value: {}\", line, rt::pr(other, true))),\n    };\n    Ok(Form { k, line, column })\n}\n\nfn seq_to_forms(xs: &[V], line: usize, column: usize) -> R<Vec<Form>> {\n    xs.iter().map(|x| value_to_form(x, line, column)).collect()\n}\n\n/// `(fn name? ...)` arities: an optional docstring/attr-map, then either one\n/// parameter vector and body, or several `([params] body...)` clauses.\nfn parse_arities(f: &Form, tail: &[Form]) -> R<Vec<Arity>> {\n    let mut tail = tail;\n    if tail.len() > 1 && matches!(tail[0].k, K::Str(_)) {\n        tail = &tail[1..];\n    }\n    if tail.len() > 1 && matches!(tail[0].k, K::Map(_)) {\n        tail = &tail[1..];\n    }\n    match tail.first().map(|x| &x.k) {\n        Some(K::Vector(params)) => Ok(vec![(params.clone(), tail[1..].to_vec())]),\n        Some(K::List(_)) => {\n            let mut out = Vec::new();\n            for clause in tail {\n                match &clause.k {\n                    K::List(parts) => match parts.first().map(|x| &x.k) {\n                        Some(K::Vector(params)) => out.push((params.clone(), parts[1..].to_vec())),\n                        _ => return Err(format!(\"line {}: arity clause needs a parameter vector\", clause.line)),\n                    },\n                    _ => return Err(format!(\"line {}: expected an arity clause\", clause.line)),\n                }\n            }\n            Ok(out)\n        }\n        _ => Err(format!(\"line {}: function needs a parameter vector\", f.line)),\n    }\n}\n\nfn lookup(name: &str, env: &Env) -> R<V> {\n    if let Some((_, v)) = env.iter().rev().find(|(n, _)| n == name) {\n        return Ok(v.clone());\n    }\n    if let Some(v) = GLOBALS.with(|g| g.borrow().get(name).cloned()) {\n        return Ok(v);\n    }\n    if name == \"gensym\" {\n        return Ok(rt::fnv(|a: &[V]| {\n            let prefix = if a.is_empty() { \"G\".to_string() } else { rt::disp(&a[0]) };\n            rt::sym(&gensym(&prefix))\n        }));\n    }\n    let munged = crate::syntax::munge(name);\n    let core = match name.split_once('/') {\n        Some((ns, n)) => {\n            let prefix = match ns {\n                \"str\" | \"clojure.string\" | \"cljd.string\" => \"str_\",\n                \"math\" => \"math_\",\n                _ => return Err(format!(\"unable to resolve symbol '{}'\", name)),\n            };\n            rt::core_fn(&format!(\"{}{}\", prefix, crate::syntax::munge(n)))\n        }\n        None => rt::core_fn(&format!(\"c_{}\", munged)),\n    };\n    match core {\n        Some(f) => Ok(rt::fnv(f)),\n        None => Err(format!(\"unable to resolve symbol '{}' in macro code\", name)),\n    }\n}\n\n/// Evaluates a form in a macro body.\npub fn eval(f: &Form, env: &Env) -> R<V> {\n    if let Some(v) = literal(f) {\n        return Ok(v);\n    }\n    match &f.k {\n        K::Sym(name) => lookup(name, env),\n        K::Vector(xs) => Ok(rt::vecv(eval_all(xs, env)?)),\n        K::Set(xs) => Ok(rt::setv(eval_all(xs, env)?)),\n        K::Map(xs) => Ok(rt::mapv(eval_all(xs, env)?)),\n        K::Quote(x) => Ok(quote_data(x)),\n        K::SyntaxQuote(x) => syntax_quote(x, env, &mut HashMap::new()),\n        K::Unquote(_) | K::UnquoteSplice(_) => {\n            Err(format!(\"line {}: unquote outside syntax-quote\", f.line))\n        }\n        K::FnLit(body) => eval(&crate::syntax::fn_literal_form(f, body), env),\n        K::Deref(_) => Err(format!(\"line {}: deref is not supported in macro code\", f.line)),\n        K::List(xs) => eval_list(f, xs, env),\n        _ => Err(format!(\"line {}: unsupported form in macro code\", f.line)),\n    }\n}\n\nfn eval_all(xs: &[Form], env: &Env) -> R<Vec<V>> {\n    xs.iter().map(|x| eval(x, env)).collect()\n}\n\nfn eval_list(f: &Form, xs: &[Form], env: &Env) -> R<V> {\n    if xs.is_empty() {\n        return Ok(rt::listv(Vec::new()));\n    }\n    let head = sym_name(&xs[0]);\n    let args = &xs[1..];\n    if let Some(name) = head {\n        let shadowed = env.iter().any(|(n, _)| n == name);\n        if !shadowed {\n            match name {\n                \"quote\" => return Ok(quote_data(&args[0])),\n                \"if\" => {\n                    let test = eval(&args[0], env)?;\n                    let branch = if rt::truthy(&test) { args.get(1) } else { args.get(2) };\n                    return match branch {\n                        Some(b) => eval(b, env),\n                        None => Ok(V::Nil),\n                    };\n                }\n                \"do\" => return do_forms(args, env),\n                \"let\" | \"let*\" => {\n                    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {\n                        return Err(format!(\"line {}: let needs a binding vector\", f.line));\n                    };\n                    let mut e2 = env.clone();\n                    for pair in bs.chunks(2) {\n                        let v = eval(&pair[1], &e2)?;\n                        bind(&pair[0], v, &mut e2)?;\n                    }\n                    return do_forms(&args[1..], &e2);\n                }\n                \"fn\" | \"fn*\" => {\n                    let arities = parse_arities(f, args)?;\n                    return Ok(make_fn(arities, env.clone()));\n                }\n                \"when\" => {\n                    let test = eval(&args[0], env)?;\n                    return if rt::truthy(&test) { do_forms(&args[1..], env) } else { Ok(V::Nil) };\n                }\n                \"and\" => {\n                    let mut last = V::Bool(true);\n                    for a in args {\n                        last = eval(a, env)?;\n                        if !rt::truthy(&last) {\n                            return Ok(last);\n                        }\n                    }\n                    return Ok(last);\n                }\n                \"or\" => {\n                    for a in args {\n                        let v = eval(a, env)?;\n                        if rt::truthy(&v) {\n                            return Ok(v);\n                        }\n                    }\n                    return Ok(V::Nil);\n                }\n                \"cond\" => {\n                    let mut i = 0;\n                    while i + 1 < args.len() {\n                        if rt::truthy(&eval(&args[i], env)?) {\n                            return eval(&args[i + 1], env);\n                        }\n                        i += 2;\n                    }\n                    return Ok(V::Nil);\n                }\n                _ => {}\n            }\n        }\n    }\n    // A macro used inside macro code: expand, then evaluate the result.\n    if let Some(name) = head {\n        if let Some(m) = MACROS.with(|m| m.borrow().get(name).cloned()) {\n            let argv: Vec<V> = args.iter().map(quote_data).collect();\n            let out = call_catching(&m, &argv, f.line, name)?;\n            let expanded = value_to_form(&out, f.line, f.column)?;\n            return eval(&expanded, env);\n        }\n    }\n    let callee = eval(&xs[0], env)?;\n    let argv = eval_all(args, env)?;\n    call_catching(&callee, &argv, f.line, head.unwrap_or(\"call\"))\n}\n\nfn call_catching(callee: &V, argv: &[V], line: usize, what: &str) -> R<V> {\n    let callee = callee.clone();\n    let argv = argv.to_vec();\n    rt::catch_clj(move || rt::call(&callee, &argv))\n        .map_err(|ex| format!(\"line {}: error in '{}': {}\", line, what, rt::disp(&ex)))\n}\n\nfn do_forms(forms: &[Form], env: &Env) -> R<V> {\n    let mut last = V::Nil;\n    for f in forms {\n        last = eval(f, env)?;\n    }\n    Ok(last)\n}\n\n/// Binds a destructuring pattern in a macro body.\nfn bind(pat: &Form, v: V, env: &mut Env) -> R<()> {\n    match &pat.k {\n        K::Sym(n) if n == \"_\" => Ok(()),\n        K::Sym(n) => {\n            env.push((n.clone(), v));\n            Ok(())\n        }\n        K::Vector(pats) => {\n            let mut i = 0;\n            while i < pats.len() {\n                if sym_name(&pats[i]) == Some(\"&\") {\n                    let Some(rest) = pats.get(i + 1) else {\n                        return Err(format!(\"line {}: '&' needs a binding\", pat.line));\n                    };\n                    bind(rest, rt::drop_seq(&v, i), env)?;\n                    break;\n                }\n                bind(&pats[i], rt::nth_nil(&v, i), env)?;\n                i += 1;\n            }\n            Ok(())\n        }\n        K::Map(pairs) => {\n            for pair in pairs.chunks(2) {\n                match &pair[0].k {\n                    K::Kw(k) if k == \"keys\" => {\n                        let K::Vector(names) = &pair[1].k else {\n                            return Err(format!(\"line {}: :keys needs a vector\", pat.line));\n                        };\n                        for n in names {\n                            let Some(name) = sym_name(n) else {\n                                return Err(format!(\"line {}: :keys entries must be symbols\", n.line));\n                            };\n                            let val = rt::c_get(&[v.clone(), rt::kw(name)]);\n                            env.push((name.to_string(), val));\n                        }\n                    }\n                    K::Kw(k) if k == \"or\" => {}\n                    _ => return Err(format!(\"line {}: unsupported map destructuring in macro code\", pat.line)),\n                }\n            }\n            Ok(())\n        }\n        _ => Err(format!(\"line {}: unsupported binding in macro code\", pat.line)),\n    }\n}\n\n/// A closure value for `(fn ...)` in macro code.\nfn make_fn(arities: Vec<Arity>, env: Env) -> V {\n    rt::fnv(move |args: &[V]| -> V {\n        for (params, body) in &arities {\n            let amp = params.iter().position(|p| sym_name(p) == Some(\"&\"));\n            let fixed = amp.unwrap_or(params.len());\n            let ok = match amp {\n                Some(_) => args.len() >= fixed,\n                None => args.len() == fixed,\n            };\n            if !ok {\n                continue;\n            }\n            let mut e = env.clone();\n            let mut bound: Result<(), String> = Ok(());\n            for (i, p) in params[..fixed].iter().enumerate() {\n                if let Err(e2) = bind(p, args[i].clone(), &mut e) {\n                    bound = Err(e2);\n                }\n            }\n            if let Some(i) = amp {\n                if let Some(rest) = params.get(i + 1) {\n                    if let Err(e2) = bind(rest, rt::rest_seq(&args[fixed..]), &mut e) {\n                        bound = Err(e2);\n                    }\n                }\n            }\n            if let Err(msg) = bound {\n                rt::throw_val(rt::s(&msg));\n            }\n            let mut last = V::Nil;\n            for b in body {\n                last = eval(b, &e).unwrap_or_else(|msg| rt::throw_val(rt::s(&msg)));\n            }\n            return last;\n        }\n        rt::throw_val(rt::s(\"Wrong number of args to macro function\"))\n    })\n}\n\n/// Syntax-quote: quoted data with ~ and ~@ evaluated and `x#` renamed.\nfn syntax_quote(f: &Form, env: &Env, gs: &mut HashMap<String, String>) -> R<V> {\n    match &f.k {\n        K::Unquote(x) => eval(x, env),\n        K::UnquoteSplice(_) => Err(format!(\"line {}: ~@ must be inside a list or vector\", f.line)),\n        K::List(xs) => Ok(rt::listv(sq_items(xs, env, gs)?)),\n        K::Vector(xs) => Ok(rt::vecv(sq_items(xs, env, gs)?)),\n        K::Set(xs) => Ok(rt::setv(sq_items(xs, env, gs)?)),\n        K::Map(xs) => Ok(rt::mapv(sq_items(xs, env, gs)?)),\n        K::Sym(n) if n.len() > 1 && n.ends_with('#') => {\n            let base = n.trim_end_matches('#').to_string();\n            let name = gs\n                .entry(n.clone())\n                .or_insert_with(|| gensym(&base))\n                .clone();\n            Ok(rt::sym(&name))\n        }\n        K::Sym(n) => Ok(rt::sym(n)),\n        K::Quote(x) => Ok(rt::listv(vec![rt::sym(\"quote\"), syntax_quote(x, env, gs)?])),\n        _ => Ok(quote_data(f)),\n    }\n}\n\nfn sq_items(xs: &[Form], env: &Env, gs: &mut HashMap<String, String>) -> R<Vec<V>> {\n    let mut out = Vec::new();\n    for x in xs {\n        match &x.k {\n            K::UnquoteSplice(inner) => {\n                let v = eval(inner, env)?;\n                out.extend(rt::items(&v));\n            }\n            _ => out.push(syntax_quote(x, env, gs)?),\n        }\n    }\n    Ok(out)\n}\n\n/// Registers the macros and helper functions of one namespace's forms.\n/// `prefix` is the alias (e.g. \"m\") under which macros are also reachable.\nfn register(forms: &[Form], alias: Option<&str>) -> R<()> {\n    for f in forms {\n        let K::List(xs) = &f.k else { continue };\n        let head = xs.first().and_then(sym_name);\n        match head {\n            Some(\"defmacro\") => {\n                let Some(name) = xs.get(1).and_then(sym_name) else {\n                    return Err(format!(\"line {}: defmacro needs a name\", f.line));\n                };\n                let arities = parse_arities(f, &xs[2..])?;\n                let m = make_fn(arities, Vec::new());\n                MACROS.with(|mm| {\n                    let mut mm = mm.borrow_mut();\n                    mm.insert(name.to_string(), m.clone());\n                    if let Some(a) = alias {\n                        mm.insert(format!(\"{}/{}\", a, name), m);\n                    }\n                });\n            }\n            Some(\"defn\") | Some(\"defn-\") => {\n                let Some(name) = xs.get(1).and_then(sym_name) else { continue };\n                let arities = parse_arities(f, &xs[2..])?;\n                let g = make_fn(arities, Vec::new());\n                GLOBALS.with(|gl| gl.borrow_mut().insert(name.to_string(), g.clone()));\n                if let Some(a) = alias {\n                    GLOBALS.with(|gl| gl.borrow_mut().insert(format!(\"{}/{}\", a, name), g));\n                }\n            }\n            _ => {}\n        }\n    }\n    Ok(())\n}\n\n/// Expands macro calls in one form, recursively.\nfn expand(f: &Form) -> R<Form> {\n    let k = match &f.k {\n        K::List(xs) => {\n            if let Some(name) = xs.first().and_then(sym_name) {\n                if name == \"quote\" {\n                    return Ok(f.clone());\n                }\n                if let Some(m) = MACROS.with(|mm| mm.borrow().get(name).cloned()) {\n                    let argv: Vec<V> = xs[1..].iter().map(quote_data).collect();\n                    let out = call_catching(&m, &argv, f.line, name)?;\n                    let expanded = value_to_form(&out, f.line, f.column)?;\n                    return expand(&expanded);\n                }\n                if let Some(expanded) = crate::desugar::builtin(f, name, xs)? {\n                    return expand(&expanded);\n                }\n            }\n            K::List(expand_all(xs)?)\n        }\n        K::Vector(xs) => K::Vector(expand_all(xs)?),\n        K::Set(xs) => K::Set(expand_all(xs)?),\n        K::Map(xs) => K::Map(expand_all(xs)?),\n        K::FnLit(body) => K::FnLit(expand_all(body)?),\n        K::Deref(x) => K::Deref(Box::new(expand(x)?)),\n        K::Sym(name) => match crate::desugar::builtin_symbol(f, name) {\n            Some(x) => return Ok(x),\n            None => return Ok(f.clone()),\n        },\n        _ => return Ok(f.clone()),\n    };\n    Ok(Form { k, line: f.line, column: f.column })\n}\n\nfn expand_all(xs: &[Form]) -> R<Vec<Form>> {\n    xs.iter().map(expand).collect()\n}\n\n/// Loads the macros and helper functions of a required namespace from\n/// `<base>/<ns path>.clj` (or `.cljd`). Only definitions are loaded; the\n/// namespace's code is not emitted.\nfn load_namespace(lib: &str, base: &Path, alias: Option<&str>) -> R<()> {\n    let rel = lib.replace('.', \"/\").replace('-', \"_\");\n    for ext in [\"clj\", \"cljd\", \"cljc\"] {\n        let path = base.join(format!(\"{}.{}\", rel, ext));\n        if let Ok(src) = std::fs::read_to_string(&path) {\n            let mut reader = crate::reader::Reader::new(&src);\n            let mut forms = Vec::new();\n            while let Some(f) = reader.next_form()? {\n                forms.push(f);\n            }\n            return register(&forms, alias);\n        }\n    }\n    Ok(())\n}\n\n/// Registers every definition and macro, then expands macro calls in the\n/// program. `defmacro` forms are removed from the result.\npub fn expand_program(forms: Vec<Form>, base_dir: &Path) -> R<Vec<Form>> {\n    GLOBALS.with(|g| g.borrow_mut().clear());\n    MACROS.with(|m| m.borrow_mut().clear());\n    GENSYM_N.with(|n| n.set(0));\n\n    // Required namespaces: macros are loaded for any namespace that has a\n    // source file next to the input. Plain .cljd libraries are not linked.\n    for f in &forms {\n        let K::List(xs) = &f.k else { continue };\n        if xs.first().and_then(sym_name) != Some(\"ns\") {\n            continue;\n        }\n        for clause in xs.iter().skip(2) {\n            let K::List(parts) = &clause.k else { continue };\n            if !matches!(parts.first().map(|p| &p.k), Some(K::Kw(k)) if k == \"require\") {\n                continue;\n            }\n            for spec in parts.iter().skip(1) {\n                let (lib, rest): (String, &[Form]) = match &spec.k {\n                    K::Vector(v) => match v.first().map(|x| &x.k) {\n                        Some(K::Sym(s)) => (s.clone(), &v[1..]),\n                        _ => continue,\n                    },\n                    K::Sym(s) => (s.clone(), &[]),\n                    _ => continue,\n                };\n                if lib.starts_with(\"dart:\") || lib.starts_with(\"clojure.\") || lib.starts_with(\"cljd.\") {\n                    continue;\n                }\n                let mut alias = None;\n                let mut i = 0;\n                while i + 1 < rest.len() {\n                    if let K::Kw(k) = &rest[i].k {\n                        if k == \"as\" {\n                            alias = sym_name(&rest[i + 1]).map(|s| s.to_string());\n                        }\n                    }\n                    i += 1;\n                }\n                load_namespace(&lib, base_dir, alias.as_deref())?;\n            }\n        }\n    }\n\n    register(&forms, None)?;\n    crate::desugar::start_program(&forms);\n\n    let mut out = Vec::new();\n    for f in &forms {\n        if let K::List(xs) = &f.k {\n            if xs.first().and_then(sym_name) == Some(\"defmacro\") {\n                continue;\n            }\n        }\n        splice_top_level(expand(f)?, &mut out);\n    }\n    Ok(out)\n}\n\n/// Top-level `(do ...)` forms are spliced, so definitions that macros\n/// produce inside a `do` stay top-level definitions.\nfn splice_top_level(f: Form, out: &mut Vec<Form>) {\n    if let K::List(xs) = &f.k {\n        if xs.len() > 1 && xs.first().and_then(sym_name) == Some(\"do\") {\n            for x in xs[1..].iter().cloned() {\n                splice_top_level(x, out);\n            }\n            return;\n        }\n    }\n    out.push(f);\n}\n\n}\n")
(def rt-fns #{"c__" "c__EQ" "c__GT" "c__GT_EQ" "c__LT" "c__LT_EQ" "c__PL" "c__SL" "c__ST" "c_abs" "c_agent" "c_agent_await" "c_aget" "c_alength" "c_alter" "c_ancestors" "c_any_Q" "c_apply" "c_argv" "c_aset" "c_assoc" "c_assoc_B" "c_assoc_in" "c_associative_Q" "c_atom" "c_await" "c_bit_and" "c_bit_not" "c_bit_or" "c_bit_shift_left" "c_bit_shift_right" "c_bit_xor" "c_boolean" "c_boolean_Q" "c_butlast" "c_char" "c_char_Q" "c_char_code" "c_char_from_code" "c_chars" "c_cljd_repl" "c_coll_Q" "c_commute" "c_comp" "c_compare" "c_complement" "c_concat" "c_conj" "c_conj_B" "c_cons" "c_constantly" "c_contains_Q" "c_count" "c_counted_Q" "c_cycle" "c_dec" "c_dedupe" "c_delay_Q" "c_deliver" "c_deref" "c_derive" "c_disj" "c_disj_B" "c_dissoc" "c_dissoc_B" "c_distinct" "c_distinct_Q" "c_doall" "c_dorun" "c_double" "c_double_Q" "c_drop" "c_drop_last" "c_drop_while" "c_empty" "c_empty_Q" "c_ensure_reduced" "c_eprintln" "c_even_Q" "c_every_Q" "c_every_pred" "c_ex_cause" "c_ex_data" "c_ex_info" "c_ex_message" "c_exit" "c_expand_macros" "c_extends_Q" "c_false_Q" "c_filter" "c_find" "c_first" "c_flatten" "c_float" "c_float_Q" "c_flush" "c_fn_Q" "c_fnil" "c_force" "c_frequencies" "c_gensym" "c_get" "c_get_in" "c_group_by" "c_hash" "c_hash_map" "c_hash_set" "c_identity" "c_ifn_Q" "c_inc" "c_instance_Q" "c_int" "c_int_Q" "c_integer_Q" "c_interleave" "c_interpose" "c_into" "c_into_array" "c_isa_Q" "c_iterate" "c_juxt" "c_keep" "c_keep_indexed" "c_key" "c_keys" "c_keyword" "c_keyword_Q" "c_last" "c_last_index_of" "c_list" "c_list_Q" "c_long" "c_make_array" "c_map" "c_map_Q" "c_map_indexed" "c_mapcat" "c_mapcat_indexed" "c_mapv" "c_max" "c_max_key" "c_merge" "c_merge_with" "c_min" "c_min_key" "c_mod" "c_name" "c_namespace" "c_namespace_munge" "c_nat_int_Q" "c_neg_Q" "c_neg_int_Q" "c_newline" "c_next" "c_nil_Q" "c_not" "c_not_EQ" "c_not_any_Q" "c_not_every_Q" "c_nth" "c_nthnext" "c_nthrest" "c_number_Q" "c_odd_Q" "c_parents" "c_parse_boolean" "c_parse_double" "c_parse_hex" "c_parse_long" "c_parse_number" "c_partial" "c_partition" "c_partition_all" "c_partition_by" "c_peek" "c_persistent_B" "c_pop" "c_pop_B" "c_pos_Q" "c_pos_int_Q" "c_pr_str" "c_print" "c_print_str" "c_println" "c_println_str" "c_prn" "c_prn_str" "c_promise" "c_quot" "c_rand" "c_rand_int" "c_rand_nth" "c_random_uuid" "c_range" "c_re_find" "c_re_matches" "c_re_pattern" "c_re_seq" "c_realized_Q" "c_record_Q" "c_reduce" "c_reduced" "c_reduced_Q" "c_reductions" "c_ref" "c_ref_set" "c_rem" "c_remove" "c_repeat" "c_repeatedly" "c_reset_B" "c_rest" "c_reverse" "c_reversible_Q" "c_rseq" "c_rt_catches_Q" "c_rt_defmethod_B" "c_rt_deftype" "c_rt_delay" "c_rt_dispatch" "c_rt_extend_B" "c_rt_future" "c_rt_invoke" "c_rt_lazy_seq" "c_rt_multi" "c_rt_new" "c_rt_protocol" "c_rt_record" "c_rt_reify" "c_rt_static" "c_rt_static_field" "c_run_B" "c_rust_char" "c_rust_float" "c_rust_hex" "c_rust_str" "c_satisfies_Q" "c_second" "c_select_keys" "c_send" "c_send_off" "c_seq" "c_seq_Q" "c_seqable_Q" "c_sequential_Q" "c_set" "c_set_Q" "c_shuffle" "c_slurp" "c_some" "c_some_Q" "c_some_fn" "c_sort" "c_sort_by" "c_sorted_map" "c_sorted_set" "c_spit" "c_split_at" "c_split_with" "c_stdin_slurp" "c_str" "c_string_Q" "c_subs" "c_subvec" "c_swap_B" "c_symbol_Q" "c_take" "c_take_last" "c_take_while" "c_trampoline" "c_transient" "c_true_Q" "c_type" "c_unreduced" "c_update" "c_update_in" "c_update_keys" "c_update_vals" "c_val" "c_vals" "c_vec" "c_vector" "c_vector_Q" "c_volatile_B" "c_vreset_B" "c_vswap_B" "c_write_rust" "c_zero_Q" "c_zipmap" "math_cos" "math_max" "math_min" "math_pow" "math_sin" "math_sqrt" "spec_and" "spec_assert" "spec_coll_of" "spec_conform" "spec_def" "spec_explain" "spec_explain_str" "spec_keys" "spec_nilable" "spec_or" "spec_valid_Q" "str_blank_Q" "str_ends_with_Q" "str_includes_Q" "str_join" "str_lower_case" "str_replace" "str_split" "str_starts_with_Q" "str_trim" "str_upper_case"})
;; Reader for the self-hosted cljd2rust.
;;
;; Forms are plain maps:
;;   {:k :list :v [form ...] :line n}
;;   {:k :int  :v 42 :line n}
;;   {:k :sym  :v "foo" :line n}
;; and so on.  Characters are one-character strings, so they compare with
;; ordinary strings.

(defn rd-alpha? [c]
  (str/includes? "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ" c))

(defn rd-digit? [c]
  (str/includes? "0123456789" c))

(defn rd-delim? [c]
  (or (str/blank? c)
      (= c ",") (= c "(") (= c ")") (= c "[") (= c "]")
      (= c "{") (= c "}") (= c "\"") (= c ";")))

(defn rd-special? [c]
  (or (= c "'") (= c "`") (= c "~") (= c "@") (= c "^")))

(defn rd-form [k v line]
  {:k k :v v :line line})

(defn rd-new [src]
  (atom {:chars (chars src) :pos 0 :line 1 :column 1}))

(defn rd-peek [r]
  (get (:chars @r) (:pos @r)))

(defn rd-bump! [r]
  (let [c (rd-peek r)]
    (when (some? c)
      (swap! r (fn [s]
                 (let [s2 (update s :pos inc)]
                   (if (= c "\n")
                       (assoc (update s2 :line inc) :column 1)
                       (update s2 :column inc))))))
    c))

(defn rd-err [r msg]
  (throw (str "line " (:line @r) ": " msg)))

(defn rd-skip-ws! [r]
  (loop []
    (let [c (rd-peek r)]
      (cond
        (nil? c) nil
        (or (str/blank? c) (= c ",")) (do (rd-bump! r) (recur))
        (= c ";")
        (do
          (loop []
            (let [c2 (rd-peek r)]
              (if (and (some? c2) (not= c2 "\n"))
                (do (rd-bump! r) (recur))
                nil)))
          (recur))
        :else nil))))

(defn rd-read-seq [r close]
  (loop [out []]
    (rd-skip-ws! r)
    (let [c (rd-peek r)]
      (cond
        (nil? c) (rd-err r (str "unexpected end of input, expected '" close "'"))
        (= c close) (do (rd-bump! r) out)
        :else (recur (conj out (rd-read r)))))))

(defn rd-read-token [r]
  (loop [tok ""]
    (let [c (rd-peek r)]
      (if (nil? c)
        tok
        (if (or (rd-delim? c) (and (not= tok "") (rd-special? c)))
          tok
          (do (rd-bump! r) (recur (str tok c))))))))

(defn rd-read-string [r]
  (loop [out ""]
    (let [c (rd-bump! r)]
      (cond
        (nil? c) (rd-err r "unterminated string")
        (= c "\"") out
        (= c "\\")
        (let [e (rd-bump! r)]
          (cond
            (nil? e) (rd-err r "unterminated string")
            (= e "n") (recur (str out "\n"))
            (= e "t") (recur (str out "\t"))
            (= e "r") (recur (str out "\r"))
            (= e "\"") (recur (str out "\""))
            (= e "\\") (recur (str out "\\"))
            (= e "u")
            (let [hex (loop [i 0 h ""]
                        (if (= i 4)
                          h
                          (let [h2 (rd-bump! r)]
                            (if (nil? h2)
                              (rd-err r "bad unicode escape")
                              (recur (inc i) (str h h2))))))
                  code (parse-hex hex)]
              (if (nil? code)
                (rd-err r "bad unicode escape")
                (recur (str out (char-from-code code)))))
            :else (rd-err r (str "unsupported escape \\" e))))
        :else (recur (str out c))))))

(defn rd-numeric-start? [tok]
  (let [c (subs tok 0 1)]
    (or (rd-digit? c)
        (and (or (= c "-") (= c "+"))
             (> (count tok) 1)
             (rd-digit? (subs tok 1 2))))))

(defn rd-parse-atom [tok line]
  (cond
    (= tok "nil") (rd-form :nil nil line)
    (= tok "true") (rd-form :bool true line)
    (= tok "false") (rd-form :bool false line)
    (str/starts-with? tok ":")
    (let [rest (subs tok 1)]
      (if (or (= rest "") (str/starts-with? rest ":"))
        (throw (str "line " line ": unsupported keyword " tok))
        (rd-form :kw rest line)))
    (rd-numeric-start? tok)
    (let [n (parse-number tok)]
      (if (nil? n)
        (throw (str "line " line ": unsupported number " tok))
        (if (integer? n)
          (rd-form :int n line)
          (rd-form :float n line))))
    :else (rd-form :sym tok line)))

(defn rd-read [r]
  (rd-skip-ws! r)
  (let [column (:column @r)
        form (rd-read-form r)]
    (if (contains? form :column) form (assoc form :column column))))

(defn rd-read-form [r]
  (let [line (:line @r)
        c (rd-peek r)]
    (cond
      (nil? c) (rd-err r "unexpected end of input")
      (= c "(") (do (rd-bump! r) (rd-form :list (rd-read-seq r ")") line))
      (= c "[") (do (rd-bump! r) (rd-form :vector (rd-read-seq r "]") line))
      (= c "{")
      (do
        (rd-bump! r)
        (let [xs (rd-read-seq r "}")]
          (if (not= 0 (mod (count xs) 2))
            (rd-err r "map literal must contain an even number of forms")
            (rd-form :map xs line))))
      (or (= c ")") (= c "]") (= c "}"))
      (rd-err r (str "unmatched '" c "'"))
      (= c "\"") (do (rd-bump! r) (rd-form :str (rd-read-string r) line))
      (= c "'") (do (rd-bump! r) (rd-form :quote (rd-read r) line))
      (= c "@") (do (rd-bump! r) (rd-form :deref (rd-read r) line))
      (= c "^") (do (rd-bump! r) (rd-read r) (rd-read r))
      (= c "`") (do (rd-bump! r) (rd-form :syntax-quote (rd-read r) line))
      (= c "~")
      (do
        (rd-bump! r)
        (if (= (rd-peek r) "@")
          (do (rd-bump! r) (rd-form :unquote-splice (rd-read r) line))
          (rd-form :unquote (rd-read r) line)))
      (= c "#")
      (do
        (rd-bump! r)
        (let [d (rd-peek r)]
          (cond
            (= d "(")
            (do
              (rd-bump! r)
              (let [body (rd-form :list (rd-read-seq r ")") line)]
                (rd-form :fnlit [body] line)))
            (= d "{") (do (rd-bump! r) (rd-form :set (rd-read-seq r "}") line))
            (= d "_") (do (rd-bump! r) (rd-read r) (rd-read r))
            :else (rd-err r "unsupported dispatch form '#'"))))
      (= c "\\")
      (do
        (rd-bump! r)
        (let [tok (loop [tok ""]
                    (let [c2 (rd-peek r)]
                      (if (nil? c2)
                        tok
                        (if (and (rd-delim? c2) (not= tok ""))
                          tok
                          (do
                            (rd-bump! r)
                            (let [tok2 (str tok c2)]
                              (if (and (= 1 (count tok2))
                                       (not (rd-alpha? tok2)))
                                tok2
                                (recur tok2))))))))]
          (cond
            (= tok "space") (rd-form :char " " line)
            (= tok "newline") (rd-form :char "\n" line)
            (= tok "tab") (rd-form :char "\t" line)
            (= tok "return") (rd-form :char "\r" line)
            (= 1 (count tok)) (rd-form :char tok line)
            :else (rd-err r (str "unsupported character \\" tok)))))
      :else
      (let [tok (rd-read-token r)]
        (rd-parse-atom tok line)))))

(defn rd-next-form [r]
  (rd-skip-ws! r)
  (if (nil? (rd-peek r))
    nil
    (rd-read r)))

(defn read-all [src]
  (let [r (rd-new src)]
    (loop [out []]
      (let [f (rd-next-form r)]
        (if (nil? f)
          out
          (recur (conj out f)))))))
;; Code generator for the self-hosted cljd2rust: forms -> Rust source.
;;
;; This is a Clojure port of src/compiler.rs, written in the subset that
;; cljd2rust itself supports, so the transpiler can compile itself.

(defn cf-err [f msg]
  (throw (str "line " (:line f) ": " msg)))

(defn cf-form [k v line]
  {:k k :v v :line line})

(defn cf-empty-env []
  {:locals [] :recur nil})

(defn cf-sym-name [f]
  (if (= :sym (:k f)) (:v f) nil))

(defn cf-kw-name [f]
  (if (= :kw (:k f)) (:v f) nil))

(defn cf-env-lookup [env name]
  (loop [ls (reverse (:locals env))]
    (if (empty? ls)
      nil
      (let [pair (first ls)]
        (if (= (first pair) name)
          (second pair)
          (recur (rest ls)))))))

(defn cf-env-add [env name r]
  (update env :locals conj [name r]))

(defn cf-new []
  (atom {:defs {} :aliases {} :refers {} :counter 0 :try-recurs 0}))

(defn cf-fresh [st base]
  (let [s (swap! st update :counter inc)]
    (str base (:counter s))))

(defn cf-has-rt? [name]
  (contains? rt-fns name))

(defn cf-upper-first? [s]
  (and (> (count s) 0)
       (= (first (chars s)) (str/upper-case (first (chars s))))
       (not= (first (chars s)) (str/lower-case (first (chars s))))))

(defn cf-munge [name]
  (loop [cs (chars name) out ""]
    (if (empty? cs)
      out
      (let [c (first cs)
            more (rest cs)]
        (recur more
               (str out
                    (cond
                      (or (rd-alpha? c) (rd-digit? c) (= c "_")) c
                      (= c "-") "_"
                      (= c "?") "_Q"
                      (= c "!") "_B"
                      (= c ">") "_GT"
                      (= c "<") "_LT"
                      (= c "=") "_EQ"
                      (= c "*") "_ST"
                      (= c "+") "_PL"
                      (= c "/") "_SL"
                      (= c ".") "_DT"
                      (= c "&") "_AMP"
                      (= c "%") "_PCT"
                      :else (str "_x" (rust-hex (char-code c)) "_"))))))))

(defn cf-lib-prefix [lib]
  (case lib
    "dart:math" "math_"
    ("clojure.string" "cljd.string") "str_"
    ("clojure.spec.alpha" "cljs.spec.alpha" "cljd.spec.alpha") "spec_"
    nil))

;; ---------------------------------------------------------------------------
;; Program

(defn cf-compile-program [st forms invoke-main?]
  (doseq [f forms]
    (when (= :list (:k f))
      (let [xs (:v f)
            h (cf-sym-name (first xs))]
        (case h
          "ns" (cf-read-ns st f xs)
          ("def" "defonce")
          (when-let [n (cf-sym-name (get xs 1))]
            (swap! st assoc-in [:defs n] :var))
          ("defn" "defn-")
          (when-let [n (cf-sym-name (get xs 1))]
            (swap! st assoc-in [:defs n] :fn))
          "defmacro" nil
          nil))))
  (let [items (atom [])
        main-stmts (atom [])]
    (doseq [f forms]
      (let [xs (if (= :list (:k f)) (:v f) [])
            h (cf-sym-name (first xs))]
        (case h
          "ns" nil
          "defmacro" nil
          ("def" "defonce") (swap! items conj (cf-located st f (cf-def-item st f xs)))
          ("defn" "defn-") (swap! items conj (cf-located st f (cf-defn-item st f xs)))
          (swap! main-stmts conj (str "let _ = " (cf-expr st f (cf-empty-env)) ";")))))
    (when (and invoke-main? (= :fn (get (:defs @st) "main")))
      (swap! main-stmts conj "f_main(&[]);"))
    (str (apply str @items)
         "\nfn __cljd_main() {\n"
         (apply str (map (fn [s] (str "    " s "\n")) @main-stmts))
         (if (:repl @st)
           "}\n\nfn main() {\n    run_repl_main(__cljd_main);\n}\n"
           "}\n\nfn main() {\n    run_main(__cljd_main);\n}\n"))))

(defn cf-read-ns [st f xs]
  (doseq [clause (drop 2 xs)]
    (when (and (= :list (:k clause))
               (= "require" (cf-kw-name (first (:v clause)))))
      (doseq [spec (rest (:v clause))]
        (let [pair? (or (= :vector (:k spec)) (= :list (:k spec)))
              lib (cond
                    pair? (let [v (:v spec)
                                firstf (first v)]
                            (cond
                              (= :str (:k firstf)) (:v firstf)
                              (= :sym (:k firstf)) (:v firstf)
                              :else (cf-err spec "bad :require entry")))
                    (= :sym (:k spec)) (:v spec)
                    :else (cf-err spec "bad :require entry"))
              more (if pair? (rest (:v spec)) [])]
          (when-let [prefix (cf-lib-prefix lib)]
            (loop [i 0]
              (when (< i (count more))
                (let [item (get more i)]
                  (cond
                    (and (= :kw (:k item)) (= "as" (:v item)))
                    (do
                      (when-let [a (cf-sym-name (get more (inc i)))]
                        (swap! st assoc-in [:aliases a] prefix))
                      (recur (+ i 2)))
                    (and (= :kw (:k item)) (= "refer" (:v item)))
                    (do
                      (let [names (get more (inc i))]
                        (when (and (some? names) (= :vector (:k names)))
                          (doseq [n (:v names)]
                            (when-let [nn (cf-sym-name n)]
                              (let [r (str prefix (cf-munge nn))]
                                (when (cf-has-rt? r)
                                  (swap! st assoc-in [:refers nn] r)))))))
                      (recur (+ i 2)))
                    :else (recur (inc i))))))))))))

(defn cf-def-item [st f xs]
  (let [name (cf-sym-name (get xs 1))]
    (when (nil? name) (cf-err f "def needs a symbol"))
    (let [n (count xs)
          value (cond
                  (= n 2) (cf-form :nil nil (:line f))
                  (= n 3) (get xs 2)
                  (= n 4) (get xs 3)
                  :else (cf-err f "def takes one value"))
          code (cf-expr st value (cf-empty-env))
          code (if (:repl @st)
                 (str "cljd_repl_global(" (rust-str name) ", || " code ")")
                 code)]
      (str "thread_local! {\n    static d_" (cf-munge name) ": RefCell<V> = RefCell::new(" code ");\n}\n"))))

(defn cf-defn-item [st f xs]
  (let [name (cf-sym-name (get xs 1))]
    (when (nil? name) (cf-err f "defn needs a name"))
    (let [arities (cf-arities st f (vec (drop 2 xs)))
          body (cf-fn-arms st f arities (cf-empty-env))]
      (str "#[allow(unused_variables)]\nfn f_" (cf-munge name) "(args: &[V]) -> V " body "\n"))))

(defn cf-arities [st f tail0]
  (let [tail (vec tail0)
        tail (if (and (> (count tail) 1) (= :str (:k (first tail))))
               (vec (rest tail))
               tail)
        tail (if (and (> (count tail) 1) (= :map (:k (first tail))))
               (vec (rest tail))
               tail)
        firstf (first tail)]
    (cond
      (= :vector (:k firstf)) [[(:v firstf) (vec (rest tail))]]
      (= :list (:k firstf))
      (mapv (fn [clause]
              (if (= :list (:k clause))
                (let [parts (:v clause)
                      p (first parts)]
                  (if (= :vector (:k p))
                    [(:v p) (vec (rest parts))]
                    (cf-err clause "arity clause needs a parameter vector")))
                (cf-err clause "expected an arity clause")))
            tail)
      :else (cf-err f "function needs a parameter vector"))))

(defn cf-fn-arms [st f arities env]
  (let [branches
        (mapv
         (fn [arity]
           (let [params (first arity)
                 body (second arity)
                 amp (loop [i 0]
                       (cond
                         (>= i (count params)) nil
                         (= "&" (cf-sym-name (get params i))) i
                         :else (recur (inc i))))
                 fixed (if (some? amp) (vec (take amp params)) params)
                 rest-pat (if (some? amp) (get params (inc amp)) nil)
                 _ (when (and (some? amp) (nil? rest-pat))
                     (cf-err f "'&' needs a parameter after it"))
                 k (count fixed)
                 cond-str (if (some? rest-pat)
                            (str "__n >= " k)
                            (str "__n == " k))
                 label (cf-fresh st "'lp")
                 c0 (:counter @st)
                 pnames (mapv (fn [i] (str "p" i "_" c0))
                              (range 0 (+ k (if (some? rest-pat) 1 0))))
                 _ (swap! st assoc :counter (inc c0))
                 arm0 (apply str
                             (map-indexed
                              (fn [i pname]
                                (if (< i k)
                                  (str "let mut " pname " = args[" i "].clone(); ")
                                  (str "let mut " pname " = rest_seq(&args[" k "..]); ")))
                              pnames))
                 arm1 (str arm0 label ": loop { ")
                 inner-env {:locals (:locals env)
                            :recur {:label label :params pnames}}
                 r1 (reduce
                     (fn [acc i]
                       (let [e (first acc) o (second acc)]
                         (cf-bind st (get fixed i)
                                  (str (get pnames i) ".clone()") e o)))
                     [inner-env []]
                     (range 0 k))
                 env2 (first r1)
                 binds (second r1)
                 r2 (if (some? rest-pat)
                      (cf-bind st rest-pat (str (get pnames k) ".clone()") env2 binds)
                      [env2 binds])
                 env3 (first r2)
                 binds2 (second r2)
                 body-code (cf-do-block st body env3)
                 arm (str arm1
                          (apply str (map (fn [b] (str b " ")) binds2))
                          "break " body-code "; }")]
             (str "if " cond-str " { { " arm " } }")))
         arities)]
    (when (empty? branches)
      (cf-err f "function has no arity"))
    (str "{ let __n = args.len(); "
         (str/join " else " branches)
         " else { fail(\"Wrong number of args\") } }")))

;; ---------------------------------------------------------------------------
;; Expressions

(defn cf-expr [st f env]
  (cf-located st f (cf-expr-code st f env)))

(defn cf-located [st f code]
  (if (:mapped @st)
    (str "\n/*@cljd:" (:line f) ":" (get f :column 1) "*/" code "\n/*@cljd:end*/")
    code))

(defn cf-expr-code [st f env]
  (case (:k f)
    :nil "V::Nil"
    :bool (str "V::Bool(" (:v f) ")")
    :int (str "V::Int(" (:v f) "i64)")
    :float (str "V::Float(" (rust-float (:v f)) "f64)")
    :str (str "s(" (rust-str (:v f)) ")")
    :char (str "V::Char(" (rust-char (:v f)) ")")
    :kw (str "kw(" (rust-str (:v f)) ")")
    :sym (cf-sym-value st f (:v f) env)
    :vector (str "vecv(vec![" (cf-exprs st (:v f) env) "])")
    :set (str "setv(vec![" (cf-exprs st (:v f) env) "])")
    :map (str "mapv(vec![" (cf-exprs st (:v f) env) "])")
    :quote (cf-quoted st (:v f))
    :deref (str "c_deref(&[" (cf-expr st (:v f) env) "])")
    :fnlit (cf-expr st (cf-fn-literal-form f (:v f)) env)
    :list (cf-list-form st f (:v f) env)
    :syntax-quote (cf-syntax-quote-code st (:v f) env)
    (:unquote :unquote-splice)
    (cf-err f "unquote is only allowed inside syntax-quote")
    (cf-err f "bad form")))

(defn cf-exprs [st xs env]
  (str/join ", " (mapv (fn [x] (cf-expr st x env)) xs)))

(defn cf-quoted [st f]
  (case (:k f)
    :sym (str "sym(" (rust-str (:v f)) ")")
    :list (str "listv(vec![" (cf-quoted-all st (:v f)) "])")
    :vector (str "vecv(vec![" (cf-quoted-all st (:v f)) "])")
    :set (str "setv(vec![" (cf-quoted-all st (:v f)) "])")
    :map (str "mapv(vec![" (cf-quoted-all st (:v f)) "])")
    (cf-expr st f (cf-empty-env))))

(defn cf-quoted-all [st xs]
  (str/join ", " (mapv (fn [x] (cf-quoted st x)) xs)))

(defn cf-syntax-quote-code [st f env]
  (case (:k f)
    :unquote (cf-expr st (:v f) env)
    :unquote-splice (cf-err f "~@ must be inside a list or vector")
    :list (str "listv(" (cf-sq-seq st (:v f) env) ")")
    :vector (str "vecv(" (cf-sq-seq st (:v f) env) ")")
    :set (str "setv(" (cf-sq-seq st (:v f) env) ")")
    :map (str "mapv(" (cf-sq-seq st (:v f) env) ")")
    :sym (str "sym(" (rust-str (str/replace (:v f) "#" "__auto")) ")")
    :quote (str "listv(vec![sym(\"quote\"), " (cf-syntax-quote-code st (:v f) env) "])")
    (cf-quoted st f)))

(defn cf-sq-seq [st xs env]
  (let [spliced (some? (some (fn [x] (= :unquote-splice (:k x))) xs))]
    (if (not spliced)
      (str "vec![" (str/join ", " (mapv (fn [x] (cf-syntax-quote-code st x env)) xs)) "]")
      (loop [as xs code "{ let mut v__: Vec<V> = Vec::new(); "]
        (if (empty? as)
          (str code "v__ }")
          (let [x (first as)]
            (if (= :unquote-splice (:k x))
              (recur (rest as)
                     (str code "v__.extend(items(&" (cf-expr st (:v x) env) ")); "))
              (recur (rest as)
                     (str code "v__.push(" (cf-syntax-quote-code st x env) "); ")))))))))

(defn cf-sym-value [st f name env]
  (if (or (not (str/includes? name "/")) (= name "/"))
    (if-let [r (cf-env-lookup env name)]
      (str r ".clone()")
      (case (get (:defs @st) name)
        :fn (str "fnv(f_" (cf-munge name) ")")
        :var (str "d_" (cf-munge name) ".with(|v| v.borrow().clone())")
        (if-let [r (get (:refers @st) name)]
          (str "fnv(" r ")")
          (let [core (str "c_" (cf-munge name))]
            (if (cf-has-rt? core)
              (str "fnv(" core ")")
              (cf-err f (str "unable to resolve symbol '" name "'")))))))
    (if-let [r (cf-qualified st name)]
      (str "fnv(" r ")")
      (cf-err f (str "unable to resolve symbol '" name "'")))))

(defn cf-qualified [st name]
  (let [parts (str/split name "/")]
    (if (< (count parts) 2)
      nil
      (let [ns (first parts)
            n (str/join "/" (rest parts))]
        (when-let [prefix (get (:aliases @st) ns)]
          (let [r (str prefix (cf-munge n))]
            (if (cf-has-rt? r) r nil)))))))

(defn cf-call-code [st f name args env]
  (if (or (str/starts-with? name ".")
          (str/ends-with? name ".")
          (and (str/includes? name "/") (cf-upper-first? name)))
    (cf-err f (str "interop '" name "' is not supported yet"))
    (let [argv (cf-exprs st args env)]
      (if-let [r (cf-env-lookup env name)]
        (str "call(&" r ", &[" argv "])")
        (case (get (:defs @st) name)
          :fn (str "f_" (cf-munge name) "(&[" argv "])")
          :var (str "call(&d_" (cf-munge name) ".with(|v| v.borrow().clone()), &[" argv "])")
          (if-let [r (get (:refers @st) name)]
            (str r "(&[" argv "])")
            (if (and (str/includes? name "/") (not= name "/"))
              (if-let [r (cf-qualified st name)]
                (str r "(&[" argv "])")
                (cf-err f (str "unable to resolve symbol '" name "'")))
              (let [core (str "c_" (cf-munge name))]
                (if (cf-has-rt? core)
                  (str core "(&[" argv "])")
                  (cf-err f (str "unable to resolve symbol '" name "'")))))))))))

(defn cf-list-form [st f xs env]
  (if (empty? xs)
    "listv(vec![])"
    (let [head (first xs)
          args (vec (rest xs))]
      (if (= :sym (:k head))
        (let [name (:v head)]
          (if (nil? (cf-env-lookup env name))
            (let [sp (cf-special st f name args env)]
              (if (some? sp) sp (cf-call-code st f name args env)))
            (cf-call-code st f name args env)))
        (let [callee (cf-expr st head env)
              argv (cf-exprs st args env)]
          (str "call(&" callee ", &[" argv "])"))))))

(defn cf-special [st f name args env]
  (case name
    ("quote")
    (if (empty? args)
      (cf-err f "quote needs a form")
      (cf-quoted st (first args)))

    ("if" "if-not")
    (do
      (when (or (< (count args) 2) (> (count args) 3))
        (cf-err f (str name " takes 2 or 3 forms")))
      (let [test (cf-expr st (get args 0) env)
            then (cf-expr st (get args 1) env)
            els (if (> (count args) 2)
                  (cf-expr st (get args 2) env)
                  "V::Nil")
            a (if (= name "if") then els)
            b (if (= name "if") els then)]
        (str "(if truthy(&" test ") { " a " } else { " b " })")))

    ("when" "when-not")
    (do
      (when (empty? args)
        (cf-err f (str name " needs a test")))
      (let [test (cf-expr st (first args) env)
            body (cf-do-block st (vec (rest args)) env)
            a (if (= name "when") body "V::Nil")
            b (if (= name "when") "V::Nil" body)]
        (str "(if truthy(&" test ") { " a " } else { " b " })")))

    "cond"
    (do
      (when (not= 0 (mod (count args) 2))
        (cf-err f "cond needs an even number of forms"))
      (cf-cond-chain st f args env))

    "case" (cf-case-form st f args env)
    "do" (cf-do-block st args env)
    ("let" "let*") (cf-let-form st f args env)
    "loop" (cf-loop-form st f args env)
    "recur" (cf-recur-form st f args env)

    ("fn" "fn*")
    (if (and (some? (first args)) (= :sym (:k (first args))))
      (let [n (:v (first args))
            arities (cf-arities st f (vec (rest args)))]
        (cf-named-closure st f n arities env))
      (let [arities (cf-arities st f (vec args))]
        (cf-closure st f arities env)))

    "and" (cf-and-chain st args env)
    "or" (cf-or-chain st args env)

    ("->" "->>")
    (if (empty? args)
      (cf-err f (str name " needs a value"))
      (loop [cur (first args) steps (rest args)]
        (if (empty? steps)
          (cf-expr st cur env)
          (let [step (first steps)
                cur2 (if (= :list (:k step))
                       (let [items (:v step)]
                         (if (= name "->")
                           (cf-form :list (vec (concat [(first items) cur] (rest items)))
                                    (:line step))
                           (cf-form :list (vec (concat items [cur]))
                                    (:line step))))
                       (cf-form :list [step cur] (:line step)))]
            (recur cur2 (rest steps))))))

    "doseq" (cf-doseq-form st f args env)
    "dotimes" (cf-dotimes-form st f args env)
    ("when-let" "if-let") (cf-if-let-form st f name args env)
    "try" (cf-try-form st f args env)
    "binding" (cf-binding-form st f args env)

    "throw"
    (if (empty? args)
      (cf-err f "throw needs a value")
      (str "throw_val(" (cf-expr st (first args) env) ")"))

    "comment" "V::Nil"
    "declare" "V::Nil"

    ("def" "defonce" "defn" "defn-" "defmacro" "ns" "defprotocol"
     "defrecord" "deftype" "defmulti" "defmethod")
    (cf-err f (str "'" name "' is only supported at the top level"))

    nil))

(defn cf-cond-chain [st f clauses env]
  (if (empty? clauses)
    "V::Nil"
    (let [test (cf-expr st (get clauses 0) env)
          then (cf-expr st (get clauses 1) env)
          rest-code (cf-cond-chain st f (vec (drop 2 clauses)) env)]
      (str "(if truthy(&" test ") { " then " } else { " rest-code " })"))))

(defn cf-case-form [st f args env]
  (when (empty? args)
    (cf-err f "case needs a value"))
  (let [scrutinee (first args)
        tmp (cf-fresh st "t")
        clauses0 (vec (rest args))
        odd (not= 0 (mod (count clauses0) 2))
        default (if odd
                  (cf-expr st (last clauses0) env)
                  "fail(\"No matching clause: \")")
        clauses (if odd
                  (vec (take (dec (count clauses0)) clauses0))
                  clauses0)
        pairs (partition 2 clauses)
        chain (reduce
               (fn [chain pair]
                 (let [test (first pair)
                       result (second pair)
                       consts (if (= :list (:k test)) (:v test) [test])
                       conds (mapv (fn [c] (str "eq(&" tmp ", &" (cf-quoted st c) ")")) consts)
                       cond (if (empty? conds) "false" (str/join " || " conds))
                       body (cf-expr st result env)]
                   (str "if " cond " { " body " } else { " chain " }")))
               default
               (reverse pairs))]
    (str "{ let " tmp " = " (cf-expr st scrutinee env) "; " chain " }")))

(defn cf-do-block [st forms env]
  (if (empty? forms)
    "V::Nil"
    (let [parts (mapv (fn [x] (str "let _ = " (cf-expr st x env) ";"))
                      (take (dec (count forms)) forms))
          parts (conj parts (cf-expr st (last forms) env))]
      (str "{ " (str/join " " parts) " }"))))

(defn cf-let-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "let needs a binding vector"))
  (let [bindings (:v (first args))]
    (when (not= 0 (mod (count bindings) 2))
      (cf-err f "let needs an even number of binding forms"))
    (let [r (loop [i 0 env2 env stmts []]
              (if (>= i (count bindings))
                [env2 stmts]
                (let [value (cf-expr st (get bindings (inc i)) env2)
                      b (cf-bind st (get bindings i) value env2 stmts)]
                  (recur (+ i 2) (first b) (second b)))))
          env2 (first r)
          stmts (second r)
          body (cf-do-block st (vec (rest args)) env2)]
      (str "{ " (str/join " " stmts) " " body " }"))))

(defn cf-loop-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "loop needs a binding vector"))
  (let [bindings (:v (first args))]
    (when (not= 0 (mod (count bindings) 2))
      (cf-err f "loop needs an even number of binding forms"))
    (let [label (cf-fresh st "'lp")
          outer (loop [i 0 env-outer env out [] pnames [] pats []]
                  (if (>= i (count bindings))
                    {:outer out :pnames pnames :pats pats}
                    (let [init (cf-expr st (get bindings (inc i)) env-outer)
                          p (cf-fresh st "p")
                          out2 (conj out (str "let mut " p " = " init ";"))
                          b (cf-bind st (get bindings i) (str p ".clone()") env-outer out2)]
                      (recur (+ i 2) (first b) (second b)
                             (conj pnames p)
                             (conj pats (get bindings i))))))
          pnames (:pnames outer)
          pats (:pats outer)
          inner-env (assoc env :recur {:label label :params pnames})
          inner (loop [j 0 e inner-env out []]
                  (if (>= j (count pnames))
                    [e out]
                    (let [b (cf-bind st (get pats j)
                                     (str (get pnames j) ".clone()") e out)]
                      (recur (inc j) (first b) (second b)))))
          body (cf-do-block st (vec (rest args)) (first inner))]
      (str "{ " (str/join " " (:outer outer)) " " label ": loop { "
           (str/join " " (second inner)) " break " body "; } }"))))

(defn cf-recur-form [st f args env]
  (let [target (:recur env)]
    (when (nil? target)
      (cf-err f "recur used outside a loop or function"))
    (when (not= (count args) (count (:params target)))
      (cf-err f (str "recur takes " (count (:params target))
                     " arguments, got " (count args))))
    (let [r (loop [as args code "{ " temps []]
              (if (empty? as)
                [code temps]
                (let [t (cf-fresh st "r")
                      a (first as)]
                  (recur (rest as)
                         (str code "let " t " = " (cf-expr st a env) "; ")
                         (conj temps t)))))]
      (if (:in-try target)
        (do
          (swap! st update :try-recurs inc)
          (str (first r) "set_try_recur(vec![" (str/join ", " (second r)) "]); V::Nil }"))
        (loop [ps (:params target) ts (second r) code (first r)]
          (if (empty? ps)
            (str code "continue " (:label target) "; }")
            (recur (rest ps) (rest ts)
                   (str code (first ps) " = " (first ts) "; "))))))))

(defn cf-and-chain [st args env]
  (cond
    (= 0 (count args)) "V::Bool(true)"
    (= 1 (count args)) (cf-expr st (first args) env)
    :else
    (let [t (cf-fresh st "a")
          first-code (cf-expr st (first args) env)
          rest-code (cf-and-chain st (vec (rest args)) env)]
      (str "{ let " t " = " first-code "; if truthy(&" t ") { " rest-code
           " } else { " t " } }"))))

(defn cf-or-chain [st args env]
  (cond
    (= 0 (count args)) "V::Nil"
    (= 1 (count args)) (cf-expr st (first args) env)
    :else
    (let [t (cf-fresh st "o")
          first-code (cf-expr st (first args) env)
          rest-code (cf-or-chain st (vec (rest args)) env)]
      (str "{ let " t " = " first-code "; if truthy(&" t ") { " t
           " } else { " rest-code " } }"))))

(defn cf-closure [st f arities env]
  (let [copies (loop [ls (:locals env) seen #{} out ""]
                 (if (empty? ls)
                   out
                   (let [r (second (first ls))]
                     (if (contains? seen r)
                       (recur (rest ls) seen out)
                       (recur (rest ls) (conj seen r)
                              (str out "let " r " = " r ".clone(); "))))))
        inner-env {:locals (:locals env) :recur nil}
        body (cf-fn-arms st f arities inner-env)]
    (str "{ " copies "fnv(move |args: &[V]| -> V " body ") }")))

(defn cf-named-closure [st f name arities env]
  (let [cell (cf-fresh st "cell")
        cap (cf-fresh st "cap")
        rname (str "l_" (cf-munge name))
        copies (loop [ls (:locals env) seen #{} out ""]
                 (if (empty? ls)
                   out
                   (let [r (second (first ls))]
                     (if (contains? seen r)
                       (recur (rest ls) seen out)
                       (recur (rest ls) (conj seen r)
                              (str out "let " r " = " r ".clone(); "))))))
        inner-env {:locals (conj (:locals env) [name rname]) :recur nil}
        body (cf-fn-arms st f arities inner-env)]
    (str "{ let " cell " = Rc::new(RefCell::new(V::Nil)); let " cap
         " = " cell ".clone(); let fv = { " copies
         "fnv(move |args: &[V]| -> V { let " rname " = " cap
         ".borrow().clone(); " body " }) }; *" cell
         ".borrow_mut() = fv.clone(); fv }")))

(defn cf-bind [st pat value env out]
  (let [k (:k pat)
        v (:v pat)]
    (cond
      (and (= k :sym) (= v "_"))
      [env (conj out (str "let _ = " value ";"))]

      (= k :sym)
      (let [r (str "l_" (cf-munge v))]
        [(cf-env-add env v r) (conj out (str "let mut " r " = " value ";"))])

      (= k :vector)
      (let [tmp (cf-fresh st "t")
            out2 (conj out (str "let mut " tmp " = " value ";"))]
        (loop [i 0 env2 env out3 out2]
          (if (>= i (count v))
            [env2 out3]
            (if (= "&" (cf-sym-name (get v i)))
              (let [rest-pat (get v (inc i))]
                (when (nil? rest-pat)
                  (cf-err pat "'&' needs a binding after it"))
                (cf-bind st rest-pat
                         (str "drop_seq(&" tmp ", " i ")") env2 out3))
              (let [b (cf-bind st (get v i)
                               (str "nth_nil(&" tmp ", " i ")") env2 out3)]
                (recur (inc i) (first b) (second b)))))))

      (= k :map)
      (let [tmp (cf-fresh st "t")
            out2 (conj out (str "let mut " tmp " = " value ";"))
            pairs (partition 2 v)
            defaults (vec
                      (mapcat
                       (fn [pair]
                         (let [pk (first pair)
                               pv (second pair)]
                           (if (and (= :kw (:k pk)) (= "or" (:v pk)) (= :map (:k pv)))
                             (mapcat
                              (fn [d]
                                (if-let [n (cf-sym-name (first d))]
                                  [[n (second d)]]
                                  []))
                              (partition 2 (:v pv)))
                             [])))
                       pairs))
            default-for (fn [name]
                          (loop [ds defaults]
                            (if (empty? ds)
                              nil
                              (let [d (first ds)]
                                (if (= (first d) name)
                                  (second d)
                                  (recur (rest ds)))))))]
        (loop [ps pairs env2 env out3 out2]
          (if (empty? ps)
            [env2 out3]
            (let [pair (first ps)
                  pk (first pair)
                  pv (second pair)]
              (if (= :kw (:k pk))
                (case (:v pk)
                  "or" (recur (rest ps) env2 out3)
                  "as" (let [b (cf-bind st pv tmp env2 out3)]
                         (recur (rest ps) (first b) (second b)))
                  ("keys" "strs" "syms")
                  (if (= :vector (:k pv))
                    (let [result
                          (reduce
                           (fn [acc n]
                             (let [e (first acc)
                                   o (second acc)
                                   nm (cf-sym-name n)]
                               (when (nil? nm)
                                 (cf-err n "destructuring key must be a symbol"))
                               (let [key (case (:v pk)
                                           "keys" (str "kw(" (rust-str nm) ")")
                                           "strs" (str "s(" (rust-str nm) ")")
                                           (str "sym(" (rust-str nm) ")"))
                                     d (default-for nm)
                                     val (if (some? d)
                                           (str "c_get(&[" tmp ".clone(), " key ", "
                                                (cf-expr st d e) "])")
                                           (str "c_get(&[" tmp ".clone(), " key "])"))]
                                 (cf-bind st n val e o))))
                           [env2 out3]
                           (:v pv))]
                      (recur (rest ps) (first result) (second result)))
                    (cf-err pv (str ":" (:v pk) " needs a vector")))
                  (cf-err pk (str "unsupported map destructuring key :" (:v pk))))
                (let [key (cf-expr st pv env2)
                      sn (cf-sym-name pk)
                      d (if (some? sn) (default-for sn) nil)
                      val (if (some? d)
                            (str "c_get(&[" tmp ".clone(), " key ", "
                                 (cf-expr st d env2) "])")
                            (str "c_get(&[" tmp ".clone(), " key "])"))
                      b (cf-bind st pk val env2 out3)]
                  (recur (rest ps) (first b) (second b))))))))

      :else (cf-err pat "unsupported binding form"))))

(defn cf-doseq-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "doseq needs a binding vector"))
  (let [bindings (:v (first args))]
    (when (not= 0 (mod (count bindings) 2))
      (cf-err f "doseq needs an even number of binding forms"))
    (let [steps (mapv (fn [pair]
                        (let [pk (first pair)
                              pv (second pair)]
                          (if (= :kw (:k pk))
                            [(:v pk) pv pv]
                            ["bind" pk pv])))
                      (partition 2 bindings))
          stmt (cf-doseq-step st steps 0 (vec (rest args)) env)]
      (str "{ " stmt " V::Nil }"))))

(defn cf-doseq-step [st steps i body env]
  (if (= i (count steps))
    (str "let _ = " (cf-do-block st body env) ";")
    (let [step (get steps i)
          kind (get step 0)
          a (get step 1)
          b (get step 2)]
      (case kind
        "bind"
        (let [tmp (cf-fresh st "it")
              coll (cf-expr st b env)
              r (cf-bind st a (str tmp ".clone()") env [])
              env2 (first r)
              stmts (second r)
              inner (cf-doseq-step st steps (inc i) body env2)]
          (str "for " tmp " in items(&" coll ") { "
               (str/join " " stmts) " " inner " }"))

        "when"
        (let [test (cf-expr st a env)
              inner (cf-doseq-step st steps (inc i) body env)]
          (str "if truthy(&" test ") { " inner " }"))

        "let"
        (if (not= :vector (:k a))
          (cf-err a ":let needs a binding vector")
          (let [bs (:v a)
                r (loop [j 0 env2 env stmts []]
                    (if (>= j (count bs))
                      [env2 stmts]
                      (let [value (cf-expr st (get bs (inc j)) env2)
                            bb (cf-bind st (get bs j) value env2 stmts)]
                        (recur (+ j 2) (first bb) (second bb)))))
                inner (cf-doseq-step st steps (inc i) body (first r))]
            (str "{ " (str/join " " (second r)) " " inner " }")))

        (cf-err a (str "doseq modifier " kind " is not supported yet"))))))

(defn cf-dotimes-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "dotimes needs a binding vector"))
  (let [bs (:v (first args))]
    (when (not= 2 (count bs))
      (cf-err f "dotimes takes one binding"))
    (let [n (cf-expr st (get bs 1) env)
          idx (cf-fresh st "i")
          r (cf-bind st (get bs 0) (str "V::Int(" idx ")") env [])
          env2 (first r)
          stmts (second r)
          body (cf-do-block st (vec (rest args)) env2)]
      (str "{ let _n = to_i64(&" n "); for " idx " in 0.._n { "
           (str/join " " stmts) " let _ = " body "; } V::Nil }"))))

(defn cf-if-let-form [st f name args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f (str name " needs a binding vector")))
  (let [bs (:v (first args))]
    (when (not= 2 (count bs))
      (cf-err f (str name " takes one binding")))
    (let [value (cf-expr st (get bs 1) env)
          t (cf-fresh st "t")
          r (cf-bind st (get bs 0) (str t ".clone()") env [])
          env2 (first r)
          stmts (second r)
          rest-args (vec (rest args))
          then0 (cf-do-block st (vec (take (min 1 (count rest-args)) rest-args)) env2)
          els (if (= name "if-let")
                (if (> (count rest-args) 1)
                  (cf-expr st (get rest-args 1) env)
                  "V::Nil")
                "V::Nil")
          then (if (= name "when-let")
                 (cf-do-block st rest-args env2)
                 then0)]
      (str "{ let " t " = " value "; if truthy(&" t ") { "
           (str/join " " stmts) " " then " } else { " els " } }"))))

(defn cf-binding-form [st f args env]
  (when (not= :vector (:k (first args)))
    (cf-err f "binding needs a binding vector"))
  (let [bs (:v (first args))]
    (when (not= 0 (mod (count bs) 2))
      (cf-err f "binding needs an even number of binding forms"))
    (loop [pairs (partition 2 bs) code "{ " vars []]
      (if (seq pairs)
        (let [pair (first pairs)
              name (cf-sym-name (first pair))]
          (when (nil? name)
            (cf-err (first pair) "binding expects a var name"))
          (when (not= :var (get (:defs @st) name))
            (cf-err (first pair) (str "unable to resolve var '" name "' in binding")))
          (let [t (cf-fresh st "b")
                v (cf-expr st (second pair) env)]
            (recur (rest pairs)
                   (str code "let " t " = " v "; ")
                   (conj vars [(cf-munge name) t]))))
        (let [code2 (reduce (fn [c [var t]]
                              (str c "let " t " = d_" var ".with(|v| v.replace(" t ")); "))
                            code vars)
              recurs-before (:try-recurs @st)
              body (cf-do-block st (vec (rest args)) (cf-in-try env))
              r (cf-fresh st "res")
              code3 (reduce (fn [c [var t]]
                              (str c "d_" var ".with(|v| *v.borrow_mut() = " t "); "))
                            (str code2 "let " r " = catch_clj(|| " body "); ")
                            vars)]
          (cf-continue-parked-recur
           st (str code3 "match " r " { Ok(v) => v, Err(e) => throw_val(e) } }")
           r (:recur env) recurs-before))))))

(defn cf-in-try [env]
  (if (some? (:recur env)) (assoc-in env [:recur :in-try] true) env))

;; After a closure-wrapped body (try, binding): a recur parked inside it
;; continues the enclosing loop here, unless this form is itself inside
;; another closure-wrapped body.
(defn cf-continue-parked-recur [st code r outer-recur recurs-before]
  (if (and (> (:try-recurs @st) recurs-before)
           (some? outer-recur)
           (not (:in-try outer-recur)))
    (let [ra (cf-fresh st "ra")
          assign (loop [ps (:params outer-recur) i 0 out ""]
                   (if (empty? ps)
                     out
                     (recur (rest ps) (inc i)
                            (str out (first ps) " = " ra "[" i "].clone(); "))))]
      (str "{ let " r " = " code "; if let Some(" ra ") = take_try_recur() { "
           assign "continue " (:label outer-recur) "; } " r " }"))
    code))

(defn cf-try-form [st f args env0]
  (let [recurs-before (:try-recurs @st)
        [code r] (cf-try-code st f args (cf-in-try env0))]
    (cf-continue-parked-recur st code r (:recur env0) recurs-before)))

(defn cf-try-code [st f args env]
  (let [body (atom [])
        catch (atom nil)
        finally (atom nil)]
    (doseq [a args]
      (if (and (= :list (:k a))
               (= "catch" (cf-sym-name (first (:v a)))))
        (let [xs (:v a)]
          (when (< (count xs) 3)
            (cf-err a "catch needs a type, a binding and a body"))
          (when (some? @catch)
            (cf-err a "only one catch clause is supported"))
          (reset! catch [(get xs 2) (vec (drop 3 xs))]))
        (if (and (= :list (:k a))
                 (= "finally" (cf-sym-name (first (:v a)))))
          (reset! finally (vec (rest (:v a))))
          (if (or (some? @catch) (some? @finally))
            (cf-err a "forms after catch/finally are not allowed")
            (swap! body conj a)))))
    (let [body-code (cf-do-block st @body env)
          r (cf-fresh st "res")
          code0 (str "{ let mut " r " = catch_clj(|| " body-code "); ")]
      (let [code1
            (if (some? @catch)
              (let [bind-pat (first @catch)
                    cbody (second @catch)
                    ex (cf-fresh st "ex")
                    b (cf-bind st bind-pat (str ex ".clone()") env [])
                    env2 (first b)
                    stmts (second b)
                    cb (cf-do-block st cbody env2)]
                (str r " = match " r " { Ok(v) => Ok(v), Err(" ex
                     ") => catch_clj(|| { " (str/join " " stmts) " " cb
                     " }) }; "))
              "")
            code2
            (if (some? @finally)
              (str "let _ = " (cf-do-block st @finally env) "; ")
              "")
            code3 (str "match " r " { Ok(v) => v, Err(e) => throw_val(e) } }")]
        [(str code0 code1 code2 code3) r]))))

;; ---------------------------------------------------------------------------
;; #() literals

(defn cf-subst-percent [f maxp restp]
  (let [k (:k f)]
    (case k
      :sym
      (let [s (:v f)]
        (cond
          (= s "%") (do (reset! maxp (max @maxp 1)) (cf-form :sym "%1" (:line f)))
          (= s "%&") (do (reset! restp true) (cf-form :sym "%&" (:line f)))
          (and (str/starts-with? s "%")
               (> (count s) 1)
               (every? rd-digit? (chars (subs s 1))))
          (let [n (parse-number (subs s 1))
                n (if (nil? n) 1 n)]
            (reset! maxp (max @maxp n))
            (cf-form :sym s (:line f)))
          :else f))
      (:list :vector :map :set)
      (cf-form k (mapv (fn [x] (cf-subst-percent x maxp restp)) (:v f)) (:line f))
      (:quote :deref :syntax-quote :unquote :unquote-splice)
      (cf-form k (cf-subst-percent (:v f) maxp restp) (:line f))
      f)))

(defn cf-fn-literal-form [f body]
  (let [maxp (atom 0)
        restp (atom false)
        body2 (mapv (fn [b] (cf-subst-percent b maxp restp)) body)
        params (loop [i 1 out []]
                 (if (> i @maxp)
                   out
                   (recur (inc i) (conj out (cf-form :sym (str "%" i) (:line f))))))
        params (if @restp
                 (conj params
                       (cf-form :sym "&" (:line f))
                       (cf-form :sym "%&" (:line f)))
                 params)
        items (concat [(cf-form :sym "fn" (:line f))
                       (cf-form :vector params (:line f))]
                      body2)]
    (cf-form :list (vec items) (:line f))))

(defn cf-macro-source? [f]
  (and (= :list (:k f))
       (let [head (cf-sym-name (first (:v f)))]
         (or (= head "defmacro") (= head "ns")))))

(defn cf-compile-source [src input invoke-main? mapped?]
  (let [read-forms (read-all src)
        forms (if (some cf-macro-source? read-forms)
                (expand-macros src input)
                read-forms)
        st (cf-new)]
    (swap! st assoc :mapped mapped? :repl (not invoke-main?))
    (cf-compile-program st forms invoke-main?)))
;; Command-line entry point for the self-hosted cljd2rust.

(def header
  (str "// Generated by cljd2rust. Do not edit by hand.\n"
       "#![allow(dead_code, unused_variables, unused_mut, unused_imports, unused_parens, non_snake_case, non_upper_case_globals, unreachable_code, unused_assignments, unused_labels, unused_braces, unused_comparisons)]\n\n"))

(def version "0.1.0")

(defn usage []
  (str/join
   "\n"
   ["cljd2rust - a ClojureDart -> Rust source transpiler"
    ""
    "Usage:"
    "  cljd2rust <input.cljd> [-o output.rs]"
    "  cljd2rust <input.cljd> --stdout"
    "  cljd2rust - --stdout"
    "  cljd2rust --repl"
    ""
    "Options:"
    "  -o, --output <file>   Write Rust to <file>"
    "      --stdout          Write Rust to standard output"
    "      --source-map      Write an adjacent .rs.map for file output"
    "      --build           Compile the Rust, mapping diagnostics to Clojure"
    "  -h, --help            Show this help"
    "  -v, --version         Show the version"
    ""
    "If no output is given, the input extension is replaced with .rs."
    "Use '-' as the input path to read ClojureDart source from stdin."]))

(defn parse-args [args]
  (loop [i 0 opts {:input nil :output nil :stdout false :source-map false :build false}]
    (if (>= i (count args))
      (cond
        (nil? (:input opts)) (throw "no input file given (see --help)")
        (and (:stdout opts) (or (:source-map opts) (:build opts)))
        (throw "--source-map and --build require file output")
        :else opts)
      (let [a (get args i)]
        (cond
          (or (= a "-h") (= a "--help"))
          (do (println (usage)) nil)

          (or (= a "-v") (= a "--version"))
          (do (println (str "cljd2rust " version)) nil)

          (or (= a "-o") (= a "--output"))
          (if (< (inc i) (count args))
            (recur (+ i 2) (assoc opts :output (get args (inc i))))
            (throw "missing value after -o/--output"))

          (= a "--stdout")
          (recur (inc i) (assoc opts :stdout true))

          (= a "--source-map")
          (recur (inc i) (assoc opts :source-map true))

          (= a "--build")
          (recur (inc i) (assoc opts :build true))

          (and (str/starts-with? a "-") (not= a "-"))
          (throw (str "unknown option: " a))

          (nil? (:input opts))
          (recur (inc i) (assoc opts :input a))

          :else
          (throw (str "unexpected argument: " a)))))))

(defn default-output [input]
  (cond
    (str/ends-with? input ".cljd")
    (str (subs input 0 (- (count input) 5)) ".rs")
    (str/ends-with? input ".clj")
    (str (subs input 0 (- (count input) 4)) ".rs")
    :else (str input ".rs")))

(defn rust-program [source input invoke-main? mapped?]
  (str header runtime-source "\n" (cf-compile-source source input invoke-main? mapped?)))

(defn repl-read [source]
  (try
    (let [r (rd-new source)]
      [nil
       (loop [start 0 out []]
         (if-let [f (rd-next-form r)]
           (let [end (:pos @r)
                 xs (if (= :list (:k f)) (:v f) [])
                 head (cf-sym-name (first xs))
                 name (cf-sym-name (get xs 1))
                 text (subs source start end)]
             (cond
               (= head "ns") (recur end (conj out [text head ""]))
               (contains? #{"extend-type" "extend-protocol" "derive"} head)
               (recur end (conj out [text head ""]))
               (contains? #{"def" "defonce" "defn" "defn-" "defmacro" "defprotocol" "definterface"
                            "defrecord" "deftype" "defmulti" "defmethod"} head)
               (if (some? name)
                 (recur end (conj out [text head name]))
                 (cf-err f (str head " needs a name")))
               :else (recur end (conj out [text "" ""]))))
           out))])
    (catch Exception e [(str e) nil])))

(defn repl-compile [source]
  (try
    [nil (rust-program source "-" false true)]
    (catch Exception e [(str e) nil])))

(defn main []
  (try
    (if (= ["--repl"] (argv))
      (cljd-repl repl-read repl-compile)
      (let [opts (parse-args (argv))]
      (when (some? opts)
        (let [input (:input opts)
              source (if (= input "-") (stdin-slurp) (slurp input))
              program (rust-program source input true (or (:source-map opts) (:build opts)))]
          (if (:stdout opts)
            (print program)
            (let [out (if (some? (:output opts))
                        (:output opts)
                        (if (= input "-")
                          (throw "use --stdout or -o when reading stdin")
                          (default-output input)))]
              (write-rust input source out program (:source-map opts) (:build opts))
              (println (str "wrote " out))))))))
    (catch Exception e
      (eprintln (str "cljd2rust: " e))
      (exit 1))))
