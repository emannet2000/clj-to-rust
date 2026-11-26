(ns multi.shapes
  (:require [clojure.string :as s]))

(defprotocol Shape
  (area [this])
  (describe [this]))

(defrecord Rect [w h]
  Shape
  (area [_] (* w h))
  (describe [this] (s/join " " ["rect" w h "area" (area this)])))

(defrecord Circle [r]
  Shape
  (area [_] (* 3 r r))
  (describe [this] (str "circle " r " area " (area this))))

(def ^:dynamic *unit* "cm")

(defn label [shape]
  (str (describe shape) " " *unit*))
