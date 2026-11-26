(ns concurrency)

(def ^:dynamic *who* "root")
(def hits (atom 0))

(defn slow-square [x]
  (Thread/sleep 100)
  (* x x))

(defn main []
  ;; futures run in parallel: 8 sleeps of 100 ms take well under 800 ms
  (let [start (System/currentTimeMillis)
        fs (mapv #(future (slow-square %)) (range 8))
        results (mapv deref fs)
        took (- (System/currentTimeMillis) start)]
    (println results (< took 500)))
  ;; pmap keeps order
  (let [start (System/currentTimeMillis)]
    (println (vec (pmap slow-square (range 6))) (< (- (System/currentTimeMillis) start) 500)))
  ;; atoms are safe to update from many threads
  (let [fs (doall (for [_ (range 8)] (future (dotimes [_ 1000] (swap! hits inc)))))]
    (run! deref fs)
    (println @hits))
  ;; promises block until delivered
  (let [p (promise)]
    (future (Thread/sleep 50) (deliver p :done))
    (println @p (realized? p)))
  ;; deref with a timeout
  (println (deref (future (Thread/sleep 1000) :late) 10 :timeout))
  ;; exceptions in a future are rethrown by deref
  (println (try @(future (throw (ex-info "boom" {}))) (catch Exception e (ex-message e))))
  ;; futures see the caller's bindings
  (binding [*who* "bound"]
    (println @(future *who*)))
  (println @(future *who*))
  ;; agents apply actions in order on another thread
  (let [a (agent [])]
    (doseq [i (range 5)] (send a conj i))
    (await a)
    (println @a))
  ;; refs in transactions
  (let [from (ref 100) to (ref 0)
        fs (doall (for [_ (range 10)] (future (dosync (alter from - 10) (alter to + 10)))))]
    (run! deref fs)
    (println @from @to))
  (println (pcalls #(+ 1 2) #(* 2 3)) (pvalues (+ 1 1) (str "a" "b")))
  (let [d (delay (swap! hits inc) :forced)]
    (println (mapv deref (mapv (fn [_] (future @d)) (range 4))) (- @hits 8000))))
