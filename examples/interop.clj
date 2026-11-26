(ns interop
  (:import [java.util Date ArrayList HashMap Random]))

(defprotocol ICounter
  (bump! [this])
  (current [this]))

(deftype Counter [^:mutable n step]
  ICounter
  (bump! [this] (set! n (+ n step)) this)
  (current [_] n))

(deftype Point [x y])

(defprotocol Greet (greet [this]))
(extend String Greet {:greet (fn [s] (str "hello " s))})

(defn main []
  (let [c (Counter. 0 5)]
    (bump! c) (bump! c)
    (println (current c) (.-n c)))
  (let [p (Point. 1 2)]
    (set! (.-x p) 10)
    (println (.-x p) (.-y p)))
  (println (greet "you"))
  (let [d (Date. 86400000)]
    (println (.getTime d) (str (.toString d))))
  (let [d (Instant/parse "2024-02-29T12:30:00Z")]
    (println (.-year d) (.-month d) (.-day d) (.-hour d) (.toString d)))
  (let [l (ArrayList.)]
    (.add l 1) (.add l 2) (.add l 3)
    (.remove l 0)
    (println (.size l) (.get l 0) (vec l) (.contains l 3)))
  (let [m (HashMap.)]
    (.put m :a 1) (.put m :b 2)
    (println (.get m :a) (.containsKey m :b) (.size m) (into {} m)))
  (let [r (Random. 42)]
    (println (every? #(< -1 % 10) (repeatedly 20 #(.nextInt r 10)))))
  (println (Math/max 3 7) (Math/floorMod -7 3) (Integer/toBinaryString 10) (Integer/MAX_VALUE))
  (println (String/format "%5.2f|%-4d|%04d|%s|%x" 3.14159 7 42 "hi" 255))
  (println (format "%s=%d" "x" 3))
  (println (Character/isDigit \7) (Character/toUpperCase \a) (.charAt "hello" 1) (format "%03d" 7))
  (println (.replace "a.b.c" "." "/") (.replaceAll "a1b22" "\\d+" "#") (.matches "abc" "[a-c]+"))
  (println (.compareTo "a" "b") (.equals [1 2] '(1 2)) (.repeat "ab" 3)))
