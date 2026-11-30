;; Reader for the self-hosted clj2rust.
;;
;; Forms are plain maps:
;;   {:k :list :v [form ...] :line n}
;;   {:k :int  :v 42 :line n}
;;   {:k :sym  :v "foo" :line n}
;; and so on.  Characters are one-character strings, so they compare with
;; ordinary strings.

(defn rd-alpha? [c]
  (str/includes? "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ" c))

(defn rd-digit? [c]
  (str/includes? "0123456789" c))

(defn rd-delim? [c]
  (or (str/blank? c)
      (= c ",") (= c "(") (= c ")") (= c "[") (= c "]")
      (= c "{") (= c "}") (= c "\"") (= c ";")))

(defn rd-special? [c]
  (or (= c "'") (= c "`") (= c "~") (= c "@") (= c "^")))

(defn rd-form [k v line]
  {:k k :v v :line line})

(defn rd-new [src]
  (atom {:chars (chars src) :pos 0 :line 1 :column 1}))

(defn rd-peek [r]
  (get (:chars @r) (:pos @r)))

(defn rd-bump! [r]
  (let [c (rd-peek r)]
    (when (some? c)
      (swap! r (fn [s]
                 (let [s2 (update s :pos inc)]
                   (if (= c "\n")
                       (assoc (update s2 :line inc) :column 1)
                       (update s2 :column inc))))))
    c))

(defn rd-err [r msg]
  (throw (str "line " (:line @r) ": " msg)))

(defn rd-skip-ws! [r]
  (loop []
    (let [c (rd-peek r)]
      (cond
        (nil? c) nil
        (or (str/blank? c) (= c ",")) (do (rd-bump! r) (recur))
        (= c ";")
        (do
          (loop []
            (let [c2 (rd-peek r)]
              (if (and (some? c2) (not= c2 "\n"))
                (do (rd-bump! r) (recur))
                nil)))
          (recur))
        :else nil))))

(defn rd-read-seq [r close]
  (loop [out []]
    (rd-skip-ws! r)
    (let [c (rd-peek r)]
      (cond
        (nil? c) (rd-err r (str "unexpected end of input, expected '" close "'"))
        (= c close) (do (rd-bump! r) out)
        :else (recur (conj out (rd-read r)))))))

(defn rd-read-token [r]
  (loop [tok ""]
    (let [c (rd-peek r)]
      (if (nil? c)
        tok
        (if (or (rd-delim? c) (and (not= tok "") (rd-special? c)))
          tok
          (do (rd-bump! r) (recur (str tok c))))))))

(defn rd-read-string [r]
  (loop [out ""]
    (let [c (rd-bump! r)]
      (cond
        (nil? c) (rd-err r "unterminated string")
        (= c "\"") out
        (= c "\\")
        (let [e (rd-bump! r)]
          (cond
            (nil? e) (rd-err r "unterminated string")
            (= e "n") (recur (str out "\n"))
            (= e "t") (recur (str out "\t"))
            (= e "r") (recur (str out "\r"))
            (= e "\"") (recur (str out "\""))
            (= e "\\") (recur (str out "\\"))
            (= e "u")
            (let [hex (loop [i 0 h ""]
                        (if (= i 4)
                          h
                          (let [h2 (rd-bump! r)]
                            (if (nil? h2)
                              (rd-err r "bad unicode escape")
                              (recur (inc i) (str h h2))))))
                  code (parse-hex hex)]
              (if (nil? code)
                (rd-err r "bad unicode escape")
                (recur (str out (char-from-code code)))))
            :else (rd-err r (str "unsupported escape \\" e))))
        :else (recur (str out c))))))

(defn rd-numeric-start? [tok]
  (let [c (subs tok 0 1)]
    (or (rd-digit? c)
        (and (or (= c "-") (= c "+"))
             (> (count tok) 1)
             (rd-digit? (subs tok 1 2))))))

(defn rd-parse-atom [tok line]
  (cond
    (= tok "nil") (rd-form :nil nil line)
    (= tok "true") (rd-form :bool true line)
    (= tok "false") (rd-form :bool false line)
    (str/starts-with? tok ":")
    (let [rest (subs tok 1)]
      (if (or (= rest "") (= rest ":") (str/starts-with? rest "::"))
        (throw (str "line " line ": unsupported keyword " tok))
        (rd-form :kw rest line)))
    (rd-numeric-start? tok)
    (let [n (parse-number tok)]
      (cond
        (integer? n) (rd-form :int n line)
        (number? n) (rd-form :float n line)
        :else
        (let [[p q & more] (str/split tok #"/")
              p (parse-number p)
              q (parse-number q)]
          (if (and (empty? more) (integer? p) (integer? q) (not (zero? q)))
            (rd-form :ratio [p q] line)
            (throw (str "line " line ": unsupported number " tok))))))
    :else (rd-form :sym tok line)))

(defn rd-read [r]
  (rd-skip-ws! r)
  (let [column (:column @r)
        form (rd-read-form r)]
    (if (contains? form :column) form (assoc form :column column))))

(defn rd-read-form [r]
  (let [line (:line @r)
        c (rd-peek r)]
    (cond
      (nil? c) (rd-err r "unexpected end of input")
      (= c "(") (do (rd-bump! r) (rd-form :list (rd-read-seq r ")") line))
      (= c "[") (do (rd-bump! r) (rd-form :vector (rd-read-seq r "]") line))
      (= c "{")
      (do
        (rd-bump! r)
        (let [xs (rd-read-seq r "}")]
          (if (not= 0 (mod (count xs) 2))
            (rd-err r "map literal must contain an even number of forms")
            (rd-form :map xs line))))
      (or (= c ")") (= c "]") (= c "}"))
      (rd-err r (str "unmatched '" c "'"))
      (= c "\"") (do (rd-bump! r) (rd-form :str (rd-read-string r) line))
      (= c "'") (do (rd-bump! r) (rd-form :quote (rd-read r) line))
      (= c "@") (do (rd-bump! r) (rd-form :deref (rd-read r) line))
      (= c "^") (do (rd-bump! r) (rd-read r) (rd-read r))
      (= c "`") (do (rd-bump! r) (rd-form :syntax-quote (rd-read r) line))
      (= c "~")
      (do
        (rd-bump! r)
        (if (= (rd-peek r) "@")
          (do (rd-bump! r) (rd-form :unquote-splice (rd-read r) line))
          (rd-form :unquote (rd-read r) line)))
      (= c "#")
      (do
        (rd-bump! r)
        (let [d (rd-peek r)]
          (cond
            (= d "(")
            (do
              (rd-bump! r)
              (let [body (rd-form :list (rd-read-seq r ")") line)]
                (rd-form :fnlit [body] line)))
            (= d "{") (do (rd-bump! r) (rd-form :set (rd-read-seq r "}") line))
            (= d "_") (do (rd-bump! r) (rd-read r) (rd-read r))
            (= d "\"")
            (do
              (rd-bump! r)
              (let [raw (loop [out ""]
                          (let [c2 (rd-bump! r)]
                            (cond
                              (nil? c2) (rd-err r "unterminated regex")
                              (= c2 "\"") out
                              (= c2 "\\")
                              (let [e (rd-bump! r)]
                                (if (nil? e)
                                  (rd-err r "unterminated regex")
                                  (recur (str out c2 e))))
                              :else (recur (str out c2)))))]
                (rd-form :list [(rd-form :sym "re-pattern" line) (rd-form :str raw line)] line)))
            :else (rd-err r "unsupported dispatch form '#'"))))
      (= c "\\")
      (do
        (rd-bump! r)
        (let [tok (loop [tok ""]
                    (let [c2 (rd-peek r)]
                      (if (nil? c2)
                        tok
                        (if (and (rd-delim? c2) (not= tok ""))
                          tok
                          (do
                            (rd-bump! r)
                            (let [tok2 (str tok c2)]
                              (if (and (= 1 (count tok2))
                                       (not (rd-alpha? tok2)))
                                tok2
                                (recur tok2))))))))]
          (cond
            (= tok "space") (rd-form :char " " line)
            (= tok "newline") (rd-form :char "\n" line)
            (= tok "tab") (rd-form :char "\t" line)
            (= tok "return") (rd-form :char "\r" line)
            (= 1 (count tok)) (rd-form :char tok line)
            :else (rd-err r (str "unsupported character \\" tok)))))
      :else
      (let [tok (rd-read-token r)]
        (rd-parse-atom tok line)))))

(defn rd-next-form [r]
  (rd-skip-ws! r)
  (if (nil? (rd-peek r))
    nil
    (rd-read r)))

(defn read-all [src]
  (let [r (rd-new src)]
    (loop [out []]
      (let [f (rd-next-form r)]
        (if (nil? f)
          out
          (recur (conj out f)))))))
