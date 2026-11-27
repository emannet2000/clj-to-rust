#!/usr/bin/env bash
set -euo pipefail

compiler=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/demo"
cat > "$tmp/demo/linked.clj" <<'CLJ'
(ns demo.linked)
(defn unused-library-function [] :unused)
(defn next-value [n] (inc n))
CLJ
cat > "$tmp/main.clj" <<'CLJ'
(ns dce-demo (:require [demo.linked :as linked]))
(defn dead-left [x] (dead-right x))
(defn- dead-right [x] (dead-left x))
(defn leaf [n] (linked/next-value n))
(defn root [n] (leaf n))
(def callback root)
(defn top-level-value [] :loaded)
(println (top-level-value))
(defn main [] (println (callback 41)))
CLJ

"$compiler" "$tmp/main.clj" --stdout > "$tmp/full.rs"
grep -F 'fn f_dead_left(' "$tmp/full.rs" > /dev/null
"$compiler" "$tmp/main.clj" --dce -o "$tmp/optimized.rs" > /dev/null
if grep -E '^fn f_(dead_left|dead_right|.*unused_library_function)\(' "$tmp/optimized.rs" > /dev/null; then
  echo "Found an unreachable function in optimized Rust" >&2
  exit 1
fi
grep -F 'fn f_leaf(' "$tmp/optimized.rs" > /dev/null
grep -F 'fn f_main(' "$tmp/optimized.rs" > /dev/null
rustc --edition 2021 -o "$tmp/optimized" "$tmp/optimized.rs"
printf ':loaded\n42\n' > "$tmp/expected"
"$tmp/optimized" > "$tmp/out"
diff -u "$tmp/expected" "$tmp/out"

# Elimination still checks unreachable function definitions for errors.
printf '(defn unused-broken [] (missing-function))\n' > "$tmp/broken.clj"
if "$compiler" "$tmp/broken.clj" --dce --stdout > /dev/null 2> "$tmp/broken.err"; then
  echo "Expected an unresolved function to fail with --dce" >&2
  exit 1
fi
grep -F "unable to resolve symbol 'missing-function'" "$tmp/broken.err" > /dev/null
