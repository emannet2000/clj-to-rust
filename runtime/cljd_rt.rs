// ---------------------------------------------------------------------------
// cljd2rust runtime. This file is embedded verbatim at the top of every
// generated program, so it must not refer to anything outside itself.
// Functions named c_*, str_* and math_* are the callable core library; the
// transpiler discovers them by scanning this file (see build.rs).
// ---------------------------------------------------------------------------

use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::io::Write;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;

#[derive(Clone)]
pub enum V {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Char(char),
    Str(Rc<str>),
    Kw(Rc<str>),
    Sym(Rc<str>),
    Vector(Rc<Vec<V>>),
    List(Rc<Vec<V>>),
    Map(Rc<Vec<(V, V)>>),
    Set(Rc<Vec<V>>),
    Fn(Rc<dyn Fn(&[V]) -> V>),
    Atom(Rc<RefCell<V>>),
}

// ---- exceptions -----------------------------------------------------------
// A thrown value is parked in CUR_EX and unwinds with a unit marker, because
// panic payloads must be Send and V is not.

pub struct CljThrow;

thread_local! {
    static CUR_EX: RefCell<Option<V>> = RefCell::new(None);
}

pub fn throw_val(v: V) -> ! {
    CUR_EX.with(|c| *c.borrow_mut() = Some(v));
    panic::panic_any(CljThrow)
}

fn take_ex() -> V {
    CUR_EX.with(|c| c.borrow_mut().take()).unwrap_or(V::Nil)
}

fn fail(msg: &str) -> ! {
    throw_val(V::Str(Rc::from(msg)))
}

pub fn catch_clj<F: FnOnce() -> V>(f: F) -> Result<V, V> {
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Ok(v),
        Err(p) => {
            if p.is::<CljThrow>() {
                Err(take_ex())
            } else {
                panic::resume_unwind(p)
            }
        }
    }
}

// ---- constructors ---------------------------------------------------------

pub fn s(x: &str) -> V {
    V::Str(Rc::from(x))
}

pub fn kw(x: &str) -> V {
    V::Kw(Rc::from(x))
}

pub fn sym(x: &str) -> V {
    V::Sym(Rc::from(x))
}

pub fn vecv(xs: Vec<V>) -> V {
    V::Vector(Rc::new(xs))
}

pub fn listv(xs: Vec<V>) -> V {
    V::List(Rc::new(xs))
}

pub fn setv(xs: Vec<V>) -> V {
    let mut out: Vec<V> = Vec::new();
    for x in xs {
        if !out.iter().any(|y| eq(&x, y)) {
            out.push(x);
        }
    }
    V::Set(Rc::new(out))
}

// Flat key/value list, later keys win.
pub fn mapv(xs: Vec<V>) -> V {
    let mut out: Vec<(V, V)> = Vec::new();
    let mut it = xs.into_iter();
    while let Some(k) = it.next() {
        let v = it.next().unwrap_or_else(|| fail("No value supplied for key"));
        match out.iter().position(|(kk, _)| eq(kk, &k)) {
            Some(i) => out[i].1 = v,
            None => out.push((k, v)),
        }
    }
    V::Map(Rc::new(out))
}

pub fn fnv<F: Fn(&[V]) -> V + 'static>(f: F) -> V {
    V::Fn(Rc::new(f))
}

// ---- predicates and conversions -------------------------------------------

pub fn truthy(v: &V) -> bool {
    !matches!(v, V::Nil | V::Bool(false))
}

pub fn eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Nil, V::Nil) => true,
        (V::Bool(x), V::Bool(y)) => x == y,
        (V::Int(x), V::Int(y)) => x == y,
        (V::Int(_), V::Float(_)) | (V::Float(_), V::Int(_)) | (V::Float(_), V::Float(_)) => {
            num(a) == num(b)
        }
        (V::Char(x), V::Char(y)) => x == y,
        (V::Str(x), V::Str(y)) => x == y,
        (V::Kw(x), V::Kw(y)) => x == y,
        (V::Sym(x), V::Sym(y)) => x == y,
        (V::Vector(x), V::Vector(y))
        | (V::List(x), V::List(y))
        | (V::Vector(x), V::List(y))
        | (V::List(x), V::Vector(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| eq(p, q))
        }
        (V::Set(x), V::Set(y)) => {
            x.len() == y.len() && x.iter().all(|p| y.iter().any(|q| eq(p, q)))
        }
        (V::Map(x), V::Map(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.iter().any(|(k2, v2)| eq(k, k2) && eq(v, v2)))
        }
        (V::Fn(x), V::Fn(y)) => Rc::ptr_eq(x, y),
        (V::Atom(x), V::Atom(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

pub fn num(v: &V) -> f64 {
    match v {
        V::Int(i) => *i as f64,
        V::Float(f) => *f,
        _ => fail("Not a number"),
    }
}

fn to_i64(v: &V) -> i64 {
    match v {
        V::Int(i) => *i,
        V::Float(f) => *f as i64,
        _ => fail("Not an integer"),
    }
}

// Seq view: borrowed for vectors/lists/sets, materialized otherwise.
fn seq_cow(v: &V) -> Cow<'_, [V]> {
    match v {
        V::Nil => Cow::Owned(Vec::new()),
        V::Vector(x) | V::List(x) | V::Set(x) => Cow::Borrowed(&x[..]),
        V::Map(m) => Cow::Owned(
            m.iter()
                .map(|(k, v)| vecv(vec![k.clone(), v.clone()]))
                .collect(),
        ),
        V::Str(s) => Cow::Owned(s.chars().map(V::Char).collect()),
        _ => fail("Don't know how to create ISeq from value"),
    }
}

pub fn items(v: &V) -> Vec<V> {
    seq_cow(v).into_owned()
}

// Clojure's `rest` on a slice: nil when nothing is left (destructuring).
pub fn rest_seq(xs: &[V]) -> V {
    if xs.is_empty() {
        V::Nil
    } else {
        listv(xs.to_vec())
    }
}

// Used by vector destructuring: nth, or nil when out of range.
pub fn nth_nil(v: &V, i: usize) -> V {
    let xs = seq_cow(v);
    xs.get(i).cloned().unwrap_or(V::Nil)
}

// Used by vector destructuring: the rest of a seq from index i, or nil.
pub fn drop_seq(v: &V, i: usize) -> V {
    let xs = seq_cow(v);
    rest_seq(if i < xs.len() { &xs[i..] } else { &[] })
}

// ---- printing -------------------------------------------------------------

pub fn pr(v: &V, readably: bool) -> String {
    match v {
        V::Nil => "nil".to_string(),
        V::Bool(b) => b.to_string(),
        V::Int(i) => i.to_string(),
        V::Float(f) => format!("{:?}", f),
        V::Char(c) => {
            if readably {
                format!("\\{}", c)
            } else {
                c.to_string()
            }
        }
        V::Str(s) => {
            if readably {
                let mut out = String::from("\"");
                for c in s.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\t' => out.push_str("\\t"),
                        '\r' => out.push_str("\\r"),
                        _ => out.push(c),
                    }
                }
                out.push('"');
                out
            } else {
                s.to_string()
            }
        }
        V::Kw(k) => format!(":{}", k),
        V::Sym(k) => k.to_string(),
        // Elements of a collection always print readably (strings quoted).
        V::Vector(xs) => format!("[{}]", join_pr(xs, true, " ")),
        V::List(xs) => format!("({})", join_pr(xs, true, " ")),
        V::Set(xs) => format!("#{{{}}}", join_pr(xs, true, " ")),
        V::Map(m) => {
            let parts: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{} {}", pr(k, true), pr(v, true)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        V::Fn(_) => "#object[fn]".to_string(),
        V::Atom(a) => format!("#atom[{}]", pr(&a.borrow(), readably)),
    }
}

fn join_pr(xs: &[V], readably: bool, sep: &str) -> String {
    xs.iter()
        .map(|x| pr(x, readably))
        .collect::<Vec<_>>()
        .join(sep)
}

// `str` / print form: strings unquoted, nil empty.
pub fn disp(v: &V) -> String {
    match v {
        V::Nil => String::new(),
        _ => pr(v, false),
    }
}

// ---- invoking values as functions -----------------------------------------

pub fn call(f: &V, args: &[V]) -> V {
    match f {
        V::Fn(g) => (&**g)(args),
        // `(:k m)` and `(:k m default)` look the keyword up in their first
        // argument.
        V::Kw(_) => match args.first() {
            Some(m) => {
                let mut all = vec![m.clone(), f.clone()];
                if let Some(d) = args.get(1) {
                    all.push(d.clone());
                }
                c_get(&all)
            }
            None => V::Nil,
        },
        // `(m k)` / `(v i)`, with an optional default, look the argument up
        // in the collection.
        V::Map(_) | V::Vector(_) => match args.first() {
            Some(k) => {
                let mut all = vec![f.clone(), k.clone()];
                if let Some(d) = args.get(1) {
                    all.push(d.clone());
                }
                c_get(&all)
            }
            None => V::Nil,
        },
        V::Set(_) => {
            if get_in(f, &args[0]).is_some() {
                args[0].clone()
            } else {
                V::Nil
            }
        }
        _ => fail("Value is not callable"),
    }
}

// ---- arithmetic -----------------------------------------------------------

fn arith(a: &V, b: &V, op: char) -> V {
    match (a, b) {
        (V::Int(x), V::Int(y)) => V::Int(match op {
            '+' => x.wrapping_add(*y),
            '-' => x.wrapping_sub(*y),
            _ => x.wrapping_mul(*y),
        }),
        _ => {
            let x = num(a);
            let y = num(b);
            V::Float(match op {
                '+' => x + y,
                '-' => x - y,
                _ => x * y,
            })
        }
    }
}

pub fn c__PL(a: &[V]) -> V {
    a.iter().fold(V::Int(0), |acc, x| arith(&acc, x, '+'))
}

pub fn c__(a: &[V]) -> V {
    if a.len() == 1 {
        return arith(&V::Int(0), &a[0], '-');
    }
    a[1..].iter().fold(a[0].clone(), |acc, x| arith(&acc, x, '-'))
}

pub fn c__ST(a: &[V]) -> V {
    a.iter().fold(V::Int(1), |acc, x| arith(&acc, x, '*'))
}

pub fn c__SL(a: &[V]) -> V {
    let div = |x: &V, y: &V| -> V {
        match (x, y) {
            (V::Int(p), V::Int(q)) => {
                if *q == 0 {
                    fail("Divide by zero")
                } else if p % q == 0 {
                    V::Int(p / q)
                } else {
                    V::Float(*p as f64 / *q as f64)
                }
            }
            _ => V::Float(num(x) / num(y)),
        }
    };
    if a.len() == 1 {
        return div(&V::Int(1), &a[0]);
    }
    a[1..].iter().fold(a[0].clone(), |acc, x| div(&acc, x))
}

pub fn c_inc(a: &[V]) -> V {
    arith(&a[0], &V::Int(1), '+')
}

pub fn c_dec(a: &[V]) -> V {
    arith(&a[0], &V::Int(1), '-')
}

pub fn c_quot(a: &[V]) -> V {
    let q = to_i64(&a[1]);
    if q == 0 {
        fail("Divide by zero")
    }
    V::Int(to_i64(&a[0]) / q)
}

pub fn c_rem(a: &[V]) -> V {
    let q = to_i64(&a[1]);
    if q == 0 {
        fail("Divide by zero")
    }
    V::Int(to_i64(&a[0]) % q)
}

pub fn c_mod(a: &[V]) -> V {
    let q = to_i64(&a[1]);
    if q == 0 {
        fail("Divide by zero")
    }
    V::Int(to_i64(&a[0]).rem_euclid(q))
}

pub fn c_abs(a: &[V]) -> V {
    match &a[0] {
        V::Int(i) => V::Int(i.abs()),
        v => V::Float(num(v).abs()),
    }
}

fn pick(a: &[V], want: Ordering) -> V {
    let mut best = a[0].clone();
    for x in &a[1..] {
        if num(x).partial_cmp(&num(&best)) == Some(want) {
            best = x.clone();
        }
    }
    best
}

pub fn c_max(a: &[V]) -> V {
    pick(a, Ordering::Greater)
}

pub fn c_min(a: &[V]) -> V {
    pick(a, Ordering::Less)
}

pub fn c_zero_Q(a: &[V]) -> V {
    V::Bool(num(&a[0]) == 0.0)
}

pub fn c_pos_Q(a: &[V]) -> V {
    V::Bool(num(&a[0]) > 0.0)
}

pub fn c_neg_Q(a: &[V]) -> V {
    V::Bool(num(&a[0]) < 0.0)
}

pub fn c_even_Q(a: &[V]) -> V {
    V::Bool(to_i64(&a[0]) % 2 == 0)
}

pub fn c_odd_Q(a: &[V]) -> V {
    V::Bool(to_i64(&a[0]) % 2 != 0)
}

// ---- comparison -----------------------------------------------------------

fn compare(a: &V, b: &V) -> Ordering {
    match (a, b) {
        (V::Str(x), V::Str(y)) => x.cmp(y),
        (V::Kw(x), V::Kw(y)) | (V::Sym(x), V::Sym(y)) => x.cmp(y),
        (V::Char(x), V::Char(y)) => x.cmp(y),
        _ => num(a).partial_cmp(&num(b)).unwrap_or(Ordering::Equal),
    }
}

pub fn c__EQ(a: &[V]) -> V {
    V::Bool(a.windows(2).all(|w| eq(&w[0], &w[1])))
}

pub fn c_not_EQ(a: &[V]) -> V {
    V::Bool(!truthy(&c__EQ(a)))
}

fn chain(a: &[V], ok: fn(Ordering) -> bool) -> V {
    V::Bool(a.windows(2).all(|w| ok(compare(&w[0], &w[1]))))
}

pub fn c__LT(a: &[V]) -> V {
    chain(a, |o| o == Ordering::Less)
}

pub fn c__GT(a: &[V]) -> V {
    chain(a, |o| o == Ordering::Greater)
}

pub fn c__LT_EQ(a: &[V]) -> V {
    chain(a, |o| o != Ordering::Greater)
}

pub fn c__GT_EQ(a: &[V]) -> V {
    chain(a, |o| o != Ordering::Less)
}

pub fn c_not(a: &[V]) -> V {
    V::Bool(!truthy(&a[0]))
}

pub fn c_boolean(a: &[V]) -> V {
    V::Bool(truthy(&a[0]))
}

// ---- type predicates ------------------------------------------------------

pub fn c_nil_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Nil))
}

pub fn c_some_Q(a: &[V]) -> V {
    V::Bool(!matches!(a[0], V::Nil))
}

pub fn c_true_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Bool(true)))
}

pub fn c_false_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Bool(false)))
}

pub fn c_number_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(_) | V::Float(_)))
}

pub fn c_integer_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(_)))
}

pub fn c_string_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Str(_)))
}

pub fn c_keyword_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Kw(_)))
}

pub fn c_symbol_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Sym(_)))
}

pub fn c_map_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Map(_)))
}

pub fn c_vector_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Vector(_)))
}

pub fn c_list_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::List(_)))
}

pub fn c_set_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Set(_)))
}

pub fn c_coll_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Vector(_) | V::List(_) | V::Set(_) | V::Map(_)))
}

pub fn c_seq_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::List(_)))
}

pub fn c_fn_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Fn(_)))
}

pub fn c_empty_Q(a: &[V]) -> V {
    V::Bool(seq_cow(&a[0]).is_empty())
}

// ---- printing functions ---------------------------------------------------

pub fn c_str(a: &[V]) -> V {
    V::Str(Rc::from(a.iter().map(disp).collect::<String>()))
}

fn print_joined(a: &[V], readably: bool) -> String {
    a.iter()
        .map(|x| if readably { pr(x, true) } else { disp(x) })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn c_print(a: &[V]) -> V {
    print!("{}", print_joined(a, false));
    V::Nil
}

pub fn c_println(a: &[V]) -> V {
    println!("{}", print_joined(a, false));
    V::Nil
}

pub fn c_pr_str(a: &[V]) -> V {
    s(&print_joined(a, true))
}

pub fn c_prn(a: &[V]) -> V {
    println!("{}", print_joined(a, true));
    V::Nil
}

pub fn c_identity(a: &[V]) -> V {
    a[0].clone()
}

// ---- keywords and names ---------------------------------------------------

pub fn c_keyword(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) | V::Sym(x) | V::Kw(x) => V::Kw(x.clone()),
        _ => fail("keyword expects a string or symbol"),
    }
}

pub fn c_name(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) | V::Sym(x) | V::Kw(x) => {
            let t = x.rsplit('/').next().unwrap_or("");
            s(t)
        }
        _ => fail("name expects a string, symbol or keyword"),
    }
}

// ---- collections ----------------------------------------------------------

pub fn c_vector(a: &[V]) -> V {
    vecv(a.to_vec())
}

pub fn c_vec(a: &[V]) -> V {
    vecv(items(&a[0]))
}

pub fn c_list(a: &[V]) -> V {
    listv(a.to_vec())
}

pub fn c_hash_map(a: &[V]) -> V {
    mapv(a.to_vec())
}

pub fn c_hash_set(a: &[V]) -> V {
    setv(a.to_vec())
}

pub fn c_set(a: &[V]) -> V {
    setv(items(&a[0]))
}

pub fn c_cons(a: &[V]) -> V {
    let mut xs = vec![a[0].clone()];
    xs.extend(items(&a[1]));
    listv(xs)
}

fn get_in(m: &V, k: &V) -> Option<V> {
    match m {
        V::Map(xs) => xs.iter().find(|(kk, _)| eq(kk, k)).map(|(_, v)| v.clone()),
        V::Vector(xs) | V::List(xs) => match k {
            V::Int(i) if *i >= 0 && (*i as usize) < xs.len() => Some(xs[*i as usize].clone()),
            _ => None,
        },
        V::Set(xs) => xs.iter().find(|x| eq(x, k)).cloned(),
        V::Str(st) => match k {
            V::Int(i) if *i >= 0 => st.chars().nth(*i as usize).map(V::Char),
            _ => None,
        },
        _ => None,
    }
}

pub fn c_get(a: &[V]) -> V {
    match get_in(&a[0], &a[1]) {
        Some(v) => v,
        None => a.get(2).cloned().unwrap_or(V::Nil),
    }
}

pub fn c_get_in(a: &[V]) -> V {
    let mut cur = a[0].clone();
    for k in items(&a[1]) {
        match get_in(&cur, &k) {
            Some(v) => cur = v,
            None => return a.get(2).cloned().unwrap_or(V::Nil),
        }
    }
    cur
}

pub fn c_contains_Q(a: &[V]) -> V {
    V::Bool(match &a[0] {
        V::Vector(xs) => matches!(a[1], V::Int(i) if i >= 0 && (i as usize) < xs.len()),
        _ => get_in(&a[0], &a[1]).is_some(),
    })
}

fn map_put(m: &V, k: V, v: V) -> V {
    let mut xs: Vec<(V, V)> = match m {
        V::Map(x) => (**x).clone(),
        V::Nil => Vec::new(),
        _ => fail("assoc expects a map"),
    };
    match xs.iter().position(|(kk, _)| eq(kk, &k)) {
        Some(i) => xs[i].1 = v,
        None => xs.push((k, v)),
    }
    V::Map(Rc::new(xs))
}

pub fn c_assoc(a: &[V]) -> V {
    let mut cur = a[0].clone();
    let mut i = 1;
    while i < a.len() {
        let k = a[i].clone();
        let v = a.get(i + 1).cloned().unwrap_or_else(|| fail("assoc expects key/value pairs"));
        cur = match &cur {
            V::Vector(xs) => {
                let idx = to_i64(&k) as usize;
                let mut ys = (**xs).clone();
                if idx < ys.len() {
                    ys[idx] = v;
                } else if idx == ys.len() {
                    ys.push(v);
                } else {
                    fail("Index out of bounds");
                }
                vecv(ys)
            }
            _ => map_put(&cur, k, v),
        };
        i += 2;
    }
    cur
}

pub fn c_dissoc(a: &[V]) -> V {
    match &a[0] {
        V::Map(xs) => {
            let ys: Vec<(V, V)> = xs
                .iter()
                .filter(|(k, _)| !a[1..].iter().any(|x| eq(k, x)))
                .cloned()
                .collect();
            V::Map(Rc::new(ys))
        }
        other => other.clone(),
    }
}

pub fn c_disj(a: &[V]) -> V {
    match &a[0] {
        V::Set(xs) => {
            let ys: Vec<V> = xs
                .iter()
                .filter(|x| !a[1..].iter().any(|y| eq(x, y)))
                .cloned()
                .collect();
            V::Set(Rc::new(ys))
        }
        other => other.clone(),
    }
}

pub fn c_conj(a: &[V]) -> V {
    let mut cur = a[0].clone();
    for x in &a[1..] {
        cur = match &cur {
            V::Vector(xs) => {
                let mut ys = (**xs).clone();
                ys.push(x.clone());
                vecv(ys)
            }
            V::List(xs) => {
                let mut ys = vec![x.clone()];
                ys.extend(xs.iter().cloned());
                listv(ys)
            }
            V::Set(xs) => {
                if xs.iter().any(|y| eq(y, x)) {
                    cur.clone()
                } else {
                    let mut ys = (**xs).clone();
                    ys.push(x.clone());
                    V::Set(Rc::new(ys))
                }
            }
            V::Map(_) => {
                let kv = items(x);
                map_put(&cur, kv[0].clone(), kv[1].clone())
            }
            V::Nil => listv(vec![x.clone()]),
            _ => fail("conj expects a collection"),
        };
    }
    cur
}

pub fn c_into(a: &[V]) -> V {
    let mut cur = a[0].clone();
    for x in items(&a[1]) {
        cur = c_conj(&[cur, x]);
    }
    cur
}

pub fn c_count(a: &[V]) -> V {
    V::Int(match &a[0] {
        V::Str(st) => st.chars().count(),
        other => seq_cow(other).len(),
    } as i64)
}

pub fn c_first(a: &[V]) -> V {
    seq_cow(&a[0]).first().cloned().unwrap_or(V::Nil)
}

pub fn c_second(a: &[V]) -> V {
    seq_cow(&a[0]).get(1).cloned().unwrap_or(V::Nil)
}

pub fn c_last(a: &[V]) -> V {
    seq_cow(&a[0]).last().cloned().unwrap_or(V::Nil)
}

pub fn c_rest(a: &[V]) -> V {
    let xs = seq_cow(&a[0]);
    listv(if xs.is_empty() { Vec::new() } else { xs[1..].to_vec() })
}

pub fn c_next(a: &[V]) -> V {
    let xs = seq_cow(&a[0]);
    if xs.len() <= 1 {
        V::Nil
    } else {
        listv(xs[1..].to_vec())
    }
}

pub fn c_nth(a: &[V]) -> V {
    let i = to_i64(&a[1]);
    let xs = seq_cow(&a[0]);
    if i >= 0 && (i as usize) < xs.len() {
        xs[i as usize].clone()
    } else if let Some(d) = a.get(2) {
        d.clone()
    } else {
        fail("Index out of bounds")
    }
}

pub fn c_seq(a: &[V]) -> V {
    let xs = seq_cow(&a[0]);
    if xs.is_empty() {
        V::Nil
    } else {
        listv(xs.into_owned())
    }
}

pub fn c_keys(a: &[V]) -> V {
    match &a[0] {
        V::Map(m) if !m.is_empty() => listv(m.iter().map(|(k, _)| k.clone()).collect()),
        _ => V::Nil,
    }
}

pub fn c_vals(a: &[V]) -> V {
    match &a[0] {
        V::Map(m) if !m.is_empty() => listv(m.iter().map(|(_, v)| v.clone()).collect()),
        _ => V::Nil,
    }
}

pub fn c_merge(a: &[V]) -> V {
    let mut cur = V::Nil;
    for m in a {
        if let V::Nil = m {
            continue;
        }
        cur = match &cur {
            V::Nil => m.clone(),
            _ => {
                let mut acc = cur.clone();
                for (k, v) in items(m).iter().map(|e| {
                    let kv = items(e);
                    (kv[0].clone(), kv[1].clone())
                }) {
                    acc = map_put(&acc, k, v);
                }
                acc
            }
        };
    }
    cur
}

pub fn c_reverse(a: &[V]) -> V {
    let mut xs = items(&a[0]);
    xs.reverse();
    listv(xs)
}

pub fn c_sort(a: &[V]) -> V {
    let mut xs = items(&a[0]);
    xs.sort_by(compare);
    listv(xs)
}

pub fn c_sort_by(a: &[V]) -> V {
    let mut xs = items(&a[1]);
    let mut keyed: Vec<(V, V)> = xs.drain(..).map(|x| (call(&a[0], &[x.clone()]), x)).collect();
    keyed.sort_by(|p, q| compare(&p.0, &q.0));
    listv(keyed.into_iter().map(|(_, x)| x).collect())
}

pub fn c_range(a: &[V]) -> V {
    let (start, end, step) = match a.len() {
        1 => (0, to_i64(&a[0]), 1),
        2 => (to_i64(&a[0]), to_i64(&a[1]), 1),
        _ => (to_i64(&a[0]), to_i64(&a[1]), to_i64(&a[2])),
    };
    let mut out = Vec::new();
    let mut i = start;
    if step > 0 {
        while i < end {
            out.push(V::Int(i));
            i += step;
        }
    } else if step < 0 {
        while i > end {
            out.push(V::Int(i));
            i += step;
        }
    }
    listv(out)
}

pub fn c_map(a: &[V]) -> V {
    if a.len() == 2 {
        return listv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect());
    }
    let cols: Vec<Vec<V>> = a[1..].iter().map(items).collect();
    let n = cols.iter().map(|c| c.len()).min().unwrap_or(0);
    listv(
        (0..n)
            .map(|i| {
                let args: Vec<V> = cols.iter().map(|c| c[i].clone()).collect();
                call(&a[0], &args)
            })
            .collect(),
    )
}

pub fn c_mapv(a: &[V]) -> V {
    vecv(items(&a[1]).iter().map(|x| call(&a[0], &[x.clone()])).collect())
}

pub fn c_filter(a: &[V]) -> V {
    listv(
        items(&a[1])
            .into_iter()
            .filter(|x| truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_remove(a: &[V]) -> V {
    listv(
        items(&a[1])
            .into_iter()
            .filter(|x| !truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_reduce(a: &[V]) -> V {
    let (init, xs) = if a.len() == 2 {
        let xs = items(&a[1]);
        if xs.is_empty() {
            return call(&a[0], &[]);
        }
        (xs[0].clone(), xs[1..].to_vec())
    } else {
        (a[1].clone(), items(&a[2]))
    };
    xs.into_iter().fold(init, |acc, x| call(&a[0], &[acc, x]))
}

pub fn c_take(a: &[V]) -> V {
    let n = to_i64(&a[0]).max(0) as usize;
    listv(items(&a[1]).into_iter().take(n).collect())
}

pub fn c_drop(a: &[V]) -> V {
    let n = to_i64(&a[0]).max(0) as usize;
    listv(items(&a[1]).into_iter().skip(n).collect())
}

pub fn c_concat(a: &[V]) -> V {
    let mut out = Vec::new();
    for c in a {
        out.extend(items(c));
    }
    listv(out)
}

pub fn c_apply(a: &[V]) -> V {
    let mut args: Vec<V> = a[1..a.len() - 1].to_vec();
    args.extend(items(&a[a.len() - 1]));
    call(&a[0], &args)
}

pub fn c_some(a: &[V]) -> V {
    for x in items(&a[1]) {
        let r = call(&a[0], &[x]);
        if truthy(&r) {
            return r;
        }
    }
    V::Nil
}

pub fn c_every_Q(a: &[V]) -> V {
    V::Bool(items(&a[1]).into_iter().all(|x| truthy(&call(&a[0], &[x]))))
}

pub fn c_partial(a: &[V]) -> V {
    let f = a[0].clone();
    let bound: Vec<V> = a[1..].to_vec();
    fnv(move |xs: &[V]| {
        let mut all = bound.clone();
        all.extend_from_slice(xs);
        call(&f, &all)
    })
}

pub fn c_comp(a: &[V]) -> V {
    let fs: Vec<V> = a.to_vec();
    fnv(move |xs: &[V]| {
        let mut acc = if fs.is_empty() {
            xs[0].clone()
        } else {
            call(&fs[fs.len() - 1], xs)
        };
        for f in fs.iter().rev().skip(1) {
            acc = call(f, &[acc]);
        }
        acc
    })
}

// ---- atoms ----------------------------------------------------------------

pub fn c_atom(a: &[V]) -> V {
    V::Atom(Rc::new(RefCell::new(a[0].clone())))
}

pub fn c_deref(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => c.borrow().clone(),
        _ => fail("deref expects an atom"),
    }
}

pub fn c_reset_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => {
            *c.borrow_mut() = a[1].clone();
            a[1].clone()
        }
        _ => fail("reset! expects an atom"),
    }
}

pub fn c_swap_B(a: &[V]) -> V {
    match &a[0] {
        V::Atom(c) => {
            let old = c.borrow().clone();
            let mut args = vec![old];
            args.extend_from_slice(&a[2..]);
            let new = call(&a[1], &args);
            *c.borrow_mut() = new.clone();
            new
        }
        _ => fail("swap! expects an atom"),
    }
}

// ---- strings --------------------------------------------------------------

pub fn str_join(a: &[V]) -> V {
    let (sep, coll) = if a.len() == 1 {
        (String::new(), &a[0])
    } else {
        (disp(&a[0]), &a[1])
    };
    s(&items(coll).iter().map(disp).collect::<Vec<_>>().join(&sep))
}

pub fn str_upper_case(a: &[V]) -> V {
    s(&disp(&a[0]).to_uppercase())
}

pub fn str_lower_case(a: &[V]) -> V {
    s(&disp(&a[0]).to_lowercase())
}

pub fn str_trim(a: &[V]) -> V {
    s(disp(&a[0]).trim())
}

pub fn str_blank_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).trim().is_empty())
}

pub fn str_starts_with_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).starts_with(&disp(&a[1])))
}

pub fn str_ends_with_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).ends_with(&disp(&a[1])))
}

pub fn str_includes_Q(a: &[V]) -> V {
    V::Bool(disp(&a[0]).contains(&disp(&a[1])))
}

pub fn str_split(a: &[V]) -> V {
    let sep = disp(&a[1]);
    listv(disp(&a[0]).split(sep.as_str()).map(s).collect())
}

// ---- dart:math ------------------------------------------------------------

pub fn math_sqrt(a: &[V]) -> V {
    V::Float(num(&a[0]).sqrt())
}

pub fn math_pow(a: &[V]) -> V {
    V::Float(num(&a[0]).powf(num(&a[1])))
}

pub fn math_sin(a: &[V]) -> V {
    V::Float(num(&a[0]).sin())
}

pub fn math_cos(a: &[V]) -> V {
    V::Float(num(&a[0]).cos())
}

pub fn math_max(a: &[V]) -> V {
    V::Float(num(&a[0]).max(num(&a[1])))
}

pub fn math_min(a: &[V]) -> V {
    V::Float(num(&a[0]).min(num(&a[1])))
}


// ---- more core functions --------------------------------------------------

pub fn c_empty(a: &[V]) -> V {
    match &a[0] {
        V::Vector(_) => vecv(Vec::new()),
        V::Map(_) => V::Map(Rc::new(Vec::new())),
        V::Set(_) => V::Set(Rc::new(Vec::new())),
        V::List(_) => listv(Vec::new()),
        V::Str(_) => s(""),
        _ => V::Nil,
    }
}

pub fn c_int_Q(a: &[V]) -> V {
    V::Bool(matches!(a[0], V::Int(_)))
}

fn update_in_rec(m: &V, ks: &[V], f: &V, extra: &[V]) -> V {
    if ks.is_empty() {
        let mut args = vec![m.clone()];
        args.extend_from_slice(extra);
        return call(f, &args);
    }
    let cur = c_get(&[m.clone(), ks[0].clone()]);
    let nv = update_in_rec(&cur, &ks[1..], f, extra);
    c_assoc(&[m.clone(), ks[0].clone(), nv])
}

pub fn c_update(a: &[V]) -> V {
    update_in_rec(&a[0], &a[1..2], &a[2], &a[3..])
}

pub fn c_update_in(a: &[V]) -> V {
    update_in_rec(&a[0], &items(&a[1]), &a[2], &a[3..])
}

fn assoc_in_rec(m: &V, ks: &[V], v: &V) -> V {
    if ks.is_empty() {
        return v.clone();
    }
    let cur = c_get(&[m.clone(), ks[0].clone()]);
    let nv = assoc_in_rec(&cur, &ks[1..], v);
    c_assoc(&[m.clone(), ks[0].clone(), nv])
}

pub fn c_assoc_in(a: &[V]) -> V {
    assoc_in_rec(&a[0], &items(&a[1]), &a[2])
}

fn hash_of(v: &V) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match v {
        V::Vector(xs) | V::List(xs) => {
            "seq".hash(&mut h);
            for x in xs.iter() {
                hash_of(x).hash(&mut h);
            }
        }
        _ => pr(v, true).hash(&mut h),
    }
    h.finish() as i64
}

pub fn c_hash(a: &[V]) -> V {
    V::Int(hash_of(&a[0]))
}

pub fn c_partition_by(a: &[V]) -> V {
    let mut groups: Vec<V> = Vec::new();
    let mut cur: Vec<V> = Vec::new();
    let mut last: Option<V> = None;
    for x in items(&a[1]) {
        let k = call(&a[0], &[x.clone()]);
        if let Some(prev) = &last {
            if !eq(prev, &k) {
                groups.push(listv(std::mem::take(&mut cur)));
            }
        }
        cur.push(x);
        last = Some(k);
    }
    if !cur.is_empty() {
        groups.push(listv(cur));
    }
    listv(groups)
}

pub fn c_keep(a: &[V]) -> V {
    listv(
        items(&a[1])
            .into_iter()
            .map(|x| call(&a[0], &[x]))
            .filter(|r| !matches!(r, V::Nil))
            .collect(),
    )
}


pub fn c_map_indexed(a: &[V]) -> V {
    listv(
        items(&a[1])
            .into_iter()
            .enumerate()
            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))
            .collect(),
    )
}

pub fn c_keep_indexed(a: &[V]) -> V {
    listv(
        items(&a[1])
            .into_iter()
            .enumerate()
            .map(|(i, x)| call(&a[0], &[V::Int(i as i64), x]))
            .filter(|r| !matches!(r, V::Nil))
            .collect(),
    )
}

pub fn c_take_while(a: &[V]) -> V {
    listv(
        items(&a[1])
            .into_iter()
            .take_while(|x| truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_drop_while(a: &[V]) -> V {
    listv(
        items(&a[1])
            .into_iter()
            .skip_while(|x| truthy(&call(&a[0], &[x.clone()])))
            .collect(),
    )
}

pub fn c_mapcat(a: &[V]) -> V {
    let mut out = Vec::new();
    for x in items(&a[1]) {
        out.extend(items(&call(&a[0], &[x])));
    }
    listv(out)
}

pub fn c_juxt(a: &[V]) -> V {
    let fs: Vec<V> = a.to_vec();
    fnv(move |xs: &[V]| vecv(fs.iter().map(|f| call(f, xs)).collect()))
}

pub fn c_complement(a: &[V]) -> V {
    let f = a[0].clone();
    fnv(move |xs: &[V]| V::Bool(!truthy(&call(&f, xs))))
}

pub fn c_constantly(a: &[V]) -> V {
    let v = a[0].clone();
    fnv(move |_xs: &[V]| v.clone())
}

pub fn c_group_by(a: &[V]) -> V {
    let mut out: Vec<(V, V)> = Vec::new();
    for x in items(&a[1]) {
        let k = call(&a[0], &[x.clone()]);
        match out.iter().position(|(kk, _)| eq(kk, &k)) {
            Some(i) => {
                if let V::Vector(xs) = &out[i].1 {
                    let mut ys = (**xs).clone();
                    ys.push(x);
                    out[i].1 = vecv(ys);
                }
            }
            None => out.push((k, vecv(vec![x]))),
        }
    }
    V::Map(Rc::new(out))
}

pub fn c_frequencies(a: &[V]) -> V {
    let mut out: Vec<(V, V)> = Vec::new();
    for x in items(&a[0]) {
        match out.iter().position(|(kk, _)| eq(kk, &x)) {
            Some(i) => {
                let n = to_i64(&out[i].1) + 1;
                out[i].1 = V::Int(n);
            }
            None => out.push((x, V::Int(1))),
        }
    }
    V::Map(Rc::new(out))
}

pub fn c_zipmap(a: &[V]) -> V {
    let ks = items(&a[0]);
    let vs = items(&a[1]);
    let mut out: Vec<(V, V)> = Vec::new();
    for (k, v) in ks.into_iter().zip(vs.into_iter()) {
        out.push((k, v));
    }
    mapv(out.into_iter().flat_map(|(k, v)| vec![k, v]).collect())
}

pub fn c_partition(a: &[V]) -> V {
    let n = to_i64(&a[0]).max(1) as usize;
    let xs = items(&a[1]);
    listv(xs.chunks(n).filter(|c| c.len() == n).map(|c| listv(c.to_vec())).collect())
}


pub fn c_distinct(a: &[V]) -> V {
    let mut out: Vec<V> = Vec::new();
    for x in items(&a[0]) {
        if !out.iter().any(|y| eq(y, &x)) {
            out.push(x);
        }
    }
    listv(out)
}

// Volatiles behave like atoms here (single-threaded runtime).
pub fn c_volatile_B(a: &[V]) -> V {
    c_atom(a)
}

pub fn c_vreset_B(a: &[V]) -> V {
    c_reset_B(a)
}

pub fn c_vswap_B(a: &[V]) -> V {
    c_swap_B(a)
}

// Transients are ordinary values in this runtime: conj!/assoc! return new values.
pub fn c_transient(a: &[V]) -> V {
    a[0].clone()
}

pub fn c_persistent_B(a: &[V]) -> V {
    a[0].clone()
}

pub fn c_conj_B(a: &[V]) -> V {
    c_conj(a)
}

pub fn c_assoc_B(a: &[V]) -> V {
    c_assoc(a)
}

pub fn c_dissoc_B(a: &[V]) -> V {
    c_dissoc(a)
}


fn flatten_into(x: &V, out: &mut Vec<V>) {
    match x {
        V::Vector(_) | V::List(_) => {
            for y in items(x) {
                flatten_into(&y, out);
            }
        }
        _ => out.push(x.clone()),
    }
}

pub fn c_flatten(a: &[V]) -> V {
    let mut out = Vec::new();
    for x in items(&a[0]) {
        flatten_into(&x, &mut out);
    }
    listv(out)
}

// ---- self-hosting helpers -------------------------------------------------
// Used by the self-hosted transpiler (selfhost/). They are ordinary core
// functions, so generated programs can use them too.

pub fn c_slurp(a: &[V]) -> V {
    match &a[0] {
        V::Str(p) => match std::fs::read_to_string(p.as_ref()) {
            Ok(x) => s(&x),
            Err(e) => fail(&format!("{}: {}", p, e)),
        },
        _ => fail("slurp expects a path string"),
    }
}

pub fn c_spit(a: &[V]) -> V {
    match (&a[0], &a[1]) {
        (V::Str(p), v) => {
            let text = match v {
                V::Str(x) => x.to_string(),
                _ => pr(v, false),
            };
            match std::fs::write(p.as_ref(), text) {
                Ok(_) => V::Nil,
                Err(e) => fail(&format!("{}: {}", p, e)),
            }
        }
        _ => fail("spit expects a path and a value"),
    }
}

pub fn c_argv(_a: &[V]) -> V {
    vecv(std::env::args().skip(1).map(|x| s(&x)).collect())
}

pub fn c_stdin_slurp(_a: &[V]) -> V {
    let mut out = String::new();
    match std::io::Read::read_to_string(&mut std::io::stdin(), &mut out) {
        Ok(_) => V::Str(Rc::from(out)),
        Err(e) => fail(&format!("reading stdin: {}", e)),
    }
}

pub fn c_exit(a: &[V]) -> V {
    let code = match a.first() {
        Some(V::Int(i)) => *i as i32,
        _ => 0,
    };
    std::process::exit(code)
}

pub fn c_parse_number(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => {
            if let Ok(i) = x.parse::<i64>() {
                V::Int(i)
            } else if let Ok(f) = x.parse::<f64>() {
                V::Float(f)
            } else {
                V::Nil
            }
        }
        _ => V::Nil,
    }
}

pub fn c_char_from_code(a: &[V]) -> V {
    match &a[0] {
        V::Int(i) => match char::from_u32(*i as u32) {
            Some(c) => s(&c.to_string()),
            None => V::Nil,
        },
        _ => V::Nil,
    }
}

/// Rust `{:?}` for a string, including the surrounding quotes.
pub fn c_rust_str(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => s(&format!("{:?}", x.as_ref())),
        _ => s(""),
    }
}

/// Rust `{:?}` for a char (the value is a one-character string).
pub fn c_rust_char(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => match x.chars().next() {
            Some(c) => s(&format!("{:?}", c)),
            None => s(""),
        },
        _ => s(""),
    }
}

/// Rust `{:?}` for an f64, so generated float literals round-trip.
pub fn c_rust_float(a: &[V]) -> V {
    match &a[0] {
        V::Float(f) => s(&format!("{:?}", f)),
        V::Int(i) => s(&format!("{}.0", i)),
        _ => s(""),
    }
}

pub fn c_rust_hex(a: &[V]) -> V {
    match &a[0] {
        V::Int(i) => s(&format!("{:x}", i)),
        _ => s(""),
    }
}

pub fn c_subs(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => {
            let chars: Vec<char> = x.chars().collect();
            let start = to_i64(&a[1]).max(0) as usize;
            let end = if a.len() > 2 {
                to_i64(&a[2]).max(0) as usize
            } else {
                chars.len()
            };
            let end = end.min(chars.len());
            let start = start.min(end);
            s(&chars[start..end].iter().collect::<String>())
        }
        _ => s(""),
    }
}

/// Characters of a string as one-character strings.
pub fn c_chars(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => vecv(x.chars().map(|c| s(&c.to_string())).collect()),
        _ => vecv(vec![]),
    }
}

pub fn c_eprintln(a: &[V]) -> V {
    eprintln!("{}", print_joined(a, false));
    V::Nil
}

pub fn c_char_code(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => match x.chars().next() {
            Some(c) => V::Int(c as i64),
            None => V::Nil,
        },
        _ => V::Nil,
    }
}

pub fn c_parse_hex(a: &[V]) -> V {
    match &a[0] {
        V::Str(x) => match u32::from_str_radix(x, 16) {
            Ok(n) => V::Int(n as i64),
            Err(_) => V::Nil,
        },
        _ => V::Nil,
    }
}

pub fn str_replace(a: &[V]) -> V {
    match (&a[0], &a[1], &a[2]) {
        (V::Str(s), V::Str(from), V::Str(to)) => {
            V::Str(Rc::from(s.replace(from.as_ref(), to.as_ref())))
        }
        _ => a[0].clone(),
    }
}

// ---- entry point helpers --------------------------------------------------

pub fn run_main(body: fn()) {
    cljd_run_main(body, false);
}

pub fn run_repl_main(body: fn()) {
    cljd_run_main(body, true);
}

fn cljd_run_main(body: fn(), repl: bool) {
    panic::set_hook(Box::new(|info| {
        if info.payload().downcast_ref::<CljThrow>().is_none() {
            eprintln!("{}", info);
        }
    }));
    if let Err(p) = panic::catch_unwind(AssertUnwindSafe(body)) {
        if p.is::<CljThrow>() {
            let _ = std::io::stdout().flush();
            eprintln!("Uncaught exception: {}", pr(&take_ex(), true));
            if repl && std::env::var_os("CLJD2RUST_REPL_REDEFINE").is_none() {
                cljd_commit_repl_state();
            }
            std::process::exit(1);
        }
        panic::resume_unwind(p);
    }
    let _ = std::io::stdout().flush();
    if repl {
        cljd_commit_repl_state();
    }
}

fn cljd_commit_repl_state() {
    if let Err(error) = cljd_save_repl_state() {
        eprintln!("cljd2rust: could not save REPL state: {error}");
        std::process::exit(1);
    }
}

// ---- compiler REPL --------------------------------------------------------

struct ReplDirectory(std::path::PathBuf);

impl ReplDirectory {
    fn create() -> std::io::Result<Self> {
        for attempt in 0..100 {
            let path = std::env::temp_dir().join(format!(
                "cljd2rust-repl-{}-{attempt}", std::process::id()
            ));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists, "could not create a REPL workspace",
        ))
    }
}

impl Drop for ReplDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct ReplForm {
    text: String,
    line: usize,
    column: usize,
}

fn append_repl_form(source: &mut String, origins: &mut Vec<(usize, usize)>, form: &ReplForm) {
    for (index, _) in form.text.split('\n').enumerate() {
        origins.push((form.line + index, if index == 0 { form.column } else { 1 }));
    }
    source.push_str(&form.text);
    source.push('\n');
}

fn repl_error_location(error: &str, origins: &[(usize, usize)]) -> String {
    let Some(rest) = error.strip_prefix("line ") else {
        return error.to_string();
    };
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    let Ok(line) = rest[..digits].parse::<usize>() else {
        return error.to_string();
    };
    match line.checked_sub(1).and_then(|i| origins.get(i)) {
        Some((original, _)) => format!("line {original}{}", &rest[digits..]),
        None => error.to_string(),
    }
}

pub fn cljd_repl(
    read: impl Fn(&str) -> Result<Vec<(String, String, String)>, String>,
    compile: impl Fn(&str) -> Result<String, String>,
) -> Result<(), String> {
    use std::io::{BufRead, IsTerminal};
    use std::process::{Command, Stdio};

    let stdin = std::io::stdin();
    let interactive = stdin.is_terminal();
    let mut stdin = stdin.lock();
    let dir = ReplDirectory::create().map_err(|e| e.to_string())?;
    let rust = dir.0.join("session.rs");
    let state = dir.0.join("state");
    let exe = dir.0.join(format!("session{}", std::env::consts::EXE_SUFFIX));
    let mut definitions = Vec::<(String, ReplForm)>::new();
    let mut pending = String::new();
    let mut incomplete = None;
    let mut input_line = 0;
    let mut pending_line = 1;

    if interactive {
        println!("cljd2rust REPL (:help for commands)");
    }
    loop {
        if interactive {
            print!("{}", if pending.is_empty() { "user=> " } else { "... " });
            std::io::stdout().flush().map_err(|e| e.to_string())?;
        }
        let mut line = String::new();
        if stdin.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return match incomplete {
                Some(error) => Err(error),
                None => Ok(()),
            };
        }
        input_line += 1;
        if line.trim() == ":quit" {
            return Ok(());
        }
        if pending.is_empty() && line.trim() == ":help" {
            println!("Enter Clojure forms. :reset clears definitions; :quit exits.");
            continue;
        }
        if pending.is_empty() && line.trim() == ":reset" {
            definitions.clear();
            match std::fs::remove_file(&state) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
            continue;
        }
        if pending.is_empty() {
            pending_line = input_line;
        }
        pending.push_str(&line);

        let forms = match read(&pending) {
            Ok(forms) => forms,
            Err(error) if error.contains(": unexpected end of input")
                || error.contains(": unterminated string") =>
            {
                incomplete = Some(error);
                continue;
            }
            Err(error) => {
                eprintln!("cljd2rust: {error}");
                pending.clear();
                incomplete = None;
                continue;
            }
        };
        pending.clear();
        incomplete = None;

        let mut line = pending_line;
        let mut column = 1;
        for (text, kind, name) in forms {
            let form = ReplForm { text, line, column };
            for ch in form.text.chars() {
                if ch == '\n' {
                    line += 1;
                    column = 1;
                } else {
                    column += 1;
                }
            }
            let mut next = definitions.clone();
            if !kind.is_empty() {
                let key = if kind == "ns" { ":ns".to_string() } else { name.clone() };
                if let Some((_, previous)) = next.iter_mut().find(|(k, _)| *k == key) {
                    if kind == "defonce" {
                        println!("{name}");
                        continue;
                    }
                    *previous = form.clone();
                } else {
                    next.push((key, form.clone()));
                }
            }
            let mut source = String::new();
            let mut origins = Vec::new();
            for (_, definition) in &next {
                append_repl_form(&mut source, &mut origins, definition);
            }
            if kind.is_empty() {
                source.push_str("(prn\n");
                origins.push((form.line, form.column));
                append_repl_form(&mut source, &mut origins, &form);
                source.push(')');
            } else if matches!(kind.as_str(), "def" | "defonce") {
                source.push_str(&format!("(do {name})"));
                origins.push((form.line, form.column));
            }
            let program = match compile(&source) {
                Ok(program) => program,
                Err(error) => {
                    eprintln!("cljd2rust: {}", repl_error_location(&error, &origins));
                    continue;
                }
            };
            std::fs::write(&rust, &program).map_err(|e| e.to_string())?;
            if !cljd_rustc(&rust, &exe, "<repl>", &source, &program, &origins)? {
                continue;
            }
            let mut child = Command::new(&exe);
            child.env("CLJD2RUST_REPL_STATE", &state);
            child.env_remove("CLJD2RUST_REPL_REDEFINE");
            if !name.is_empty() {
                child.env("CLJD2RUST_REPL_REDEFINE", &name);
            }
            let status = child
                .stdin(Stdio::null())
                .status()
                .map_err(|e| format!("could not run REPL form: {e}"))?;
            if status.success() {
                definitions = next;
                if !kind.is_empty() && !name.is_empty() {
                    println!("{name}");
                }
            }
        }
    }
}

pub fn c_cljd_repl(args: &[V]) -> V {
    let invoke = |callback: &V, source: &str| {
        let result = call(callback, &[s(source)]);
        let fields = items(&result);
        match fields.as_slice() {
            [V::Nil, value] => Ok(value.clone()),
            [error, _] => Err(pr(error, false)),
            _ => unreachable!("REPL callback must return [error value]"),
        }
    };
    let result = cljd_repl(
        |source| {
            Ok(items(&invoke(&args[0], source)?)
                .iter()
                .map(|form| {
                    let fields = items(form);
                    (pr(&fields[0], false), pr(&fields[1], false), pr(&fields[2], false))
                })
                .collect())
        },
        |source| invoke(&args[1], source).map(|program| pr(&program, false)),
    );
    match result {
        Ok(()) => V::Nil,
        Err(error) => fail(&error),
    }
}

// Generated expressions carry nested location comments in mapped builds.
#[derive(Clone, Copy)]
struct CljdSpan {
    start: (usize, usize),
    end: (usize, usize),
    source: (usize, usize),
}

fn cljd_spans(program: &str) -> Vec<CljdSpan> {
    let mut open = Vec::new();
    let mut spans = Vec::new();
    for (index, text) in program.lines().enumerate() {
        let line = index + 1;
        let Some(marker) = text.strip_prefix("/*@cljd:") else { continue };
        let Some((location, _)) = marker.split_once("*/") else { continue };
        if location == "end" {
            if let Some((start, source)) = open.pop() {
                spans.push(CljdSpan { start, end: (line, 1), source });
            }
        } else if let Some((ln, col)) = location.split_once(':') {
            if let (Ok(ln), Ok(col)) = (ln.parse(), col.parse()) {
                open.push(((line, location.len() + 11), (ln, col)));
            }
        }
    }
    spans.sort_by_key(|span| span.start);
    spans
}

fn cljd_json_string(text: &str) -> String {
    let mut result = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            ch if ch.is_control() => result.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => result.push(ch),
        }
    }
    result.push('"');
    result
}

pub fn cljd_write_rust(
    input: &str, source: &str, output: &str, program: &str, mapped: bool, build: bool,
) -> Result<(), String> {
    std::fs::write(output, program).map_err(|e| format!("{output}: {e}"))?;
    if mapped || build {
        let path = format!("{output}.map");
        let mut map = format!("{{\"version\":1,\"source\":{},\"spans\":[\n", cljd_json_string(input));
        for (index, span) in cljd_spans(program).iter().enumerate() {
            if index != 0 {
                map.push_str(",\n");
            }
            let (start_line, start_col) = span.start;
            let (end_line, end_col) = span.end;
            let (line, column) = span.source;
            map.push_str(&format!(
                "  {{\"generatedStart\":[{start_line},{start_col}],\"generatedEnd\":[{end_line},{end_col}],\"original\":[{line},{column}]}}"
            ));
        }
        map.push_str("\n]}\n");
        std::fs::write(&path, map).map_err(|e| format!("{path}: {e}"))?;
    }
    if build {
        let exe = format!("{output}.bin{}", std::env::consts::EXE_SUFFIX);
        if !cljd_rustc(std::path::Path::new(output), std::path::Path::new(&exe), input, source, program, &[])? {
            return Err("rustc failed".to_string());
        }
    }
    Ok(())
}

fn cljd_rustc(
    rust: &std::path::Path, exe: &std::path::Path, input: &str, source: &str, program: &str,
    origins: &[(usize, usize)],
) -> Result<bool, String> {
    use std::process::{Command, Stdio};
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let result = Command::new(rustc)
        .args(["--edition=2021", "--color=never", "--crate-name", "cljd_program", "-o"])
        .arg(exe)
        .arg(rust)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run rustc: {e}"))?;
    let spans = cljd_spans(program);
    let diagnostics = String::from_utf8_lossy(&result.stderr);
    let rust_path = rust.to_string_lossy();
    let source_lines: Vec<_> = source.lines().collect();
    for diagnostic in diagnostics.lines() {
        eprintln!("{diagnostic}");
        let trimmed = diagnostic.trim_start();
        let Some(location) = trimmed.strip_prefix("--> ").or_else(|| trimmed.strip_prefix("::: ")) else {
            continue;
        };
        let Some(location) = location.strip_prefix(rust_path.as_ref()).and_then(|p| p.strip_prefix(':')) else {
            continue;
        };
        let Some((line, column)) = location.split_once(':') else { continue };
        let (Ok(line), Ok(column)) = (line.parse(), column.parse()) else { continue };
        if let Some(span) = spans.iter().rev().find(|span| span.start <= (line, column) && (line, column) < span.end) {
            let (line, column) = span.source;
            let (original_line, original_column) = origins.get(line.saturating_sub(1))
                .map_or((line, column), |&(line, start_column)| (line, start_column + column - 1));
            eprintln!("  Clojure source: {input}:{original_line}:{original_column}");
            if let Some(text) = source_lines.get(line.saturating_sub(1)) {
                eprintln!("  | {text}");
                eprintln!("  | {}^", " ".repeat(column.saturating_sub(1)));
            }
        }
    }
    Ok(result.status.success())
}

pub fn c_write_rust(args: &[V]) -> V {
    match cljd_write_rust(
        &pr(&args[0], false), &pr(&args[1], false), &pr(&args[2], false), &pr(&args[3], false),
        matches!(args[4], V::Bool(true)), matches!(args[5], V::Bool(true)),
    ) {
        Ok(()) => V::Nil,
        Err(error) => fail(&error),
    }
}

// Convert the shared macro interpreter's forms to the self-hosted compiler's AST.
fn cljd_form_value(form: &crate::reader::Form) -> V {
    use crate::reader::K;

    let seq = |forms: &[crate::reader::Form]| vecv(forms.iter().map(cljd_form_value).collect());
    let (kind, value) = match &form.k {
        K::Nil => ("nil", V::Nil),
        K::Bool(v) => ("bool", V::Bool(*v)),
        K::Int(v) => ("int", V::Int(*v)),
        K::Float(v) => ("float", V::Float(*v)),
        K::Str(v) => ("str", s(v)),
        K::Char(v) => ("char", s(&v.to_string())),
        K::Kw(v) => ("kw", s(v)),
        K::Sym(v) => ("sym", s(v)),
        K::List(v) => ("list", seq(v)),
        K::Vector(v) => ("vector", seq(v)),
        K::Set(v) => ("set", seq(v)),
        K::Map(v) => ("map", seq(v)),
        K::FnLit(v) => ("fnlit", seq(v)),
        K::Quote(v) => ("quote", cljd_form_value(v)),
        K::Deref(v) => ("deref", cljd_form_value(v)),
        K::SyntaxQuote(v) => ("syntax-quote", cljd_form_value(v)),
        K::Unquote(v) => ("unquote", cljd_form_value(v)),
        K::UnquoteSplice(v) => ("unquote-splice", cljd_form_value(v)),
    };
    mapv(vec![
        kw("k"), kw(kind), kw("v"), value,
        kw("line"), V::Int(form.line as i64),
        kw("column"), V::Int(form.column as i64),
    ])
}

pub fn c_expand_macros(args: &[V]) -> V {
    let source = pr(&args[0], false);
    let input = pr(&args[1], false);
    let base = std::path::Path::new(&input).parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let mut reader = crate::reader::Reader::new(&source);
    let mut forms = Vec::new();
    loop {
        match reader.next_form() {
            Ok(Some(form)) => forms.push(form),
            Ok(None) => break,
            Err(error) => fail(&error),
        }
    }
    match crate::macros::expand_program(forms, base) {
        Ok(forms) => vecv(forms.iter().map(cljd_form_value).collect()),
        Err(error) => fail(&error),
    }
}

type CljdGlobals = std::collections::BTreeMap<String, V>;

thread_local! {
    static CLJD_REPL_GLOBALS: RefCell<CljdGlobals> = RefCell::new(cljd_load_repl_state());
}

fn cljd_repl_global(name: &str, initialize: impl FnOnce() -> V) -> V {
    if let Some(value) = CLJD_REPL_GLOBALS.with(|state| state.borrow().get(name).cloned()) {
        return value;
    }
    let value = initialize();
    CLJD_REPL_GLOBALS.with(|state| state.borrow_mut().insert(name.to_string(), value.clone()));
    value
}

fn cljd_load_repl_state() -> CljdGlobals {
    let mut globals = CljdGlobals::new();
    if let Some(path) = std::env::var_os("CLJD2RUST_REPL_STATE") {
        if let Ok(data) = std::fs::read(path) {
            let mut bytes = data.as_slice();
            let mut atoms = Vec::new();
            while !bytes.is_empty() {
                let entry = cljd_read_string(&mut bytes)
                    .and_then(|name| cljd_read_value(&mut bytes, &mut atoms).map(|value| (name, value)));
                let Some((name, value)) = entry else { fail("invalid REPL state") };
                globals.insert(name, value);
            }
        }
    }
    if let Ok(name) = std::env::var("CLJD2RUST_REPL_REDEFINE") {
        globals.remove(&name);
    }
    globals
}

fn cljd_save_repl_state() -> std::io::Result<()> {
    let Some(path) = std::env::var_os("CLJD2RUST_REPL_STATE") else { return Ok(()) };
    let path = std::path::PathBuf::from(path);
    let mut bytes = Vec::new();
    let mut atoms = std::collections::HashMap::new();
    CLJD_REPL_GLOBALS.with(|state| {
        for (name, value) in state.borrow().iter() {
            let start = bytes.len();
            let atom_count = atoms.len();
            cljd_write_string(&mut bytes, name);
            if !cljd_write_value(&mut bytes, &mut atoms, value) {
                // Functions are executable code and are rebuilt from their definitions.
                bytes.truncate(start);
                atoms.retain(|_, index| *index < atom_count);
            }
        }
    });
    let temporary = path.with_extension("new");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, path)
}

fn cljd_write_string(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
    bytes.extend_from_slice(text.as_bytes());
}

fn cljd_write_value(
    bytes: &mut Vec<u8>, atoms: &mut std::collections::HashMap<*const RefCell<V>, usize>, value: &V,
) -> bool {
    match value {
        V::Nil => bytes.push(b'n'),
        V::Bool(value) => bytes.push(if *value { b't' } else { b'f' }),
        V::Int(value) => {
            bytes.push(b'i');
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        V::Float(value) => {
            bytes.push(b'd');
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        V::Char(value) => {
            bytes.push(b'c');
            bytes.extend_from_slice(&(*value as u64).to_le_bytes());
        }
        V::Str(text) | V::Kw(text) | V::Sym(text) => {
            bytes.push(match value { V::Str(_) => b's', V::Kw(_) => b'k', _ => b'y' });
            cljd_write_string(bytes, text);
        }
        V::Vector(values) | V::List(values) | V::Set(values) => {
            bytes.push(match value { V::Vector(_) => b'v', V::List(_) => b'l', _ => b'e' });
            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());
            return values.iter().all(|value| cljd_write_value(bytes, atoms, value));
        }
        V::Map(values) => {
            bytes.push(b'm');
            bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());
            return values.iter().all(|(key, value)| {
                cljd_write_value(bytes, atoms, key) && cljd_write_value(bytes, atoms, value)
            });
        }
        V::Atom(atom) => {
            let ptr = Rc::as_ptr(atom);
            if let Some(index) = atoms.get(&ptr) {
                bytes.push(b'r');
                bytes.extend_from_slice(&(*index as u64).to_le_bytes());
            } else {
                atoms.insert(ptr, atoms.len());
                bytes.push(b'a');
                return cljd_write_value(bytes, atoms, &atom.borrow());
            }
        }
        V::Fn(_) => return false,
    }
    true
}

fn cljd_read_word(bytes: &mut &[u8]) -> Option<[u8; 8]> {
    let (word, rest) = bytes.split_at_checked(8)?;
    *bytes = rest;
    word.try_into().ok()
}

fn cljd_read_string(bytes: &mut &[u8]) -> Option<String> {
    let length = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;
    let (text, rest) = bytes.split_at_checked(length)?;
    *bytes = rest;
    std::str::from_utf8(text).ok().map(str::to_owned)
}

fn cljd_read_value(bytes: &mut &[u8], atoms: &mut Vec<Rc<RefCell<V>>>) -> Option<V> {
    let (&tag, rest) = bytes.split_first()?;
    *bytes = rest;
    Some(match tag {
        b'n' => V::Nil,
        b't' => V::Bool(true),
        b'f' => V::Bool(false),
        b'i' => V::Int(i64::from_le_bytes(cljd_read_word(bytes)?)),
        b'd' => V::Float(f64::from_le_bytes(cljd_read_word(bytes)?)),
        b'c' => V::Char(char::from_u32(u32::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?)?),
        b's' => s(&cljd_read_string(bytes)?),
        b'k' => kw(&cljd_read_string(bytes)?),
        b'y' => sym(&cljd_read_string(bytes)?),
        b'v' | b'l' | b'e' | b'm' => {
            let length = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;
            let length = if tag == b'm' { length.checked_mul(2)? } else { length };
            if length > bytes.len() { return None; }
            let values = (0..length).map(|_| cljd_read_value(bytes, atoms)).collect::<Option<Vec<_>>>()?;
            match tag {
                b'v' => vecv(values),
                b'l' => listv(values),
                b'e' => setv(values),
                _ => mapv(values),
            }
        }
        b'a' => {
            let atom = Rc::new(RefCell::new(V::Nil));
            atoms.push(atom.clone());
            *atom.borrow_mut() = cljd_read_value(bytes, atoms)?;
            V::Atom(atom)
        }
        b'r' => {
            let index = usize::try_from(u64::from_le_bytes(cljd_read_word(bytes)?)).ok()?;
            V::Atom(atoms.get(index)?.clone())
        }
        _ => return None,
    })
}
