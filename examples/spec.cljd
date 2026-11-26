(ns spec.core
  (:require [clojure.spec.alpha :as s]))

(s/def :spec/age (s/and int? #(>= % 0)))
(s/def :spec/name string?)
(s/def :spec/person (s/keys :req [:spec/name :spec/age]))

(defn main []
  (println "valid" (s/valid? :spec/age 3) (s/valid? :spec/age -1))
  (println "conform" (s/conform :spec/age 3) (s/conform :spec/age -1))
  (println "person" (s/valid? :spec/person {:spec/name "ada" :spec/age 36})
                    (s/valid? :spec/person {:spec/name "ada" :spec/age -1}))
  (println "explain" (s/explain-str :spec/age -1))
  (println "nilable" (s/valid? (s/nilable :spec/age) nil))
  (println "coll-of" (s/valid? (s/coll-of int?) [1 2 3])))
