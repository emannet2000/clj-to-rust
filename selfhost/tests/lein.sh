#!/usr/bin/env bash
set -euo pipefail

compiler=$(realpath "$1")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

mkdir -p src/demo shared/demo
cat > project.clj <<'CLJ'
(defproject demo "0.1.0"
  :main demo.core
  :source-paths ["src" "shared"])
CLJ
cat > src/demo/core.cljc <<'CLJ'
(ns demo.core
  #?(:clj2rust (:require [demo.math :as math])
     :clj (:require [unavailable.java])))
#?(:clj (def unused (missing-symbol)))
(defn -main [& args]
  (println (first args) (math/calculate) [0 #?@(:clj2rust [1 2] :default [3])]))
CLJ
cat > shared/demo/math.clj <<'CLJ'
(ns demo.math)
(defn calculate []
  (let [half (+ 1/3 (/ 1 6))]
    (assert (= half 2/4))
    (assert (= :found (get {half :found} 1/2)))
    (assert (> 9007199254740993/2 9007199254740991/2))
    (assert (= -1/2 (/ 3 -6)))
    (assert (= 1 (* half 2)))
    (assert (= 2.5 (+ half 2.0)))
    #?(:default half)))
CLJ

"$compiler" lein compile > stdout.rs
"$compiler" lein compile -o app.rs > output.log
cmp app.rs stdout.rs
test ! -s output.log
rustc --edition 2021 app.rs -o app
test "$(./app demo)" = "demo 1/2 [0 1 2]"

expect_error() {
  if "$compiler" lein compile > failed.rs 2> errors; then
    echo "Expected project compilation to fail" >&2
    exit 1
  fi
  test ! -s failed.rs
  grep -F "$1" errors > /dev/null
}

cp shared/demo/math.clj src/demo/math.clj
expect_error 'duplicate namespace demo.math: src/demo/math.clj and shared/demo/math.clj'
mv src/demo/math.clj math.backup
printf '\n(defn broken [] (unknown-value))\n' >> shared/demo/math.clj
expect_error "shared/demo/math.clj (namespace demo.math): line 12: unable to resolve symbol 'unknown-value'"
mv shared/demo/math.clj broken.backup
expect_error 'src/demo/core.cljc (namespace demo.core): line 2: missing namespace demo.math; searched: src, shared'

mkdir -p lib/src/library inner/source/library
cat > project.clj <<'CLJ'
(defproject demo "0.1.0"
  :main demo.core
  :local-dependencies ["lib" "inner/project.clj"])
CLJ
cat > lib/project.clj <<'CLJ'
(defproject outer "0.1.0" :local-dependencies ["../inner"])
CLJ
cat > inner/project.clj <<'CLJ'
(defproject inner "0.1.0" :source-paths ["source"])
CLJ
cat > src/demo/core.cljc <<'CLJ'
(ns demo.core (:require [library.outer :as outer]))
(defn -main [& args] (println (outer/run (first args))))
CLJ
cat > lib/src/library/outer.clj <<'CLJ'
(ns library.outer (:require [library.inner :as inner]))
(defn run [argument] (inner/run argument))
CLJ
cat > inner/source/library/inner.clj <<'CLJ'
(ns library.inner)
(defmacro broken [] '(unknown-form))
(defn run [argument] (if argument (throw "from library") :ok))
CLJ
"$compiler" lein check > check.out
grep -F 'library.inner -> lib/../inner/source/library/inner.clj' check.out
grep -F 'library.outer -> lib/src/library/outer.clj' check.out
grep -F 'demo.core -> src/demo/core.cljc' check.out
"$compiler" lein compile -o transitive.rs
rustc --edition 2021 transitive.rs -o transitive
test "$(./transitive)" = ":ok"
if ./transitive fail > /dev/null 2> errors; then exit 1; fi
grep -F 'Uncaught exception: from library' errors
grep -F 'library.inner (inner/source/library/inner.clj:3:' errors

cp inner/source/library/inner.clj inner.backup
printf '(ns library.inner (:require [library.missing]))\n' > inner/source/library/inner.clj
expect_error 'missing namespace library.missing'
grep -F 'required by library.outer (lib/src/library/outer.clj:1)' errors
grep -F 'required by demo.core (src/demo/core.cljc:1)' errors
cp inner.backup inner/source/library/inner.clj
printf '(ns demo.core (:require [library.inner :as inner]))\n(defn -main []\n  (inner/broken))\n' > src/demo/core.cljc
expect_error "unable to resolve symbol 'unknown-form'"
grep -F 'macro inner/broken called at line 3:3; defined at lib/../inner/source/library/inner.clj:2' errors
if "$compiler" lein check > failed.out 2> errors; then exit 1; fi
test ! -s failed.out
grep -F 'macro inner/broken called at line 3:3' errors
printf '\n(defmacro explode [] (throw "expansion failure"))\n' >> inner/source/library/inner.clj
sed 's/inner\/broken/inner\/explode/' src/demo/core.cljc > src/demo/explode.clj
mv src/demo/explode.clj src/demo/core.cljc
expect_error 'expansion failure'
grep -F 'macro inner/explode called at line 3:3; defined at lib/../inner/source/library/inner.clj:5' errors

printf '(defproject inner "0.1.0" :local-dependencies [".."])\n' > inner/project.clj
expect_error 'local project dependency cycle: project.clj -> lib/project.clj -> lib/../inner/project.clj'
"$compiler" lein new sample-app generated
"$compiler" lein check -f generated/project.clj > check.out
grep -F 'sample-app.greeting -> generated/src/sample_app/greeting.cljc' check.out
"$compiler" lein compile -f generated/project.clj > template.rs
rustc --edition 2021 template.rs -o template
test "$(./template)" = 'Hello, world!'
if "$compiler" lein new sample-app generated > /dev/null 2> errors; then exit 1; fi
test -f generated/project.clj

# Check/test/deps tooling and portable output use the same project graph.
printf '(defproject inner "0.1.0" :source-paths ["source"])\n' > inner/project.clj
cp inner.backup inner/source/library/inner.clj
cat > src/demo/core.cljc <<'CLJ'
(ns demo.core (:require [library.outer :as outer]))
(defn -main [& args] (println (outer/run (first args))))
CLJ
"$compiler" lein deps --tree > deps.out
grep -F '  inner/project.clj [shared]' deps.out
"$compiler" lein check --json > check.json
python3 -c 'import json; d = json.load(open("check.json")); assert d["ok"] and not d["diagnostics"]; assert any(x["namespace"] == "library.inner" for x in d["namespaces"])'
"$compiler" lein compile -f "$tmp/project.clj" -o original.rs
mkdir -p copy
cp -r project.clj src lib inner copy
"$compiler" lein compile -f "$tmp/copy/project.clj" -o copied.rs
cmp original.rs copied.rs
if grep -F "$tmp" original.rs; then exit 1; fi

mkdir -p test/demo
cat > test/demo/core_test.cljc <<'CLJ'
(ns demo.core-test (:require [clojure.test :as t :refer [deftest is testing]]))
(deftest passing (testing "positive" (is (= 1 1))))
(t/deftest failing
  (testing "nested"
    (t/is false "expected failure")))
(deftest runs-after-failure (is true))
CLJ
if "$compiler" lein test > tests.out 2> tests.err; then exit 1; fi
grep -F 'ok demo.core-test/passing' tests.out
grep -F 'ok demo.core-test/runs-after-failure' tests.out
grep -F 'Tests: 3 Failures: 1' tests.out
grep -F 'FAIL demo.core-test/failing: assertion failed: expected failure' tests.err
grep -F 'test/demo/core_test.cljc:5:' tests.err

python3 - "$compiler" <<'PY'
import json
import pathlib
import queue
import subprocess
import sys
import threading

compiler = sys.argv[1]
library = pathlib.Path("inner/source/library/inner.clj")
manifest = pathlib.Path("inner/project.clj")
original = library.read_text()
original_manifest = manifest.read_text()
process = subprocess.Popen([compiler, "lein", "check", "--json", "--watch"],
                           stdout=subprocess.PIPE, text=True)
lines = queue.Queue()

def read_lines():
    for line in process.stdout:
        lines.put(json.loads(line))

threading.Thread(target=read_lines, daemon=True).start()
try:
    assert lines.get(timeout=15)["ok"]
    library.write_text("(ns library.inner)\n(defn run [x] (missing))\n")
    failure = lines.get(timeout=15)
    diagnostic = failure["diagnostics"][0]
    assert not failure["ok"]
    assert diagnostic["namespace"] == "library.inner" and diagnostic["line"] == 2
    assert diagnostic["file"].endswith("inner/source/library/inner.clj")
    library.write_text(original)
    assert lines.get(timeout=15)["ok"]
    manifest.write_text('(defproject inner "0.1.0" :source-paths ["wrong"])\n')
    assert not lines.get(timeout=15)["ok"]
    manifest.write_text(original_manifest)
    assert lines.get(timeout=15)["ok"]
finally:
    process.terminate()
    process.wait(timeout=5)
    library.write_text(original)
    manifest.write_text(original_manifest)
PY
