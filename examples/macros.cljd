(ns macros
  (:require [macro-util :as m :refer [my-cond->]]))

(defmacro unless [test & body]
  `(if ~test nil (do ~@body)))

(defmacro swap-args [[f a b]]
  (list f b a))

(defmacro defconst [name value]
  `(def ~name ~value))

;; A helper function used while expanding a macro.
(defn- square-form [x] `(* ~x ~x))

(defmacro squared [x] (square-form x))

(defconst answer 42)

(defn main []
  (unless false (println "unless ran"))
  (unless true (println "never printed"))
  (println (swap-args (- 1 10)))
  (println answer)
  (println (squared 7))
  (m/with-label "sum" (+ 1 2 3))
  (println (my-cond-> 1 true inc false (* 100) true (* 10)))
  (println (mapv #(* % 2) [1 2 3])))
