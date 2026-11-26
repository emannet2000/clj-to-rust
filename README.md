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
cargo test                    # reader unit tests
scripts/test_examples.sh      # transpile, rustc, run and diff examples/*.cljd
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
6. checks the supported `hello`, `features`, `macros`, and `more`
   examples and the feature probes. A transpilation, Rust build, execution,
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
- `src/compiler.rs`: code generator. Each expression becomes one Rust
  expression of type `V`. Locals are `let` bindings in block expressions.
  `loop`/`recur` become labelled Rust loops. Closures copy the locals they
  can see, so they own their values. `try`/`throw` use `catch_unwind` and a
  parked exception value.
- `runtime/cljd_rt.rs`: the runtime, embedded in every output file.
  `build.rs` scans it for `c_*`, `str_*` and `math_*` functions, so the
  generator only emits calls to functions that exist.

## Status

Ported and tested:

- Reader: lists, vectors, maps, sets, strings, chars, numbers, keywords,
  quote, deref, `#()`, `#{}`, `#_`, metadata (ignored).
- `def`, `defn`/`defn-` (multi-arity, variadic, docstrings), `fn`
  (including named `fn`), `let` (vector and map destructuring, `:keys`,
  `:strs`, `:syms`, `:or`, `:as`, `&`), `loop`/`recur`, `if`, `if-not`,
  `when`, `when-not`, `if-let`, `when-let`, `cond`, `case`, `do`, `and`,
  `or`, `->`, `->>`, `doseq` (with `:when` and `:let`), `dotimes`,
  `try`/`catch`/`finally` (one catch clause), `throw`, `quote`, `comment`.
- Core functions: arithmetic, comparison, predicates, printing
  (`println`, `pr-str`, `str`, ...), collections (vectors, lists, maps,
  sets, `assoc`, `update`, `get-in`, `group-by`, ...), sequence functions
  (`map`, `filter`, `reduce`, `take-while`, `partition-by`, ...), atoms
  (`atom`, `deref`, `swap!`, `reset!`), `str/join` and friends,
  `dart:math` functions (`math/sqrt`, ...).
- Macros: `defmacro` (single and multi-arity), syntax-quote with `~`, `~@`
  and `x#` auto-gensyms, `gensym`, destructuring in macro parameters, helper
  `defn`s, and macros from required `.clj` namespaces found next to the input
  (`macro-util.clj` for `macros.cljd`). Macro bodies run in a small
  interpreter (`src/macros.rs`) that calls the same runtime functions as the
  generated program. Syntax-quote in ordinary code builds data at run time.
- `examples/` programs passing (output identical to the `.expected` file):
  `hello`, `features`, `macros`, `more`.
- Self-hosting: `selfhost/cljd2rust.clj` is a complete port of the reader,
  compiler and CLI. Built with the Rust compiler, it reproduces itself
  byte-for-byte (`selfhost/build.sh`), emits exactly the same Rust as the
  Rust compiler for its own source, and translates and runs `hello`,
  `features`, `macros`, `more` and `selfhost/tests/probe.clj`.

Not ported yet (each makes the transpiler report a compile error instead of
emitting broken code):

- Macro bodies: `loop`/`recur`, `->`, map destructuring beyond `:keys`,
  `case`, and interop are not supported in macro code yet. `.cljd` namespaces
  required by a program are not linked (only their macros are loaded).
- Protocols, records, types, `reify`, `extend-type`, `defmulti`, `definterface`.
- Lazy sequences (`lazy-seq`, `iterate`, `repeatedly`). All sequences are
  materialized eagerly, so infinite sequences do not work.
- Java/Dart interop beyond the small `dart:math` and string tables
  (`Exception.`, `(.method obj)`, constructors, `definterface`).
- Clojure Spec, `future`/`promise`, agents, refs/STM, `binding`, `with-open`,
  `delay`, transients, `letfn`, `for` comprehensions.
- The ClojureDart Flutter DSL.

Known limitations of the current runtime:

- Maps and sets are insertion-ordered vectors with linear lookup (O(n) per
  access). Correct, but slow for large collections.
- `try` bodies are Rust closures, so `recur` inside `try` does not compile.
- Division of two integers returns an integer when exact, otherwise a float.
