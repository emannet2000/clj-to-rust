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

Options: `-o <file>`, `--project <dir>`, `--stdout`, `-` (read stdin), `-h`, `-v`.

Add `--dce` to omit unreachable Clojure function definitions from generated
Rust. Reachability follows references from `main`, top-level expressions,
and global initializers through the program and its linked namespaces.
The compiler checks every function for errors before emitting the reachable
definitions.

## Cargo projects

Use `--project <dir>` to emit a ready-to-build Cargo project instead of a
single file:

```sh
./target/release/clj2rust examples/hello.clj --project hello-app
cd hello-app && cargo run
```

The project contains `Cargo.toml`, `src/main.rs` and a `.gitignore` that
ignores `/target`. It builds independently even inside another Cargo workspace.
The package name comes from the directory name. Invalid characters become
`_`, and names starting with a digit or reserved by Cargo get an `app-`
prefix. Use a dedicated output directory because rerunning the command
replaces the generated files. `--source-map` writes
`src/main.rs.map`, and `--build` runs `cargo build` in the project directory,
mapping diagnostics back to the Clojure source.

## Leiningen-style projects

The self-hosted compiler reads a Leiningen-style `project.clj`:

```clojure
(defproject hello "0.1.0"
  :main hello.core
  :source-paths ["src" "shared"])
```

Put `(ns hello.core)` and a `-main` function in `src/hello/core.clj`.
The generated executable passes its command-line arguments to `-main`.
A zero-argument `main` also works.

From the project directory, use the self-hosted compiler built by
`selfhost/build.sh`:

```sh
/path/to/clj2rust/selfhost/stage2 lein compile -o hello.rs
```

Omit `-o` to emit Rust to stdout. Use `-f path/to/project.clj` to select the
project file. Source directories default to `["src"]` and relative paths are
resolved from that file. The entry namespace and its local dependencies can
come from any listed directory. Duplicate namespace files produce an error
listing both paths. Missing namespace errors list the searched directories,
and compiler diagnostics identify the Clojure file, namespace, and line.
Add `:local-dependencies ["../common"]` to link a neighboring project.
Each entry is a local project directory or a path
to its project file, resolved relative to the declaring project. Local
dependencies can declare their own source roots and dependencies. A shared
dependency is loaded once, and a dependency cycle reports the project chain.
Remote dependency resolution, plugins, and profiles remain unsupported.

```sh
/path/to/clj2rust/selfhost/stage2 lein check -f project.clj
/path/to/clj2rust/selfhost/stage2 lein new hello-app
```

`lein check` validates Clojure compilation and prints the resolved local
namespace-to-file mapping. A missing transitive namespace shows the requiring
files and lines. `lein new` creates a fresh directory containing a project
file, a `.cljc` entry point, and a local greeting namespace. Pass a second
argument to select the directory.

Generated project Rust embeds Clojure locations for stack traces on uncaught
runtime errors. Macro expansion failures and compilation errors in generated
forms report the macro call and definition locations.

```sh
clj2rust lein test -f project.clj
clj2rust lein deps --tree -f project.clj
clj2rust lein check --json -f project.clj
clj2rust lein check --watch -f project.clj
```

- `lein test` discovers top-level `deftest` forms in `.clj` and `.cljc` files
  under `test` or `:test-paths`. It supports the `clojure.test` forms
  `deftest`, `is`, and `testing`. Tests compile and run in a temporary
  workspace using `rustc` (or `RUSTC`). A failed assertion ends its test case,
  and the runner continues with the remaining cases.
- `lein deps --tree` prints the local project graph and marks shared projects
  reached through more than one dependency path.
- `lein check --json` prints a JSON object with an `ok` flag, resolved
  `namespaces`, and `diagnostics`. Failed checks exit with status 1.
- `lein check --watch` reruns checks on source or manifest changes in the
  project and its local dependencies. With `--json`, it prints one JSON
  object per check. Press Ctrl-C to stop watching.

Project compilation uses source paths relative to the root project file in
generated Rust. Matching checkouts with the same dependency layout emit
identical Rust even when built from different absolute directories.

## Portable source and exact ratios

Reader conditionals support `:clj2rust` and fall back to `:default`.
A form without either branch is skipped. Use `#?@` to splice a selected
list or vector into an enclosing collection.

```clojure
#?(:clj2rust (def platform "Rust") :default (def platform "portable"))
(println [1 #?@(:clj2rust [2 3] :default [4])])
(println (+ 1/3 (/ 1 6))) ; 1/2
```

Ratios have reduced signed 64-bit numerators and positive 64-bit denominators.
Division of exact numbers produces a ratio when the result is fractional.
Ratio operations report overflow if the reduced result exceeds that range.
Arithmetic with a floating-point operand produces a float.

## Rust interop

Use a top-level `rust/item` to add Rust functions, imports, or other module
items. `rust/call` calls a Rust function with signature `fn(&[V]) -> V`.
`rust/expr` evaluates inline Rust with the evaluated Clojure arguments
available as `args: &[V]` and returns a `V`, the generated runtime's value type.

```clojure
(rust/item "fn greet(args: &[V]) -> V { s(&format!(\"Hello, {}\", disp(&args[0]))) }")
(defn main []
  (println (rust/call "greet" "Ada"))
  (println (rust/expr "V::Int(to_i64(&args[0]).abs())" -42)))
```

Use `--rust-dep NAME=VERSION` for a registry crate or
`--rust-path NAME=PATH` for a local Cargo crate. Repeat either option to add
more dependencies. Local paths resolve relative to the working directory.
For example, this creates and builds a Cargo project that can use `serde_json`
from its Rust interop forms.

```sh
cargo run -- app.clj --project my-app --rust-dep serde_json=1 --build
```

When reachable Rust interop is present, `--dce` retains Clojure functions
because Rust can refer to their generated symbols directly.

## Core.async

Require `[clojure.core.async :as async]` for channels in generated Rust.
Supported operations include fixed, dropping, sliding, and promise channels,
blocking and callback puts and takes, `offer!`, `poll!`, `timeout`,
`alts!`/`alts!!`, `alt!`/`alt!!`, and channel helpers such as `pipe` and
`into`.

```sh
cargo run -- examples/core_async.clj --project core-async-demo
cargo run --manifest-path core-async-demo/Cargo.toml
```

`go`, `go-loop`, and `thread` run on native threads. A waiting `<!` or
`>!` inside a `go` block occupies that thread. Channel transducers and
the higher-level pipeline, mult, mix, and pub APIs are currently unsupported.

## Software transactional memory

Use `ref` and `dosync` for transactional state. Transactions read a consistent
snapshot, see their own staged writes, and publish changes together. Conflicts
on refs written by `alter` or `ref-set`, or protected by `ensure`, retry the
transaction. `commute` reapplies its update to the latest committed value.

Ref validators run before commit. Ref watches and agent sends issued within
the transaction run after a successful commit. `io!` rejects calls inside
a transaction.

```sh
cargo run -- examples/stm.clj --project stm-demo
cargo run --manifest-path stm-demo/Cargo.toml
```

The runtime retains ref versions needed by active snapshots. JVM-specific ref
history tuning and introspection are unsupported.

## Source-mapped diagnostics

Use `--source-map` with file output to write an adjacent `.rs.map` file.
The JSON map records the input path and the start and end of each generated
Rust span with its original Clojure location. Lines and columns start at 1.
Use `--build` to emit Rust and its map, invoke `rustc`, and show the original
Clojure location and excerpt alongside each mapped diagnostic. With
`--project`, `--build` invokes `cargo build` instead.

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
REPL restores data-valued globals, atoms, and refs between evaluations,
including aliases to the same atom or ref. The REPL rebuilds functions and
refs with function validators or watches from their definitions, so state
held only in those values lasts for one evaluation. Rust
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
itself compiles. Its compiler uses `clojure.spec.alpha` to validate compilation
requests and top-level forms before code generation. The Rust binary is only
the bootstrap compiler:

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

Set `CLJ2RUST_DCE=1` when running `build.sh` to apply dead code elimination
throughout the bootstrap and example checks.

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
  them. Ref transactions run concurrently and serialize commits. `locking`
  uses a global reentrant lock. A program waits for futures and agent workers
  before it exits.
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
  `:count`, `:min-count`, `:max-count`, `:distinct`), `map-of`, `every-kv`, `tuple`,
  `int-in`, `int-in-range?`, `inst-in`, `inst-in-range?`, `double-in`,
  the regex ops `cat`, `alt`, `*`, `+`, `?`, `&`, `keys*`,
  `valid?`, `conform`, `conformer`, `unform`, `registry`, `get-spec`, `explain`, `explain-str`, `explain-data` (with
  predicate source forms), `explain-out`, `assert`, `check-asserts`,
  `check-asserts?`, `form`, `describe`,
  `spec?`, `regex?`, `fdef`, `fspec`, `multi-spec`, `gen`,
  `exercise`, `exercise-fn`, `with-gen`; `clojure.spec.gen.alpha` (`sample`, `generate`,
  `elements`, `return`, `fmap`, `such-that`, `one-of`, `choose`, `vector`,
  `tuple` and type generators); `clojure.spec.test.alpha/check`.
  `binding` supports Spec's `*coll-check-limit*`, `*coll-error-limit*`,
  and `*fspec-iterations*`.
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
- `clojure.spec.test.alpha/instrument` (calls are compiled to direct
  function calls).

Known limitations of the runtime:

- Every field of a `deftype` is mutable (metadata such as `^:mutable` is
  ignored by the reader).
- Thread safety costs some speed: map-heavy code runs about 30% slower than
  the earlier single-threaded runtime.
- `try` and `binding` bodies are Rust closures; `recur` through them uses
  a parked-argument handoff rather than a direct jump.

## Transducers

Omit the collection argument from operations such as `map`, `filter`,
`take`, and `partition-all` to build transducers. Compose them with `comp`.
Use `transduce` to reduce, `into` to collect, `sequence` to produce a lazy
sequence, or `eduction` to apply the transformation anew for each reduction.

```clojure
(def xf (comp (filter odd?) (map inc) (take 3)))
(into [] xf (range 20))     ; => [2 4 6]
(transduce xf + (range 20)) ; => 12
```

Use `completing` to give a custom reducing function a completion step.
