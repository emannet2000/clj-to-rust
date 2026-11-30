(ns app1.core
  (:require [app1.greeting :as greeting]))

(defn -main [& args]
  (println (greeting/hello (first args))))
