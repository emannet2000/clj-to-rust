//! Unit tests for the runtime data structures, the compiler and the REPL
//! helpers. End-to-end tests (transpile, rustc, run) are in
//! scripts/test_examples.sh and selfhost/build.sh.

use crate::rt::{self, PMap, V};

fn int(i: i64) -> V {
    V::Int(i)
}

fn pr(v: &V) -> String {
    rt::pr(v, true)
}

fn compile(src: &str) -> Result<String, String> {
    crate::compiler::compile_source(src, std::path::Path::new("."), true, false)
}

// ---- persistent maps --------------------------------------------------------

/// A deterministic pseudo-random sequence (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// Keys from a small universe, so updates and removals hit existing keys.
/// Numbers and vectors also appear as equal floats and lists.
fn key(rng: &mut Rng) -> V {
    let i = rng.next(300) as i64;
    match rng.next(4) {
        0 => int(i),
        1 => V::Float(i as f64),
        2 => rt::vecv(vec![int(i), rt::kw("k")]),
        _ => rt::listv(vec![int(i), rt::kw("k")]),
    }
}

#[test]
fn persistent_map_matches_a_vector_model() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut map = PMap::new();
    let mut model: Vec<(V, V)> = Vec::new();
    let mut snapshots: Vec<(PMap, Vec<(V, V)>)> = Vec::new();
    for step in 0..20_000 {
        let k = key(&mut rng);
        if rng.next(3) == 0 {
            map = map.dissoc(&k);
            model.retain(|(k2, _)| !rt::eq(k2, &k));
        } else {
            let v = int(step);
            map = map.assoc(k.clone(), v.clone());
            match model.iter().position(|(k2, _)| rt::eq(k2, &k)) {
                Some(i) => model[i].1 = v,
                None => model.push((k, v)),
            }
        }
        if step % 2_000 == 0 {
            snapshots.push((map.clone(), model.clone()));
        }
    }
    snapshots.push((map, model));
    // Every version still holds its own entries, in insertion order.
    for (map, model) in &snapshots {
        assert_eq!(map.len(), model.len());
        let entries: Vec<&(V, V)> = map.iter().collect();
        assert_eq!(entries.len(), model.len());
        for ((k, v), (mk, mv)) in entries.into_iter().zip(model.iter()) {
            assert!(rt::eq(k, mk) && rt::eq(v, mv), "{} {} vs {} {}", pr(k), pr(v), pr(mk), pr(mv));
            assert!(rt::eq(map.get(mk).unwrap(), mv));
        }
    }
}

#[test]
fn equal_values_hash_alike() {
    let pairs = [
        (int(1), V::Float(1.0)),
        (rt::vecv(vec![int(1), int(2)]), rt::listv(vec![int(1), int(2)])),
        (rt::mapv(vec![rt::kw("a"), int(1), rt::kw("b"), int(2)]), rt::mapv(vec![rt::kw("b"), int(2), rt::kw("a"), int(1)])),
        (rt::setv(vec![int(1), int(2)]), rt::setv(vec![int(2), int(1)])),
        (rt::c_take(&[int(3), rt::c_range(&[])]), rt::listv(vec![int(0), int(1), int(2)])),
    ];
    for (a, b) in &pairs {
        assert!(rt::eq(a, b), "{} = {}", pr(a), pr(b));
        assert_eq!(rt::hash_key(a), rt::hash_key(b), "{} and {}", pr(a), pr(b));
    }
}

#[test]
fn maps_and_sets_keep_insertion_order() {
    let m = rt::mapv(vec![rt::kw("b"), int(1), rt::kw("a"), int(2), rt::kw("b"), int(3)]);
    assert_eq!(pr(&m), "{:b 3, :a 2}");
    let m = rt::c_dissoc(&[rt::c_assoc(&[m, rt::kw("c"), int(4)]), rt::kw("b")]);
    assert_eq!(pr(&m), "{:a 2, :c 4}");
    assert_eq!(pr(&rt::setv(vec![int(3), int(1), int(3), int(2)])), "#{3 1 2}");
}

// ---- lazy sequences ---------------------------------------------------------

#[test]
fn lazy_seqs_realize_on_demand_and_cache() {
    let calls = rt::c_atom(&[int(0)]);
    let counter = calls.clone();
    let xs = rt::c_rt_lazy_seq(&[rt::fnv(move |_| {
        rt::c_swap_B(&[counter.clone(), rt::fnv(rt::c_inc)]);
        rt::vecv(vec![int(9)])
    })]);
    assert_eq!(pr(&rt::c_deref(&[calls.clone()])), "0");
    assert_eq!(pr(&rt::c_first(&[xs.clone()])), "9");
    assert_eq!(pr(&rt::c_first(&[xs])), "9");
    assert_eq!(pr(&rt::c_deref(&[calls])), "1");

    let evens = rt::c_filter(&[rt::fnv(rt::c_even_Q), rt::c_range(&[])]);
    assert_eq!(pr(&rt::c_take(&[int(4), evens.clone()])), "(0 2 4 6)");
    assert_eq!(pr(&rt::c_nth(&[evens, int(500)])), "1000");
    let fib = rt::c_iterate(&[rt::fnv(|a| rt::vecv(vec![rt::c_second(a), rt::c__PL(&[rt::c_first(a), rt::c_second(a)])])), rt::vecv(vec![int(0), int(1)])]);
    let firsts = rt::c_map(&[rt::fnv(rt::c_first), fib]);
    assert_eq!(pr(&rt::c_take(&[int(8), firsts])), "(0 1 1 2 3 5 8 13)");
}

// ---- compiler -----------------------------------------------------------------

#[test]
fn reports_unresolved_symbols_with_their_line() {
    let e = compile("(defn main []\n  (prn (undefined-fn 1)))").unwrap_err();
    assert_eq!(e, "line 2: unable to resolve symbol 'undefined-fn'");
}

#[test]
fn recur_inside_try_parks_its_arguments() {
    let code = compile("(defn f [n] (try (if (< n 3) (recur (inc n)) n) (catch Exception e 0)))").unwrap();
    assert!(code.contains("set_try_recur(vec!["));
    assert!(code.contains("take_try_recur()"));
    // Without a recur in the try body, the try is compiled as before.
    let plain = compile("(defn f [n] (try n (catch Exception e 0)))").unwrap();
    assert!(!plain.contains("take_try_recur()"));
}

#[test]
fn binding_requires_a_global() {
    let e = compile("(defn main [] (binding [nope 1] nope))").unwrap_err();
    assert!(e.contains("unable to resolve var 'nope' in binding"), "{e}");
    assert!(compile("(def ^:dynamic *x* 1)\n(defn main [] (binding [*x* 2] *x*))").is_ok());
}

#[test]
fn compiles_records_protocols_and_constructors() {
    let code = compile(
        "(ns demo)\n(defprotocol P (m [x]))\n(defrecord R [a] P (m [_] a))\n(defn main [] (m (R. 1)))",
    )
    .unwrap();
    assert!(code.contains("fn f___GTR(") && code.contains("f___GTR(&[V::Int(1i64)])"), "R. calls ->R");
    assert!(code.contains("\"demo.R\""), "namespace-qualified class");
    assert!(code.contains("c_rt_extend_B"), "method registration");
}

#[test]
fn rejects_unknown_interop() {
    let e = compile("(defn main [] (java.awt.Robot.))").unwrap_err();
    assert!(e.contains("interop constructor 'java.awt.Robot.' is not supported"), "{e}");
    assert!(compile("(defn main [] (java.util.Date. 0))").is_ok());
}

#[test]
fn expands_for_letfn_and_typed_catches() {
    for src in [
        "(defn main [] (for [x [1 2] :let [y (* x 2)] :when (odd? x) z [y]] [x z]))",
        "(defn main [] (letfn [(a [n] (if (zero? n) :a (b (dec n)))) (b [n] (a n))] (a 3)))",
        "(defn main [] (try (/ 1 0) (catch ArithmeticException e 1) (catch :default e 2)))",
        "(defn main [] (try 1 (catch e (println e))))",
    ] {
        compile(src).unwrap_or_else(|e| panic!("{src}: {e}"));
    }
}

// ---- source maps ----------------------------------------------------------------

#[test]
fn writes_a_source_map_with_original_locations() {
    let src = "(defn main []\n  (println (+ 1 2)))\n";
    let program = crate::compiler::compile_source(src, std::path::Path::new("."), true, true).unwrap();
    let dir = std::env::temp_dir().join(format!("cljd2rust-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("main.rs");
    let out = out.to_str().unwrap();
    rt::cljd_write_rust("main.clj", src, out, &program, true, false).unwrap();
    let map = std::fs::read_to_string(format!("{out}.map")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(map.starts_with("{\"version\":1,\"source\":\"main.clj\",\"spans\":["), "{map}");
    assert!(map.contains("\"original\":[2,3]"), "(println ...) at 2:3: {map}");
    assert!(map.contains("\"original\":[2,12]"), "(+ 1 2) at 2:12: {map}");
}

// ---- REPL ------------------------------------------------------------------------

#[test]
fn repl_classifies_definitions() {
    let src = "(defn f [] 1)\n(defrecord R [a])\n(defmethod area :sq [x] 1)\n(extend-type String P (m [x] 1))\n(+ 1 2)";
    let forms = crate::read_repl_forms(src).unwrap();
    let kinds: Vec<(&str, &str)> = forms.iter().map(|(_, k, n)| (k.as_str(), n.as_str())).collect();
    assert_eq!(
        kinds,
        [("defn", "f"), ("defrecord", "R"), ("defmethod", "area"), ("extend-type", ""), ("", "")]
    );
    assert_eq!(forms[4].0.trim(), "(+ 1 2)");
}

// ---- regular expressions, sorted collections, concurrency ------------------------

#[test]
fn regexes_have_groups_and_alternation() {
    let re = rt::c_re_pattern(&[rt::s("(\\d+)-(a|b)?")]);
    assert_eq!(pr(&rt::c_re_find(&[re.clone(), rt::s("x 12-b y")])), "[\"12-b\" \"12\" \"b\"]");
    assert_eq!(pr(&rt::c_re_find(&[re.clone(), rt::s("7-")])), "[\"7-\" \"7\" nil]");
    assert_eq!(pr(&rt::c_re_matches(&[re, rt::s("12-c")])), "nil");
    assert_eq!(pr(&rt::str_split(&[rt::s("a1b22c"), rt::c_re_pattern(&[rt::s("\\d+")])])), "[\"a\" \"b\" \"c\"]");
}

#[test]
fn sorted_maps_stay_sorted() {
    let m = rt::c_sorted_map(&[int(5), int(0), int(1), int(0)]);
    let m = rt::c_assoc(&[m, int(3), int(0), int(-1), int(0)]);
    assert_eq!(pr(&rt::c_keys(&[m])), "(-1 1 3 5)");
    let s = rt::c_conj(&[rt::c_sorted_set_by(&[rt::fnv(rt::c__GT)]), int(1), int(3), int(2)]);
    assert_eq!(pr(&s), "#{3 2 1}");
}

#[test]
fn futures_run_on_other_threads() {
    let main = std::thread::current().id();
    let fut = rt::c_rt_future(&[rt::fnv(move |_| V::Bool(std::thread::current().id() != main))]);
    assert_eq!(pr(&rt::c_deref(&[fut])), "true");
    let a = rt::c_atom(&[int(0)]);
    let futs: Vec<V> = (0..4)
        .map(|_| {
            let a = a.clone();
            rt::c_rt_future(&[rt::fnv(move |_| {
                for _ in 0..500 {
                    rt::c_swap_B(&[a.clone(), rt::fnv(rt::c_inc)]);
                }
                V::Nil
            })])
        })
        .collect();
    for f in futs {
        rt::c_deref(&[f]);
    }
    assert_eq!(pr(&rt::c_deref(&[a])), "2000");
}

// ---- namespaces and macros -----------------------------------------------------

#[test]
fn links_required_namespaces_with_their_own_names() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let src = std::fs::read_to_string(dir.join("multi.cljd")).unwrap();
    let code = crate::compiler::compile_source(&src, &dir, true, false).unwrap();
    // multi.util/helper and the main namespace's helper are distinct functions.
    assert!(code.contains("fn f_multi_DTutil_x24_helper("), "library function");
    assert!(code.contains("fn f_helper("), "main function");
}

#[test]
fn macro_code_supports_loop_recur_case_and_threading() {
    let code = compile(
        "(defmacro m [n] (loop [i 0 acc []] (if (< i n) (recur (inc i) (conj acc (case (mod i 2) 0 :even :odd))) (-> acc count (* 10)))))\n(defn main [] (m 3))",
    )
    .unwrap();
    assert!(code.contains("V::Int(30i64)"), "{code}");
}
