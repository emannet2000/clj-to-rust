#!/usr/bin/env bash
set -euo pipefail

compiler=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cat > "$tmp/error.clj" <<'CLJ'
(loop [i 0]
  (try
    (recur (inc i))
    (catch Exception e 0)))
CLJ
if "$compiler" "$tmp/error.clj" --build > "$tmp/build.out" 2> "$tmp/build.err"; then
  echo "Expected rustc to reject recur inside try" >&2
  exit 1
fi
grep -F "Clojure source: $tmp/error.clj:3:5" "$tmp/build.err" > /dev/null
python3 - "$tmp/error.rs.map" "$tmp/error.clj" <<'PY'
import json
import sys

with open(sys.argv[1]) as map_file:
    source_map = json.load(map_file)
assert source_map["source"] == sys.argv[2]
assert any(span["original"] == [3, 5] for span in source_map["spans"])
PY

cat > "$tmp/repl.clj" <<'CLJ'
(def counter (atom {:value 0}))
(def alias counter)
(swap! counter update :value inc)
@alias
(defmacro twice [x] `(+ ~x ~x))
(twice 21)
(loop [i 0]
  (try
    (recur (inc i))
    (catch Exception e 0)))
@counter
:reset
counter
:quit
CLJ
cat > "$tmp/repl.expected" <<'OUT'
counter
alias
{:value 1}
{:value 1}
twice
42
{:value 1}
OUT
"$compiler" --repl < "$tmp/repl.clj" > "$tmp/repl.out" 2> "$tmp/repl.err"
diff -u "$tmp/repl.expected" "$tmp/repl.out"
grep -F 'Clojure source: <repl>:9:5' "$tmp/repl.err" > /dev/null
grep -F "unable to resolve symbol 'counter'" "$tmp/repl.err" > /dev/null
