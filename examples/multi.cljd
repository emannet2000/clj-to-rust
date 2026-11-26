(ns multi
  (:require [multi.util :as u :refer [shout]]
            [multi.shapes :as sh]
            [clojure.string :as str]))

;; Same names as in the libraries: each namespace keeps its own.
(defn helper [x] (str "main helper " x))
(def counter :main-counter)

(defn main []
  (println (u/helper 4) (helper 4) counter @u/counter)
  (println (shout "hi") (str/lower-case "ABC"))
  (let [shapes [(sh/->Rect 2 3) (sh/->Circle 1)]]
    (println (u/total-area shapes))
    (doseq [l (u/labels shapes)] (println l))
    (binding [sh/*unit* "in"]
      (println (sh/label (first shapes))))
    (println (map sh/area shapes)))
  (u/twice (println "twice"))
  (println (multi.util/helper 1) @u/counter))
