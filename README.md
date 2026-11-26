# cljd2rust

A ClojureDart → Rust source transpiler, written in Rust. This is the Rust port
of `cljd2dart` (the Dart-target transpiler in the parent directory).

Each `.cljd` file becomes one standalone `.rs` file: a small runtime (dynamic
values, printing, core functions, exceptions) followed by the translated
program. The output compiles with plain `rustc`.

## Build and run

```sh
cargo build --release
./target/release/cljd2rust examples/hello.cljd -o hello.rs
rustc --edition 2021 -o hello hello.rs && ./hello
```

Options: `-o <file>`, `--stdout`, `-` (read stdin), `-h`, `-v`.

## Source-mapped diagnostics

Use `--source-map` with file output to write an adjacent `.rs.map` file.
The JSON map records the input path and the start and end of each generated
Rust span with its original Clojure location. Lines and columns start at 1.
Use `--build` to emit Rust and its map, invoke `rustc`, and show the original
Clojure location and excerpt alongside each mapped diagnostic.

```sh
./selfhost/stage2 examples/hello.cljd --build -o /tmp/hello.rs
/tmp/hello.rs.bin
```

## REPL

Run `./target/release/cljd2rust --repl` or, after bootstrapping,
`./selfhost/stage2 --repl`. The REPL uses `rustc` from your PATH
(or the executable set by `RUSTC`).

```clojure
user=> (defn twice [x]
...   (* 2 x))
twice
user=> (twice 21)
42
user=> :quit
```

Use `:help` for commands and `:reset` to clear definitions and state. The
REPL restores data-valued globals and atoms between evaluations, including
shared references to the same atom. Function values are rebuilt from their
definitions, so state held only in a closure lasts for one evaluation. Rust
compiler diagnostics include locations in the REPL input.

## Tests

```sh
cargo test                    # unit tests: reader, persistent maps, lazy seqs,
                              # compiler errors, source maps, REPL forms
scripts/test_examples.sh      # transpile, rustc, run and diff examples/*.cljd
selfhost/build.sh             # bootstrap, fixed point, examples, probe, CLI
```

## Self-hosting

`selfhost/` contains the transpiler written in the Clojure subset that it
itself compiles. The Rust binary is only the bootstrap compiler:

```sh
cd selfhost
./build.sh
```

That script:

1. regenerates `runtime_text.clj` (the runtime embedded as a string) and
   `rt_fns.clj` (the callable core-function table) from the bootstrap
   compiler’s embedded runtime with `gen.py`;
2. concatenates the sources into `cljd2rust.clj`;
3. uses the Rust compiler (stage 0) to build `stage1`, then has `stage1`
   build `stage2`, then has `stage2` build `stage3`;
4. checks the fixed point `stage2.rs == stage3.rs`;
5. checks that the Rust compiler and the self-hosted compiler emit
   byte-identical Rust for the compiler source (`stage1.rs == stage2.rs`);
6. checks the supported examples (all but `collections`) and the feature
   probes. A transpilation, Rust build, execution,
   or output mismatch in any supported example fails the bootstrap.

The sources are split by concern, all in plain Clojure:

| file | contents |
| --- | --- |
| `header.clj` | `ns` form |
| `runtime_text.clj` | generated: runtime source as a string literal |
| `rt_fns.clj` | generated: set of runtime function names |
| `reader.clj` | reader; forms are maps `{:k :list :v [...] :line n}` |
| `compiler.clj` | code generator (port of `src/compiler.rs`) |
| `main.clj` | command-line handling, matching the Rust CLI |
| `tests/probe.clj` | feature probe (destructuring, arities, loops, `doseq`, ...) |

Both compilers use the macro interpreter in `src/macros.rs`. The
self-hosted compiler embeds it as Rust runtime support and receives expanded
forms as Clojure data. It can load macro namespaces beside its input and
compile `examples/macros.cljd` without running the bootstrap executable.

## Design

- `src/reader.rs`: reader; forms carry source lines and columns.
- `src/desugar.rs`: built-in macros, run by the macro expander so both
  compilers share them: `letfn`, `for`, `while`, `doto`, `cond->`, `some->`,
  `as->`, `condp`, `if-some`, `with-open`, `assert`, records, types,
  protocols, `reify`, multimethods, lazy seqs, delays, typed `catch`
  clauses and interop (`(.method x)`, `(Class. ...)`, `Class/member`).
  A user macro with the same name wins.
- `src/compiler.rs`: code generator. Each expression becomes one Rust
  expression of type `V`. Locals are `let` bindings in block expressions.
  `loop`/`recur` become labelled Rust loops. Closures copy the locals they
  can see, so they own their values. `try`/`throw` use `catch_unwind` and a
  parked exception value; `recur` inside a `try` or `binding` body parks its
  arguments and the loop continues after the form. Globals are
  `thread_local` `RefCell`s, so `binding` can rebind them.
- `runtime/cljd_rt.rs`: the runtime, embedded in every output file.
  `build.rs` scans it for `c_*`, `str_*`, `math_*` and `spec_*` functions,
  so the generator only emits calls to functions that exist. Maps and sets
  are persistent: a hash trie indexing an insertion-ordered persistent
  vector, so lookups are near O(1), `assoc`/`dissoc` are O(log32 n) and
  maps print in the order keys were added.

## Status

Supported:

- Reader: lists, vectors, maps, sets, strings, chars, numbers, keywords,
  quote, deref, `#()`, `#{}`, `#_`, metadata (ignored).
- Special forms and macros: `def`, `defn`/`defn-` (multi-arity, variadic),
  `fn`, `let`/`loop` with full destructuring, `recur` (also inside `try`
  and `binding`), `if`/`when`/`cond`/`case`/`condp`, `if-let`/`when-let`/
  `if-some`/`when-some`/`when-first`, `and`/`or`, threading macros
  (`->`, `->>`, `cond->`, `cond->>`, `some->`, `some->>`, `as->`, `doto`,
  `..`), `doseq`, `dotimes`, `for` (`:let`, `:when`, `:while`), `while`,
  `letfn`, `binding`, `try`/`catch`/`finally` (several typed catches,
  ClojureDart's untyped `(catch e ...)`), `throw`, `assert`, `with-open`,
  `delay`, `future`, `dosync`, `locking`, `comment`, `declare`.
- `defprotocol`/`definterface`, `defrecord` (map behaviour, `->R`,
  `map->R`, `R.`), `deftype`, `extend-type`, `extend-protocol`, `reify`,
  `satisfies?`; `defmulti`/`defmethod` with `:default` and `derive`/`isa?`
  hierarchies.
- Lazy sequences: `lazy-seq`, `iterate`, `repeatedly`, `repeat`, `cycle`,
  `(range)`. Sequence functions (`map`, `filter`, `take`, `drop`,
  `concat`, `mapcat`, `partition`, `distinct`, `flatten`, `for`, ...) stay
  eager on collections and are lazy when given a lazy seq. `reduce` honours
  `reduced`.
- Core library: arithmetic, comparison, predicates, printing, collections,
  sequences, atoms, volatiles, transients, refs/agents/promises (run
  synchronously on one thread), exceptions (`ex-info`, `ex-message`,
  `ex-data`, `ex-cause`), regular expressions (`re-seq`, `re-find`,
  `re-matches`: literals, classes, `* + ?`), random numbers, arrays,
  `clojure.string`, `dart:math`, and a subset of `clojure.spec.alpha`
  (`def`, `and`, `or`, `keys`, `nilable`, `coll-of`, `valid?`, `conform`,
  `explain-str`).
- Interop: a table of common string, list and number methods, `Uri.`,
  `List/generate`, `Math/...`, exception constructors, and `dart:io` files
  (`File.`, `openSync`, `writeStringSync`, `lengthSync`, ...).
- Macros: `defmacro`, syntax-quote, auto-gensyms, helper `defn`s, and
  macros from required `.clj` namespaces next to the input.
- Examples: 10 of the 11 `examples/*.cljd` programs produce their
  `.expected` output with both compilers. `collections` does not; see below.
- Self-hosting: `selfhost/cljd2rust.clj` reproduces itself byte-for-byte
  and emits the same Rust as the Rust compiler.

Not supported yet (the transpiler reports an error instead of emitting
broken code):

- `apply` with an infinite lazy seq as the last argument: arguments are
  passed as a slice, so the seq is realized (the last lines of
  `examples/collections.cljd` hang for this reason).
- Macro bodies: `loop`/`recur`, `->`, `case`, and interop are not
  supported in macro code. `.cljd` namespaces required by a program are not
  linked (only their macros are loaded).
- Interop beyond the table above, `set!` on fields, mutable `deftype`
  fields, `extend` with a method map.
- The ClojureDart Flutter DSL.

Known limitations of the runtime:

- Single-threaded: futures, agents and refs run synchronously.
- Sorted maps and sets are sorted when built; later `assoc`/`conj` append.
- Regular expressions are a small backtracking subset (no groups or
  alternation).
- `try` and `binding` bodies are Rust closures; `recur` through them uses
  a parked-argument handoff rather than a direct jump.
- Division of two integers returns an integer when exact, otherwise a float
  (`(/ 10 2)` is `5`; the Dart version printed `5.0`).
