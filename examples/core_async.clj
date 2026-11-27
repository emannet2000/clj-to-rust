(ns core-async-demo
  (:require [clojure.core.async :as a :refer [go <! >! alt!!]]))

(defn main []
  (let [in (a/chan)
        result (go (+ 1 (<! in)))]
    (println (a/>!! in 41) (a/<!! result) (nil? (a/<!! result))))
  (let [out (a/chan 2)
        done (a/go-loop [n 0]
               (if (< n 3)
                 (do (>! out n) (recur (inc n)))
                 (a/close! out)))]
    (println (a/<!! (a/into [] out)) (nil? (a/<!! done))))
  (let [fixed (a/chan (a/buffer 1))
        dropping (a/chan (a/dropping-buffer 1))
        sliding (a/chan (a/sliding-buffer 1))]
    (println (a/offer! fixed :first) (nil? (a/offer! fixed :full)))
    (doseq [channel [dropping sliding]]
      (a/>!! channel :first)
      (a/>!! channel :second)
      (a/close! channel))
    (a/close! fixed)
    (println (a/<!! dropping) (a/<!! sliding) (a/<!! fixed) (nil? (a/<!! fixed))))
  (let [input (a/chan)
        delivered (a/promise-chan)
        accepted (a/promise-chan)]
    (a/take! input #(a/put! delivered %))
    (a/put! input false #(a/put! accepted %))
    (println (a/<!! delivered) (a/<!! accepted)))
  (let [channel (a/chan)
        result (a/chan 1)]
    (a/take! channel #(a/put! result %))
    (a/>!! channel :callback)
    (println (a/<!! result))
    (let [accepted (a/promise-chan)]
      (println (a/put! channel :queued #(a/put! accepted %)))
      (a/close! channel)
      (println (a/<!! channel) (a/<!! accepted) (nil? (a/<!! channel)) (a/>!! channel :late))))
  (let [first (a/chan 1)
        second (a/chan 1)]
    (println (a/alts!! [first second] :default nil))
    (a/>!! second :second)
    (a/>!! first :first)
    (let [[value port] (a/alts!! [first second] :priority true)]
      (println value (= first port) (a/poll! second))))
  (let [untouched (a/chan)
        timer (a/timeout 10)
        [value port] (a/alts!! [untouched timer])]
    (println (nil? value) (= timer port) (nil? (a/offer! untouched :unused))))
  (let [untouched (a/chan)
        timer (a/timeout 10)
        [value port] (a/alts!! [[untouched :unused] timer])]
    (println (nil? value) (= timer port) (nil? (a/poll! untouched))))
  (let [channel (a/chan 1)]
    (println (alt!! channel :unexpected :default :empty))
    (a/>!! channel 20)
    (println (a/<!! (a/go (a/alt! channel ([value port] (+ value (if (= port channel) 2 0)))
                                  :default :unexpected))))
    (println (alt!! [[channel :delivered]] :written)
             (a/<!! channel)))
  (let [promise (a/promise-chan)]
    (a/>!! promise :first)
    (a/>!! promise :ignored)
    (a/close! promise)
    (println (a/<!! promise) (a/<!! promise)))
  (let [output (a/chan)]
    (a/pipe (a/to-chan! [1 2 3]) output)
    (println (a/<!! (a/reduce + 0 output)) (a/<!! (a/thread :worker)))))
