(ns app1.greeting)

(defn hello [name]
  (str "Hello, " (or name "world") "!"))
