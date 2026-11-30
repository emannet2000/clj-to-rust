(ns hello-app.core
  (:require [hello-app.greeting :as greeting]))

(defn -main [& args]
  (println (greeting/hello (first args))))
