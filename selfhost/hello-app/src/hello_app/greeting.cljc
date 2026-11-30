(ns hello-app.greeting)

(defn hello [name]
  (str "Hello, " (or name "world") "!"))
