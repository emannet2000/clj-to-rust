(ns selfhost
  "The self-hosted cljd2rust: a ClojureDart -> Rust transpiler written in the
  portable Clojure subset that cljd2rust itself compiles."
  (:require [cljd.string :as str]))
(def runtime-source "// ---------------------------------------------------------------------------\n// cljd2rust runtime. This file is embedded verbatim at the top of every\n// generated program, so it must not refer to anything outside itself.\n// Functions named c_*, str_* and math_* are the callable core library; the\n// transpiler discovers them by scanning this file (see build.rs).\n// ---------------------------------------------------------------------------\n\nuse std::borrow::Cow;\nuse std::cell::RefCell;\nuse std::cmp::Ordering;\nuse std::io::Write;\nuse std::panic::{self, AssertUnwindSafe};\nuse std::rc::Rc;\n\n#[derive(Clone)]\npub enum V {\n    Nil,\n    Bool(bool),\n    Int(i64),\n    Float(f64),\n    Char(char),\n    Str(Rc<str>),\n    Kw(Rc<str>),\n    Sym(Rc<str>),\n    Vector(Rc<Vec<V>>),\n    List(Rc<Vec<V>>),\n    Map(Rc<Vec<(V, V)>>),\n    Set(Rc<Vec<V>>),\n    Fn(Rc<dyn Fn(&[V]) -> V>),\n    Atom(Rc<RefCell<V>>),\n}\n\n// ---- exceptions -----------------------------------------------------------\n// A thrown value is parked in CUR_EX and unwinds with a unit marker, because\n// panic payloads must be Send and V is not.\n\npub struct CljThrow;\n\nthread_local! {\n    static CUR_EX: RefCell<Option<V>> = RefCell::new(None);\n}\n\npub fn throw_val(v: V) -> ! {\n    CUR_EX.with(|c| *c.borrow_mut() = Some(v));\n    panic::panic_any(CljThrow)\n}\n\nfn take_ex() -> V {\n    CUR_EX.with(|c| c.borrow_mut().take()).unwrap_or(V::Nil)\n}\n\nfn fail(msg: &str) -> ! {\n    throw_val(V::Str(Rc::from(msg)))\n}\n\npub fn catch_clj<F: FnOnce() -> V>(f: F) -> Result<V, V> {\n    match panic::catch_unwind(AssertUnwindSafe(f)) {\n        Ok(v) => Ok(v),\n        Err(p) => {\n            if p.is::<CljThrow>() {\n                Err(take_ex())\n            } else {\n                panic::resume_unwind(p)\n            }\n        }\n    }\n}\n\n// ---- constructors ---------------------------------------------------------\n\npub fn s(x: &str) -> V {\n    V::Str(Rc::from(x))\n}\n\npub fn kw(x: &str) -> V {\n    V::Kw(Rc::from(x))\n}\n\npub fn sym(x: &str) -> V {\n    V::Sym(Rc::from(x))\n}\n\npub fn vecv(xs: Vec<V>) -> V {\n    V::Vector(Rc::new(xs))\n}\n\npub fn listv(xs: Vec<V>) -> V {\n    V::List(Rc::new(xs))\n}\n\npub fn setv(xs: Vec<V>) -> V {\n    let mut out: Vec<V> = Vec::new();\n    for x in xs {\n        if !out.iter().any(|y| eq(&x, y)) {\n            out.push(x);\n        }\n    }\n    V::Set(Rc::new(out))\n}\n\n// Flat key/value list, later keys win.\npub fn mapv(xs: Vec<V>) -> V {\n    let mut out: Vec<(V, V)> = Vec::new();\n    let mut it = xs.into_iter();\n    while let Some(k) = it.next() {\n        let v = it.next().unwrap_or_else(|| fail(\"No value supplied for key\"));\n        match out.iter().position(|(kk, _)| eq(kk, &k)) {\n            Some(i) => out[i].1 = v,\n            None => out.push((k, v)),\n        }\n    }\n    V::Map(Rc::new(out))\n}\n\npub fn fnv<F: Fn(&[V]) -> V + 'static>(f: F) -> V {\n    V::Fn(Rc::new(f))\n}\n\n// ---- predicates and conversions -------------------------------------------\n\npub fn truthy(v: &V) -> bool {\n    !matches!(v, V::Nil | V::Bool(false))\n}\n\npub fn eq(a: &V, b: &V) -> bool {\n    match (a, b) {\n        (V::Nil, V::Nil) => true,\n        (V::Bool(x), V::Bool(y)) => x == y,\n        (V::Int(x), V::Int(y)) => x == y,\n        (V::Int(_), V::Float(_)) | (V::Float(_), V::Int(_)) | (V::Float(_), V::Float(_)) => {\n            num(a) == num(b)\n        }\n        (V::Char(x), V::Char(y)) => x == y,\n        (V::Str(x), V::Str(y)) => x == y,\n        (V::Kw(x), V::Kw(y)) => x == y,\n        (V::Sym(x), V::Sym(y)) => x == y,\n        (V::Vector(x), V::Vector(y))\n        | (V::List(x), V::List(y))\n        | (V::Vector(x), V::List(y))\n        | (V::List(x), V::Vector(y)) => {\n            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| eq(p, q))\n        }\n        (V::Set(x), V::Set(y)) => {\n            x.len() == y.len() && x.iter().all(|p| y.iter().any(|q| eq(p, q)))\n        }\n        (V::Map(x), V::Map(y)) => {\n            x.len() == y.len()\n                && x.iter()\n                    .all(|(k, v)| y.iter().any(|(k2, v2)| eq(k, k2) && eq(v, v2)))\n        }\n        (V::Fn(x), V::Fn(y)) => Rc::ptr_eq(x, y),\n        (V::Atom(x), V::Atom(y)) => Rc::ptr_eq(x, y),\n        _ => false,\n    }\n}\n\npub fn num(v: &V) -> f64 {\n    match v {\n        V::Int(i) => *i as f64,\n        V::Float(f) => *f,\n        _ => fail(\"Not a number\"),\n    }\n}\n\nfn to_i64(v: &V) -> i64 {\n    match v {\n        V::Int(i) => *i,\n        V::Float(f) => *f as i64,\n        _ => fail(\"Not an integer\"),\n    }\n}\n\n// Seq view: borrowed for vectors/lists/sets, materialized otherwise.\nfn seq_cow(v: &V) -> Cow<'_, [V]> {\n    match v {\n        V::Nil => Cow::Owned(Vec::new()),\n        V::Vector(x) | V::List(x) | V::Set(x) => Cow::Borrowed(&x[..]),\n        V::Map(m) => Cow::Owned(\n            m.iter()\n                .map(|(k, v)| vecv(vec![k.clone(), v.clone()]))\n                .collect(),\n        ),\n        V::Str(s) => Cow::Owned(s.chars().map(V::Char).collect()),\n        _ => fail(\"Don't know how to create ISeq from value\"),\n    }\n}\n\npub fn items(v: &V) -> Vec<V> {\n    seq_cow(v).into_owned()\n}\n\n// Clojure's `rest` on a slice: nil when nothing is left (destructuring).\npub fn rest_seq(xs: &[V]) -> V {\n    if xs.is_empty() {\n        V::Nil\n    } else {\n        listv(xs.to_vec())\n    }\n}\n\n// Used by vector destructuring: nth, or nil when out of range.\npub fn nth_nil(v: &V, i: usize) -> V {\n    let xs = seq_cow(v);\n    xs.get(i).cloned().unwrap_or(V::Nil)\n}\n\n// Used by vector destructuring: the rest of a seq from index i, or nil.\npub fn drop_seq(v: &V, i: usize) -> V {\n    let xs = seq_cow(v);\n    rest_seq(if i < xs.len() { &xs[i..] } else { &[] })\n}\n\n// ---- printing -------------------------------------------------------------\n\npub fn pr(v: &V, readably: bool) -> String {\n    match v {\n        V::Nil => \"nil\".to_string(),\n        V::Bool(b) => b.to_string(),\n        V::Int(i) => i.to_string(),\n        V::Float(f) => format!(\"{:?}\", f),\n        V::Char(c) => {\n            if readably {\n                format!(\"\\\\{}\", c)\n            } else {\n                c.to_string()\n            }\n        }\n        V::Str(s) => {\n            if readably {\n                let mut out = String::from(\"\\\"\");\n                for c in s.chars() {\n                    match c {\n                        '\"' => out.push_str(\"\\\\\\\"\"),\n                        '\\\\' => out.push_str(\"\\\\\\\\\"),\n                        '\\n' => out.push_str(\"\\\\n\"),\n                        '\\t' => out.push_str(\"\\\\t\"),\n                        '\\r' => out.push_str(\"\\\\r\"),\n                        _ => out.push(c),\n                    }\n                }\n                out.push('\"');\n                out\n            } else {\n                s.to_string()\n            }\n        }\n        V::Kw(k) => format!(\":{}\", k),\n        V::Sym(k) => k.to_string(),\n        // Elements of a collection always print readably (strings quoted).\n        V::Vector(xs) => format!(\"[{}]\", join_pr(xs, true, \" \")),\n        V::List(xs) => format!(\"({})\", join_pr(xs, true, \" \")),\n        V::Set(xs) => format!(\"#{{{}}}\", join_pr(xs, true, \" \")),\n        V::Map(m) => {\n            let parts: Vec<String> = m\n                .iter()\n                .map(|(k, v)| format!(\"{} {}\", pr(k, true), pr(v, true)))\n                .collect();\n            format!(\"{{{}}}\", parts.join(\", \"))\n        }\n        V::Fn(_) => \"#object[fn]\".to_string(),\n        V::Atom(a) => format!(\"#atom[{}]\", pr(&a.borrow(), readably)),\n    }\n}\n\nfn join_pr(xs: &[V], readably: bool, sep: &str) -> String {\n    xs.iter()\n        .map(|x| pr(x, readably))\n        .collect::<Vec<_>>()\n        .join(sep)\n}\n\n// `str` / print form: strings unquoted, nil empty.\npub fn disp(v: &V) -> String {\n    match v {\n        V::Nil => String::new(),\n        _ => pr(v, false),\n    }\n}\n\n// ---- invoking values as functions -----------------------------------------\n\npub fn call(f: &V, args: &[V]) -> V {\n    match f {\n        V::Fn(g) => (&**g)(args),\n        // `(:k m)` and `(:k m default)` look the keyword up in their first\n        // argument.\n        V::Kw(_) => match args.first() {\n            Some(m) => {\n                let mut all = vec![m.clone(), f.clone()];\n                if let Some(d) = args.get(1) {\n                    all.push(d.clone());\n                }\n                c_get(&all)\n            }\n            None => V::Nil,\n        },\n        // `(m k)` / `(v i)`, with an optional default, look the argument up\n        // in the collection.\n        V::Map(_) | V::Vector(_) => match args.first() {\n            Some(k) => {\n                let mut all = vec![f.clone(), k.clone()];\n                if let Some(d) = args.get(1) {\n                    all.push(d.clone());\n                }\n                c_get(&all)\n            }\n            None => V::Nil,\n        },\n        V::Set(_) => {\n            if get_in(f, &args[0]).is_some() {\n                args[0].clone()\n            } else {\n                V::Nil\n            }\n        }\n        _ => fail(\"Value is not callable\"),\n    }\n}\n\n// ---- arithmetic -----------------------------------------------------------\n\nfn arith(a: &V, b: &V, op: char) -> V {\n    match (a, b) {\n        (V::Int(x), V::Int(y)) => V::Int(match op {\n            '+' => x.wrapping_add(*y),\n            '-' => x.wrapping_sub(*y),\n            _ => x.wrapping_mul(*y),\n        }),\n        _ => {\n            let x = num(a);\n            let y = num(b);\n            V::Float(match op {\n                '+' => x + y,\n                '-' => x - y,\n                _ => x * y,\n            })\n        }\n    }\n}\n\npub fn c__PL(a: &[V]) -> V {\n    a.iter().fold(V::Int(0), |acc, x| arith(&acc, x, '+'))\n}\n\npub fn c__(a: &[V]) -> V {\n    if a.len() == 1 {\n        return arith(&V::Int(0), &a[0], '-');\n    }\n    a[1..].iter().fold(a[0].clone(), |acc, x| arith(&acc, x, '-'))\n}\n\npub fn c__ST(a: &[V]) -> V {\n    a.iter().fold(V::Int(1), |acc, x| arith(&acc, x, '*'))\n}\n\npub fn c__SL(a: &[V]) -> V {\n    let div = |x: &V, y: &V| -> V {\n        match (x, y) {\n            (V::Int(p), V::Int(q)) => {\n                if *q == 0 {\n                    fail(\"Divide by zero\")\n                } else if p % q == 0 {\n                    V::Int(p / q)\n                } else {\n                    V::Float(*p as f64 / *q as f64)\n                }\n            }\n            _ => V::Float(num(x) / num(y)),\n        }\n    };\n    if a.len() == 1 {\n        return div(&V::Int(1), &a[0]);\n    }\n    a[1..].iter().fold(a[0].clone(), |acc, x| div(&acc, x))\n}\n\npub fn c_inc(a: &[V]) -> V {\n    arith(&a[0], &V::Int(1), '+')\n}\n\npub fn c_dec(a: &[V]) -> V {\n    arith(&a[0], &V::Int(1), '-')\n}\n\npub fn c_quot(a: &[V]) -> V {\n    let q = to_i64(&a[1]);\n    if q == 0 {\n        fail(\"Divide by zero\")\n    }\n    V::Int(to_i64(&a[0]) / q)\n}\n\npub fn c_rem(a: &[V]) -> V {\n    let q = to_i64(&a[1]);\n    if q == 0 {\n        fail(\"Divide by zero\")\n    }\n    V::Int(to_i64(&a[0]) % q)\n}\n\npub fn c_mod(a: &[V]) -> V {\n    let q = to_i64(&a[1]);\n    if q == 0 {\n        fail(\"Divide by zero\")\n    }\n    V::Int(to_i64(&a[0]).rem_euclid(q))\n}\n\npub fn c_abs(a: &[V]) -> V {\n    match &a[0] {\n        V::Int(i) => V::Int(i.abs()),\n        v => V::Float(num(v).abs()),\n    }\n}\n\nfn pick(a: &[V], want: Ordering) -> V {\n    let mut best = a[0].clone();\n    for x in &a[1..] {\n        if num(x).partial_cmp(&num(&best)) == Some(want) {\n            best = x.clone();\n        }\n    }\n    best\n}\n\npub fn c_max(a: &[V]) -> V {\n    pick(a, Ordering::Greater)\n}\n\npub fn c_min(a: &[V]) -> V {\n    pick(a, Ordering::Less)\n}\n\npub fn c_zero_Q(a: &[V]) -> V {\n    V::Bool(num(&a[0]) == 0.0)\n}\n\npub fn c_pos_Q(a: &[V]) -> V {\n    V::Bool(num(&a[0]) > 0.0)\n}\n\npub fn c_neg_Q(a: &[V]) -> V {\n    V::Bool(num(&a[0]) < 0.0)\n}\n\npub fn c_even_Q(a: &[V]) -> V {\n    V::Bool(to_i64(&a[0]) % 2 == 0)\n}\n\npub fn c_odd_Q(a: &[V]) -> V {\n    V::Bool(to_i64(&a[0]) % 2 != 0)\n}\n\n// ---- comparison -----------------------------------------------------------\n\nfn compare(a: &V, b: &V) -> Ordering {\n    match (a, b) {\n        (V::Str(x), V::Str(y)) => x.cmp(y),\n        (V::Kw(x), V::Kw(y)) | (V::Sym(x), V::Sym(y)) => x.cmp(y),\n        (V::Char(x), V::Char(y)) => x.cmp(y),\n        _ => num(a).partial_cmp(&num(b)).unwrap_or(Ordering::Equal),\n    }\n}\n\npub fn c__EQ(a: &[V]) -> V {\n    V::Bool(a.windows(2).all(|w| eq(&w[0], &w[1])))\n}\n\npub fn c_not_EQ(a: &[V]) -> V {\n    V::Bool(!truthy(&c__EQ(a)))\n}\n\nfn chain(a: &[V], ok: fn(Ordering) -> bool) -> V {\n    V::Bool(a.windows(2).all(|w| ok(compare(&w[0], &w[1]))))\n}\n\npub fn c__LT(a: &[V]) -> V {\n    chain(a, |o| o == Ordering::Less)\n}\n\npub fn c__GT(a: &[V]) -> V {\n    chain(a, |o| o == Ordering::Greater)\n}\n\npub fn c__LT_EQ(a: &[V]) -> V {\n    chain(a, |o| o != Ordering::Greater)\n}\n\npub fn c__GT_EQ(a: &[V]) -> V {\n    chain(a, |o| o != Ordering::Less)\n}\n\npub fn c_not(a: &[V]) -> V {\n    V::Bool(!truthy(&a[0]))\n}\n\npub fn c_boolean(a: &[V]) -> V {\n    V::Bool(truthy(&a[0]))\n}\n\n// ---- type predicates ------------------------------------------------------\n\npub fn c_nil_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Nil))\n}\n\npub fn c_some_Q(a: &[V]) -> V {\n    V::Bool(!matches!(a[0], V::Nil))\n}\n\npub fn c_true_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Bool(true)))\n}\n\npub fn c_false_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Bool(false)))\n}\n\npub fn c_number_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(_) | V::Float(_)))\n}\n\npub fn c_integer_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(_)))\n}\n\npub fn c_string_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Str(_)))\n}\n\npub fn c_keyword_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Kw(_)))\n}\n\npub fn c_symbol_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Sym(_)))\n}\n\npub fn c_map_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Map(_)))\n}\n\npub fn c_vector_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Vector(_)))\n}\n\npub fn c_list_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::List(_)))\n}\n\npub fn c_set_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Set(_)))\n}\n\npub fn c_coll_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Vector(_) | V::List(_) | V::Set(_) | V::Map(_)))\n}\n\npub fn c_seq_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::List(_)))\n}\n\npub fn c_fn_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Fn(_)))\n}\n\npub fn c_empty_Q(a: &[V]) -> V {\n    V::Bool(seq_cow(&a[0]).is_empty())\n}\n\n// ---- printing functions ---------------------------------------------------\n\npub fn c_str(a: &[V]) -> V {\n    V::Str(Rc::from(a.iter().map(disp).collect::<String>()))\n}\n\nfn print_joined(a: &[V], readably: bool) -> String {\n    a.iter()\n        .map(|x| if readably { pr(x, true) } else { disp(x) })\n        .collect::<Vec<_>>()\n        .join(\" \")\n}\n\npub fn c_print(a: &[V]) -> V {\n    print!(\"{}\", print_joined(a, false));\n    V::Nil\n}\n\npub fn c_println(a: &[V]) -> V {\n    println!(\"{}\", print_joined(a, false));\n    V::Nil\n}\n\npub fn c_pr_str(a: &[V]) -> V {\n    s(&print_joined(a, true))\n}\n\npub fn c_prn(a: &[V]) -> V {\n    println!(\"{}\", print_joined(a, true));\n    V::Nil\n}\n\npub fn c_identity(a: &[V]) -> V {\n    a[0].clone()\n}\n\n// ---- keywords and names ---------------------------------------------------\n\npub fn c_keyword(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) | V::Sym(x) | V::Kw(x) => V::Kw(x.clone()),\n        _ => fail(\"keyword expects a string or symbol\"),\n    }\n}\n\npub fn c_name(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) | V::Sym(x) | V::Kw(x) => {\n            let t = x.rsplit('/').next().unwrap_or(\"\");\n            s(t)\n        }\n        _ => fail(\"name expects a string, symbol or keyword\"),\n    }\n}\n\n// ---- collections ----------------------------------------------------------\n\npub fn c_vector(a: &[V]) -> V {\n    vecv(a.to_vec())\n}\n\npub fn c_vec(a: &[V]) -> V {\n    vecv(items(&a[0]))\n}\n\npub fn c_list(a: &[V]) -> V {\n    listv(a.to_vec())\n}\n\npub fn c_hash_map(a: &[V]) -> V {\n    mapv(a.to_vec())\n}\n\npub fn c_hash_set(a: &[V]) -> V {\n    setv(a.to_vec())\n}\n\npub fn c_set(a: &[V]) -> V {\n    setv(items(&a[0]))\n}\n\npub fn c_cons(a: &[V]) -> V {\n    let mut xs = vec![a[0].clone()];\n    xs.extend(items(&a[1]));\n    listv(xs)\n}\n\nfn get_in(m: &V, k: &V) -> Option<V> {\n    match m {\n        V::Map(xs) => xs.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone()),\n        V::Vector(xs) | V::List(xs) => match k {\n            V::Int(i) if *i >= 0 && (*i as usize) < xs.len() => Some(xs[*i as usize].clone()),\n            _ => None,\n        },\n        V::Set(xs) => xs.iter().find(|x| eq(x, k)).cloned(),\n        V::Str(st) => match k {\n            V::Int(i) if *i >= 0 => st.chars().nth(*i as usize).map(V::Char),\n            _ => None,\n        },\n        _ => None,\n    }\n}\n\npub fn c_get(a: &[V]) -> V {\n    match get_in(&a[0], &a[1]) {\n        Some(v) => v,\n        None => a.get(2).cloned().unwrap_or(V::Nil),\n    }\n}\n\npub fn c_get_in(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    for k in items(&a[1]) {\n        match get_in(&cur, &k) {\n            Some(v) => cur = v,\n            None => return a.get(2).cloned().unwrap_or(V::Nil),\n        }\n    }\n    cur\n}\n\npub fn c_contains_Q(a: &[V]) -> V {\n    V::Bool(match &a[0] {\n        V::Vector(xs) => matches!(a[1], V::Int(i) if i >= 0 && (i as usize) < xs.len()),\n        _ => get_in(&a[0], &a[1]).is_some(),\n    })\n}\n\nfn map_put(m: &V, k: V, v: V) -> V {\n    let mut xs: Vec<(V, V)> = match m {\n        V::Map(x) => (**x).clone(),\n        V::Nil => Vec::new(),\n        _ => fail(\"assoc expects a map\"),\n    };\n    match xs.iter().position(|(kk, _)| eq(kk, &k)) {\n        Some(i) => xs[i].1 = v,\n        None => xs.push((k, v)),\n    }\n    V::Map(Rc::new(xs))\n}\n\npub fn c_assoc(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    let mut i = 1;\n    while i < a.len() {\n        let k = a[i].clone();\n        let v = a.get(i + 1).cloned().unwrap_or_else(|| fail(\"assoc expects key/value pairs\"));\n        cur = match &cur {\n            V::Vector(xs) => {\n                let idx = to_i64(&k) as usize;\n                let mut ys = (**xs).clone();\n                if idx < ys.len() {\n                    ys[idx] = v;\n                } else if idx == ys.len() {\n                    ys.push(v);\n                } else {\n                    fail(\"Index out of bounds\");\n                }\n                vecv(ys)\n            }\n            _ => map_put(&cur, k, v),\n        };\n        i += 2;\n    }\n    cur\n}\n\npub fn c_dissoc(a: &[V]) -> V {\n    match &a[0] {\n        V::Map(xs) => {\n            let ys: Vec<(V, V)> = xs\n                .iter()\n                .filter(|(k, _)| !a[1..].iter().any(|x| eq(k, x)))\n                .cloned()\n                .collect();\n            V::Map(Rc::new(ys))\n        }\n        other => other.clone(),\n    }\n}\n\npub fn c_disj(a: &[V]) -> V {\n    match &a[0] {\n        V::Set(xs) => {\n            let ys: Vec<V> = xs\n                .iter()\n                .filter(|x| !a[1..].iter().any(|y| eq(x, y)))\n                .cloned()\n                .collect();\n            V::Set(Rc::new(ys))\n        }\n        other => other.clone(),\n    }\n}\n\npub fn c_conj(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    for x in &a[1..] {\n        cur = match &cur {\n            V::Vector(xs) => {\n                let mut ys = (**xs).clone();\n                ys.push(x.clone());\n                vecv(ys)\n            }\n            V::List(xs) => {\n                let mut ys = vec![x.clone()];\n                ys.extend(xs.iter().cloned());\n                listv(ys)\n            }\n            V::Set(xs) => {\n                if xs.iter().any(|y| eq(y, x)) {\n                    cur.clone()\n                } else {\n                    let mut ys = (**xs).clone();\n                    ys.push(x.clone());\n                    V::Set(Rc::new(ys))\n                }\n            }\n            V::Map(_) => {\n                let kv = items(x);\n                map_put(&cur, kv[0].clone(), kv[1].clone())\n            }\n            V::Nil => listv(vec![x.clone()]),\n            _ => fail(\"conj expects a collection\"),\n        };\n    }\n    cur\n}\n\npub fn c_into(a: &[V]) -> V {\n    let mut cur = a[0].clone();\n    for x in items(&a[1]) {\n        cur = c_conj(&[cur, x]);\n    }\n    cur\n}\n\npub fn c_count(a: &[V]) -> V {\n    V::Int(match &a[0] {\n        V::Str(st) => st.chars().count(),\n        other => seq_cow(other).len(),\n    } as i64)\n}\n\npub fn c_first(a: &[V]) -> V {\n    seq_cow(&a[0]).first().cloned().unwrap_or(V::Nil)\n}\n\npub fn c_second(a: &[V]) -> V {\n    seq_cow(&a[0]).get(1).cloned().unwrap_or(V::Nil)\n}\n\npub fn c_last(a: &[V]) -> V {\n    seq_cow(&a[0]).last().cloned().unwrap_or(V::Nil)\n}\n\npub fn c_rest(a: &[V]) -> V {\n    let xs = seq_cow(&a[0]);\n    listv(if xs.is_empty() { Vec::new() } else { xs[1..].to_vec() })\n}\n\npub fn c_next(a: &[V]) -> V {\n    let xs = seq_cow(&a[0]);\n    if xs.len() <= 1 {\n        V::Nil\n    } else {\n        listv(xs[1..].to_vec())\n    }\n}\n\npub fn c_nth(a: &[V]) -> V {\n    let i = to_i64(&a[1]);\n    let xs = seq_cow(&a[0]);\n    if i >= 0 && (i as usize) < xs.len() {\n        xs[i as usize].clone()\n    } else if let Some(d) = a.get(2) {\n        d.clone()\n    } else {\n        fail(\"Index out of bounds\")\n    }\n}\n\npub fn c_seq(a: &[V]) -> V {\n    let xs = seq_cow(&a[0]);\n    if xs.is_empty() {\n        V::Nil\n    } else {\n        listv(xs.into_owned())\n    }\n}\n\npub fn c_keys(a: &[V]) -> V {\n    match &a[0] {\n        V::Map(m) if !m.is_empty() => listv(m.iter().map(|(k, _)| k.clone()).collect()),\n        _ => V::Nil,\n    }\n}\n\npub fn c_vals(a: &[V]) -> V {\n    match &a[0] {\n        V::Map(m) if !m.is_empty() => listv(m.iter().map(|(_, v)| v.clone()).collect()),\n        _ => V::Nil,\n    }\n}\n\npub fn c_merge(a: &[V]) -> V {\n    let mut cur = V::Nil;\n    for m in a {\n        if let V::Nil = m {\n            continue;\n        }\n        cur = match &cur {\n            V::Nil => m.clone(),\n            _ => {\n                let mut acc = cur.clone();\n                for (k, v) in items(m).iter().map(|e| {\n                    let kv = items(e);\n                    (kv[0].clone(), kv[1].clone())\n                }) {\n                    acc = map_put(&acc, k, v);\n                }\n                acc\n            }\n        };\n    }\n    cur\n}\n\npub fn c_reverse(a: &[V]) -> V {\n    let mut xs = items(&a[0]);\n    xs.reverse();\n    listv(xs)\n}\n\npub fn c_sort(a: &[V]) -> V {\n    let mut xs = items(&a[0]);\n    xs.sort_by(compare);\n    listv(xs)\n}\n\npub fn c_sort_by(a: &[V]) -> V {\n    let mut xs = items(&a[1]);\n    let mut keyed: Vec<(V, V)> = xs.drain(..).map(|x| (call(&a[0], &[x.clone()]), x)).collect();\n    keyed.sort_by(|p, q| compare(&p.0, &q.0));\n    listv(keyed.into_iter().map(|(_, x)| x).collect())\n}\n\npub fn c_range(a: &[V]) -> V {\n    let (start, end, step) = match a.len() {\n        1 => (0, to_i64(&a[0]), 1),\n        2 => (to_i64(&a[0]), to_i64(&a[1]), 1),\n        _ => (to_i64(&a[0]), to_i64(&a[1]), to_i64(&a[2])),\n    };\n    let mut out = Vec::new();\n    let mut i = start;\n    if step > 0 {\n        while i < end {\n            out.push(V::Int(i));\n            i += step;\n        }\n    } else if step < 0 {\n        while i > end {\n            out.push(V::Int(i));\n            i += step;\n        }\n    }\n    listv(out)\n}\n\npub fn c_map(a: &[V]) -> V {\n    if a.len() == 2 {\n        return listv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect());\n    }\n    let cols: Vec<Vec<V>> = a[1..].iter().map(items).collect();\n    let n = cols.iter().map(|c| c.len()).min().unwrap_or(0);\n    listv(\n        (0..n)\n            .map(|i| {\n                let args: Vec<V> = cols.iter().map(|c| c[i].clone()).collect();\n                call(&a[0], &args)\n            })\n            .collect(),\n    )\n}\n\npub fn c_mapv(a: &[V]) -> V {\n    vecv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect())\n}\n\npub fn c_filter(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .filter(|x| truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_remove(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .filter(|x| !truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_reduce(a: &[V]) -> V {\n    let (init, xs) = if a.len() == 2 {\n        let xs = items(&a[1]);\n        if xs.is_empty() {\n            return call(&a[0], &[]);\n        }\n        (xs[0].clone(), xs[1..].to_vec())\n    } else {\n        (a[1].clone(), items(&a[2]))\n    };\n    xs.into_iter().fold(init, |acc, x| call(&a[0], &[acc, x]))\n}\n\npub fn c_take(a: &[V]) -> V {\n    let n = to_i64(&a[0]).max(0) as usize;\n    listv(items(&a[1]).into_iter().take(n).collect())\n}\n\npub fn c_drop(a: &[V]) -> V {\n    let n = to_i64(&a[0]).max(0) as usize;\n    listv(items(&a[1]).into_iter().skip(n).collect())\n}\n\npub fn c_concat(a: &[V]) -> V {\n    let mut out = Vec::new();\n    for c in a {\n        out.extend(items(c));\n    }\n    listv(out)\n}\n\npub fn c_apply(a: &[V]) -> V {\n    let mut args: Vec<V> = a[1..a.len() - 1].to_vec();\n    args.extend(items(&a[a.len() - 1]));\n    call(&a[0], &args)\n}\n\npub fn c_some(a: &[V]) -> V {\n    for x in items(&a[1]) {\n        let r = call(&a[0], &[x]);\n        if truthy(&r) {\n            return r;\n        }\n    }\n    V::Nil\n}\n\npub fn c_every_Q(a: &[V]) -> V {\n    V::Bool(items(&a[1]).into_iter().all(|x| truthy(&call(&a[0], &[x]))))\n}\n\npub fn c_partial(a: &[V]) -> V {\n    let f = a[0].clone();\n    let bound: Vec<V> = a[1..].to_vec();\n    fnv(move |xs: &[V]| {\n        let mut all = bound.clone();\n        all.extend_from_slice(xs);\n        call(&f, &all)\n    })\n}\n\npub fn c_comp(a: &[V]) -> V {\n    let fs: Vec<V> = a.to_vec();\n    fnv(move |xs: &[V]| {\n        let mut acc = if fs.is_empty() {\n            xs[0].clone()\n        } else {\n            call(&fs[fs.len() - 1], xs)\n        };\n        for f in fs.iter().rev().skip(1) {\n            acc = call(f, &[acc]);\n        }\n        acc\n    })\n}\n\n// ---- atoms ----------------------------------------------------------------\n\npub fn c_atom(a: &[V]) -> V {\n    V::Atom(Rc::new(RefCell::new(a[0].clone())))\n}\n\npub fn c_deref(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => c.borrow().clone(),\n        _ => fail(\"deref expects an atom\"),\n    }\n}\n\npub fn c_reset_B(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => {\n            *c.borrow_mut() = a[1].clone();\n            a[1].clone()\n        }\n        _ => fail(\"reset! expects an atom\"),\n    }\n}\n\npub fn c_swap_B(a: &[V]) -> V {\n    match &a[0] {\n        V::Atom(c) => {\n            let old = c.borrow().clone();\n            let mut args = vec![old];\n            args.extend_from_slice(&a[2..]);\n            let new = call(&a[1], &args);\n            *c.borrow_mut() = new.clone();\n            new\n        }\n        _ => fail(\"swap! expects an atom\"),\n    }\n}\n\n// ---- strings --------------------------------------------------------------\n\npub fn str_join(a: &[V]) -> V {\n    let (sep, coll) = if a.len() == 1 {\n        (String::new(), &a[0])\n    } else {\n        (disp(&a[0]), &a[1])\n    };\n    s(&items(coll).iter().map(disp).collect::<Vec<_>>().join(&sep))\n}\n\npub fn str_upper_case(a: &[V]) -> V {\n    s(&disp(&a[0]).to_uppercase())\n}\n\npub fn str_lower_case(a: &[V]) -> V {\n    s(&disp(&a[0]).to_lowercase())\n}\n\npub fn str_trim(a: &[V]) -> V {\n    s(disp(&a[0]).trim())\n}\n\npub fn str_blank_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).trim().is_empty())\n}\n\npub fn str_starts_with_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).starts_with(&disp(&a[1])))\n}\n\npub fn str_ends_with_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).ends_with(&disp(&a[1])))\n}\n\npub fn str_includes_Q(a: &[V]) -> V {\n    V::Bool(disp(&a[0]).contains(&disp(&a[1])))\n}\n\npub fn str_split(a: &[V]) -> V {\n    let sep = disp(&a[1]);\n    listv(disp(&a[0]).split(sep.as_str()).map(s).collect())\n}\n\n// ---- dart:math ------------------------------------------------------------\n\npub fn math_sqrt(a: &[V]) -> V {\n    V::Float(num(&a[0]).sqrt())\n}\n\npub fn math_pow(a: &[V]) -> V {\n    V::Float(num(&a[0]).powf(num(&a[1])))\n}\n\npub fn math_sin(a: &[V]) -> V {\n    V::Float(num(&a[0]).sin())\n}\n\npub fn math_cos(a: &[V]) -> V {\n    V::Float(num(&a[0]).cos())\n}\n\npub fn math_max(a: &[V]) -> V {\n    V::Float(num(&a[0]).max(num(&a[1])))\n}\n\npub fn math_min(a: &[V]) -> V {\n    V::Float(num(&a[0]).min(num(&a[1])))\n}\n\n\n// ---- more core functions --------------------------------------------------\n\npub fn c_empty(a: &[V]) -> V {\n    match &a[0] {\n        V::Vector(_) => vecv(Vec::new()),\n        V::Map(_) => V::Map(Rc::new(Vec::new())),\n        V::Set(_) => V::Set(Rc::new(Vec::new())),\n        V::List(_) => listv(Vec::new()),\n        V::Str(_) => s(\"\"),\n        _ => V::Nil,\n    }\n}\n\npub fn c_int_Q(a: &[V]) -> V {\n    V::Bool(matches!(a[0], V::Int(_)))\n}\n\nfn update_in_rec(m: &V, ks: &[V], f: &V, extra: &[V]) -> V {\n    if ks.is_empty() {\n        let mut args = vec![m.clone()];\n        args.extend_from_slice(extra);\n        return call(f, &args);\n    }\n    let cur = c_get(&[m.clone(), ks[0].clone()]);\n    let nv = update_in_rec(&cur, &ks[1..], f, extra);\n    c_assoc(&[m.clone(), ks[0].clone(), nv])\n}\n\npub fn c_update(a: &[V]) -> V {\n    update_in_rec(&a[0], &a[1..2], &a[2], &a[3..])\n}\n\npub fn c_update_in(a: &[V]) -> V {\n    update_in_rec(&a[0], &items(&a[1]), &a[2], &a[3..])\n}\n\nfn assoc_in_rec(m: &V, ks: &[V], v: &V) -> V {\n    if ks.is_empty() {\n        return v.clone();\n    }\n    let cur = c_get(&[m.clone(), ks[0].clone()]);\n    let nv = assoc_in_rec(&cur, &ks[1..], v);\n    c_assoc(&[m.clone(), ks[0].clone(), nv])\n}\n\npub fn c_assoc_in(a: &[V]) -> V {\n    assoc_in_rec(&a[0], &items(&a[1]), &a[2])\n}\n\nfn hash_of(v: &V) -> i64 {\n    use std::hash::{Hash, Hasher};\n    let mut h = std::collections::hash_map::DefaultHasher::new();\n    match v {\n        V::Vector(xs) | V::List(xs) => {\n            \"seq\".hash(&mut h);\n            for x in xs.iter() {\n                hash_of(x).hash(&mut h);\n            }\n        }\n        _ => pr(v, true).hash(&mut h),\n    }\n    h.finish() as i64\n}\n\npub fn c_hash(a: &[V]) -> V {\n    V::Int(hash_of(&a[0]))\n}\n\npub fn c_partition_by(a: &[V]) -> V {\n    let mut groups: Vec<V> = Vec::new();\n    let mut cur: Vec<V> = Vec::new();\n    let mut last: Option<V> = None;\n    for x in items(&a[1]) {\n        let k = call(&a[0], &[x.clone()]);\n        if let Some(prev) = &last {\n            if !eq(prev, &k) {\n                groups.push(listv(std::mem::take(&mut cur)));\n            }\n        }\n        cur.push(x);\n        last = Some(k);\n    }\n    if !cur.is_empty() {\n        groups.push(listv(cur));\n    }\n    listv(groups)\n}\n\npub fn c_keep(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .map(|x| call(&a[0], &[x]))\n            .filter(|r| !matches!(r, V::Nil))\n            .collect(),\n    )\n}\n\n\npub fn c_map_indexed(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .enumerate()\n            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))\n            .collect(),\n    )\n}\n\npub fn c_keep_indexed(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .enumerate()\n            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))\n            .filter(|r| !matches!(r, V::Nil))\n            .collect(),\n    )\n}\n\npub fn c_take_while(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .take_while(|x| truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_drop_while(a: &[V]) -> V {\n    listv(\n        items(&a[1])\n            .into_iter()\n            .skip_while(|x| truthy(&call(&a[0], &[x.clone()])))\n            .collect(),\n    )\n}\n\npub fn c_mapcat(a: &[V]) -> V {\n    let mut out = Vec::new();\n    for x in items(&a[1]) {\n        out.extend(items(&call(&a[0], &[x])));\n    }\n    listv(out)\n}\n\npub fn c_juxt(a: &[V]) -> V {\n    let fs: Vec<V> = a.to_vec();\n    fnv(move |xs: &[V]| vecv(fs.iter().map(|f| call(f, xs)).collect()))\n}\n\npub fn c_complement(a: &[V]) -> V {\n    let f = a[0].clone();\n    fnv(move |xs: &[V]| V::Bool(!truthy(&call(&f, xs))))\n}\n\npub fn c_constantly(a: &[V]) -> V {\n    let v = a[0].clone();\n    fnv(move |_xs: &[V]| v.clone())\n}\n\npub fn c_group_by(a: &[V]) -> V {\n    let mut out: Vec<(V, V)> = Vec::new();\n    for x in items(&a[1]) {\n        let k = call(&a[0], &[x.clone()]);\n        match out.iter().position(|(kk, _)| eq(kk, &k)) {\n            Some(i) => {\n                if let V::Vector(xs) = &out[i].1 {\n                    let mut ys = (**xs).clone();\n                    ys.push(x);\n                    out[i].1 = vecv(ys);\n                }\n            }\n            None => out.push((k, vecv(vec![x]))),\n        }\n    }\n    V::Map(Rc::new(out))\n}\n\npub fn c_frequencies(a: &[V]) -> V {\n    let mut out: Vec<(V, V)> = Vec::new();\n    for x in items(&a[0]) {\n        match out.iter().position(|(kk, _)| eq(kk, &x)) {\n            Some(i) => {\n                let n = to_i64(&out[i].1) + 1;\n                out[i].1 = V::Int(n);\n            }\n            None => out.push((x, V::Int(1))),\n        }\n    }\n    V::Map(Rc::new(out))\n}\n\npub fn c_zipmap(a: &[V]) -> V {\n    let ks = items(&a[0]);\n    let vs = items(&a[1]);\n    let mut out: Vec<(V, V)> = Vec::new();\n    for (k, v) in ks.into_iter().zip(vs.into_iter()) {\n        out.push((k, v));\n    }\n    mapv(out.into_iter().flat_map(|(k, v)| vec![k, v]).collect())\n}\n\npub fn c_partition(a: &[V]) -> V {\n    let n = to_i64(&a[0]).max(1) as usize;\n    let xs = items(&a[1]);\n    listv(xs.chunks(n).filter(|c| c.len() == n).map(|c| listv(c.to_vec())).collect())\n}\n\n\npub fn c_distinct(a: &[V]) -> V {\n    let mut out: Vec<V> = Vec::new();\n    for x in items(&a[0]) {\n        if !out.iter().any(|y| eq(y, &x)) {\n            out.push(x);\n        }\n    }\n    listv(out)\n}\n\n// Volatiles behave like atoms here (single-threaded runtime).\npub fn c_volatile_B(a: &[V]) -> V {\n    c_atom(a)\n}\n\npub fn c_vreset_B(a: &[V]) -> V {\n    c_reset_B(a)\n}\n\npub fn c_vswap_B(a: &[V]) -> V {\n    c_swap_B(a)\n}\n\n// Transients are ordinary values in this runtime: conj!/assoc! return new values.\npub fn c_transient(a: &[V]) -> V {\n    a[0].clone()\n}\n\npub fn c_persistent_B(a: &[V]) -> V {\n    a[0].clone()\n}\n\npub fn c_conj_B(a: &[V]) -> V {\n    c_conj(a)\n}\n\npub fn c_assoc_B(a: &[V]) -> V {\n    c_assoc(a)\n}\n\npub fn c_dissoc_B(a: &[V]) -> V {\n    c_dissoc(a)\n}\n\n\nfn flatten_into(x: &V, out: &mut Vec<V>) {\n    match x {\n        V::Vector(_) | V::List(_) => {\n            for y in items(x) {\n                flatten_into(&y, out);\n            }\n        }\n        _ => out.push(x.clone()),\n    }\n}\n\npub fn c_flatten(a: &[V]) -> V {\n    let mut out = Vec::new();\n    for x in items(&a[0]) {\n        flatten_into(&x, &mut out);\n    }\n    listv(out)\n}\n\n// ---- self-hosting helpers -------------------------------------------------\n// Used by the self-hosted transpiler (selfhost/). They are ordinary core\n// functions, so generated programs can use them too.\n\npub fn c_slurp(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(p) => match std::fs::read_to_string(p.as_ref()) {\n            Ok(x) => s(&x),\n            Err(e) => fail(&format!(\"{}: {}\", p, e)),\n        },\n        _ => fail(\"slurp expects a path string\"),\n    }\n}\n\npub fn c_spit(a: &[V]) -> V {\n    match (&a[0], &a[1]) {\n        (V::Str(p), v) => {\n            let text = match v {\n                V::Str(x) => x.to_string(),\n                _ => pr(v, false),\n            };\n            match std::fs::write(p.as_ref(), text) {\n                Ok(_) => V::Nil,\n                Err(e) => fail(&format!(\"{}: {}\", p, e)),\n            }\n        }\n        _ => fail(\"spit expects a path and a value\"),\n    }\n}\n\npub fn c_argv(_a: &[V]) -> V {\n    vecv(std::env::args().skip(1).map(|x| s(&x)).collect())\n}\n\npub fn c_stdin_slurp(_a: &[V]) -> V {\n    let mut out = String::new();\n    match std::io::Read::read_to_string(&mut std::io::stdin(), &mut out) {\n        Ok(_) => V::Str(Rc::from(out)),\n        Err(e) => fail(&format!(\"reading stdin: {}\", e)),\n    }\n}\n\npub fn c_exit(a: &[V]) -> V {\n    let code = match a.first() {\n        Some(V::Int(i)) => *i as i32,\n        _ => 0,\n    };\n    std::process::exit(code)\n}\n\npub fn c_parse_number(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => {\n            if let Ok(i) = x.parse::<i64>() {\n                V::Int(i)\n            } else if let Ok(f) = x.parse::<f64>() {\n                V::Float(f)\n            } else {\n                V::Nil\n            }\n        }\n        _ => V::Nil,\n    }\n}\n\npub fn c_char_from_code(a: &[V]) -> V {\n    match &a[0] {\n        V::Int(i) => match char::from_u32(*i as u32) {\n            Some(c) => s(&c.to_string()),\n            None => V::Nil,\n        },\n        _ => V::Nil,\n    }\n}\n\n/// Rust `{:?}` for a string, including the surrounding quotes.\npub fn c_rust_str(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => s(&format!(\"{:?}\", x.as_ref())),\n        _ => s(\"\"),\n    }\n}\n\n/// Rust `{:?}` for a char (the value is a one-character string).\npub fn c_rust_char(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => match x.chars().next() {\n            Some(c) => s(&format!(\"{:?}\", c)),\n            None => s(\"\"),\n        },\n        _ => s(\"\"),\n    }\n}\n\n/// Rust `{:?}` for an f64, so generated float literals round-trip.\npub fn c_rust_float(a: &[V]) -> V {\n    match &a[0] {\n        V::Float(f) => s(&format!(\"{:?}\", f)),\n        V::Int(i) => s(&format!(\"{}.0\", i)),\n        _ => s(\"\"),\n    }\n}\n\npub fn c_rust_hex(a: &[V]) -> V {\n    match &a[0] {\n        V::Int(i) => s(&format!(\"{:x}\", i)),\n        _ => s(\"\"),\n    }\n}\n\npub fn c_subs(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => {\n            let chars: Vec<char> = x.chars().collect();\n            let start = to_i64(&a[1]).max(0) as usize;\n            let end = if a.len() > 2 {\n                to_i64(&a[2]).max(0) as usize\n            } else {\n                chars.len()\n            };\n            let end = end.min(chars.len());\n            let start = start.min(end);\n            s(&chars[start..end].iter().collect::<String>())\n        }\n        _ => s(\"\"),\n    }\n}\n\n/// Characters of a string as one-character strings.\npub fn c_chars(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => vecv(x.chars().map(|c| s(&c.to_string())).collect()),\n        _ => vecv(vec![]),\n    }\n}\n\npub fn c_eprintln(a: &[V]) -> V {\n    eprintln!(\"{}\", print_joined(a, false));\n    V::Nil\n}\n\npub fn c_char_code(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => match x.chars().next() {\n            Some(c) => V::Int(c as i64),\n            None => V::Nil,\n        },\n        _ => V::Nil,\n    }\n}\n\npub fn c_parse_hex(a: &[V]) -> V {\n    match &a[0] {\n        V::Str(x) => match u32::from_str_radix(x, 16) {\n            Ok(n) => V::Int(n as i64),\n            Err(_) => V::Nil,\n        },\n        _ => V::Nil,\n    }\n}\n\npub fn str_replace(a: &[V]) -> V {\n    match (&a[0], &a[1], &a[2]) {\n        (V::Str(s), V::Str(from), V::Str(to)) => {\n            V::Str(Rc::from(s.replace(from.as_ref(), to.as_ref())))\n        }\n        _ => a[0].clone(),\n    }\n}\n\n// ---- entry point helpers --------------------------------------------------\n\npub fn run_main(body: fn()) {\n    cljd_run_main(body, false);\n}\n\npub fn run_repl_main(body: fn()) {\n    cljd_run_main(body, true);\n}\n\nfn cljd_run_main(body: fn(), repl: bool) {\n    panic::set_hook(Box::new(|info| {\n        if info.payload().downcast_ref::<CljThrow>().is_none() {\n            eprintln!(\"{}\", info);\n        }\n    }));\n    if let Err(p) = panic::catch_unwind(AssertUnwindSafe(body)) {\n        if p.is::<CljThrow>() {\n            let _ = std::io::stdout().flush();\n            eprintln!(\"Uncaught exception: {}\", pr(&take_ex(), true));\n            if repl && std::env::var_os(\"CLJD2RUST_REPL_REDEFINE\").is_none() {\n                cljd_commit_repl_state();\n            }\n            std::process::exit(1);\n        }\n        panic::resume_unwind(p);\n    }\n    let _ = std::io::stdout().flush();\n    if repl {\n        cljd_commit_repl_state();\n    }\n}\n\nfn cljd_commit_repl_state() {\n    if let Err(error) = cljd_save_repl_state() {\n        eprintln!(\"cljd2rust: could not save REPL state: {error}\");\n        std::process::exit(1);\n    }\n}\n\n// ---- compiler REPL --------------------------------------------------------\n\nstruct ReplDirectory(std::path::PathBuf);\n\nimpl ReplDirectory {\n    fn create() -> std::io::Result<Self> {\n        for attempt in 0..100 {\n            let path = std::env::temp_dir().join(format!(\n                \"cljd2rust-repl-{}-{attempt}\", std::process::id()\n            ));\n            let mut builder = std::fs::DirBuilder::new();\n            #[cfg(unix)]\n            {\n                use std::os::unix::fs::DirBuilderExt;\n                builder.mode(0o700);\n            }\n            match builder.create(&path) {\n                Ok(()) => return Ok(Self(path)),\n                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,\n                Err(e) => return Err(e),\n            }\n        }\n        Err(std::io::Error::new(\n            std::io::ErrorKind::AlreadyExists, \"could not create a REPL workspace\",\n        ))\n    }\n}\n\nimpl Drop for ReplDirectory {\n    fn drop(&mut self) {\n        let _ = std::fs::remove_dir_all(&self.0);\n    }\n}\n\n#[derive(Clone)]\nstruct ReplForm {\n    text: String,\n    line: usize,\n    column: usize,\n}\n\nfn append_repl_form(source: &mut String, origins: &mut Vec<(usize, usize)>, form: &ReplForm) {\n    for (index, _) in form.text.split('\\n').enumerate() {\n        origins.push((form.line + index, if index == 0 { form.column } else { 1 }));\n    }\n    source.push_str(&form.text);\n    source.push('\\n');\n}\n\nfn repl_error_location(error: &str, origins: &[(usize, usize)]) -> String {\n    let Some(rest) = error.strip_prefix(\"line \") else {\n        return error.to_string();\n    };\n    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();\n    let Ok(line) = rest[..digits].parse::<usize>() else {\n        return error.to_string();\n    };\n    match line.checked_sub(1).and_then(|i| origins.get(i)) {\n        Some((original, _)) => format!(\"line {original}{}\", &rest[digits..]),\n        None => error.to_string(),\n    }\n}\n\npub fn cljd_repl(\n    read: impl Fn(&str) -> Result<Vec<(String, String, String)>, String>,\n    compile: impl Fn(&str) -> Result<String, String>,\n) -> Result<(), String> {\n    use std::io::{BufRead, IsTerminal};\n    use std::process::{Command, Stdio};\n\n    let stdin = std::io::stdin();\n    let interactive = stdin.is_terminal();\n    let mut stdin = stdin.lock();\n    let dir = ReplDirectory::create().map_err(|e| e.to_string())?;\n    let rust = dir.0.join(\"session.rs\");\n    let state = dir.0.join(\"state\");\n    let exe = dir.0.join(format!(\"session{}\", std::env::consts::EXE_SUFFIX));\n    let mut definitions = Vec::<(String, ReplForm)>::new();\n    let mut pending = String::new();\n    let mut incomplete = None;\n    let mut input_line = 0;\n    let mut pending_line = 1;\n\n    if interactive {\n        println!(\"cljd2rust REPL (:help for commands)\");\n    }\n    loop {\n        if interactive {\n            print!(\"{}\", if pending.is_empty() { \"user=> \" } else { \"... \" });\n            std::io::stdout().flush().map_err(|e| e.to_string())?;\n        }\n        let mut line = String::new();\n        if stdin.read_line(&mut line).map_err(|e| e.to_string())? == 0 {\n            return match incomplete {\n                Some(error) => Err(error),\n                None => Ok(()),\n            };\n        }\n        input_line += 1;\n        if line.trim() == \":quit\" {\n            return Ok(());\n        }\n        if pending.is_empty() && line.trim() == \":help\" {\n            println!(\"Enter Clojure forms. :reset clears definitions; :quit exits.\");\n            continue;\n        }\n        if pending.is_empty() && line.trim() == \":reset\" {\n            definitions.clear();\n            match std::fs::remove_file(&state) {\n                Ok(()) => {}\n                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}\n                Err(error) => return Err(error.to_string()),\n            }\n            continue;\n        }\n        if pending.is_empty() {\n            pending_line = input_line;\n        }\n        pending.push_str(&line);\n\n        let forms = match read(&pending) {\n            Ok(forms) => forms,\n            Err(error) if error.contains(\": unexpected end of input\")\n                || error.contains(\": unterminated string\") =>\n            {\n                incomplete = Some(error);\n                continue;\n            }\n            Err(error) => {\n                eprintln!(\"cljd2rust: {error}\");\n                pending.clear();\n                incomplete = None;\n                continue;\n            }\n        };\n        pending.clear();\n        incomplete = None;\n\n        let mut line = pending_line;\n        let mut column = 1;\n        for (text, kind, name) in forms {\n            let form = ReplForm { text, line, column };\n            for ch in form.text.chars() {\n                if ch == '\\n' {\n                    line += 1;\n                    column = 1;\n                } else {\n                    column += 1;\n                }\n            }\n            let mut next = definitions.clone();\n            if !kind.is_empty() {\n                let key = if kind == \"ns\" { \":ns\".to_string() } else { name.clone() };\n                if let Some((_, previous)) = next.iter_mut().find(|(k, _)| *k == key) {\n                    if kind == \"defonce\" {\n                        println!(\"{name}\");\n                        continue;\n                    }\n                    *previous = form.clone();\n                } else {\n                    next.push((key, form.clone()));\n                }\n            }\n            let mut source = String::new();\n            let mut origins = Vec::new();\n            for (_, definition) in &next {\n                append_repl_form(&mut source, &mut origins, definition);\n            }\n            if kind.is_empty() {\n                source.push_str(\"(prn\\n\");\n                origins.push((form.line, form.column));\n                append_repl_form(&mut source, &mut origins, &form);\n                source.push(')');\n            } else if matches!(kind.as_str(), \"def\" | \"defonce\") {\n                source.push_str(&format!(\"(do {name})\"));\n                origins.push((form.line, form.column));\n            }\n            let program = match compile(&source) {\n                Ok(program) => program,\n                Err(error) => {\n                    eprintln!(\"cljd2rust: {}\", repl_error_location(&error, &origins));\n                    continue;\n                }\n            };\n            std::fs::write(&rust, &program).map_err(|e| e.to_string())?;\n            if !cljd_rustc(&rust, &exe, \"<repl>\", &source, &program, &origins)? {\n                continue;\n            }\n            let mut child = Command::new(&exe);\n            child.env(\"CLJD2RUST_REPL_STATE\", &state);\n            child.env_remove(\"CLJD2RUST_REPL_REDEFINE\");\n            if !name.is_empty() {\n                child.env(\"CLJD2RUST_REPL_REDEFINE\", &name);\n            }\n            let status = child\n                .stdin(Stdio::null())\n                .status()\n                .map_err(|e| format!(\"could not run REPL form: {e}\"))?;\n            if status.success() {\n                definitions = next;\n                if !kind.is_empty() && !name.is_empty() {\n                    println!(\"{name}\");\n                }\n            }\n        }\n    }\n}\n\npub fn c_cljd_repl(args: &[V]) -> V {\n    let invoke = |callback: &V, source: &str| {\n        let result = call(callback, &[s(source)]);\n        let fields = items(&result);\n        match fields.as_slice() {\n            [V::Nil, value] => Ok(value.clone()),\n            [error, _] => Err(pr(error, false)),\n            _ => unreachable!(\"REPL callback must return [error value]\"),\n        }\n    };\n    let result = cljd_repl(\n        |source| {\n            Ok(items(&invoke(&args[0], source)?)\n                .iter()\n                .map(|form| {\n                    let fields = items(form);\n                    (pr(&fields[0], false), pr(&fields[1], false), pr(&fields[2], false))\n                })\n                .collect())\n        },\n        |source| invoke(&args[1], source).map(|program| pr(&program, false)),\n    );\n    match result {\n        Ok(()) => V::Nil,\n        Err(error) => fail(&error),\n    }\n}\n\n// Generated expressions carry nested location comments in mapped builds.\n#[derive(Clone, Copy)]\nstruct CljdSpan {\n    start: (usize, usize),\n    end: (usize, usize),\n    source: (usize, usize),\n}\n\nfn cljd_spans(program: &str) -> Vec<CljdSpan> {\n    let mut open = Vec::new();\n    let mut spans = Vec::new();\n    for (index, text) in program.lines().enumerate() {\n        let line = index + 1;\n        let Some(marker) = text.strip_prefix(\"/*@cljd:\") else { continue };\n        let Some((location, _)) = marker.split_once(\"*/\") else { continue };\n        if location == \"end\" {\n            if let Some((start, source)) = open.pop() {\n                spans.push(CljdSpan { start, end: (line, 1), source });\n            }\n        } else if let Some((ln, col)) = location.split_once(':') {\n            if let (Ok(ln), Ok(col)) = (ln.parse(), col.parse()) {\n                open.push(((line, location.len() + 11), (ln, col)));\n            }\n        }\n    }\n    spans.sort_by_key(|span| span.start);\n    spans\n}\n\nfn cljd_json_string(text: &str) -> String {\n    let mut result = String::from(\"\\\"\");\n    for ch in text.chars() {\n        match ch {\n            '\"' => result.push_str(\"\\\\\\\"\"),\n            '\\\\' => result.push_str(\"\\\\\\\\\"),\n            ch if ch.is_control() => result.push_str(&format!(\"\\\\u{:04x}\", ch as u32)),\n            ch => result.push(ch),\n        }\n    }\n    result.push('\"');\n    result\n}\n\npub fn cljd_write_rust(\n    input: &str, source: &str, output: &str, program: &str, mapped: bool, build: bool,\n) -> Result<(), String> {\n    std::fs::write(output, program).map_err(|e| format!(\"{output}: {e}\"))?;\n    if mapped || build {\n        let path = format!(\"{output}.map\");\n        let mut map = format!(\"{{\\\"version\\\":1,\\\"source\\\":{},\\\"spans\\\":[\\n\", cljd_json_string(input));\n        for (index, span) in cljd_spans(program).iter().enumerate() {\n            if index != 0 {\n                map.push_str(\",\\n\");\n            }\n            let (start_line, start_col) = span.start;\n            let (end_line, end_col) = span.end;\n            let (line, column) = span.source;\n            map.push_str(&format!(\n                \"  {{\\\"generatedStart\\\":[{start_line},{start_col}],\\\"generatedEnd\\\":[{end_line},{end_col}],\\\"original\\\":[{line},{column}]}}\"\n            ));\n        }\n        map.push_str(\"\\n]}\\n\");\n        std::fs::write(&path, map).map_err(|e| format!(\"{path}: {e}\"))?;\n    }\n    if build {\n        let exe = format!(\"{output}.bin{}\", std::env::consts::EXE_SUFFIX);\n        if !cljd_rustc(std::path::Path::new(output), std::path::Path::new(&exe), input, source, program, &[])? {\n            return Err(\"rustc failed\".to_string());\n        }\n    }\n    Ok(())\n}\n\nfn cljd_rustc(\n    rust: &std::path::Path, exe: &std::path::Path, input: &str, source: &str, program: &str,\n    origins: &[(usize, usize)],\n) -> Result<bool, String> {\n    use std::process::{Command, Stdio};\n    let rustc = std::env::var_os(\"RUSTC\").unwrap_or_else(|| \"rustc\".into());\n    let result = Command::new(rustc)\n        .args([\"--edition=2021\", \"--color=never\", \"--crate-name\", \"cljd_program\", \"-o\"])\n        .arg(exe)\n        .arg(rust)\n        .stdin(Stdio::null())\n        .output()\n        .map_err(|e| format!(\"could not run rustc: {e}\"))?;\n    let spans = cljd_spans(program);\n    let diagnostics = String::from_utf8_lossy(&result.stderr);\n    let rust_path = rust.to_string_lossy();\n    let source_lines: Vec<_> = source.lines().collect();\n    for diagnostic in diagnostics.lines() {\n        eprintln!(\"{diagnostic}\");\n        let trimmed = diagnostic.trim_start();\n        let Some(location) = trimmed.strip_prefix(\"--> \").or_else(|| trimmed.strip_prefix(\"::: \")) else {\n            continue;\n        };\n        let Some(location) = location.strip_prefix(rust_path.as_ref()).and_then(|p| p.strip_prefix(':')) else {\n            continue;\n        };\n        let Some((line, column)) = location.split_once(':') else { continue };\n        let (Ok(line), Ok(column)) = (line.parse(), column.parse()) else { continue };\n        if let Some(span) = spans.iter().rev().find(|span| span.start <= (line, column) && (line, column) < span.end) {\n            let (line, column) = span.source;\n            let (original_line, original_column) = origins.get(line.saturating_sub(1))\n                .map_or((line, column), |&(line, start_column)| (line, start_column + column - 1));\n            eprintln!(\"  Clojure source: {input}:{original_line}:{original_column}\");\n            if let Some(text) = source_lines.get(line.saturating_sub(1)) {\n                eprintln!(\"  | {text}\");\n                eprintln!(\"  | {}^\", \" \".repeat(column.saturating_sub(1)));\n            }\n        }\n    }\n    Ok(result.status.success())\n}\n\npub fn c_write_rust(args: &[V]) -> V {\n    match cljd_write_rust(\n        &pr(&args[0], false), &pr(&args[1], false), &pr(&args[2], false), &pr(&args[3], false),\n        matches!(args[4], V::Bool(true)), matches!(args[5], V::Bool(true)),\n    ) {\n        Ok(()) => V::Nil,\n        Err(error) => fail(&error),\n    }\n}\n\n// Convert the shared macro interpreter's forms to the self-hosted compiler's AST.\nfn cljd_form_value(form: &crate::reader::Form) -> V {\n    use crate::reader::K;\n\n    let seq = |forms: &[crate::reader::Form]| vecv(forms.iter().map(cljd_form_value).collect());\n    let (kind, value) = match &form.k {\n        K::Nil => (\"nil\", V::Nil),\n        K::Bool(v) => (\"bool\", V::Bool(*v)),\n        K::Int(v) => (\"int\", V::Int(*v)),\n        K::Float(v) => (\"float\", V::Float(*v)),\n        K::Str(v) => (\"str\", s(v)),\n        K::Char(v) => (\"char\", s(&v.to_string())),\n        K::Kw(v) => (\"kw\", s(v)),\n        K::Sym(v) => (\"sym\", s(v)),\n        K::List(v) => (\"list\", seq(v)),\n        K::Vector(v) => (\"vector\", seq(v)),\n        K::Set(v) => (\"set\", seq(v)),\n        K::Map(v) => (\"map\", seq(v)),\n        K::FnLit(v) => (\"fnlit\", seq(v)),\n        K::Quote(v) => (\"quote\", cljd_form_value(v)),\n        K::Deref(v) => (\"deref\", cljd_form_value(v)),\n        K::SyntaxQuote(v) => (\"syntax-quote\", cljd_form_value(v)),\n        K::Unquote(v) => (\"unquote\", cljd_form_value(v)),\n        K::UnquoteSplice(v) => (\"unquote-splice\", cljd_form_value(v)),\n    };\n    mapv(vec![\n        kw(\"k\"), kw(kind), kw(\"v\"), value,\n        kw(\"line\"), V::Int(form.line as i64),\n        kw(\"column\"), V::Int(form.column as i64),\n    ])\n}\n\npub fn c_expand_macros(args: &[V]) -> V {\n    let source = pr(&args[0], false);\n    let input = pr(&args[1], false);\n    let base = std::path::Path::new(&input).parent()\n        .filter(|parent| !parent.as_os_str().is_empty())\n        .unwrap_or_else(|| std::path::Path::new(\".\"));\n    let mut reader = crate::reader::Reader::new(&source);\n    let mut forms = Vec::new();\n    loop {\n        match reader.next_form() {\n            Ok(Some(form)) => forms.push(form),\n            Ok(None) => break,\n            Err(error) => fail(&error),\n        }\n    }\n    match crate::macros::expand_program(forms, base) {\n        Ok(forms) => vecv(forms.iter().map(cljd_form_value).collect()),\n        Err(error) => fail(&error),\n    }\n}\n\ntype CljdGlobals = std::collections::BTreeMap<String, V>;\n\nthread_local! {\n    static CLJD_REPL_GLOBALS: RefCell<CljdGlobals> = RefCell::new(cljd_load_repl_state());\n}\n\nfn cljd_repl_global(name: &str, initialize: impl FnOnce() -> V) -> V {\n    if let Some(value) = CLJD_REPL_GLOBALS.with(|state| state.borrow().get(name).cloned()) {\n        return value;\n    }\n    let value = initialize();\n    CLJD_REPL_GLOBALS.with(|state| state.borrow_mut().insert(name.to_string(), value.clone()));\n    value\n}\n\nfn cljd_load_repl_state() -> CljdGlobals {\n    let mut globals = CljdGlobals::new();\n    if let Some(path) = std::env::var_os(\"CLJD2RUST_REPL_STATE\") {\n        if let Ok(data) = std::fs::read(path) {\n            let mut bytes = data.as_slice();\n            let mut atoms = Vec::new();\n            while !bytes.is_empty() {\n                let entry = cljd_read_string(&mut bytes)\n                    .and_then(|name| cljd_read_value(&mut bytes, &mut atoms).map(|value| (name, value)));\n                let Some((name, value)) = entry else { fail(\"invalid REPL state\") };\n                globals.insert(name, value);\n            }\n        }\n    }\n    if let Ok(name) = std::env::var(\"CLJD2RUST_REPL_REDEFINE\") {\n        globals.remove(&name);\n    }\n    globals\n}\n\nfn cljd_save_repl_state() -> std::io::Result<()> {\n    let Some(path) = std::env::var_os(\"CLJD2RUST_REPL_STATE\") else { return Ok(()) };\n    let path = std::path::PathBuf::from(path);\n    let mut bytes = Vec::new();\n    let mut atoms = std::collections::HashMap::new();\n    CLJD_REPL_GLOBALS.with(|state| {\n        for (name, value) in state.borrow().iter() {\n            let start = bytes.len();\n            let atom_count = atoms.len();\n            cljd_write_string(&mut bytes, name);\n            if !cljd_write_value(&mut bytes, &mut atoms, value) {\n                // Functions are executable code and are rebuilt from their definitions.\n                bytes.truncate(start);\n                atoms.retain(|_, index| *index < atom_count);\n            }\n        }\n    });\n    let temporary = path.with_extension(\"new\");\n    std::fs::write(&temporary, bytes)?;\n    std::fs::rename(temporary, path)\n}\n\nfn cljd_write_string(bytes: &mut Vec<u8>, text: &str) {\n    bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());\n    bytes.extend_from_slice(text.as_bytes());\n}\n\nfn cljd_write_value(\n    bytes: &mut Vec<u8>, atoms: &mut std::collections::HashMap<*const RefCell<V>, usize>, value: &V,\n) -> bool {\n    match value {\n        V::Nil => bytes.push(b'n'),\n        V::Bool(value) => bytes.push(if *value { b't' } else { b'f' }),\n        V::Int(value) => {\n            bytes.push(b'i');\n            bytes.extend_from_slice(&value.to_le_bytes());\n        }\n        V::Float(value) => {\n            bytes.push(b'd');\n            bytes.extend_from_slice(&value.to_le_bytes());\n        }\n        V::Char(value) => {\n            bytes.push(b'c');\n            bytes.extend_from_slice(&(*value as u64).to_le_bytes());\n        }\n        V::Str(text) | V::Kw(text) | V::Sym(text) => {\n            bytes.push(match value { V::Str(_) => b's', V::Kw(_) => b'k', _ => b'y' });\n            cljd_write_string(bytes, text);\n        }\n        V::Vector(values) | V::List(values) | V::Set(values) => {\n            bytes.push(match value { V::Vector(_) => b'v', V::List(_) => b'l', _ => b'e' });\n            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());\n            return values.iter().all(|value| cljd_write_value(bytes, atoms, value));\n        }\n        V::Map(values) => {\n            bytes.push(b'm');\n            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());\n            return values.iter().all(|(key, value)| {\n                cljd_write_value(bytes, atoms, key) && cljd_write_value(bytes, atoms, value)\n            });\n        }\n        V::Atom(atom) => {\n            let ptr = Rc::as_ptr(atom);\n            if let Some(index) = atoms.get(&ptr) {\n                bytes.push(b'r');\n                bytes.extend_from_slice(&(*index as u64).to_le_bytes());\n            } else {\n                atoms.insert(ptr, atoms.len());\n                bytes.push(b'a');\n                return cljd_write_value(bytes, atoms, &atom.borrow());\n            }\n        }\n        V::Fn(_) => return false,\n    }\n    true\n}\n\nfn cljd_read_word(bytes: &mut &[u8]) -> Option<[u8; 8]> {\n    let (word, rest) = bytes.split_at_checked(8)?;\n    *bytes = rest;\n    word.try_into().ok()\n}\n\nfn cljd_read_string(bytes: &mut &[u8]) -> Option<String> {\n    let length = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;\n    let (text, rest) = bytes.split_at_checked(length)?;\n    *bytes = rest;\n    std::str::from_utf8(text).ok().map(str::to_owned)\n}\n\nfn cljd_read_value(bytes: &mut &[u8], atoms: &mut Vec<Rc<RefCell<V>>>) -> Option<V> {\n    let (&tag, rest) = bytes.split_first()?;\n    *bytes = rest;\n    Some(match tag {\n        b'n' => V::Nil,\n        b't' => V::Bool(true),\n        b'f' => V::Bool(false),\n        b'i' => V::Int(i64::from_le_bytes(cljd_read_word(bytes)?)),\n        b'd' => V::Float(f64::from_le_bytes(cljd_read_word(bytes)?)),\n        b'c' => V::Char(char::from_u32(u32::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?)?),\n        b's' => s(&cljd_read_string(bytes)?),\n        b'k' => kw(&cljd_read_string(bytes)?),\n        b'y' => sym(&cljd_read_string(bytes)?),\n        b'v' | b'l' | b'e' | b'm' => {\n            let length = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;\n            let length = if tag == b'm' { length.checked_mul(2)? } else { length };\n            if length > bytes.len() { return None; }\n            let values = (0..length).map(|_| cljd_read_value(bytes, atoms)).collect::<Option<Vec<_>>>()?;\n            match tag {\n                b'v' => vecv(values),\n                b'l' => listv(values),\n                b'e' => setv(values),\n                _ => mapv(values),\n            }\n        }\n        b'a' => {\n            let atom = Rc::new(RefCell::new(V::Nil));\n            atoms.push(atom.clone());\n            *atom.borrow_mut() = cljd_read_value(bytes, atoms)?;\n            V::Atom(atom)\n        }\n        b'r' => {\n            let index = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;\n            V::Atom(atoms.get(index)?.clone())\n        }\n        _ => return None,\n    })\n}\n\nmod rt { pub use super::*; }\npub fn core_fn(name: &str) -> Option<fn(&[V]) -> V> {\n    match name {\n        \"c__PL\" => Some(c__PL),\n        \"c__\" => Some(c__),\n        \"c__ST\" => Some(c__ST),\n        \"c__SL\" => Some(c__SL),\n        \"c_inc\" => Some(c_inc),\n        \"c_dec\" => Some(c_dec),\n        \"c_quot\" => Some(c_quot),\n        \"c_rem\" => Some(c_rem),\n        \"c_mod\" => Some(c_mod),\n        \"c_abs\" => Some(c_abs),\n        \"c_max\" => Some(c_max),\n        \"c_min\" => Some(c_min),\n        \"c_zero_Q\" => Some(c_zero_Q),\n        \"c_pos_Q\" => Some(c_pos_Q),\n        \"c_neg_Q\" => Some(c_neg_Q),\n        \"c_even_Q\" => Some(c_even_Q),\n        \"c_odd_Q\" => Some(c_odd_Q),\n        \"c__EQ\" => Some(c__EQ),\n        \"c_not_EQ\" => Some(c_not_EQ),\n        \"c__LT\" => Some(c__LT),\n        \"c__GT\" => Some(c__GT),\n        \"c__LT_EQ\" => Some(c__LT_EQ),\n        \"c__GT_EQ\" => Some(c__GT_EQ),\n        \"c_not\" => Some(c_not),\n        \"c_boolean\" => Some(c_boolean),\n        \"c_nil_Q\" => Some(c_nil_Q),\n        \"c_some_Q\" => Some(c_some_Q),\n        \"c_true_Q\" => Some(c_true_Q),\n        \"c_false_Q\" => Some(c_false_Q),\n        \"c_number_Q\" => Some(c_number_Q),\n        \"c_integer_Q\" => Some(c_integer_Q),\n        \"c_string_Q\" => Some(c_string_Q),\n        \"c_keyword_Q\" => Some(c_keyword_Q),\n        \"c_symbol_Q\" => Some(c_symbol_Q),\n        \"c_map_Q\" => Some(c_map_Q),\n        \"c_vector_Q\" => Some(c_vector_Q),\n        \"c_list_Q\" => Some(c_list_Q),\n        \"c_set_Q\" => Some(c_set_Q),\n        \"c_coll_Q\" => Some(c_coll_Q),\n        \"c_seq_Q\" => Some(c_seq_Q),\n        \"c_fn_Q\" => Some(c_fn_Q),\n        \"c_empty_Q\" => Some(c_empty_Q),\n        \"c_str\" => Some(c_str),\n        \"c_print\" => Some(c_print),\n        \"c_println\" => Some(c_println),\n        \"c_pr_str\" => Some(c_pr_str),\n        \"c_prn\" => Some(c_prn),\n        \"c_identity\" => Some(c_identity),\n        \"c_keyword\" => Some(c_keyword),\n        \"c_name\" => Some(c_name),\n        \"c_vector\" => Some(c_vector),\n        \"c_vec\" => Some(c_vec),\n        \"c_list\" => Some(c_list),\n        \"c_hash_map\" => Some(c_hash_map),\n        \"c_hash_set\" => Some(c_hash_set),\n        \"c_set\" => Some(c_set),\n        \"c_cons\" => Some(c_cons),\n        \"c_get\" => Some(c_get),\n        \"c_get_in\" => Some(c_get_in),\n        \"c_contains_Q\" => Some(c_contains_Q),\n        \"c_assoc\" => Some(c_assoc),\n        \"c_dissoc\" => Some(c_dissoc),\n        \"c_disj\" => Some(c_disj),\n        \"c_conj\" => Some(c_conj),\n        \"c_into\" => Some(c_into),\n        \"c_count\" => Some(c_count),\n        \"c_first\" => Some(c_first),\n        \"c_second\" => Some(c_second),\n        \"c_last\" => Some(c_last),\n        \"c_rest\" => Some(c_rest),\n        \"c_next\" => Some(c_next),\n        \"c_nth\" => Some(c_nth),\n        \"c_seq\" => Some(c_seq),\n        \"c_keys\" => Some(c_keys),\n        \"c_vals\" => Some(c_vals),\n        \"c_merge\" => Some(c_merge),\n        \"c_reverse\" => Some(c_reverse),\n        \"c_sort\" => Some(c_sort),\n        \"c_sort_by\" => Some(c_sort_by),\n        \"c_range\" => Some(c_range),\n        \"c_map\" => Some(c_map),\n        \"c_mapv\" => Some(c_mapv),\n        \"c_filter\" => Some(c_filter),\n        \"c_remove\" => Some(c_remove),\n        \"c_reduce\" => Some(c_reduce),\n        \"c_take\" => Some(c_take),\n        \"c_drop\" => Some(c_drop),\n        \"c_concat\" => Some(c_concat),\n        \"c_apply\" => Some(c_apply),\n        \"c_some\" => Some(c_some),\n        \"c_every_Q\" => Some(c_every_Q),\n        \"c_partial\" => Some(c_partial),\n        \"c_comp\" => Some(c_comp),\n        \"c_atom\" => Some(c_atom),\n        \"c_deref\" => Some(c_deref),\n        \"c_reset_B\" => Some(c_reset_B),\n        \"c_swap_B\" => Some(c_swap_B),\n        \"str_join\" => Some(str_join),\n        \"str_upper_case\" => Some(str_upper_case),\n        \"str_lower_case\" => Some(str_lower_case),\n        \"str_trim\" => Some(str_trim),\n        \"str_blank_Q\" => Some(str_blank_Q),\n        \"str_starts_with_Q\" => Some(str_starts_with_Q),\n        \"str_ends_with_Q\" => Some(str_ends_with_Q),\n        \"str_includes_Q\" => Some(str_includes_Q),\n        \"str_split\" => Some(str_split),\n        \"math_sqrt\" => Some(math_sqrt),\n        \"math_pow\" => Some(math_pow),\n        \"math_sin\" => Some(math_sin),\n        \"math_cos\" => Some(math_cos),\n        \"math_max\" => Some(math_max),\n        \"math_min\" => Some(math_min),\n        \"c_empty\" => Some(c_empty),\n        \"c_int_Q\" => Some(c_int_Q),\n        \"c_update\" => Some(c_update),\n        \"c_update_in\" => Some(c_update_in),\n        \"c_assoc_in\" => Some(c_assoc_in),\n        \"c_hash\" => Some(c_hash),\n        \"c_partition_by\" => Some(c_partition_by),\n        \"c_keep\" => Some(c_keep),\n        \"c_map_indexed\" => Some(c_map_indexed),\n        \"c_keep_indexed\" => Some(c_keep_indexed),\n        \"c_take_while\" => Some(c_take_while),\n        \"c_drop_while\" => Some(c_drop_while),\n        \"c_mapcat\" => Some(c_mapcat),\n        \"c_juxt\" => Some(c_juxt),\n        \"c_complement\" => Some(c_complement),\n        \"c_constantly\" => Some(c_constantly),\n        \"c_group_by\" => Some(c_group_by),\n        \"c_frequencies\" => Some(c_frequencies),\n        \"c_zipmap\" => Some(c_zipmap),\n        \"c_partition\" => Some(c_partition),\n        \"c_distinct\" => Some(c_distinct),\n        \"c_volatile_B\" => Some(c_volatile_B),\n        \"c_vreset_B\" => Some(c_vreset_B),\n        \"c_vswap_B\" => Some(c_vswap_B),\n        \"c_transient\" => Some(c_transient),\n        \"c_persistent_B\" => Some(c_persistent_B),\n        \"c_conj_B\" => Some(c_conj_B),\n        \"c_assoc_B\" => Some(c_assoc_B),\n        \"c_dissoc_B\" => Some(c_dissoc_B),\n        \"c_flatten\" => Some(c_flatten),\n        \"c_slurp\" => Some(c_slurp),\n        \"c_spit\" => Some(c_spit),\n        \"c_argv\" => Some(c_argv),\n        \"c_stdin_slurp\" => Some(c_stdin_slurp),\n        \"c_exit\" => Some(c_exit),\n        \"c_parse_number\" => Some(c_parse_number),\n        \"c_char_from_code\" => Some(c_char_from_code),\n        \"c_rust_str\" => Some(c_rust_str),\n        \"c_rust_char\" => Some(c_rust_char),\n        \"c_rust_float\" => Some(c_rust_float),\n        \"c_rust_hex\" => Some(c_rust_hex),\n        \"c_subs\" => Some(c_subs),\n        \"c_chars\" => Some(c_chars),\n        \"c_eprintln\" => Some(c_eprintln),\n        \"c_char_code\" => Some(c_char_code),\n        \"c_parse_hex\" => Some(c_parse_hex),\n        \"str_replace\" => Some(str_replace),\n        \"c_cljd_repl\" => Some(c_cljd_repl),\n        \"c_write_rust\" => Some(c_write_rust),\n        \"c_expand_macros\" => Some(c_expand_macros),\n        _ => None,\n    }\n}\n\nmod reader {\n//! Reader: ClojureDart source text -> forms with line numbers.\n\n#[derive(Clone, Debug)]\npub struct Form {\n    pub k: K,\n    pub line: usize,\n    pub column: usize,\n}\n\n#[derive(Clone, Debug)]\npub enum K {\n    Nil,\n    Bool(bool),\n    Int(i64),\n    Float(f64),\n    Str(String),\n    Char(char),\n    Kw(String),\n    Sym(String),\n    List(Vec<Form>),\n    Vector(Vec<Form>),\n    Map(Vec<Form>),\n    Set(Vec<Form>),\n    Quote(Box<Form>),\n    Deref(Box<Form>),\n    /// `#( ... )` anonymous function shorthand; holds the body forms.\n    FnLit(Vec<Form>),\n    /// `` `x `` (only meaningful inside macro bodies).\n    SyntaxQuote(Box<Form>),\n    /// `~x`\n    Unquote(Box<Form>),\n    /// `~@x`\n    UnquoteSplice(Box<Form>),\n}\n\npub struct Reader {\n    chars: Vec<char>,\n    pos: usize,\n    line: usize,\n    column: usize,\n}\n\nfn is_delim(c: char) -> bool {\n    c.is_whitespace() || matches!(c, ',' | '(' | ')' | '[' | ']' | '{' | '}' | '\"' | ';')\n}\n\nimpl Reader {\n    pub fn new(src: &str) -> Self {\n        Reader {\n            chars: src.chars().collect(),\n            pos: 0,\n            line: 1,\n            column: 1,\n        }\n    }\n\n    fn peek(&self) -> Option<char> {\n        self.chars.get(self.pos).copied()\n    }\n\n    fn bump(&mut self) -> Option<char> {\n        let c = self.chars.get(self.pos).copied();\n        if let Some(ch) = c {\n            self.pos += 1;\n            if ch == '\\n' {\n                self.line += 1;\n                self.column = 1;\n            } else {\n                self.column += 1;\n            }\n        }\n        c\n    }\n\n    fn err<T>(&self, msg: &str) -> Result<T, String> {\n        Err(format!(\"line {}: {}\", self.line, msg))\n    }\n\n    fn skip_ws(&mut self) {\n        while let Some(c) = self.peek() {\n            if c.is_whitespace() || c == ',' {\n                self.bump();\n            } else if c == ';' {\n                while let Some(c) = self.peek() {\n                    if c == '\\n' {\n                        break;\n                    }\n                    self.bump();\n                }\n            } else {\n                break;\n            }\n        }\n    }\n\n    /// Next top-level form, or None at end of input.\n    pub fn next_form(&mut self) -> Result<Option<Form>, String> {\n        self.skip_ws();\n        if self.peek().is_none() {\n            return Ok(None);\n        }\n        self.read().map(Some)\n    }\n\n    pub fn position(&self) -> usize {\n        self.pos\n    }\n\n    fn read_seq(&mut self, close: char) -> Result<Vec<Form>, String> {\n        let mut out = Vec::new();\n        loop {\n            self.skip_ws();\n            match self.peek() {\n                None => return self.err(&format!(\"unexpected end of input, expected '{}'\", close)),\n                Some(c) if c == close => {\n                    self.bump();\n                    return Ok(out);\n                }\n                Some(_) => out.push(self.read()?),\n            }\n        }\n    }\n\n    fn read(&mut self) -> Result<Form, String> {\n        self.skip_ws();\n        let line = self.line;\n        let column = self.column;\n        let c = match self.peek() {\n            None => return self.err(\"unexpected end of input\"),\n            Some(c) => c,\n        };\n        let k = match c {\n            '(' => {\n                self.bump();\n                K::List(self.read_seq(')')?)\n            }\n            '[' => {\n                self.bump();\n                K::Vector(self.read_seq(']')?)\n            }\n            '{' => {\n                self.bump();\n                let xs = self.read_seq('}')?;\n                if xs.len() % 2 != 0 {\n                    return self.err(\"map literal must contain an even number of forms\");\n                }\n                K::Map(xs)\n            }\n            ')' | ']' | '}' => return self.err(&format!(\"unmatched '{}'\", c)),\n            '\"' => {\n                self.bump();\n                K::Str(self.read_string()?)\n            }\n            '\\'' => {\n                self.bump();\n                K::Quote(Box::new(self.read()?))\n            }\n            '@' => {\n                self.bump();\n                K::Deref(Box::new(self.read()?))\n            }\n            '^' => {\n                // Metadata is accepted and ignored.\n                self.bump();\n                let _meta = self.read()?;\n                return self.read();\n            }\n            '`' => {\n                self.bump();\n                K::SyntaxQuote(Box::new(self.read()?))\n            }\n            '~' => {\n                self.bump();\n                if self.peek() == Some('@') {\n                    self.bump();\n                    K::UnquoteSplice(Box::new(self.read()?))\n                } else {\n                    K::Unquote(Box::new(self.read()?))\n                }\n            }\n            '#' => {\n                self.bump();\n                match self.peek() {\n                    Some('(') => {\n                        self.bump();\n                        // The body is one call form: #(f a b) == (fn [...] (f a b)).\n                        let body = K::List(self.read_seq(')')?);\n                        K::FnLit(vec![Form { k: body, line, column }])\n                    }\n                    Some('{') => {\n                        self.bump();\n                        K::Set(self.read_seq('}')?)\n                    }\n                    Some('_') => {\n                        self.bump();\n                        let _ = self.read()?;\n                        return self.read();\n                    }\n                    _ => return self.err(\"unsupported dispatch form '#'\"),\n                }\n            }\n            '\\\\' => {\n                self.bump();\n                let mut tok = String::new();\n                while let Some(c) = self.peek() {\n                    if is_delim(c) && !tok.is_empty() {\n                        break;\n                    }\n                    tok.push(c);\n                    self.bump();\n                    if tok.chars().count() == 1 && !tok.chars().next().unwrap().is_alphabetic() {\n                        break;\n                    }\n                }\n                K::Char(match tok.as_str() {\n                    \"space\" => ' ',\n                    \"newline\" => '\\n',\n                    \"tab\" => '\\t',\n                    \"return\" => '\\r',\n                    t if t.chars().count() == 1 => t.chars().next().unwrap(),\n                    _ => return self.err(&format!(\"unsupported character \\\\{}\", tok)),\n                })\n            }\n            _ => {\n                let tok = self.read_token();\n                return Ok(Form {\n                    k: parse_atom(&tok).map_err(|m| format!(\"line {}: {}\", line, m))?,\n                    line,\n                    column,\n                });\n            }\n        };\n        Ok(Form { k, line, column })\n    }\n\n    fn read_token(&mut self) -> String {\n        let mut tok = String::new();\n        while let Some(c) = self.peek() {\n            if is_delim(c) || (matches!(c, '\\'' | '`' | '~' | '@' | '^') && !tok.is_empty()) {\n                break;\n            }\n            tok.push(c);\n            self.bump();\n        }\n        tok\n    }\n\n    fn read_string(&mut self) -> Result<String, String> {\n        let mut out = String::new();\n        loop {\n            match self.bump() {\n                None => return self.err(\"unterminated string\"),\n                Some('\"') => return Ok(out),\n                Some('\\\\') => match self.bump() {\n                    Some('n') => out.push('\\n'),\n                    Some('t') => out.push('\\t'),\n                    Some('r') => out.push('\\r'),\n                    Some('\"') => out.push('\"'),\n                    Some('\\\\') => out.push('\\\\'),\n                    Some('u') => {\n                        let mut hex = String::new();\n                        for _ in 0..4 {\n                            match self.bump() {\n                                Some(h) => hex.push(h),\n                                None => return self.err(\"bad unicode escape\"),\n                            }\n                        }\n                        match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {\n                            Some(ch) => out.push(ch),\n                            None => return self.err(\"bad unicode escape\"),\n                        }\n                    }\n                    Some(other) => return self.err(&format!(\"unsupported escape \\\\{}\", other)),\n                    None => return self.err(\"unterminated string\"),\n                },\n                Some(c) => out.push(c),\n            }\n        }\n    }\n}\n\nfn parse_atom(tok: &str) -> Result<K, String> {\n    match tok {\n        \"nil\" => return Ok(K::Nil),\n        \"true\" => return Ok(K::Bool(true)),\n        \"false\" => return Ok(K::Bool(false)),\n        _ => {}\n    }\n    if let Some(rest) = tok.strip_prefix(':') {\n        if rest.is_empty() || rest.starts_with(':') {\n            return Err(format!(\"unsupported keyword {}\", tok));\n        }\n        return Ok(K::Kw(rest.to_string()));\n    }\n    let first = tok.chars().next().unwrap_or(' ');\n    let numeric_start = first.is_ascii_digit()\n        || ((first == '-' || first == '+')\n            && tok.chars().nth(1).map_or(false, |c| c.is_ascii_digit()));\n    if numeric_start {\n        if let Ok(i) = tok.parse::<i64>() {\n            return Ok(K::Int(i));\n        }\n        if let Ok(f) = tok.parse::<f64>() {\n            return Ok(K::Float(f));\n        }\n        return Err(format!(\"unsupported number {}\", tok));\n    }\n    Ok(K::Sym(tok.to_string()))\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn reads_nested_forms_with_lines() {\n        let mut r = Reader::new(\"(a [1 2.5]\\n  {:k \\\"v\\\"})\");\n        let f = r.next_form().unwrap().unwrap();\n        assert_eq!(f.line, 1);\n        match f.k {\n            K::List(xs) => {\n                assert_eq!(xs.len(), 3);\n                assert_eq!(xs[2].line, 2);\n            }\n            _ => panic!(\"expected list\"),\n        }\n        assert!(r.next_form().unwrap().is_none());\n    }\n}\n\n}\n\nmod syntax {\nuse crate::reader::{Form, K};\n\n/// Turns a ClojureDart name into a Rust identifier fragment.\npub fn munge(name: &str) -> String {\n    let mut out = String::new();\n    for c in name.chars() {\n        match c {\n            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => out.push(c),\n            '-' => out.push('_'),\n            '?' => out.push_str(\"_Q\"),\n            '!' => out.push_str(\"_B\"),\n            '>' => out.push_str(\"_GT\"),\n            '<' => out.push_str(\"_LT\"),\n            '=' => out.push_str(\"_EQ\"),\n            '*' => out.push_str(\"_ST\"),\n            '+' => out.push_str(\"_PL\"),\n            '/' => out.push_str(\"_SL\"),\n            '.' => out.push_str(\"_DT\"),\n            '&' => out.push_str(\"_AMP\"),\n            '%' => out.push_str(\"_PCT\"),\n            other => out.push_str(&format!(\"_x{:x}_\", other as u32)),\n        }\n    }\n    out\n}\n\nfn form(k: K, line: usize) -> Form {\n    Form { k, line, column: 1 }\n}\n\n/// Rewrites `%`, `%N` and `%&` symbols in a #() body.\n/// `#(...)` as an ordinary `(fn [%1 .. & %&] body)` form.\npub fn fn_literal_form(f: &Form, body: &[Form]) -> Form {\n    let mut max = 0usize;\n    let mut rest = false;\n    let body: Vec<Form> = body\n        .iter()\n        .map(|b| subst_percent(b, &mut max, &mut rest))\n        .collect();\n    let mut params = Vec::new();\n    for i in 1..=max {\n        params.push(form(K::Sym(format!(\"%{}\", i)), f.line));\n    }\n    if rest {\n        params.push(form(K::Sym(\"&\".to_string()), f.line));\n        params.push(form(K::Sym(\"%&\".to_string()), f.line));\n    }\n    let mut items = vec![form(K::Sym(\"fn\".to_string()), f.line), form(K::Vector(params), f.line)];\n    items.extend(body);\n    Form { k: K::List(items), line: f.line, column: f.column }\n}\n\nfn subst_percent(f: &Form, max: &mut usize, rest: &mut bool) -> Form {\n    let k = match &f.k {\n        K::Sym(s) if s == \"%\" => {\n            *max = (*max).max(1);\n            K::Sym(\"%1\".to_string())\n        }\n        K::Sym(s) if s == \"%&\" => {\n            *rest = true;\n            K::Sym(\"%&\".to_string())\n        }\n        K::Sym(s) if s.starts_with('%') && s[1..].chars().all(|c| c.is_ascii_digit()) && s.len() > 1 => {\n            let n: usize = s[1..].parse().unwrap_or(1);\n            *max = (*max).max(n);\n            K::Sym(s.clone())\n        }\n        K::List(xs) => K::List(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Vector(xs) => K::Vector(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Map(xs) => K::Map(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Set(xs) => K::Set(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),\n        K::Quote(x) => K::Quote(Box::new(subst_percent(x, max, rest))),\n        K::Deref(x) => K::Deref(Box::new(subst_percent(x, max, rest))),\n        K::SyntaxQuote(x) => K::SyntaxQuote(Box::new(subst_percent(x, max, rest))),\n        K::Unquote(x) => K::Unquote(Box::new(subst_percent(x, max, rest))),\n        K::UnquoteSplice(x) => K::UnquoteSplice(Box::new(subst_percent(x, max, rest))),\n        other => other.clone(),\n    };\n    Form { k, line: f.line, column: f.column }\n}\n\n\n}\n\nmod macros {\n//! Compile-time evaluation for `defmacro`, and macro expansion.\n//!\n//! Macro bodies run in a small interpreter over the runtime values (`rt::V`),\n//! so they can call the same core functions the generated program uses.\n//! Macro arguments arrive as data (forms converted to values), and the value\n//! a macro returns is converted back into a form that is then expanded again.\n//!\n//! Supported in macro code: literals, let, if, do, fn, when, and, or, cond,\n//! quote, syntax-quote with ~ and ~@ (and auto-gensyms `x#`), vector and map\n//! destructuring, helper functions defined with defn earlier in the same file\n//! or in a required .clj namespace, gensym, and core functions.\n\nuse std::cell::{Cell, RefCell};\nuse std::collections::HashMap;\nuse std::path::Path;\n\nuse crate::reader::{Form, K};\nuse crate::rt::{self, V};\n\ntype R<T> = Result<T, String>;\ntype Env = Vec<(String, V)>;\ntype Arity = (Vec<Form>, Vec<Form>);\n\nthread_local! {\n    static GLOBALS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());\n    static MACROS: RefCell<HashMap<String, V>> = RefCell::new(HashMap::new());\n    static GENSYM_N: Cell<usize> = Cell::new(0);\n}\n\nfn sym_name(f: &Form) -> Option<&str> {\n    match &f.k {\n        K::Sym(s) => Some(s.as_str()),\n        _ => None,\n    }\n}\n\nfn gensym(prefix: &str) -> String {\n    GENSYM_N.with(|c| {\n        let n = c.get() + 1;\n        c.set(n);\n        format!(\"{}__{}\", prefix, n)\n    })\n}\n\n/// Literal forms as values; None for forms that need evaluation.\nfn literal(f: &Form) -> Option<V> {\n    Some(match &f.k {\n        K::Nil => V::Nil,\n        K::Bool(b) => V::Bool(*b),\n        K::Int(i) => V::Int(*i),\n        K::Float(x) => V::Float(*x),\n        K::Str(s) => rt::s(s),\n        K::Char(c) => V::Char(*c),\n        K::Kw(k) => rt::kw(k),\n        _ => return None,\n    })\n}\n\n/// A form as quoted data (no evaluation).\nfn quote_data(f: &Form) -> V {\n    if let Some(v) = literal(f) {\n        return v;\n    }\n    match &f.k {\n        K::Sym(s) => rt::sym(s),\n        K::List(xs) => rt::listv(xs.iter().map(quote_data).collect()),\n        K::Vector(xs) => rt::vecv(xs.iter().map(quote_data).collect()),\n        K::Set(xs) => rt::setv(xs.iter().map(quote_data).collect()),\n        K::Map(xs) => rt::mapv(xs.iter().map(quote_data).collect()),\n        K::Quote(x) => rt::listv(vec![rt::sym(\"quote\"), quote_data(x)]),\n        K::Deref(x) => rt::listv(vec![rt::sym(\"deref\"), quote_data(x)]),\n        K::SyntaxQuote(x) => rt::listv(vec![rt::sym(\"syntax-quote\"), quote_data(x)]),\n        K::Unquote(x) => rt::listv(vec![rt::sym(\"unquote\"), quote_data(x)]),\n        K::UnquoteSplice(x) => rt::listv(vec![rt::sym(\"unquote-splicing\"), quote_data(x)]),\n        K::FnLit(body) => quote_data(&crate::syntax::fn_literal_form(f, body)),\n        _ => rt::s(\"?\"),\n    }\n}\n\n/// A value returned by a macro, back into a form.\nfn value_to_form(v: &V, line: usize, column: usize) -> R<Form> {\n    let k = match v {\n        V::Nil => K::Nil,\n        V::Bool(b) => K::Bool(*b),\n        V::Int(i) => K::Int(*i),\n        V::Float(x) => K::Float(*x),\n        V::Char(c) => K::Char(*c),\n        V::Str(s) => K::Str(s.to_string()),\n        V::Kw(k) => K::Kw(k.to_string()),\n        V::Sym(s) => K::Sym(s.to_string()),\n        V::List(xs) => K::List(seq_to_forms(xs, line, column)?),\n        V::Vector(xs) => K::Vector(seq_to_forms(xs, line, column)?),\n        V::Set(xs) => K::Set(seq_to_forms(xs, line, column)?),\n        V::Map(pairs) => {\n            let mut out = Vec::new();\n            for (k, v) in pairs.iter() {\n                out.push(value_to_form(k, line, column)?);\n                out.push(value_to_form(v, line, column)?);\n            }\n            K::Map(out)\n        }\n        other => return Err(format!(\"line {}: macro returned a non-data value: {}\", line, rt::pr(other, true))),\n    };\n    Ok(Form { k, line, column })\n}\n\nfn seq_to_forms(xs: &[V], line: usize, column: usize) -> R<Vec<Form>> {\n    xs.iter().map(|x| value_to_form(x, line, column)).collect()\n}\n\n/// `(fn name? ...)` arities: an optional docstring/attr-map, then either one\n/// parameter vector and body, or several `([params] body...)` clauses.\nfn parse_arities(f: &Form, tail: &[Form]) -> R<Vec<Arity>> {\n    let mut tail = tail;\n    if tail.len() > 1 && matches!(tail[0].k, K::Str(_)) {\n        tail = &tail[1..];\n    }\n    if tail.len() > 1 && matches!(tail[0].k, K::Map(_)) {\n        tail = &tail[1..];\n    }\n    match tail.first().map(|x| &x.k) {\n        Some(K::Vector(params)) => Ok(vec![(params.clone(), tail[1..].to_vec())]),\n        Some(K::List(_)) => {\n            let mut out = Vec::new();\n            for clause in tail {\n                match &clause.k {\n                    K::List(parts) => match parts.first().map(|x| &x.k) {\n                        Some(K::Vector(params)) => out.push((params.clone(), parts[1..].to_vec())),\n                        _ => return Err(format!(\"line {}: arity clause needs a parameter vector\", clause.line)),\n                    },\n                    _ => return Err(format!(\"line {}: expected an arity clause\", clause.line)),\n                }\n            }\n            Ok(out)\n        }\n        _ => Err(format!(\"line {}: function needs a parameter vector\", f.line)),\n    }\n}\n\nfn lookup(name: &str, env: &Env) -> R<V> {\n    if let Some((_, v)) = env.iter().rev().find(|(n, _)| n == name) {\n        return Ok(v.clone());\n    }\n    if let Some(v) = GLOBALS.with(|g| g.borrow().get(name).cloned()) {\n        return Ok(v);\n    }\n    if name == \"gensym\" {\n        return Ok(rt::fnv(|a: &[V]| {\n            let prefix = if a.is_empty() { \"G\".to_string() } else { rt::disp(&a[0]) };\n            rt::sym(&gensym(&prefix))\n        }));\n    }\n    let munged = crate::syntax::munge(name);\n    let core = match name.split_once('/') {\n        Some((ns, n)) => {\n            let prefix = match ns {\n                \"str\" | \"clojure.string\" | \"cljd.string\" => \"str_\",\n                \"math\" => \"math_\",\n                _ => return Err(format!(\"unable to resolve symbol '{}'\", name)),\n            };\n            rt::core_fn(&format!(\"{}{}\", prefix, crate::syntax::munge(n)))\n        }\n        None => rt::core_fn(&format!(\"c_{}\", munged)),\n    };\n    match core {\n        Some(f) => Ok(rt::fnv(f)),\n        None => Err(format!(\"unable to resolve symbol '{}' in macro code\", name)),\n    }\n}\n\n/// Evaluates a form in a macro body.\npub fn eval(f: &Form, env: &Env) -> R<V> {\n    if let Some(v) = literal(f) {\n        return Ok(v);\n    }\n    match &f.k {\n        K::Sym(name) => lookup(name, env),\n        K::Vector(xs) => Ok(rt::vecv(eval_all(xs, env)?)),\n        K::Set(xs) => Ok(rt::setv(eval_all(xs, env)?)),\n        K::Map(xs) => Ok(rt::mapv(eval_all(xs, env)?)),\n        K::Quote(x) => Ok(quote_data(x)),\n        K::SyntaxQuote(x) => syntax_quote(x, env, &mut HashMap::new()),\n        K::Unquote(_) | K::UnquoteSplice(_) => {\n            Err(format!(\"line {}: unquote outside syntax-quote\", f.line))\n        }\n        K::FnLit(body) => eval(&crate::syntax::fn_literal_form(f, body), env),\n        K::Deref(_) => Err(format!(\"line {}: deref is not supported in macro code\", f.line)),\n        K::List(xs) => eval_list(f, xs, env),\n        _ => Err(format!(\"line {}: unsupported form in macro code\", f.line)),\n    }\n}\n\nfn eval_all(xs: &[Form], env: &Env) -> R<Vec<V>> {\n    xs.iter().map(|x| eval(x, env)).collect()\n}\n\nfn eval_list(f: &Form, xs: &[Form], env: &Env) -> R<V> {\n    if xs.is_empty() {\n        return Ok(rt::listv(Vec::new()));\n    }\n    let head = sym_name(&xs[0]);\n    let args = &xs[1..];\n    if let Some(name) = head {\n        let shadowed = env.iter().any(|(n, _)| n == name);\n        if !shadowed {\n            match name {\n                \"quote\" => return Ok(quote_data(&args[0])),\n                \"if\" => {\n                    let test = eval(&args[0], env)?;\n                    let branch = if rt::truthy(&test) { args.get(1) } else { args.get(2) };\n                    return match branch {\n                        Some(b) => eval(b, env),\n                        None => Ok(V::Nil),\n                    };\n                }\n                \"do\" => return do_forms(args, env),\n                \"let\" | \"let*\" => {\n                    let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {\n                        return Err(format!(\"line {}: let needs a binding vector\", f.line));\n                    };\n                    let mut e2 = env.clone();\n                    for pair in bs.chunks(2) {\n                        let v = eval(&pair[1], &e2)?;\n                        bind(&pair[0], v, &mut e2)?;\n                    }\n                    return do_forms(&args[1..], &e2);\n                }\n                \"fn\" | \"fn*\" => {\n                    let arities = parse_arities(f, args)?;\n                    return Ok(make_fn(arities, env.clone()));\n                }\n                \"when\" => {\n                    let test = eval(&args[0], env)?;\n                    return if rt::truthy(&test) { do_forms(&args[1..], env) } else { Ok(V::Nil) };\n                }\n                \"and\" => {\n                    let mut last = V::Bool(true);\n                    for a in args {\n                        last = eval(a, env)?;\n                        if !rt::truthy(&last) {\n                            return Ok(last);\n                        }\n                    }\n                    return Ok(last);\n                }\n                \"or\" => {\n                    for a in args {\n                        let v = eval(a, env)?;\n                        if rt::truthy(&v) {\n                            return Ok(v);\n                        }\n                    }\n                    return Ok(V::Nil);\n                }\n                \"cond\" => {\n                    let mut i = 0;\n                    while i + 1 < args.len() {\n                        if rt::truthy(&eval(&args[i], env)?) {\n                            return eval(&args[i + 1], env);\n                        }\n                        i += 2;\n                    }\n                    return Ok(V::Nil);\n                }\n                _ => {}\n            }\n        }\n    }\n    // A macro used inside macro code: expand, then evaluate the result.\n    if let Some(name) = head {\n        if let Some(m) = MACROS.with(|m| m.borrow().get(name).cloned()) {\n            let argv: Vec<V> = args.iter().map(quote_data).collect();\n            let out = call_catching(&m, &argv, f.line, name)?;\n            let expanded = value_to_form(&out, f.line, f.column)?;\n            return eval(&expanded, env);\n        }\n    }\n    let callee = eval(&xs[0], env)?;\n    let argv = eval_all(args, env)?;\n    call_catching(&callee, &argv, f.line, head.unwrap_or(\"call\"))\n}\n\nfn call_catching(callee: &V, argv: &[V], line: usize, what: &str) -> R<V> {\n    let callee = callee.clone();\n    let argv = argv.to_vec();\n    rt::catch_clj(move || rt::call(&callee, &argv))\n        .map_err(|ex| format!(\"line {}: error in '{}': {}\", line, what, rt::disp(&ex)))\n}\n\nfn do_forms(forms: &[Form], env: &Env) -> R<V> {\n    let mut last = V::Nil;\n    for f in forms {\n        last = eval(f, env)?;\n    }\n    Ok(last)\n}\n\n/// Binds a destructuring pattern in a macro body.\nfn bind(pat: &Form, v: V, env: &mut Env) -> R<()> {\n    match &pat.k {\n        K::Sym(n) if n == \"_\" => Ok(()),\n        K::Sym(n) => {\n            env.push((n.clone(), v));\n            Ok(())\n        }\n        K::Vector(pats) => {\n            let mut i = 0;\n            while i < pats.len() {\n                if sym_name(&pats[i]) == Some(\"&\") {\n                    let Some(rest) = pats.get(i + 1) else {\n                        return Err(format!(\"line {}: '&' needs a binding\", pat.line));\n                    };\n                    bind(rest, rt::drop_seq(&v, i), env)?;\n                    break;\n                }\n                bind(&pats[i], rt::nth_nil(&v, i), env)?;\n                i += 1;\n            }\n            Ok(())\n        }\n        K::Map(pairs) => {\n            for pair in pairs.chunks(2) {\n                match &pair[0].k {\n                    K::Kw(k) if k == \"keys\" => {\n                        let K::Vector(names) = &pair[1].k else {\n                            return Err(format!(\"line {}: :keys needs a vector\", pat.line));\n                        };\n                        for n in names {\n                            let Some(name) = sym_name(n) else {\n                                return Err(format!(\"line {}: :keys entries must be symbols\", n.line));\n                            };\n                            let val = rt::c_get(&[v.clone(), rt::kw(name)]);\n                            env.push((name.to_string(), val));\n                        }\n                    }\n                    K::Kw(k) if k == \"or\" => {}\n                    _ => return Err(format!(\"line {}: unsupported map destructuring in macro code\", pat.line)),\n                }\n            }\n            Ok(())\n        }\n        _ => Err(format!(\"line {}: unsupported binding in macro code\", pat.line)),\n    }\n}\n\n/// A closure value for `(fn ...)` in macro code.\nfn make_fn(arities: Vec<Arity>, env: Env) -> V {\n    rt::fnv(move |args: &[V]| -> V {\n        for (params, body) in &arities {\n            let amp = params.iter().position(|p| sym_name(p) == Some(\"&\"));\n            let fixed = amp.unwrap_or(params.len());\n            let ok = match amp {\n                Some(_) => args.len() >= fixed,\n                None => args.len() == fixed,\n            };\n            if !ok {\n                continue;\n            }\n            let mut e = env.clone();\n            let mut bound: Result<(), String> = Ok(());\n            for (i, p) in params[..fixed].iter().enumerate() {\n                if let Err(e2) = bind(p, args[i].clone(), &mut e) {\n                    bound = Err(e2);\n                }\n            }\n            if let Some(i) = amp {\n                if let Some(rest) = params.get(i + 1) {\n                    if let Err(e2) = bind(rest, rt::rest_seq(&args[fixed..]), &mut e) {\n                        bound = Err(e2);\n                    }\n                }\n            }\n            if let Err(msg) = bound {\n                rt::throw_val(rt::s(&msg));\n            }\n            let mut last = V::Nil;\n            for b in body {\n                last = eval(b, &e).unwrap_or_else(|msg| rt::throw_val(rt::s(&msg)));\n            }\n            return last;\n        }\n        rt::throw_val(rt::s(\"Wrong number of args to macro function\"))\n    })\n}\n\n/// Syntax-quote: quoted data with ~ and ~@ evaluated and `x#` renamed.\nfn syntax_quote(f: &Form, env: &Env, gs: &mut HashMap<String, String>) -> R<V> {\n    match &f.k {\n        K::Unquote(x) => eval(x, env),\n        K::UnquoteSplice(_) => Err(format!(\"line {}: ~@ must be inside a list or vector\", f.line)),\n        K::List(xs) => Ok(rt::listv(sq_items(xs, env, gs)?)),\n        K::Vector(xs) => Ok(rt::vecv(sq_items(xs, env, gs)?)),\n        K::Set(xs) => Ok(rt::setv(sq_items(xs, env, gs)?)),\n        K::Map(xs) => Ok(rt::mapv(sq_items(xs, env, gs)?)),\n        K::Sym(n) if n.len() > 1 && n.ends_with('#') => {\n            let base = n.trim_end_matches('#').to_string();\n            let name = gs\n                .entry(n.clone())\n                .or_insert_with(|| gensym(&base))\n                .clone();\n            Ok(rt::sym(&name))\n        }\n        K::Sym(n) => Ok(rt::sym(n)),\n        K::Quote(x) => Ok(rt::listv(vec![rt::sym(\"quote\"), syntax_quote(x, env, gs)?])),\n        _ => Ok(quote_data(f)),\n    }\n}\n\nfn sq_items(xs: &[Form], env: &Env, gs: &mut HashMap<String, String>) -> R<Vec<V>> {\n    let mut out = Vec::new();\n    for x in xs {\n        match &x.k {\n            K::UnquoteSplice(inner) => {\n                let v = eval(inner, env)?;\n                out.extend(rt::items(&v));\n            }\n            _ => out.push(syntax_quote(x, env, gs)?),\n        }\n    }\n    Ok(out)\n}\n\n/// Registers the macros and helper functions of one namespace's forms.\n/// `prefix` is the alias (e.g. \"m\") under which macros are also reachable.\nfn register(forms: &[Form], alias: Option<&str>) -> R<()> {\n    for f in forms {\n        let K::List(xs) = &f.k else { continue };\n        let head = xs.first().and_then(sym_name);\n        match head {\n            Some(\"defmacro\") => {\n                let Some(name) = xs.get(1).and_then(sym_name) else {\n                    return Err(format!(\"line {}: defmacro needs a name\", f.line));\n                };\n                let arities = parse_arities(f, &xs[2..])?;\n                let m = make_fn(arities, Vec::new());\n                MACROS.with(|mm| {\n                    let mut mm = mm.borrow_mut();\n                    mm.insert(name.to_string(), m.clone());\n                    if let Some(a) = alias {\n                        mm.insert(format!(\"{}/{}\", a, name), m);\n                    }\n                });\n            }\n            Some(\"defn\") | Some(\"defn-\") => {\n                let Some(name) = xs.get(1).and_then(sym_name) else { continue };\n                let arities = parse_arities(f, &xs[2..])?;\n                let g = make_fn(arities, Vec::new());\n                GLOBALS.with(|gl| gl.borrow_mut().insert(name.to_string(), g.clone()));\n                if let Some(a) = alias {\n                    GLOBALS.with(|gl| gl.borrow_mut().insert(format!(\"{}/{}\", a, name), g));\n                }\n            }\n            _ => {}\n        }\n    }\n    Ok(())\n}\n\n/// Expands macro calls in one form, recursively.\nfn expand(f: &Form) -> R<Form> {\n    let k = match &f.k {\n        K::List(xs) => {\n            if let Some(name) = xs.first().and_then(sym_name) {\n                if name == \"quote\" {\n                    return Ok(f.clone());\n                }\n                if let Some(m) = MACROS.with(|mm| mm.borrow().get(name).cloned()) {\n                    let argv: Vec<V> = xs[1..].iter().map(quote_data).collect();\n                    let out = call_catching(&m, &argv, f.line, name)?;\n                    let expanded = value_to_form(&out, f.line, f.column)?;\n                    return expand(&expanded);\n                }\n            }\n            K::List(expand_all(xs)?)\n        }\n        K::Vector(xs) => K::Vector(expand_all(xs)?),\n        K::Set(xs) => K::Set(expand_all(xs)?),\n        K::Map(xs) => K::Map(expand_all(xs)?),\n        K::FnLit(body) => K::FnLit(expand_all(body)?),\n        K::Deref(x) => K::Deref(Box::new(expand(x)?)),\n        _ => return Ok(f.clone()),\n    };\n    Ok(Form { k, line: f.line, column: f.column })\n}\n\nfn expand_all(xs: &[Form]) -> R<Vec<Form>> {\n    xs.iter().map(expand).collect()\n}\n\n/// Loads the macros and helper functions of a required namespace from\n/// `<base>/<ns path>.clj` (or `.cljd`). Only definitions are loaded; the\n/// namespace's code is not emitted.\nfn load_namespace(lib: &str, base: &Path, alias: Option<&str>) -> R<()> {\n    let rel = lib.replace('.', \"/\").replace('-', \"_\");\n    for ext in [\"clj\", \"cljd\", \"cljc\"] {\n        let path = base.join(format!(\"{}.{}\", rel, ext));\n        if let Ok(src) = std::fs::read_to_string(&path) {\n            let mut reader = crate::reader::Reader::new(&src);\n            let mut forms = Vec::new();\n            while let Some(f) = reader.next_form()? {\n                forms.push(f);\n            }\n            return register(&forms, alias);\n        }\n    }\n    Ok(())\n}\n\n/// Registers every definition and macro, then expands macro calls in the\n/// program. `defmacro` forms are removed from the result.\npub fn expand_program(forms: Vec<Form>, base_dir: &Path) -> R<Vec<Form>> {\n    GLOBALS.with(|g| g.borrow_mut().clear());\n    MACROS.with(|m| m.borrow_mut().clear());\n    GENSYM_N.with(|n| n.set(0));\n\n    // Required namespaces: macros are loaded for any namespace that has a\n    // source file next to the input. Plain .cljd libraries are not linked.\n    for f in &forms {\n        let K::List(xs) = &f.k else { continue };\n        if xs.first().and_then(sym_name) != Some(\"ns\") {\n            continue;\n        }\n        for clause in xs.iter().skip(2) {\n            let K::List(parts) = &clause.k else { continue };\n            if !matches!(parts.first().map(|p| &p.k), Some(K::Kw(k)) if k == \"require\") {\n                continue;\n            }\n            for spec in parts.iter().skip(1) {\n                let (lib, rest): (String, &[Form]) = match &spec.k {\n                    K::Vector(v) => match v.first().map(|x| &x.k) {\n                        Some(K::Sym(s)) => (s.clone(), &v[1..]),\n                        _ => continue,\n                    },\n                    K::Sym(s) => (s.clone(), &[]),\n                    _ => continue,\n                };\n                if lib.starts_with(\"dart:\") || lib.starts_with(\"clojure.\") || lib.starts_with(\"cljd.\") {\n                    continue;\n                }\n                let mut alias = None;\n                let mut i = 0;\n                while i + 1 < rest.len() {\n                    if let K::Kw(k) = &rest[i].k {\n                        if k == \"as\" {\n                            alias = sym_name(&rest[i + 1]).map(|s| s.to_string());\n                        }\n                    }\n                    i += 1;\n                }\n                load_namespace(&lib, base_dir, alias.as_deref())?;\n            }\n        }\n    }\n\n    register(&forms, None)?;\n\n    let mut out = Vec::new();\n    for f in &forms {\n        if let K::List(xs) = &f.k {\n            if xs.first().and_then(sym_name) == Some(\"defmacro\") {\n                continue;\n            }\n        }\n        out.push(expand(f)?);\n    }\n    Ok(out)\n}\n\n}\n")
(def rt-fns #{"c__" "c__EQ" "c__GT" "c__GT_EQ" "c__LT" "c__LT_EQ" "c__PL" "c__SL" "c__ST" "c_abs" "c_apply" "c_argv" "c_assoc" "c_assoc_B" "c_assoc_in" "c_atom" "c_boolean" "c_char_code" "c_char_from_code" "c_chars" "c_cljd_repl" "c_coll_Q" "c_comp" "c_complement" "c_concat" "c_conj" "c_conj_B" "c_cons" "c_constantly" "c_contains_Q" "c_count" "c_dec" "c_deref" "c_disj" "c_dissoc" "c_dissoc_B" "c_distinct" "c_drop" "c_drop_while" "c_empty" "c_empty_Q" "c_eprintln" "c_even_Q" "c_every_Q" "c_exit" "c_expand_macros" "c_false_Q" "c_filter" "c_first" "c_flatten" "c_fn_Q" "c_frequencies" "c_get" "c_get_in" "c_group_by" "c_hash" "c_hash_map" "c_hash_set" "c_identity" "c_inc" "c_int_Q" "c_integer_Q" "c_into" "c_juxt" "c_keep" "c_keep_indexed" "c_keys" "c_keyword" "c_keyword_Q" "c_last" "c_list" "c_list_Q" "c_map" "c_map_Q" "c_map_indexed" "c_mapcat" "c_mapv" "c_max" "c_merge" "c_min" "c_mod" "c_name" "c_neg_Q" "c_next" "c_nil_Q" "c_not" "c_not_EQ" "c_nth" "c_number_Q" "c_odd_Q" "c_parse_hex" "c_parse_number" "c_partial" "c_partition" "c_partition_by" "c_persistent_B" "c_pos_Q" "c_pr_str" "c_print" "c_println" "c_prn" "c_quot" "c_range" "c_reduce" "c_rem" "c_remove" "c_reset_B" "c_rest" "c_reverse" "c_rust_char" "c_rust_float" "c_rust_hex" "c_rust_str" "c_second" "c_seq" "c_seq_Q" "c_set" "c_set_Q" "c_slurp" "c_some" "c_some_Q" "c_sort" "c_sort_by" "c_spit" "c_stdin_slurp" "c_str" "c_string_Q" "c_subs" "c_swap_B" "c_symbol_Q" "c_take" "c_take_while" "c_transient" "c_true_Q" "c_update" "c_update_in" "c_vals" "c_vec" "c_vector" "c_vector_Q" "c_volatile_B" "c_vreset_B" "c_vswap_B" "c_write_rust" "c_zero_Q" "c_zipmap" "math_cos" "math_max" "math_min" "math_pow" "math_sin" "math_sqrt" "str_blank_Q" "str_ends_with_Q" "str_includes_Q" "str_join" "str_lower_case" "str_replace" "str_split" "str_starts_with_Q" "str_trim" "str_upper_case"})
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
  (atom {:defs {} :aliases {} :refers {} :counter 0}))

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
      (str "thread_local! {\n    static d_" (cf-munge name) ": V = " code ";\n}\n"))))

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
        :var (str "d_" (cf-munge name) ".with(|v| v.clone())")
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
          :var (str "call(&d_" (cf-munge name) ".with(|v| v.clone()), &[" argv "])")
          (if-let [r (get (:refers @st) name)]
            (str r "(&[" argv "])")
            (if (str/includes? name "/")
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
      (loop [ps (:params target) ts (second r) code (first r)]
        (if (empty? ps)
          (str code "continue " (:label target) "; }")
          (recur (rest ps) (rest ts)
                 (str code (first ps) " = " (first ts) "; ")))))))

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

(defn cf-try-form [st f args env]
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
        (str code0 code1 code2 code3)))))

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
       "#![allow(dead_code, unused_variables, unused_mut, unused_imports, unused_parens, non_snake_case, non_upper_case_globals, unreachable_code, unused_assignments, unused_labels, unused_braces)]\n\n"))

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
               (contains? #{"def" "defonce" "defn" "defn-" "defmacro"} head)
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
