(ns effects.core)

(def ^:dynamic *mode* :normal)

(definterface IGreeter
  (greet [this name]))

(defmulti describe (fn [value] (:kind value)))
(defmethod describe :circle [value] (* 3 (:radius value) (:radius value)))
(defmethod describe :square [value] (* (:side value) (:side value)))
(defmethod describe :default [_] :unknown)

(derive :effects/cat :effects/animal)

(defmulti sound identity)
(defmethod sound :effects/animal [_] "generic noise")
(defmethod sound :effects/cat [_] "meow")

(defn main []
  (let [delayed (delay 42)]
    (println "delay" [(realized? delayed) @delayed (realized? delayed)]))
  (let [volatile (volatile! 0)]
    (vswap! volatile inc)
    (vreset! volatile 10)
    (println "volatile" @volatile))
  (let [transient-vector (transient [])]
    (conj! transient-vector 1)
    (conj! transient-vector 2)
    (println "transient" (persistent! transient-vector)))
  (let [transient-map (transient {})]
    (assoc! transient-map :a 1)
    (assoc! transient-map :b 2)
    (println "transient-map" (persistent! transient-map)))
  (println "doto" @(doto (atom 0) (swap! inc) (swap! + 10)))
  (letfn [(fact [n] (if (zero? n) 1 (* n (fact (dec n)))))
          (even? [n] (if (zero? n) true (odd? (dec n))))
          (odd? [n] (if (zero? n) false (even? (dec n))))]
    (println "letfn" (fact 5) (even? 10)))
  (let [counter (atom 0)]
    (while (< @counter 3)
      (swap! counter inc))
    (println "while" @counter))
  (println "binding" *mode* (binding [*mode* :scoped] *mode*) *mode*)
  (println "describe" (describe {:kind :circle :radius 2})
           (describe {:kind :square :side 3})
           (describe {:kind :triangle}))
  (println "sound" (sound :effects/cat) (sound :effects/animal))
  (let [greeter (reify IGreeter (greet [_ name] (str "hi " name)))]
    (println "iface" (greet greeter "ada")))
  (let [reference (ref 1)]
    (dosync
      (alter reference + 2)
      (ref-set reference 10))
    (println "ref" @reference))
  (let [worker (agent 0)]
    (send worker inc)
    (send worker + 5)
    (await worker)
    (println "agent" @worker @worker))
  (let [p (promise)]
    (deliver p 42)
    (println "promise" @p))
  (let [f (future (+ 1 2))]
    (println "future" @f))
  (locking (atom nil)
    (println "locked"))
  (assert (= 1 1) "arithmetic still works"))
