(ns selfhost
  "The self-hosted clj2rust: a Clojure -> Rust transpiler written in the
  portable Clojure subset that clj2rust itself compiles."
  (:require [clojure.string :as str]
            [clojure.spec.alpha :as spec]))
