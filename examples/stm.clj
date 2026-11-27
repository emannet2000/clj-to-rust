(ns stm-demo)

(defn main []
  (let [balance (ref 10 :validator #(>= % 0))
        other (ref 0)
        changes (atom [])]
    (add-watch balance :log
      (fn [key reference old new]
        (swap! changes conj [key (= reference balance) old new @other])))
    (println
      (try
        (dosync (alter balance - 2) (ref-set other 2) (throw "abort"))
        (catch Exception _ :aborted))
      @balance @other @changes)
    (println
      (try
        (dosync (ref-set other 100) (ref-set balance -1))
        (catch IllegalStateException _ :rejected))
      @balance @other @changes)
    (println
      (dosync
        (alter balance - 3)
        (dosync (alter other + 3))
        [(ensure balance) @other])
      @changes)
    (remove-watch balance :log)
    (set-validator! balance nil)
    (sync nil (ref-set balance -1))
    (println @balance (nil? (get-validator balance)) @changes)
    (println
      (try (alter balance inc) (catch IllegalStateException _ :outside))
      (try (dosync (io! (throw "must not run"))) (catch IllegalStateException _ :io-blocked))
      (io! :ok)))
  (let [value (ref 0)
        attempts (atom 0)
        notifications (agent [])
        entered (promise)
        resume (promise)
        worker (future
                 (dosync
                   (let [observed @value]
                     (send notifications conj observed)
                     (when (= 1 (swap! attempts inc))
                       (deliver entered true)
                       @resume)
                     (ref-set value (inc observed)))))]
    @entered
    (dosync (alter value + 10))
    (deliver resume true)
    (let [result @worker]
      (await notifications)
      (println result @value (> @attempts 1) @notifications)))
  (let [left (ref 0)
        right (ref 0)
        entered (promise)
        resume (promise)
        worker (future
                 (dosync
                   (let [first @left]
                     (deliver entered true)
                     @resume
                     (= first @right))))]
    @entered
    (dosync (ref-set left 1) (ref-set right 1))
    (deliver resume true)
    (println @worker))
  (let [left (ref 1)
        right (ref 1)
        left-ready (promise)
        right-ready (promise)
        resume (promise)
        withdraw (fn [account other ready]
                   (dosync
                     (let [available (ensure other)]
                       (deliver ready true)
                       @resume
                       (when (= 1 available)
                         (ref-set account 0)))))
        left-worker (future (withdraw left right left-ready))
        right-worker (future (withdraw right left right-ready))]
    @left-ready
    @right-ready
    (deliver resume true)
    @left-worker
    @right-worker
    (println (= 1 (+ @left @right))))
  (let [value (ref 0)
        entered (promise)
        resume (promise)
        worker (future
                 (dosync
                   (let [provisional (commute value inc)]
                     (deliver entered true)
                     @resume
                     provisional)))]
    @entered
    (dosync (alter value + 10))
    (deliver resume true)
    (println @worker @value))
  (let [worker (agent [])]
    (try
      (dosync (send worker conj :aborted) (throw "abort"))
      (catch Exception _ nil))
    (dosync (send worker conj :committed))
    (await worker)
    (println @worker)))
