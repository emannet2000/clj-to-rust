#!/usr/bin/env bash
# Bootstrap the self-hosted transpiler.
#
#   stage0 = the bootstrap compiler: the hand-written Rust binary by default,
#            or any existing stage with BOOT=./stage2
#   stage1 = stage0 compiles selfhost/clj2rust.clj
#   stage2 = stage1 compiles the same source
#   stage3 = stage2 compiles the same source
#
# Self-hosting is established when stage2.rs == stage3.rs, i.e. the compiler
# reproduces itself exactly.  Set SKIP_EXAMPLES=1 to stop after that check.
# Set CLJ2RUST_DCE=1 to build and test the self-hosted compiler with --dce.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$HERE"

BOOT="${BOOT:-$HERE/../target/release/clj2rust}"
[ -x "$BOOT" ] || { echo "missing stage0 compiler: $BOOT" >&2; exit 1; }
flags=()
if [ "${CLJ2RUST_DCE:-0}" = "1" ]; then
  flags+=(--dce)
fi

python3 gen.py "$BOOT"

cat header.clj runtime_text.clj rt_fns.clj reader.clj compiler.clj main.clj \
  > clj2rust.clj

echo "== stage0 -> stage1 =="
"$BOOT" clj2rust.clj "${flags[@]}" -o stage1.rs
rustc --edition 2021 -O -o stage1 stage1.rs

echo "== stage1 -> stage2 =="
./stage1 clj2rust.clj "${flags[@]}" -o stage2.rs
rustc --edition 2021 -O -o stage2 stage2.rs

echo "== stage2 -> stage3 =="
./stage2 clj2rust.clj "${flags[@]}" -o stage3.rs

if ! cmp -s stage2.rs stage3.rs; then
  echo "NOT A FIXED POINT: stage2.rs differs from stage3.rs" >&2
  diff -u stage2.rs stage3.rs | head -60 >&2 || true
  exit 1
fi
echo "SELF-HOSTING OK: stage2.rs == stage3.rs"

# stage1.rs was produced by the Rust compiler, stage2.rs by the self-hosted
# one.  Equal output means the port is a drop-in replacement.
if cmp -s stage1.rs stage2.rs; then
  echo "DROP-IN OK: the bootstrap compiler and stage1 emit identical Rust"
else
  echo "note: stage1.rs and stage2.rs differ ($(diff stage1.rs stage2.rs | wc -l) diff lines)"
fi

# gen.py asks the bootstrap compiler for --runtime-source.  The self-hosted
# stage must answer it too, or the bootstrap cannot be repeated without the
# Rust binary (BOOT=./stage2 ./build.sh).
echo "== self-hosted runtime source =="
rt="$(mktemp -d "${TMPDIR:-/tmp}/clj2rust-runtime.XXXXXX")"
"$BOOT" --runtime-source > "$rt/boot.rs"
./stage2 --runtime-source > "$rt/stage2.rs"
if ! cmp -s "$rt/boot.rs" "$rt/stage2.rs"; then
  echo "RUNTIME SOURCE: stage2 differs from the bootstrap runtime" >&2
  diff -u "$rt/boot.rs" "$rt/stage2.rs" | head -40 >&2 || true
  rm -rf "$rt"
  exit 1
fi
rm -rf "$rt"
echo "RUNTIME SOURCE OK: stage2 reproduces the embedded runtime"

if [ "${SKIP_EXAMPLES:-0}" = "1" ]; then
  exit 0
fi

# These examples exercise features supported by the self-hosted compiler.
echo "== self-hosted compiler on supported examples =="
tmp="$(mktemp -d "${TMPDIR:-/tmp}/clj2rust-selfhost.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
for name in hello features macros more collections core_more effects errors functions protocols spec regex sorted multi macros2 exceptions interop concurrency spec2 core_async stm transducers; do
  ./stage2 "$HERE/../examples/$name.clj" "${flags[@]}" -o "$tmp/$name.rs"
  rustc --edition 2021 -o "$tmp/$name" "$tmp/$name.rs"
  timeout 60 "$tmp/$name" >"$tmp/$name.out"
  diff -u "$HERE/../examples/$name.expected" "$tmp/$name.out"
  echo "ok: $name"
done

# A feature probe: both compilers must translate it and produce the same
# output as the recorded .expected file.
echo "== feature probe =="
bins=("$BOOT")
[ "$BOOT" -ef ./stage2 ] || bins+=(./stage2)
for bin in "${bins[@]}"; do
  name="$(basename "$bin")"
  "$bin" tests/probe.clj "${flags[@]}" -o "$tmp/probe-$name.rs"
  rustc --edition 2021 -o "$tmp/probe-$name" "$tmp/probe-$name.rs"
  "$tmp/probe-$name" >"$tmp/probe-$name.out" 2>&1
  if diff -q tests/probe.expected "$tmp/probe-$name.out" >/dev/null; then
    echo "ok: probe ($name)"
  else
    echo "OUTPUT probe ($name): differs from probe.expected" >&2
    diff -u tests/probe.expected "$tmp/probe-$name.out" >&2 || true
    exit 1
  fi
done

echo "== CLI, mapped diagnostics, REPL, and dead code elimination =="
for bin in "${bins[@]}"; do
  bash tests/cli.sh "$bin"
  bash tests/dce.sh "$bin"
  bash tests/rust-interop.sh "$bin"
  echo "ok: CLI ($(basename "$bin"))"
done

bash tests/lein.sh ./stage2
