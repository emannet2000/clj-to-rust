# clj2rust

A Clojure → Rust source transpiler, written in Rust.

Each `.clj` file becomes one standalone `.rs` file: a small runtime (dynamic
values, printing, core functions, exceptions) followed by the translated
program. The output compiles with plain `rustc`.

## Build and run

```sh
cargo build --release
./target/release/clj2rust examples/hello.clj -o hello.rs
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
./selfhost/stage2 examples/hello.clj --build -o /tmp/hello.rs
/tmp/hello.rs.bin
```

## REPL

Run `./target/release/clj2rust --repl` or, after bootstrapping,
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
cargo test                    # unit tests: persistent maps, lazy seqs, regexes,
                              # sorted collections, futures, compiler errors,
                              # namespace linking, macro code, source maps, REPL
scripts/test_examples.sh      # transpile, rustc, run and diff examples/*.clj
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
2. concatenates the sources into `clj2rust.clj`;
3. uses the bootstrap compiler (stage 0, the Rust binary by default) to build
   `stage1`, then has `stage1` build `stage2`, then has `stage2` build
   `stage3`;
4. checks the fixed point `stage2.rs == stage3.rs`;
5. checks that the bootstrap compiler and the self-hosted compiler emit
   byte-identical Rust for the compiler source (`stage1.rs == stage2.rs`);
6. checks that `stage2 --runtime-source` reproduces the bootstrap runtime, so
   the self-hosted compiler can regenerate `runtime_text.clj` itself;
7. checks every example and the feature probes. A transpilation, Rust build, execution,
   or output mismatch in any supported example fails the bootstrap.

After the first bootstrap, the Rust binary is no longer needed:

```sh
BOOT=./stage2 ./build.sh
```

`gen.py` asks `$BOOT` for `--runtime-source`, and the self-hosted compiler
implements that mode alongside the rest of the CLI. This rebuilds the whole
chain from `stage2` alone and reaches the same fixed point.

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
compile `examples/macros.clj` without running the bootstrap executable.

## Design

- `src/reader.rs`: reader; forms carry source lines and columns.
- `src/link.rs`: links required namespaces into one program (see Status).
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
  arguments and the loop continues after the form. Globals are `Var`
  statics shared by all threads; `binding` pushes a per-thread binding,
  which futures inherit.
- `runtime/clj_rt.rs`: the runtime, embedded in every output file.
  Values can cross threads: reference counts are atomic (`Arc`) and mutable
  cells are read-write locks behind a `RefCell`-style API.
  `build.rs` scans it for `c_*`, `str_*`, `math_*`, `spec_*`, `gen_*` and
  `stest_*` functions,
  so the generator only emits calls to functions that exist. Maps and sets
  are persistent: a hash trie indexing an insertion-ordered persistent
  vector, so lookups are near O(1), `assoc`/`dissoc` are O(log32 n) and
  maps print in the order keys were added.

## Status

Supported:

- Reader: lists, vectors, maps, sets, strings, chars, numbers, keywords,
  auto-resolved keywords (`::k`, `::alias/k`), regex literals (`#"..."`),
  quote, deref, `#()`, `#{}`, `#_`, metadata (ignored).
- Special forms and macros: `def`, `defn`/`defn-` (multi-arity, variadic),
  `fn`, `let`/`loop` with full destructuring, `recur` (also inside `try`
  and `binding`), `if`/`when`/`cond`/`case`/`condp`, `if-let`/`when-let`/
  `if-some`/`when-some`/`when-first`, `and`/`or`, threading macros
  (`->`, `->>`, `cond->`, `cond->>`, `some->`, `some->>`, `as->`, `doto`,
  `..`), `doseq`, `dotimes`, `for` (`:let`, `:when`, `:while`), `while`,
  `letfn`, `binding`, `try`/`catch`/`finally` (several typed catches,
  and optional untyped `(catch e ...)`), `throw`, `assert`, `with-open`,
  `delay`, `future`, `dosync`, `locking`, `pvalues`, `comment`, `declare`.
- `defprotocol`/`definterface`, `defrecord` (map behaviour, `->R`,
  `map->R`, `R.`), `deftype` (fields can be `set!` in its methods),
  `extend-type`, `extend-protocol`, `extend` with a method map, `reify`,
  `satisfies?`; `defmulti`/`defmethod` with `:default` and `derive`/`isa?`
  hierarchies.
- Lazy sequences: `lazy-seq`, `iterate`, `repeatedly`, `repeat`, `cycle`,
  `(range)`. Sequence functions (`map`, `filter`, `take`, `drop`,
  `concat`, `mapcat`, `partition`, `distinct`, `flatten`, `for`, ...) stay
  eager on collections and are lazy when given a lazy seq. `reduce` honours
  `reduced`. `apply` passes an infinite seq to a variadic function: the
  rest argument stays lazy.
- Concurrency: `future`, `pmap`, `pcalls` and agent actions run on OS
  threads. `deref` of a future or promise blocks (with an optional
  timeout), and exceptions in a future are rethrown by `deref`. `swap!` is a
  compare-and-set loop. Agents apply actions in order; `await` waits for
  them. `dosync` and `locking` take one global reentrant lock, so
  transactions are serialized. A program waits for its threads before it
  exits.
- Core library: arithmetic, comparison, predicates, printing, collections,
  sorted maps and sets (`sorted-map-by`, `sorted-set-by`, `subseq`,
  `rsubseq`; they stay sorted under `assoc`/`conj`), sequences, atoms,
  volatiles, transients, exceptions (`ex-info`, `ex-message`, `ex-data`,
  `ex-cause`; `pr` prints `#error {:cause .. :via [..]}`), `format`,
  random numbers, arrays, `clojure.string` (`split` and `replace` take
  regexes) and math functions.
- Regular expressions: groups, non-capturing groups, alternation, classes,
  anchors, `\b`, back references, `* + ? {n,m}` and their lazy forms, and
  `(?i)`. `re-find`, `re-matches` and `re-seq` return a match vector when
  the pattern has groups.
- `clojure.spec.alpha`: `def`, `and`, `or`, `nilable`, `keys` (`:req`,
  `:opt`, `:req-un`, `:opt-un`), `merge`, `coll-of`/`every` (`:kind`,
  `:count`, `:min-count`, `:max-count`, `:distinct`), `map-of`, `tuple`,
  `int-in`, `double-in`, the regex ops `cat`, `alt`, `*`, `+`, `?`,
  `valid?`, `conform`, `conformer`, `unform`, `registry`, `get-spec`, `explain`, `explain-str`, `explain-data` (with
  predicate source forms), `assert`, `form`, `describe`, `fdef`, `gen`,
  `exercise`, `with-gen`; `clojure.spec.gen.alpha` (`sample`, `generate`,
  `elements`, `return`, `fmap`, `such-that`, `one-of`, `choose`, `vector`,
  `tuple` and type generators); `clojure.spec.test.alpha/check`.
- Interop: string, number and collection methods; `Date.`, `Instant`
  (`now`, `parse`, fields), `Random.`, `ArrayList.`,
  `HashMap.`, `HashSet.` (mutable), `StringBuilder.`, `Object.`,
  `Pattern.`; `Math/...`, `Character/...`, `Integer/...`, `String/format`,
  `System/getenv`, `System/nanoTime`, `Thread/sleep`, `UUID/randomUUID`;
  exception constructors; `(set! (.-field obj) v)`.
- Namespaces: `(:require [my.lib :as l :refer [f]])` compiles `my/lib.clj`
  (or `.cljc`) into the program, dependencies first, from the input's
  directory or the source root implied by its `ns`. Each namespace keeps
  its own names.
- Macros: `defmacro`, syntax-quote, auto-gensyms and helper `defn`s. Macro
  code runs in an interpreter that supports `loop`/`recur`, `->`, `case`,
  `try`, `doseq`, `if-let`, full destructuring, and the built-in macros
  above (`for`, `letfn`, interop, ...).
- Examples: the example programs produce their `.expected` output
  with both compilers.
- Self-hosting: `selfhost/clj2rust.clj` reproduces itself byte-for-byte
  and emits the same Rust as the Rust compiler.

Not supported:

- Interop with classes outside the emulated set above: the transpiler
  reports the constructor or method instead of emitting broken code.
- Real STM: transactions do not retry; they run one at a time.
- `clojure.spec.test.alpha/instrument` (calls are compiled to direct
  function calls).

Known limitations of the runtime:

- Every field of a `deftype` is mutable (metadata such as `^:mutable` is
  ignored by the reader).
- Thread safety costs some speed: map-heavy code runs about 30% slower than
  the earlier single-threaded runtime.
- `try` and `binding` bodies are Rust closures; `recur` through them uses
  a parked-argument handoff rather than a direct jump.
- Division of two integers returns an integer when exact, otherwise a float
  (`(/ 10 2)` is `5`).
