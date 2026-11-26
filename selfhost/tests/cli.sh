#!/usr/bin/env bash
set -euo pipefail

compiler=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# A rustc stand-in that rejects programs containing the string
# "force-rustc-error", reporting the error at that literal's position in the
# generated Rust, and runs the real rustc otherwise.
cat > "$tmp/rustc-stub" <<'SH'
#!/usr/bin/env bash
src=
for a in "$@"; do case "$a" in *.rs) src=$a ;; esac; done
needle='s("force-rustc-error")'
if [ -n "$src" ] && grep -qF "$needle" "$src"; then
  awk -v f="$src" -v n="$needle" \
    'index($0, n) { printf "error: forced failure\n --> %s:%d:%d\n", f, NR, index($0, n); exit }' \
    "$src" >&2
  exit 1
fi
exec "${REAL_RUSTC:-rustc}" "$@"
SH
chmod +x "$tmp/rustc-stub"

cat > "$tmp/error.clj" <<'CLJ'
(defn main []
  (println
    (str "force-rustc-error")))
CLJ
if RUSTC="$tmp/rustc-stub" "$compiler" "$tmp/error.clj" --build > "$tmp/build.out" 2> "$tmp/build.err"; then
  echo "Expected the rustc stub to reject the program" >&2
  exit 1
fi
grep -F "Clojure source: $tmp/error.clj:3:10" "$tmp/build.err" > /dev/null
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
(do
  (+ 1 2)
  (str "force-rustc-error"))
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
RUSTC="$tmp/rustc-stub" "$compiler" --repl < "$tmp/repl.clj" > "$tmp/repl.out" 2> "$tmp/repl.err"
diff -u "$tmp/repl.expected" "$tmp/repl.out"
grep -F 'Clojure source: <repl>:9:8' "$tmp/repl.err" > /dev/null
grep -F "unable to resolve symbol 'counter'" "$tmp/repl.err" > /dev/null
