(ns macro-util)

;; JVM-only macro namespace: loaded by the frontend, never compiled to Dart.

(defmacro with-label [label & body]
  `(let [result# (do ~@body)]
     (println (str ~label ": " result#))
     result#))

(defmacro my-cond-> [x & clauses]
  (let [g (gensym "x")]
    `(let [~g ~x
           ~@(mapcat (fn [[test step]]
                       [g `(if ~test (-> ~g ~step) ~g)])
                     (partition 2 clauses))]
       ~g)))
