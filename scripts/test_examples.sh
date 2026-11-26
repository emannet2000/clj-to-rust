#!/usr/bin/env bash
# Transpile each examples/*.cljd with cljd2rust, compile with rustc, run,
# and compare stdout with the matching .expected file.
set -uo pipefail
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -d "$HERE/examples" ]; then
  EX="${EXAMPLES:-$HERE/examples}"
else
  EX="${EXAMPLES:-$HERE/../examples}"
fi
BIN="$HERE/target/debug/cljd2rust"
OUT="$(mktemp -d "${TMPDIR:-/tmp}/cljd2rust-test.XXXXXX")"
trap 'rm -rf "$OUT"' EXIT
(cd "$HERE" && cargo build -q) || { echo "FAIL: build"; exit 1; }
pass=0; total=0
for src in "$EX"/*.cljd; do
  n="$(basename "$src" .cljd)"; total=$((total+1))
  if ! "$BIN" "$src" -o "$OUT/$n.rs" 2>"$OUT/$n.terr"; then
    echo "TRANSPILE $n: $(cat "$OUT/$n.terr")"; continue
  fi
  if ! rustc --edition 2021 -o "$OUT/$n" "$OUT/$n.rs" 2>"$OUT/$n.rerr"; then
    echo "RUSTC $n: $(grep -m1 -A3 '^error' "$OUT/$n.rerr" | tr '\n' ' ' | head -c 300)"; continue
  fi
  if ! timeout 60 "$OUT/$n" >"$OUT/$n.out" 2>"$OUT/$n.run"; then
    echo "RUN $n: $(head -c 300 "$OUT/$n.run")"; continue
  fi
  if diff -u "$EX/$n.expected" "$OUT/$n.out" >/dev/null; then
    echo "ok: $n"; pass=$((pass+1))
  else
    echo "OUTPUT $n: differs from $n.expected"
  fi
done
echo "passed $pass / $total"
