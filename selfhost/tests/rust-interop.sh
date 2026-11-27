#!/usr/bin/env bash
set -euo pipefail
compiler=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/local crate/src"
cat > "$tmp/local crate/Cargo.toml" <<'TOML'
[package]
name = "native-math"
version = "0.1.0"
edition = "2021"
TOML
printf 'pub fn triple(x: i64) -> i64 { 3 * x }\n' > "$tmp/local crate/src/lib.rs"
cat > "$tmp/main.clj" <<'CLJ'
(rust/item "fn triple(args: &[V]) -> V { V::Int(native_math::triple(to_i64(&args[0]))) }")
(defn native-helper [x] (+ x 1))
(defn main []
  (println (rust/call "triple" 14)
           (rust/expr "f_native_helper(args)" 41)
           (rust/expr "V::Int(args.len() as i64)" 1 2 3)))
CLJ
"$compiler" "$tmp/main.clj" --dce --project "$tmp/app" --rust-path "native-math=$tmp/local crate" --build
test "$("$tmp/app/target/debug/app")" = "42 42 3"
"$compiler" "$tmp/main.clj" --project "$tmp/registry" --rust-dep 'serde=1'
grep -Fx 'serde = "1"' "$tmp/registry/Cargo.toml"
if "$compiler" "$tmp/main.clj" --stdout --rust-dep 'serde=1'; then
  echo 'Expected Cargo dependency options to require --project' >&2
  exit 1
fi
