(ns protocols.core)

(defprotocol Shape
  (area [this])
  (scale [this factor] [this factor extra]))

(defrecord Rect [w h]
  Shape
  (area [this] (* w h))
  (scale [this factor] (->Rect (* w factor) (* h factor)))
  (scale [this factor extra] (->Rect (+ (* w factor) extra) (* h factor))))

(deftype Pt [x y]
  Shape
  (area [this] (+ x y))
  (scale [this factor] this)
  (scale [this factor extra] this))

(extend-type String
  Shape
  (area [this] (count this))
  (scale [this factor] this)
  (scale [this factor extra] this))

(extend-protocol Shape
  nil
  (area [this] -1)
  (scale [this factor] this)
  (scale [this factor extra] this)
  num
  (area [this] this)
  (scale [this factor] this)
  (scale [this factor extra] this))

(defn main []
  (let [r (->Rect 2 3)
        p (map->Rect {:w 4 :h 5})
        q (Rect. 6 7)
        t (->Pt 1 1)]
    (println (area r) (area p) (area q) (area t))
    (println (area "abcd") (area 9) (area nil))
    (println (:w r) (get r :h) (contains? r :w) (count r))
    (println (assoc r :w 10) (dissoc r :h) (dissoc (assoc r :extra 1) :extra))
    (println (map->Rect {:w 1 :h 2 :extra 3}))
    (println (scale r 2) (scale r 2 1))
    (println (satisfies? Shape r) (satisfies? Shape "x"))
    (let [x 10
          anon (reify Shape
                 (area [this] (* x x))
                 (scale [this factor] this)
                 (scale [this factor extra] this))]
      (println (area anon)))
    (println (= r (->Rect 2 3)) (= r (->Rect 3 2)) (= r {:w 2 :h 3}))
    (println (= (hash r) (hash (->Rect 2 3)))))
  (println (pr-str (->Rect 1 2)))
  (println (str (->Pt 3 4))))
