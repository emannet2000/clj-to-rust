;; Code generator for the self-hosted clj2rust: forms -> Rust source.
;;
;; This is a Clojure port of src/compiler.rs, written in the subset that
;; clj2rust itself supports, so the transpiler can compile itself.

(def ^:dynamic *cf-source* nil)
(def ^:dynamic *cf-form-origin* nil)

(defn cf-in-source [f compile-form]
  (binding [*cf-source* (when (:file f) (str (:file f) " (namespace " (:namespace f) "): "))
            *cf-form-origin* f]
    (compile-form)))

(defn cf-err [f msg]
  (let [frames (get (:macro-traces *cf-form-origin*) [(:line f) (get f :column 1)])]
    (throw (str *cf-source* "line " (:line f) ": " msg
                (apply str (map (fn [frame] (str "\n  " frame)) frames))))))

(defn cf-form [k v line]
  {:k k :v v :line line})

(defn cf-empty-env []
  {:locals [] :recur nil})

(defn cf-sym-name [f]
  (if (= :sym (:k f)) (:v f) nil))

(defn cf-kw-name [f]
  (if (= :kw (:k f)) (:v f) nil))

(defn cf-env-lookup [env name]
  (loop [ls (reverse (:locals env))]
    (if (empty? ls)
      nil
      (let [pair (first ls)]
        (if (= (first pair) name)
          (second pair)
          (recur (rest ls)))))))

(defn cf-env-add [env name r]
  (update env :locals conj [name r]))

(defn cf-new []
  (atom {:defs {} :aliases {} :refers {} :counter 0 :try-recurs 0}))

(defn cf-fresh [st base]
  (let [s (swap! st update :counter inc)]
    (str base (:counter s))))

(defn cf-has-rt? [name]
  (contains? rt-fns name))

(defn cf-upper-first? [s]
  (and (> (count s) 0)
       (= (first (chars s)) (str/upper-case (first (chars s))))
       (not= (first (chars s)) (str/lower-case (first (chars s))))))

(defn cf-munge [name]
  (loop [cs (chars name) out ""]
    (if (empty? cs)
      out
      (let [c (first cs)
            more (rest cs)]
        (recur more
               (str out
                    (cond
                      (or (rd-alpha? c) (rd-digit? c) (= c "_")) c
                      (= c "-") "_"
                      (= c "?") "_Q"
                      (= c "!") "_B"
                      (= c ">") "_GT"
                      (= c "<") "_LT"
                      (= c "=") "_EQ"
                      (= c "*") "_ST"
                      (= c "+") "_PL"
                      (= c "/") "_SL"
                      (= c ".") "_DT"
                      (= c "&") "_AMP"
                      (= c "%") "_PCT"
                      :else (str "_x" (rust-hex (char-code c)) "_"))))))))

(defn cf-lib-prefix [lib]
  (case lib
    "clojure.math" "math_"
    "clojure.string" "str_"
    "clojure.core.async" "async_"
    ("clojure.spec.alpha" "cljs.spec.alpha") "spec_"
    ("clojure.spec.gen.alpha" "cljs.spec.gen.alpha") "gen_"
    ("clojure.spec.test.alpha" "cljs.spec.test.alpha") "stest_"
    nil))

;; ---------------------------------------------------------------------------
;; Program

(spec/def ::k #{:nil :bool :int :float :ratio :str :char :kw :sym :list :vector
                :map :set :fnlit :quote :deref :syntax-quote :unquote :unquote-splice})
(spec/def ::v any?)
(spec/def ::line (spec/and int? pos?))
(spec/def ::column (spec/and int? pos?))
(spec/def ::dead-function? boolean?)

(defn cf-form-payload? [form]
  (let [value (:v form)]
    (case (:k form)
      :nil (nil? value)
      :bool (boolean? value)
      :int (int? value)
      :float (number? value)
      :ratio (and (vector? value) (= 2 (count value)) (every? integer? value))
      (:str :char :kw :sym) (string? value)
      (:list :vector :set :fnlit) (vector? value)
      :map (and (vector? value) (even? (count value)))
      (:quote :deref :syntax-quote :unquote :unquote-splice) (map? value)
      false)))

(spec/def ::form
  (spec/and (spec/keys :req-un [::k ::v ::line] :opt-un [::column ::dead-function?])
            cf-form-payload?))

(spec/def ::compile-request (spec/tuple string? string? boolean? boolean? boolean?))

(defn cf-compile-program [st forms invoke-main?]
  (doseq [f forms]
    (cf-in-source f (fn []
        (when-not (spec/valid? ::form f)
          (cf-err f (str "invalid compiler form\n" (spec/explain-str ::form f))))
        (when (= :list (:k f))
          (let [xs (:v f)
                h (cf-sym-name (first xs))]
            (case h
              "ns" (cf-read-ns st f xs)
              ("def" "defonce")
              (when-let [n (cf-sym-name (get xs 1))]
                (swap! st assoc-in [:defs n] :var))
              ("defn" "defn-")
              (when-let [n (cf-sym-name (get xs 1))]
                (swap! st assoc-in [:defs n] :fn))
              "defmacro" nil
              nil))))))
  (let [items (atom [])
        main-stmts (atom [])]
    (doseq [f forms]
      (cf-in-source f (fn []
          (let [xs (if (= :list (:k f)) (:v f) [])
                h (cf-sym-name (first xs))]
            (case h
              "ns" nil
              "defmacro" nil
              "rust/item"
              (let [code (get xs 1)]
                (when-not (and (= 2 (count xs)) (= :str (:k code)))
                  (cf-err f "rust/item needs one literal Rust string"))
                (swap! items conj (cf-located st f (str (:v code) "\n"))))
              ("def" "defonce") (swap! items conj (cf-located st f (cf-def-item st f xs)))
              ("defn" "defn-")
              (let [item (cf-defn-item st f xs)]
                (when-not (:dead-function? f)
                  (swap! items conj (cf-located st f item))))
              (swap! main-stmts conj (str "let _ = " (cf-expr st f (cf-empty-env)) ";")))))))
    (cond
      (and (:project-entry @st) (= :fn (get (:defs @st) "-main")))
      (swap! main-stmts conj
             (str "f_" (cf-munge "-main")
                  "(&std::env::args().skip(1).map(|arg| s(&arg)).collect::<Vec<_>>());"))
      (and invoke-main? (= :fn (get (:defs @st) "main")))
      (swap! main-stmts conj "f_main(&[]);")
      (:project-entry @st)
      (cf-in-source (:entry-form @st)
                    (fn [] (cf-err (:entry-form @st) "entry namespace must define -main or main"))))
    (str (apply str @items)
         "\nfn __clj_main() {\n"
         (apply str (map (fn [s] (str "    " s "\n")) @main-stmts))
         (if (:repl @st)
           "}\n\nfn main() {\n    run_repl_main(__clj_main);\n}\n"
           "}\n\nfn main() {\n    run_main(__clj_main);\n}\n"))))

(defn cf-read-ns [st f xs]
  (doseq [clause (drop 2 xs)]
    (when (and (= :list (:k clause))
               (= "require" (cf-kw-name (first (:v clause)))))
      (doseq [spec (rest (:v clause))]
        (let [pair? (or (= :vector (:k spec)) (= :list (:k spec)))
              lib (cond
                    pair? (let [v (:v spec)
                                firstf (first v)]
                            (cond
                              (= :str (:k firstf)) (:v firstf)
                              (= :sym (:k firstf)) (:v firstf)
                              :else (cf-err spec "bad :require entry")))
                    (= :sym (:k spec)) (:v spec)
                    :else (cf-err spec "bad :require entry"))
              more (if pair? (rest (:v spec)) [])]
          (when-let [prefix (cf-lib-prefix lib)]
            (loop [i 0]
              (when (< i (count more))
                (let [item (get more i)]
                  (cond
                    (and (= :kw (:k item)) (= "as" (:v item)))
                    (do
                      (when-let [a (cf-sym-name (get more (inc i)))]
                        (swap! st assoc-in [:aliases a] prefix))
                      (recur (+ i 2)))
                    (and (= :kw (:k item)) (= "refer" (:v item)))
                    (do
                      (let [names (get more (inc i))]
                        (when (and (some? names) (= :vector (:k names)))
                          (doseq [n (:v names)]
                            (when-let [nn (cf-sym-name n)]
                              (let [r (str prefix (cf-munge nn))]
                                (when (cf-has-rt? r)
                                  (swap! st assoc-in [:refers nn] r)))))))
                      (recur (+ i 2)))
                    :else (recur (inc i))))))))))))

(defn cf-def-item [st f xs]
  (let [name (cf-sym-name (get xs 1))]
    (when (nil? name) (cf-err f "def needs a symbol"))
    (let [n (count xs)
          value (cond
                  (= n 2) (cf-form :nil nil (:line f))
                  (= n 3) (get xs 2)
                  (= n 4) (get xs 3)
                  :else (cf-err f "def takes one value"))
          code (cf-expr st value (cf-empty-env))
          code (if (:repl @st)
                 (str "clj_repl_global(" (rust-str name) ", || " code ")")
                 code)]
      (str "static d_" (cf-munge name) ": Var = Var::new(|| RefCell::new(" code "));\n"))))

(defn cf-defn-item [st f xs]
  (let [name (cf-sym-name (get xs 1))]
    (when (nil? name) (cf-err f "defn needs a name"))
    (let [arities (cf-arities st f (vec (drop 2 xs)))
          body (cf-fn-arms st f arities (cf-empty-env))]
      (str "#[allow(unused_variables)]\nfn f_" (cf-munge name) "(args: &[V]) -> V " body "\n"))))

(defn cf-arities [st f tail0]
  (let [tail (vec tail0)
        tail (if (and (> (count tail) 1) (= :str (:k (first tail))))
               (vec (rest tail))
               tail)
        tail (if (and (> (count tail) 1) (= :map (:k (first tail))))
               (vec (rest tail))
               tail)
        firstf (first tail)]
    (cond
      (= :vector (:k firstf)) [[(:v firstf) (vec (rest tail))]]
      (= :list (:k firstf))
      (mapv (fn [clause]
              (if (= :list (:k clause))
                (let [parts (:v clause)
                      p (first parts)]
                  (if (= :vector (:k p))
                    [(:v p) (vec (rest parts))]
                    (cf-err clause "arity clause needs a parameter vector")))
                (cf-err clause "expected an arity clause")))
            tail)
      :else (cf-err f "function needs a parameter vector"))))

(defn cf-fn-arms [st f arities env]
  (let [branches
        (mapv
         (fn [arity]
           (let [params (first arity)
                 body (second arity)
                 amp (loop [i 0]
                       (cond
                         (>= i (count params)) nil
                         (= "&" (cf-sym-name (get params i))) i
                         :else (recur (inc i))))
                 fixed (if (some? amp) (vec (take amp params)) params)
                 rest-pat (if (some? amp) (get params (inc amp)) nil)
                 _ (when (and (some? amp) (nil? rest-pat))
                     (cf-err f "'&' needs a parameter after it"))
                 k (count fixed)
                 cond-str (if (some? rest-pat)
                            (str "__n >= " k)
                            (str "__n == " k))
                 label (cf-fresh st "'lp")
                 c0 (:counter @st)
                 pnames (mapv (fn [i] (str "p" i "_" c0))
                              (range 0 (+ k (if (some? rest-pat) 1 0))))
                 _ (swap! st assoc :counter (inc c0))
                 arm0 (apply str
                             (map-indexed
                              (fn [i pname]
                                (if (< i k)
                                  (str "let mut " pname " = args[" i "].clone(); ")
                                  (str "let mut " pname " = rest_seq(&args[" k "..]); ")))
                              pnames))
                 arm1 (str arm0 label ": loop { ")
                 inner-env {:locals (:locals env)
                            :recur {:label label :params pnames}}
                 r1 (reduce
                     (fn [acc i]
                       (let [e (first acc) o (second acc)]
                         (cf-bind st (get fixed i)
                                  (str (get pnames i) ".clone()") e o)))
                     [inner-env []]
                     (range 0 k))
                 env2 (first r1)
                 binds (second r1)
                 r2 (if (some? rest-pat)
                      (cf-bind st rest-pat (str (get pnames k) ".clone()") env2 binds)
                      [env2 binds])
                 env3 (first r2)
                 binds2 (second r2)
                 body-code (cf-do-block st body env3)
                 arm (str arm1
                          (apply str (map (fn [b] (str b " ")) binds2))
                          "break " body-code "; }")]
             (str "if " cond-str " { { " arm " } }")))
         arities)]
    (when (empty? branches)
      (cf-err f "function has no arity"))
    (str "{ let __n = args.len(); "
         (str/join " else " branches)
         " else { fail(\"Wrong number of args\") } }")))

;; ---------------------------------------------------------------------------
;; Expressions

(defn cf-expr [st f env]
  (let [code (cf-expr-code st f env)
        file (or (:source-file *cf-form-origin*) (:file *cf-form-origin*))]
    (cf-located st f
      (if file
        (str "{ let _clj_source = clj_source(" (rust-str file) ", "
             (rust-str (:namespace *cf-form-origin*)) ", " (:line f) ", "
             (get f :column 1) "); " code " }")
        code))))

(defn cf-located [st f code]
  (if (:mapped @st)
    (str "\n/*@clj:" (:line f) ":" (get f :column 1) "*/" code "\n/*@clj:end*/")
    code))

(defn cf-expr-code [st f env]
  (case (:k f)
    :nil "V::Nil"
    :bool (str "V::Bool(" (:v f) ")")
    :int (str "V::Int(" (:v f) "i64)")
    :float (str "V::Float(" (rust-float (:v f)) "f64)")
    :ratio (let [[p q] (:v f)] (str "ratio(" p "i128, " q "i128)"))
    :str (str "s(" (rust-str (:v f)) ")")
    :char (str "V::Char(" (rust-char (:v f)) ")")
    :kw (str "kw(" (rust-str (:v f)) ")")
    :sym (cf-sym-value st f (:v f) env)
    :vector (str "vecv(vec![" (cf-exprs st (:v f) env) "])")
    :set (str "setv(vec![" (cf-exprs st (:v f) env) "])")
    :map (str "mapv(vec![" (cf-exprs st (:v f) env) "])")
    :quote (cf-quoted st (:v f))
    :deref (str "c_deref(&[" (cf-expr st (:v f) env) "])")
    :fnlit (cf-expr st (cf-fn-literal-form f (:v f)) env)
    :list (cf-list-form st f (:v f) env)
    :syntax-quote (cf-syntax-quote-code st (:v f) env)
    (:unquote :unquote-splice)
    (cf-err f "unquote is only allowed inside syntax-quote")
    (cf-err f "bad form")))

(defn cf-exprs [st xs env]
  (str/join ", " (mapv (fn [x] (cf-expr st x env)) xs)))

(defn cf-quoted [st f]
  (case (:k f)
    :sym (str "sym(" (rust-str (:v f)) ")")
    :list (str "listv(vec![" (cf-quoted-all st (:v f)) "])")
    :vector (str "vecv(vec![" (cf-quoted-all st (:v f)) "])")
    :set (str "setv(vec![" (cf-quoted-all st (:v f)) "])")
    :map (str "mapv(vec![" (cf-quoted-all st (:v f)) "])")
    (cf-expr st f (cf-empty-env))))

(defn cf-quoted-all [st xs]
  (str/join ", " (mapv (fn [x] (cf-quoted st x)) xs)))

(defn cf-syntax-quote-code [st f env]
  (case (:k f)
    :unquote (cf-expr st (:v f) env)
    :unquote-splice (cf-err f "~@ must be inside a list or vector")
    :list (str "listv(" (cf-sq-seq st (:v f) env) ")")
    :vector (str "vecv(" (cf-sq-seq st (:v f) env) ")")
    :set (str "setv(" (cf-sq-seq st (:v f) env) ")")
    :map (str "mapv(" (cf-sq-seq st (:v f) env) ")")
    :sym (str "sym(" (rust-str (str/replace (:v f) "#" "__auto")) ")")
    :quote (str "listv(vec![sym(\"quote\"), " (cf-syntax-quote-code st (:v f) env) "])")
    (cf-quoted st f)))

(defn cf-sq-seq [st xs env]
  (let [spliced (some? (some (fn [x] (= :unquote-splice (:k x))) xs))]
    (if (not spliced)
      (str "vec![" (str/join ", " (mapv (fn [x] (cf-syntax-quote-code st x env)) xs)) "]")
      (loop [as xs code "{ let mut v__: Vec<V> = Vec::new(); "]
        (if (empty? as)
          (str code "v__ }")
          (let [x (first as)]
            (if (= :unquote-splice (:k x))
              (recur (rest as)
                     (str code "v__.extend(items(&" (cf-expr st (:v x) env) ")); "))
              (recur (rest as)
                     (str code "v__.push(" (cf-syntax-quote-code st x env) "); ")))))))))

(defn cf-runtime-var? [r]
  (contains? #{"spec__STcoll_check_limit_ST" "spec__STcoll_error_limit_ST" "spec__STfspec_iterations_ST"} r))

(defn cf-runtime-value [r]
  (if (cf-runtime-var? r) (str r "(&[])") (str "fnb(" r ")")))

(defn cf-sym-value [st f name env]
  (if (or (not (str/includes? name "/")) (= name "/"))
    (if-let [r (cf-env-lookup env name)]
      (str r ".clone()")
      (case (get (:defs @st) name)
        :fn (str "fnv(f_" (cf-munge name) ")")
        :var (str "d_" (cf-munge name) ".with(|v| v.borrow().clone())")
        (if-let [r (get (:refers @st) name)]
          (cf-runtime-value r)
          (let [core (str "c_" (cf-munge name))]
            (if (cf-has-rt? core)
              (str "fnb(" core ")")
              (cf-err f (str "unable to resolve symbol '" name "'")))))))
    (if-let [r (cf-qualified st name)]
      (cf-runtime-value r)
      (cf-err f (str "unable to resolve symbol '" name "'")))))

(defn cf-qualified [st name]
  (let [parts (str/split name "/")]
    (if (< (count parts) 2)
      nil
      (let [ns (first parts)
            n (str/join "/" (rest parts))]
        (when-let [prefix (or (get (:aliases @st) ns) (cf-lib-prefix ns))]
          (let [r (str prefix (cf-munge n))]
            (if (cf-has-rt? r) r nil)))))))

(defn cf-call-code [st f name args env]
  (if (or (str/starts-with? name ".")
          (str/ends-with? name ".")
          (and (str/includes? name "/") (cf-upper-first? name)))
    (cf-err f (str "interop '" name "' is not supported yet"))
    (let [argv (cf-exprs st args env)]
      (if-let [r (cf-env-lookup env name)]
        (str "call(&" r ", &[" argv "])")
        (case (get (:defs @st) name)
          :fn (str "f_" (cf-munge name) "(&[" argv "])")
          :var (str "call(&d_" (cf-munge name) ".with(|v| v.borrow().clone()), &[" argv "])")
          (if-let [r (get (:refers @st) name)]
            (str r "(&[" argv "])")
            (if (and (str/includes? name "/") (not= name "/"))
              (if-let [r (cf-qualified st name)]
                (str r "(&[" argv "])")
                (cf-err f (str "unable to resolve symbol '" name "'")))
              (let [core (str "c_" (cf-munge name))]
                (if (cf-has-rt? core)
                  (str core "(&[" argv "])")
                  (cf-err f (str "unable to resolve symbol '" name "'")))))))))))

(defn cf-list-form [st f xs env]
  (if (empty? xs)
    "listv(vec![])"
    (let [head (first xs)
          args (vec (rest xs))]
      (if (= :sym (:k head))
        (let [name (:v head)]
          (if (nil? (cf-env-lookup env name))
            (let [sp (cf-special st f name args env)]
              (if (some? sp) sp (cf-call-code st f name args env)))
            (cf-call-code st f name args env)))
        (let [callee (cf-expr st head env)
              argv (cf-exprs st args env)]
          (str "call(&" callee ", &[" argv "])"))))))

(defn cf-special [st f name args env]
  (case name
    ("rust/expr" "rust/call")
    (let [code (first args)]
      (when-not (= :str (:k code))
        (cf-err f (str name " needs a literal Rust string")))
      (rust-expression name (:v code) (cf-exprs st (vec (rest args)) env)))
    "rust/item" (cf-err f "rust/item is only allowed at the top level")
    ("quote")
    (if (empty? args)
      (cf-err f "quote needs a form")
      (cf-quoted st (first args)))

    ("if" "if-not")
    (do
      (when (or (< (count args) 2) (> (count args) 3))
        (cf-err f (str name " takes 2 or 3 forms")))
      (let [test (cf-expr st (get args 0) env)
            then (cf-expr st (get args 1) env)
            els (if (> (count args) 2)
                  (cf-expr st (get args 2) env)
                  "V::Nil")
            a (if (= name "if") then els)
            b (if (= name "if") els then)]
        (str "(if truthy(&" test ") { " a " } else { " b " })")))

    ("when" "when-not")
    (do
      (when (empty? args)
        (cf-err f (str name " needs a test")))
      (let [test (cf-expr st (first args) env)
            body (cf-do-block st (vec (rest args)) env)
            a (if (= name "when") body "V::Nil")
            b (if (= name "when") "V::Nil" body)]
        (str "(if truthy(&" test ") { " a " } else { " b " })")))

    "cond"
    (do
      (when (not= 0 (mod (count args) 2))
        (cf-err f "cond needs an even number of forms"))
      (cf-cond-chain st f args env))

    "case" (cf-case-form st f args env)
    "do" (cf-do-block st args env)
    ("let" "let*") (cf-let-form st f args env)
    "loop" (cf-loop-form st f args env)
    "recur" (cf-recur-form st f args env)

    ("fn" "fn*")
    (if (and (some? (first args)) (= :sym (:k (first args))))
      (let [n (:v (first args))
            arities (cf-arities st f (vec (rest args)))]
        (cf-named-closure st f n arities env))
      (let [arities (cf-arities st f (vec args))]
        (cf-closure st f arities env)))

    "and" (cf-and-chain st args env)
    "or" (cf-or-chain st args env)

    ("->" "->>")
    (if (empty? args)
      (cf-err f (str name " needs a value"))
      (loop [cur (first args) steps (rest args)]
        (if (empty? steps)
          (cf-expr st cur env)
          (let [step (first steps)
                cur2 (if (= :list (:k step))
                       (let [items (:v step)]
                         (if (= name "->")
                           (cf-form :list (vec (concat [(first items) cur] (rest items)))
                                    (:line step))
                           (cf-form :list (vec (concat items [cur]))
                                    (:line step))))
                       (cf-form :list [step cur] (:line step)))]
            (recur cur2 (rest steps))))))

    "doseq" (cf-doseq-form st f args env)
    "dotimes" (cf-dotimes-form st f args env)
    ("when-let" "if-let") (cf-if-let-form st f name args env)
    "try" (cf-try-form st f args env)
    "binding" (cf-binding-form st f args env)

    "throw"
    (if (empty? args)
      (cf-err f "throw needs a value")
      (str "throw_val(" (cf-expr st (first args) env) ")"))

    "comment" "V::Nil"
    "declare" "V::Nil"

    ("def" "defonce" "defn" "defn-" "defmacro" "ns" "defprotocol"
     "defrecord" "deftype" "defmulti" "defmethod")
    (cf-err f (str "'" name "' is only supported at the top level"))

    nil))

(defn cf-cond-chain [st f clauses env]
  (if (empty? clauses)
    "V::Nil"
    (let [test (cf-expr st (get clauses 0) env)
          then (cf-expr st (get clauses 1) env)
          rest-code (cf-cond-chain st f (vec (drop 2 clauses)) env)]
      (str "(if truthy(&" test ") { " then " } else { " rest-code " })"))))

(defn cf-case-form [st f args env]
  (when (empty? args)
    (cf-err f "case needs a value"))
  (let [scrutinee (first args)
        tmp (cf-fresh st "t")
        clauses0 (vec (rest args))
        odd (not= 0 (mod (count clauses0) 2))
        default (if odd
                  (cf-expr st (last clauses0) env)
                  "fail(\"No matching clause: \")")
        clauses (if odd
                  (vec (take (dec (count clauses0)) clauses0))
                  clauses0)
        pairs (partition 2 clauses)
        chain (reduce
               (fn [chain pair]
                 (let [test (first pair)
                       result (second pair)
                       consts (if (= :list (:k test)) (:v test) [test])
                       conds (mapv (fn [c] (str "eq(&" tmp ", &" (cf-quoted st c) ")")) consts)
                       cond (if (empty? conds) "false" (str/join " || " conds))
                       body (cf-expr st result env)]
                   (str "if " cond " { " body " } else { " chain " }")))
               default
               (reverse pairs))]
    (str "{ let " tmp " = " (cf-expr st scrutinee env) "; " chain " }")))

(defn cf-do-block [st forms env]
  (if (empty? forms)
    "V::Nil"
    (let [parts (mapv (fn [x] (str "let _ = " (cf-expr st x env) ";"))
                      (take (dec (count forms)) forms))
          parts (conj parts (cf-expr st (last forms) env))]
      (str "{ " (str/join " " parts) " }"))))

(defn cf-let-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "let needs a binding vector"))
  (let [bindings (:v (first args))]
    (when (not= 0 (mod (count bindings) 2))
      (cf-err f "let needs an even number of binding forms"))
    (let [r (loop [i 0 env2 env stmts []]
              (if (>= i (count bindings))
                [env2 stmts]
                (let [value (cf-expr st (get bindings (inc i)) env2)
                      b (cf-bind st (get bindings i) value env2 stmts)]
                  (recur (+ i 2) (first b) (second b)))))
          env2 (first r)
          stmts (second r)
          body (cf-do-block st (vec (rest args)) env2)]
      (str "{ " (str/join " " stmts) " " body " }"))))

(defn cf-loop-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "loop needs a binding vector"))
  (let [bindings (:v (first args))]
    (when (not= 0 (mod (count bindings) 2))
      (cf-err f "loop needs an even number of binding forms"))
    (let [label (cf-fresh st "'lp")
          outer (loop [i 0 env-outer env out [] pnames [] pats []]
                  (if (>= i (count bindings))
                    {:outer out :pnames pnames :pats pats}
                    (let [init (cf-expr st (get bindings (inc i)) env-outer)
                          p (cf-fresh st "p")
                          out2 (conj out (str "let mut " p " = " init ";"))
                          b (cf-bind st (get bindings i) (str p ".clone()") env-outer out2)]
                      (recur (+ i 2) (first b) (second b)
                             (conj pnames p)
                             (conj pats (get bindings i))))))
          pnames (:pnames outer)
          pats (:pats outer)
          inner-env (assoc env :recur {:label label :params pnames})
          inner (loop [j 0 e inner-env out []]
                  (if (>= j (count pnames))
                    [e out]
                    (let [b (cf-bind st (get pats j)
                                     (str (get pnames j) ".clone()") e out)]
                      (recur (inc j) (first b) (second b)))))
          body (cf-do-block st (vec (rest args)) (first inner))]
      (str "{ " (str/join " " (:outer outer)) " " label ": loop { "
           (str/join " " (second inner)) " break " body "; } }"))))

(defn cf-recur-form [st f args env]
  (let [target (:recur env)]
    (when (nil? target)
      (cf-err f "recur used outside a loop or function"))
    (when (not= (count args) (count (:params target)))
      (cf-err f (str "recur takes " (count (:params target))
                     " arguments, got " (count args))))
    (let [r (loop [as args code "{ " temps []]
              (if (empty? as)
                [code temps]
                (let [t (cf-fresh st "r")
                      a (first as)]
                  (recur (rest as)
                         (str code "let " t " = " (cf-expr st a env) "; ")
                         (conj temps t)))))]
      (if (:in-try target)
        (do
          (swap! st update :try-recurs inc)
          (str (first r) "set_try_recur(vec![" (str/join ", " (second r)) "]); V::Nil }"))
        (loop [ps (:params target) ts (second r) code (first r)]
          (if (empty? ps)
            (str code "continue " (:label target) "; }")
            (recur (rest ps) (rest ts)
                   (str code (first ps) " = " (first ts) "; "))))))))

(defn cf-and-chain [st args env]
  (cond
    (= 0 (count args)) "V::Bool(true)"
    (= 1 (count args)) (cf-expr st (first args) env)
    :else
    (let [t (cf-fresh st "a")
          first-code (cf-expr st (first args) env)
          rest-code (cf-and-chain st (vec (rest args)) env)]
      (str "{ let " t " = " first-code "; if truthy(&" t ") { " rest-code
           " } else { " t " } }"))))

(defn cf-or-chain [st args env]
  (cond
    (= 0 (count args)) "V::Nil"
    (= 1 (count args)) (cf-expr st (first args) env)
    :else
    (let [t (cf-fresh st "o")
          first-code (cf-expr st (first args) env)
          rest-code (cf-or-chain st (vec (rest args)) env)]
      (str "{ let " t " = " first-code "; if truthy(&" t ") { " t
           " } else { " rest-code " } }"))))

(defn cf-closure [st f arities env]
  (let [copies (loop [ls (:locals env) seen #{} out ""]
                 (if (empty? ls)
                   out
                   (let [r (second (first ls))]
                     (if (contains? seen r)
                       (recur (rest ls) seen out)
                       (recur (rest ls) (conj seen r)
                              (str out "let " r " = " r ".clone(); "))))))
        inner-env {:locals (:locals env) :recur nil}
        body (cf-fn-arms st f arities inner-env)]
    (str "{ " copies "fnv(move |args: &[V]| -> V " body ") }")))

(defn cf-named-closure [st f name arities env]
  (let [cell (cf-fresh st "cell")
        cap (cf-fresh st "cap")
        rname (str "l_" (cf-munge name))
        copies (loop [ls (:locals env) seen #{} out ""]
                 (if (empty? ls)
                   out
                   (let [r (second (first ls))]
                     (if (contains? seen r)
                       (recur (rest ls) seen out)
                       (recur (rest ls) (conj seen r)
                              (str out "let " r " = " r ".clone(); "))))))
        inner-env {:locals (conj (:locals env) [name rname]) :recur nil}
        body (cf-fn-arms st f arities inner-env)]
    (str "{ let " cell " = Rc::new(RefCell::new(V::Nil)); let " cap
         " = " cell ".clone(); let fv = { " copies
         "fnv(move |args: &[V]| -> V { let " rname " = " cap
         ".borrow().clone(); " body " }) }; *" cell
         ".borrow_mut() = fv.clone(); fv }")))

(defn cf-bind [st pat value env out]
  (let [k (:k pat)
        v (:v pat)]
    (cond
      (and (= k :sym) (= v "_"))
      [env (conj out (str "let _ = " value ";"))]

      (= k :sym)
      (let [r (str "l_" (cf-munge v))]
        [(cf-env-add env v r) (conj out (str "let mut " r " = " value ";"))])

      (= k :vector)
      (let [tmp (cf-fresh st "t")
            out2 (conj out (str "let mut " tmp " = " value ";"))]
        (loop [i 0 env2 env out3 out2]
          (if (>= i (count v))
            [env2 out3]
            (if (= "&" (cf-sym-name (get v i)))
              (let [rest-pat (get v (inc i))]
                (when (nil? rest-pat)
                  (cf-err pat "'&' needs a binding after it"))
                (cf-bind st rest-pat
                         (str "drop_seq(&" tmp ", " i ")") env2 out3))
              (let [b (cf-bind st (get v i)
                               (str "nth_nil(&" tmp ", " i ")") env2 out3)]
                (recur (inc i) (first b) (second b)))))))

      (= k :map)
      (let [tmp (cf-fresh st "t")
            out2 (conj out (str "let mut " tmp " = " value ";"))
            pairs (partition 2 v)
            defaults (vec
                      (mapcat
                       (fn [pair]
                         (let [pk (first pair)
                               pv (second pair)]
                           (if (and (= :kw (:k pk)) (= "or" (:v pk)) (= :map (:k pv)))
                             (mapcat
                              (fn [d]
                                (if-let [n (cf-sym-name (first d))]
                                  [[n (second d)]]
                                  []))
                              (partition 2 (:v pv)))
                             [])))
                       pairs))
            default-for (fn [name]
                          (loop [ds defaults]
                            (if (empty? ds)
                              nil
                              (let [d (first ds)]
                                (if (= (first d) name)
                                  (second d)
                                  (recur (rest ds)))))))]
        (loop [ps pairs env2 env out3 out2]
          (if (empty? ps)
            [env2 out3]
            (let [pair (first ps)
                  pk (first pair)
                  pv (second pair)]
              (if (= :kw (:k pk))
                (case (:v pk)
                  "or" (recur (rest ps) env2 out3)
                  "as" (let [b (cf-bind st pv tmp env2 out3)]
                         (recur (rest ps) (first b) (second b)))
                  ("keys" "strs" "syms")
                  (if (= :vector (:k pv))
                    (let [result
                          (reduce
                           (fn [acc n]
                             (let [e (first acc)
                                   o (second acc)
                                   nm (cf-sym-name n)]
                               (when (nil? nm)
                                 (cf-err n "destructuring key must be a symbol"))
                               (let [key (case (:v pk)
                                           "keys" (str "kw(" (rust-str nm) ")")
                                           "strs" (str "s(" (rust-str nm) ")")
                                           (str "sym(" (rust-str nm) ")"))
                                     d (default-for nm)
                                     val (if (some? d)
                                           (str "c_get(&[" tmp ".clone(), " key ", "
                                                (cf-expr st d e) "])")
                                           (str "c_get(&[" tmp ".clone(), " key "])"))]
                                 (cf-bind st n val e o))))
                           [env2 out3]
                           (:v pv))]
                      (recur (rest ps) (first result) (second result)))
                    (cf-err pv (str ":" (:v pk) " needs a vector")))
                  (cf-err pk (str "unsupported map destructuring key :" (:v pk))))
                (let [key (cf-expr st pv env2)
                      sn (cf-sym-name pk)
                      d (if (some? sn) (default-for sn) nil)
                      val (if (some? d)
                            (str "c_get(&[" tmp ".clone(), " key ", "
                                 (cf-expr st d env2) "])")
                            (str "c_get(&[" tmp ".clone(), " key "])"))
                      b (cf-bind st pk val env2 out3)]
                  (recur (rest ps) (first b) (second b))))))))

      :else (cf-err pat "unsupported binding form"))))

(defn cf-doseq-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "doseq needs a binding vector"))
  (let [bindings (:v (first args))]
    (when (not= 0 (mod (count bindings) 2))
      (cf-err f "doseq needs an even number of binding forms"))
    (let [steps (mapv (fn [pair]
                        (let [pk (first pair)
                              pv (second pair)]
                          (if (= :kw (:k pk))
                            [(:v pk) pv pv]
                            ["bind" pk pv])))
                      (partition 2 bindings))
          stmt (cf-doseq-step st steps 0 (vec (rest args)) env)]
      (str "{ " stmt " V::Nil }"))))

(defn cf-doseq-step [st steps i body env]
  (if (= i (count steps))
    (str "let _ = " (cf-do-block st body env) ";")
    (let [step (get steps i)
          kind (get step 0)
          a (get step 1)
          b (get step 2)]
      (case kind
        "bind"
        (let [tmp (cf-fresh st "it")
              coll (cf-expr st b env)
              r (cf-bind st a (str tmp ".clone()") env [])
              env2 (first r)
              stmts (second r)
              inner (cf-doseq-step st steps (inc i) body env2)]
          (str "for " tmp " in items(&" coll ") { "
               (str/join " " stmts) " " inner " }"))

        "when"
        (let [test (cf-expr st a env)
              inner (cf-doseq-step st steps (inc i) body env)]
          (str "if truthy(&" test ") { " inner " }"))

        "let"
        (if (not= :vector (:k a))
          (cf-err a ":let needs a binding vector")
          (let [bs (:v a)
                r (loop [j 0 env2 env stmts []]
                    (if (>= j (count bs))
                      [env2 stmts]
                      (let [value (cf-expr st (get bs (inc j)) env2)
                            bb (cf-bind st (get bs j) value env2 stmts)]
                        (recur (+ j 2) (first bb) (second bb)))))
                inner (cf-doseq-step st steps (inc i) body (first r))]
            (str "{ " (str/join " " (second r)) " " inner " }")))

        (cf-err a (str "doseq modifier " kind " is not supported yet"))))))

(defn cf-dotimes-form [st f args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f "dotimes needs a binding vector"))
  (let [bs (:v (first args))]
    (when (not= 2 (count bs))
      (cf-err f "dotimes takes one binding"))
    (let [n (cf-expr st (get bs 1) env)
          idx (cf-fresh st "i")
          r (cf-bind st (get bs 0) (str "V::Int(" idx ")") env [])
          env2 (first r)
          stmts (second r)
          body (cf-do-block st (vec (rest args)) env2)]
      (str "{ let _n = to_i64(&" n "); for " idx " in 0.._n { "
           (str/join " " stmts) " let _ = " body "; } V::Nil }"))))

(defn cf-if-let-form [st f name args env]
  (when (or (empty? args) (not= :vector (:k (first args))))
    (cf-err f (str name " needs a binding vector")))
  (let [bs (:v (first args))]
    (when (not= 2 (count bs))
      (cf-err f (str name " takes one binding")))
    (let [value (cf-expr st (get bs 1) env)
          t (cf-fresh st "t")
          r (cf-bind st (get bs 0) (str t ".clone()") env [])
          env2 (first r)
          stmts (second r)
          rest-args (vec (rest args))
          then0 (cf-do-block st (vec (take (min 1 (count rest-args)) rest-args)) env2)
          els (if (= name "if-let")
                (if (> (count rest-args) 1)
                  (cf-expr st (get rest-args 1) env)
                  "V::Nil")
                "V::Nil")
          then (if (= name "when-let")
                 (cf-do-block st rest-args env2)
                 then0)]
      (str "{ let " t " = " value "; if truthy(&" t ") { "
           (str/join " " stmts) " " then " } else { " els " } }"))))

(defn cf-binding-form [st f args env]
  (when (not= :vector (:k (first args)))
    (cf-err f "binding needs a binding vector"))
  (let [bs (:v (first args))]
    (when (not= 0 (mod (count bs) 2))
      (cf-err f "binding needs an even number of binding forms"))
    (loop [pairs (partition 2 bs) code "{ " vars []]
      (if (seq pairs)
        (let [pair (first pairs)
              name (cf-sym-name (first pair))]
          (when (nil? name)
            (cf-err (first pair) "binding expects a var name"))
          (let [runtime (or (cf-qualified st name) (get (:refers @st) name))
                var (cond
                      (= :var (get (:defs @st) name)) (str "d_" (cf-munge name))
                      (cf-runtime-var? runtime) (str runtime "_VAR")
                      :else (cf-err (first pair) (str "unable to resolve var '" name "' in binding")))
                t (cf-fresh st "b")
                v (cf-expr st (second pair) env)]
            (recur (rest pairs)
                   (str code "let " t " = " v "; ")
                   (conj vars [var t]))))
        (let [code2 (reduce (fn [c [var t]]
                              (str c var ".push_binding(" t "); "))
                            code vars)
              recurs-before (:try-recurs @st)
              body (cf-do-block st (vec (rest args)) (cf-in-try env))
              r (cf-fresh st "res")
              code3 (reduce (fn [c [var _]]
                              (str c var ".pop_binding(); "))
                            (str code2 "let " r " = catch_clj(|| " body "); ")
                            (reverse vars))]
          (cf-continue-parked-recur
           st (str code3 "match " r " { Ok(v) => v, Err(e) => throw_val(e) } }")
           r (:recur env) recurs-before))))))

(defn cf-in-try [env]
  (if (some? (:recur env)) (assoc-in env [:recur :in-try] true) env))

;; After a closure-wrapped body (try, binding): a recur parked inside it
;; continues the enclosing loop here, unless this form is itself inside
;; another closure-wrapped body.
(defn cf-continue-parked-recur [st code r outer-recur recurs-before]
  (if (and (> (:try-recurs @st) recurs-before)
           (some? outer-recur)
           (not (:in-try outer-recur)))
    (let [ra (cf-fresh st "ra")
          assign (loop [ps (:params outer-recur) i 0 out ""]
                   (if (empty? ps)
                     out
                     (recur (rest ps) (inc i)
                            (str out (first ps) " = " ra "[" i "].clone(); "))))]
      (str "{ let " r " = " code "; if let Some(" ra ") = take_try_recur() { "
           assign "continue " (:label outer-recur) "; } " r " }"))
    code))

(defn cf-try-form [st f args env0]
  (let [recurs-before (:try-recurs @st)
        [code r] (cf-try-code st f args (cf-in-try env0))]
    (cf-continue-parked-recur st code r (:recur env0) recurs-before)))

(defn cf-try-code [st f args env]
  (let [body (atom [])
        catch (atom nil)
        finally (atom nil)]
    (doseq [a args]
      (if (and (= :list (:k a))
               (= "catch" (cf-sym-name (first (:v a)))))
        (let [xs (:v a)]
          (when (< (count xs) 3)
            (cf-err a "catch needs a type, a binding and a body"))
          (when (some? @catch)
            (cf-err a "only one catch clause is supported"))
          (reset! catch [(get xs 2) (vec (drop 3 xs))]))
        (if (and (= :list (:k a))
                 (= "finally" (cf-sym-name (first (:v a)))))
          (reset! finally (vec (rest (:v a))))
          (if (or (some? @catch) (some? @finally))
            (cf-err a "forms after catch/finally are not allowed")
            (swap! body conj a)))))
    (let [body-code (cf-do-block st @body env)
          r (cf-fresh st "res")
          code0 (str "{ let mut " r " = catch_clj(|| " body-code "); ")]
      (let [code1
            (if (some? @catch)
              (let [bind-pat (first @catch)
                    cbody (second @catch)
                    ex (cf-fresh st "ex")
                    b (cf-bind st bind-pat (str ex ".clone()") env [])
                    env2 (first b)
                    stmts (second b)
                    cb (cf-do-block st cbody env2)]
                (str r " = match " r " { Ok(v) => Ok(v), Err(" ex
                     ") => catch_clj(|| { " (str/join " " stmts) " " cb
                     " }) }; "))
              "")
            code2
            (if (some? @finally)
              (str "let _ = " (cf-do-block st @finally env) "; ")
              "")
            code3 (str "match " r " { Ok(v) => v, Err(e) => throw_val(e) } }")]
        [(str code0 code1 code2 code3) r]))))

;; ---------------------------------------------------------------------------
;; #() literals

(defn cf-subst-percent [f maxp restp]
  (let [k (:k f)]
    (case k
      :sym
      (let [s (:v f)]
        (cond
          (= s "%") (do (reset! maxp (max @maxp 1)) (cf-form :sym "%1" (:line f)))
          (= s "%&") (do (reset! restp true) (cf-form :sym "%&" (:line f)))
          (and (str/starts-with? s "%")
               (> (count s) 1)
               (every? rd-digit? (chars (subs s 1))))
          (let [n (parse-number (subs s 1))
                n (if (nil? n) 1 n)]
            (reset! maxp (max @maxp n))
            (cf-form :sym s (:line f)))
          :else f))
      (:list :vector :map :set)
      (cf-form k (mapv (fn [x] (cf-subst-percent x maxp restp)) (:v f)) (:line f))
      (:quote :deref :syntax-quote :unquote :unquote-splice)
      (cf-form k (cf-subst-percent (:v f) maxp restp) (:line f))
      f)))

(defn cf-fn-literal-form [f body]
  (let [maxp (atom 0)
        restp (atom false)
        body2 (mapv (fn [b] (cf-subst-percent b maxp restp)) body)
        params (loop [i 1 out []]
                 (if (> i @maxp)
                   out
                   (recur (inc i) (conj out (cf-form :sym (str "%" i) (:line f))))))
        params (if @restp
                 (conj params
                       (cf-form :sym "&" (:line f))
                       (cf-form :sym "%&" (:line f)))
                 params)
        items (concat [(cf-form :sym "fn" (:line f))
                       (cf-form :vector params (:line f))]
                      body2)]
    (cf-form :list (vec items) (:line f))))

(defn cf-compile-forms [forms input invoke-main? mapped? project?]
  (let [entry-form (when project?
                     (last (filter (fn [f]
                                     (and (= input (:file f)) (= :list (:k f))
                                          (= "ns" (cf-sym-name (first (:v f))))))
                                   forms)))
        st (cf-new)]
    (swap! st assoc :mapped mapped? :repl (not invoke-main?)
           :project-entry project? :entry-form entry-form)
    (cf-compile-program st forms invoke-main?)))

(defn cf-compile-source
  ([src input invoke-main? mapped?]
   (cf-compile-source src input invoke-main? mapped? false))
  ([src input invoke-main? mapped? dce?]
   (cf-compile-source src input invoke-main? mapped? dce? nil))
  ([src input invoke-main? mapped? dce? project-roots]
   (let [request [src input invoke-main? mapped? dce?]]
     (when-not (spec/valid? ::compile-request request)
       (throw (str "invalid compile request\n" (spec/explain-str ::compile-request request)))))
   (cf-compile-forms (expand-macros src input dce? invoke-main? project-roots)
                     input invoke-main? mapped? (some? project-roots))))
