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

# --project writes a minimal Cargo project around the generated program.
cat > "$tmp/project.clj" <<'CLJ'
(defn main []
  (println (str "project ok")))
CLJ
"$compiler" "$tmp/project.clj" --project "$tmp/my-app" > /dev/null
test -f "$tmp/my-app/Cargo.toml"
test -f "$tmp/my-app/src/main.rs"
test -f "$tmp/my-app/.gitignore"
grep -F 'name = "my-app"' "$tmp/my-app/Cargo.toml" > /dev/null
rustc --edition 2021 -o "$tmp/project-bin" "$tmp/my-app/src/main.rs"
test "$("$tmp/project-bin")" = "project ok"

# --source-map writes the map next to the project's main.rs.
"$compiler" "$tmp/project.clj" --project "$tmp/mapped-app" --source-map > /dev/null
test -f "$tmp/mapped-app/src/main.rs.map"

# --build runs cargo in the project and maps diagnostics back to Clojure.
if command -v cargo > /dev/null; then
  mkdir "$tmp/workspace"
  printf '[workspace]\nmembers = []\n' > "$tmp/workspace/Cargo.toml"
  "$compiler" - --project "$tmp/workspace/build" --build < "$tmp/project.clj" > /dev/null
  test "$(cargo run --quiet --manifest-path "$tmp/workspace/build/Cargo.toml")" = "project ok"
  if RUSTC="$tmp/rustc-stub" "$compiler" "$tmp/error.clj" --project "$tmp/broken-app" --build \
      > /dev/null 2> "$tmp/project-build.err"; then
    echo "Expected cargo build to reject the program" >&2
    exit 1
  fi
  grep -F "Clojure source: $tmp/error.clj:3:10" "$tmp/project-build.err" > /dev/null
fi

# --project cannot be combined with a single-file destination.
if "$compiler" "$tmp/project.clj" --project "$tmp/conflict" --stdout > /dev/null 2>&1; then
  echo "Expected --project with --stdout to fail" >&2
  exit 1
fi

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
(def account (ref 2))
(def account-alias account)
(dosync (alter account + 3))
@account-alias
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
account
account-alias
5
5
OUT
RUSTC="$tmp/rustc-stub" "$compiler" --repl < "$tmp/repl.clj" > "$tmp/repl.out" 2> "$tmp/repl.err"
diff -u "$tmp/repl.expected" "$tmp/repl.out"
grep -F 'Clojure source: <repl>:9:8' "$tmp/repl.err" > /dev/null
grep -F "unable to resolve symbol 'counter'" "$tmp/repl.err" > /dev/null
