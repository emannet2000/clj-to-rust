(ns ex)
(defn main []
  (let [e (ex-info "outer" {:k 1} (ex-info "root" {:r 2}))]
    (prn e)
    (println (str e))
    (prn (Exception. "plain"))
    (println "caught:" (Exception. "plain"))
    (prn [(ex-message e) (ex-data e) (ex-message (ex-cause e))])
    (try (throw e) (catch Exception c (prn (ex-message c))))))
