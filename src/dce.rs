//! Reachability for top-level functions after macro expansion and linking.

use std::collections::{HashMap, HashSet};

use crate::reader::{Form, K};

pub fn function_name(form: &Form) -> Option<&str> {
    let K::List(parts) = &form.k else { return None };
    let (K::Sym(head), K::Sym(name)) = (&parts.first()?.k, &parts.get(1)?.k) else {
        return None;
    };
    matches!(head.as_str(), "defn" | "defn-").then_some(name)
}

pub fn reachable_functions(forms: &[Form], invoke_main: bool) -> HashSet<&str> {
    let mut definitions: HashMap<&str, Vec<&Form>> = HashMap::new();
    let mut pending = Vec::new();
    for form in forms {
        if let Some(name) = function_name(form) {
            definitions.entry(name).or_default().push(form);
        } else {
            // Keep functions referenced by initializers and top-level effects.
            pending.push(form);
        }
    }
    let mut live = HashSet::new();
    if invoke_main {
        if let Some(main) = definitions.get("main") {
            live.insert("main");
            pending.extend(main.iter().copied());
        }
    }
    while let Some(form) = pending.pop() {
        match &form.k {
            K::Sym(symbol) => {
                // Native Rust can reference generated functions by name.
                if matches!(symbol.as_str(), "rust/item" | "rust/expr" | "rust/call") {
                    return definitions.keys().copied().collect();
                }
                if let Some(defs) = definitions.get(symbol.as_str()) {
                    if live.insert(symbol.as_str()) {
                        pending.extend(defs.iter().copied());
                    }
                }
            }
            K::List(forms) | K::Vector(forms) | K::Set(forms) | K::Map(forms) | K::FnLit(forms) => {
                pending.extend(forms);
            }
            K::Quote(form) | K::Deref(form) | K::SyntaxQuote(form) | K::Unquote(form)
            | K::UnquoteSplice(form) => pending.push(form),
            _ => {}
        }
    }
    live
}
