//! Code generator: forms -> Rust source.
//!
//! Every Clojure expression becomes one Rust expression of type `V`
//! (the dynamic value type defined in runtime/clj_rt.rs). Local bindings
//! become `let` statements inside block expressions, `loop`/`recur` become
//! labelled Rust loops, and closures copy the locals they can see.

use std::collections::{HashMap, HashSet};

use crate::reader::{Form, K};
use crate::syntax::{fn_literal_form, munge};

type R<T> = Result<T, String>;

// Runtime function names (c_*, str_*, math_*), from build.rs.
include!(concat!(env!("OUT_DIR"), "/rt_fns.rs"));

fn has_rt(name: &str) -> bool {
    RT_FNS.contains(&name)
}

#[derive(Clone, Copy, PartialEq)]
enum DefKind {
    Fn,
    Var,
}

#[derive(Clone)]
struct Recur {
    label: String,
    params: Vec<String>,
    /// Inside a `try` body, which runs as a closure: `recur` parks its
    /// arguments and the code after the `try` continues the loop.
    in_try: bool,
}

#[derive(Clone, Default)]
pub struct Env {
    /// (Clojure name, Rust name), innermost last.
    locals: Vec<(String, String)>,
    recur: Option<Recur>,
}

impl Env {
    fn lookup(&self, name: &str) -> Option<&str> {
        self.locals
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r.as_str())
    }
}

pub struct Compiler {
    defs: HashMap<String, DefKind>,
    /// ns alias -> Rust name prefix ("math_", "str_")
    aliases: HashMap<String, String>,
    /// referred bare name -> Rust function name
    refers: HashMap<String, String>,
    counter: usize,
    /// Number of `recur`s compiled inside `try` bodies.
    try_recurs: usize,
    mapped: bool,
    repl: bool,
}

fn err<T>(f: &Form, msg: impl AsRef<str>) -> R<T> {
    Err(format!("line {}: {}", f.line, msg.as_ref()))
}

fn sym_name(f: &Form) -> Option<&str> {
    match &f.k {
        K::Sym(s) => Some(s.as_str()),
        _ => None,
    }
}

fn form(k: K, line: usize) -> Form {
    Form { k, line, column: 1 }
}

/// Clojure library name -> Rust prefix for the runtime functions.
fn lib_prefix(lib: &str) -> Option<&'static str> {
    match lib {
        "clojure.math" => Some("math_"),
        "clojure.string" => Some("str_"),
        "clojure.core.async" => Some("async_"),
        "clojure.spec.alpha" | "cljs.spec.alpha" => Some("spec_"),
        "clojure.spec.gen.alpha" | "cljs.spec.gen.alpha" => Some("gen_"),
        "clojure.spec.test.alpha" | "cljs.spec.test.alpha" => Some("stest_"),
        _ => None,
    }
}

fn is_runtime_var(name: &str) -> bool {
    matches!(name, "spec__STcoll_check_limit_ST" | "spec__STcoll_error_limit_ST" | "spec__STfspec_iterations_ST")
}

impl Compiler {
    pub fn new() -> Self {
        Compiler {
            defs: HashMap::new(),
            aliases: HashMap::new(),
            refers: HashMap::new(),
            counter: 0,
            try_recurs: 0,
            mapped: false,
            repl: false,
        }
    }

    fn fresh(&mut self, base: &str) -> String {
        self.counter += 1;
        format!("{}{}", base, self.counter)
    }

    /// Compiles a whole file of forms into a standalone Rust module body
    /// (without the runtime, which the caller prepends).
    fn compile_program(&mut self, forms: &[Form], invoke_main: bool, dce: bool) -> R<String> {
        // Pass 1: namespaces and definitions, so calls can be resolved in any order.
        for f in forms {
            if let K::List(xs) = &f.k {
                match xs.first().and_then(sym_name) {
                    Some("ns") => self.read_ns(f, xs)?,
                    Some("def") | Some("defonce") => {
                        if let Some(n) = xs.get(1).and_then(sym_name) {
                            self.defs.insert(n.to_string(), DefKind::Var);
                        }
                    }
                    Some("defn") | Some("defn-") => {
                        if let Some(n) = xs.get(1).and_then(sym_name) {
                            self.defs.insert(n.to_string(), DefKind::Fn);
                        }
                    }
                    Some("defmacro") => {}
                    _ => {}
                }
            }
        }

        // Pass 2: definitions become Rust items; other forms run from __clj_main.
        let live = dce.then(|| crate::dce::reachable_functions(forms, invoke_main));
        let mut items = String::new();
        let mut main_stmts: Vec<String> = Vec::new();
        for f in forms {
            if let K::List(xs) = &f.k {
                match xs.first().and_then(sym_name) {
                    Some("ns") | Some("defmacro") => continue,
                    Some("rust/item") => {
                        let [_, Form { k: K::Str(code), .. }] = xs.as_slice() else {
                            return err(f, "rust/item needs one literal Rust string");
                        };
                        items.push_str(&self.located(f, format!("{code}\n")));
                        continue;
                    }
                    Some("def") | Some("defonce") => {
                        let item = self.def_item(f, xs)?;
                        items.push_str(&self.located(f, item));
                        continue;
                    }
                    Some("defn") | Some("defn-") => {
                        let item = self.defn_item(f, xs)?;
                        if live.as_ref().is_none_or(|names| {
                            crate::dce::function_name(f).is_none_or(|name| names.contains(name))
                        }) {
                            items.push_str(&self.located(f, item));
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            let code = self.expr(f, &Env::default())?;
            main_stmts.push(format!("let _ = {};", code));
        }
        if invoke_main && self.defs.get("main") == Some(&DefKind::Fn) {
            main_stmts.push("f_main(&[]);".to_string());
        }

        let mut out = items;
        out.push_str("\nfn __clj_main() {\n");
        for s in &main_stmts {
            out.push_str("    ");
            out.push_str(s);
            out.push('\n');
        }
        out.push_str(if self.repl {
            "}\n\nfn main() {\n    run_repl_main(__clj_main);\n}\n"
        } else {
            "}\n\nfn main() {\n    run_main(__clj_main);\n}\n"
        });
        Ok(out)
    }

    fn read_ns(&mut self, f: &Form, xs: &[Form]) -> R<()> {
        for clause in xs.iter().skip(2) {
            let K::List(parts) = &clause.k else { continue };
            if parts.first().and_then(|p| match &p.k {
                K::Kw(k) => Some(k.as_str()),
                _ => None,
            }) != Some("require")
            {
                continue;
            }
            for spec in parts.iter().skip(1) {
                let (lib, rest): (String, &[Form]) = match &spec.k {
                    K::Vector(v) | K::List(v) => {
                        let lib = match v.first().map(|x| &x.k) {
                            Some(K::Str(s)) => s.clone(),
                            Some(K::Sym(s)) => s.clone(),
                            _ => return err(spec, "bad :require entry"),
                        };
                        (lib, &v[1..])
                    }
                    K::Sym(s) => (s.clone(), &[]),
                    _ => return err(spec, "bad :require entry"),
                };
                let Some(prefix) = lib_prefix(&lib) else { continue };
                let mut i = 0;
                while i < rest.len() {
                    match &rest[i].k {
                        K::Kw(k) if k == "as" => {
                            if let Some(a) = rest.get(i + 1).and_then(sym_name) {
                                self.aliases.insert(a.to_string(), prefix.to_string());
                            }
                            i += 2;
                        }
                        K::Kw(k) if k == "refer" => {
                            if let Some(K::Vector(names)) = rest.get(i + 1).map(|x| &x.k) {
                                for n in names {
                                    if let Some(n) = sym_name(n) {
                                        let r = format!("{}{}", prefix, munge(n));
                                        if has_rt(&r) {
                                            self.refers.insert(n.to_string(), r);
                                        }
                                    }
                                }
                            }
                            i += 2;
                        }
                        _ => i += 1,
                    }
                }
            }
        }
        let _ = f;
        Ok(())
    }

    fn def_item(&mut self, f: &Form, xs: &[Form]) -> R<String> {
        let Some(name) = xs.get(1).and_then(sym_name) else {
            return err(f, "def needs a symbol");
        };
        // (def name value) or (def name "doc" value)
        let value = match xs.len() {
            2 => form(K::Nil, f.line),
            3 => xs[2].clone(),
            4 => xs[3].clone(),
            _ => return err(f, "def takes one value"),
        };
        let code = self.expr(&value, &Env::default())?;
        let code = if self.repl {
            format!("clj_repl_global({name:?}, || {code})")
        } else {
            code
        };
        Ok(format!(
            "static d_{}: Var = Var::new(|| RefCell::new({}));\n",
            munge(name),
            code
        ))
    }

    fn defn_item(&mut self, f: &Form, xs: &[Form]) -> R<String> {
        let Some(name) = xs.get(1).and_then(sym_name) else {
            return err(f, "defn needs a name");
        };
        let arities = self.arities(f, &xs[2..])?;
        let body = self.fn_arms(f, &arities, &Env::default())?;
        Ok(format!(
            "#[allow(unused_variables)]\nfn f_{}(args: &[V]) -> V {}\n",
            munge(name),
            body
        ))
    }

    /// Splits a defn/fn tail into (params, body) per arity. Skips a docstring
    /// and attribute map.
    fn arities(&self, f: &Form, tail: &[Form]) -> R<Vec<(Vec<Form>, Vec<Form>)>> {
        let mut tail = tail;
        if tail.len() > 1 {
            if let K::Str(_) = tail[0].k {
                tail = &tail[1..];
            }
        }
        if tail.len() > 1 {
            if let K::Map(_) = tail[0].k {
                tail = &tail[1..];
            }
        }
        match tail.first().map(|x| &x.k) {
            Some(K::Vector(params)) => Ok(vec![(params.clone(), tail[1..].to_vec())]),
            Some(K::List(_)) => {
                let mut out = Vec::new();
                for clause in tail {
                    match &clause.k {
                        K::List(parts) => match parts.first().map(|x| &x.k) {
                            Some(K::Vector(params)) => {
                                out.push((params.clone(), parts[1..].to_vec()))
                            }
                            _ => return err(clause, "arity clause needs a parameter vector"),
                        },
                        _ => return err(clause, "expected an arity clause"),
                    }
                }
                Ok(out)
            }
            _ => err(f, "function needs a parameter vector"),
        }
    }

    /// The arity-dispatch block of a function: a Rust block of type V that
    /// reads the arguments from `args`.
    fn fn_arms(
        &mut self,
        f: &Form,
        arities: &[(Vec<Form>, Vec<Form>)],
        env: &Env,
    ) -> R<String> {
        let mut branches = Vec::new();
        for (params, body) in arities {
            let amp = params.iter().position(|p| sym_name(p) == Some("&"));
            let fixed: &[Form] = match amp {
                Some(i) => &params[..i],
                None => params,
            };
            let rest_pat: Option<&Form> = match amp {
                Some(i) => Some(params.get(i + 1).ok_or_else(|| {
                    format!("line {}: '&' needs a parameter after it", f.line)
                })?),
                None => None,
            };
            let k = fixed.len();
            let cond = if rest_pat.is_some() {
                format!("__n >= {}", k)
            } else {
                format!("__n == {}", k)
            };

            let label = self.fresh("'lp");
            let pnames: Vec<String> = (0..k + rest_pat.is_some() as usize)
                .map(|i| format!("p{}_{}", i, self.counter))
                .collect();
            self.counter += 1;

            let mut arm = String::new();
            for (i, name) in pnames.iter().enumerate() {
                if i < k {
                    arm.push_str(&format!("let mut {} = args[{}].clone(); ", name, i));
                } else {
                    arm.push_str(&format!("let mut {} = rest_seq(&args[{}..]); ", name, k));
                }
            }
            arm.push_str(&format!("{}: loop {{ ", label));
            let mut inner_env = Env {
                locals: env.locals.clone(),
                recur: Some(Recur {
                    label: label.clone(),
                    params: pnames.clone(),
                    in_try: false,
                }),
            };
            let mut binds = Vec::new();
            for (i, pat) in fixed.iter().enumerate() {
                self.bind(pat, format!("{}.clone()", pnames[i]), &mut inner_env, &mut binds)?;
            }
            if let Some(pat) = rest_pat {
                self.bind(pat, format!("{}.clone()", pnames[k]), &mut inner_env, &mut binds)?;
            }
            for b in &binds {
                arm.push_str(b);
                arm.push(' ');
            }
            let body_code = self.do_block(body, &inner_env)?;
            arm.push_str(&format!("break {}; }}", body_code));
            branches.push(format!("if {} {{ {{ {} }} }}", cond, arm));
        }
        if branches.is_empty() {
            return err(f, "function has no arity");
        }
        let chain = branches.join(" else ");
        Ok(format!(
            "{{ let __n = args.len(); {} else {{ fail(\"Wrong number of args\") }} }}",
            chain
        ))
    }

    // -----------------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------------

    pub fn expr(&mut self, f: &Form, env: &Env) -> R<String> {
        let code = self.expr_code(f, env)?;
        Ok(self.located(f, code))
    }

    fn located(&self, f: &Form, code: String) -> String {
        if self.mapped {
            format!("\n/*@clj:{}:{}*/{code}\n/*@clj:end*/", f.line, f.column)
        } else {
            code
        }
    }

    fn expr_code(&mut self, f: &Form, env: &Env) -> R<String> {
        Ok(match &f.k {
            K::Nil => "V::Nil".to_string(),
            K::Bool(b) => format!("V::Bool({})", b),
            K::Int(i) => format!("V::Int({}i64)", i),
            K::Float(x) => format!("V::Float({:?}f64)", x),
            K::Ratio(p, q) => format!("ratio({p}i128, {q}i128)"),
            K::Str(s) => format!("s({:?})", s),
            K::Char(c) => format!("V::Char({:?})", c),
            K::Kw(k) => format!("kw({:?})", k),
            K::Sym(name) => self.sym_value(f, name, env)?,
            K::Vector(xs) => format!("vecv(vec![{}])", self.exprs(xs, env)?),
            K::Set(xs) => format!("setv(vec![{}])", self.exprs(xs, env)?),
            K::Map(xs) => format!("mapv(vec![{}])", self.exprs(xs, env)?),
            K::Quote(x) => self.quoted(x)?,
            K::Deref(x) => format!("c_deref(&[{}])", self.expr(x, env)?),
            K::FnLit(body) => {
                let fl = fn_literal_form(f, body);
                self.expr(&fl, env)?
            }
            K::List(xs) => self.list_form(f, xs, env)?,
            K::SyntaxQuote(x) => self.syntax_quote_code(x, env)?,
            K::Unquote(_) | K::UnquoteSplice(_) => {
                return err(f, "unquote is only allowed inside syntax-quote")
            }
        })
    }

    fn exprs(&mut self, xs: &[Form], env: &Env) -> R<String> {
        let mut parts = Vec::new();
        for x in xs {
            parts.push(self.expr(x, env)?);
        }
        Ok(parts.join(", "))
    }

    fn quoted(&mut self, f: &Form) -> R<String> {
        Ok(match &f.k {
            K::Sym(s) => format!("sym({:?})", s),
            K::List(xs) => format!("listv(vec![{}])", self.quoted_all(xs)?),
            K::Vector(xs) => format!("vecv(vec![{}])", self.quoted_all(xs)?),
            K::Set(xs) => format!("setv(vec![{}])", self.quoted_all(xs)?),
            K::Map(xs) => format!("mapv(vec![{}])", self.quoted_all(xs)?),
            _ => self.expr(f, &Env::default())?,
        })
    }

    /// Syntax-quote at run time: builds the data, evaluating ~ and splicing ~@.
    fn syntax_quote_code(&mut self, f: &Form, env: &Env) -> R<String> {
        Ok(match &f.k {
            K::Unquote(x) => self.expr(x, env)?,
            K::UnquoteSplice(_) => return err(f, "~@ must be inside a list or vector"),
            K::List(xs) => format!("listv({})", self.sq_seq(xs, env)?),
            K::Vector(xs) => format!("vecv({})", self.sq_seq(xs, env)?),
            K::Set(xs) => format!("setv({})", self.sq_seq(xs, env)?),
            K::Map(xs) => format!("mapv({})", self.sq_seq(xs, env)?),
            K::Sym(n) => format!("sym({:?})", n.replace('#', "__auto")),
            K::Quote(x) => format!("listv(vec![sym(\"quote\"), {}])", self.syntax_quote_code(x, env)?),
            _ => self.quoted(f)?,
        })
    }

    /// The items of a syntax-quoted collection, as a Vec<V> expression.
    fn sq_seq(&mut self, xs: &[Form], env: &Env) -> R<String> {
        let spliced = xs.iter().any(|x| matches!(x.k, K::UnquoteSplice(_)));
        if !spliced {
            let mut parts = Vec::new();
            for x in xs {
                parts.push(self.syntax_quote_code(x, env)?);
            }
            return Ok(format!("vec![{}]", parts.join(", ")));
        }
        let mut code = String::from("{ let mut v__: Vec<V> = Vec::new(); ");
        for x in xs {
            match &x.k {
                K::UnquoteSplice(inner) => {
                    code.push_str(&format!("v__.extend(items(&{})); ", self.expr(inner, env)?));
                }
                _ => {
                    code.push_str(&format!("v__.push({}); ", self.syntax_quote_code(x, env)?));
                }
            }
        }
        code.push_str("v__ }");
        Ok(code)
    }

    fn quoted_all(&mut self, xs: &[Form]) -> R<String> {
        let mut parts = Vec::new();
        for x in xs {
            parts.push(self.quoted(x)?);
        }
        Ok(parts.join(", "))
    }

    fn sym_value(&mut self, f: &Form, name: &str, env: &Env) -> R<String> {
        if !name.contains('/') || name == "/" {
            if let Some(r) = env.lookup(name) {
                return Ok(format!("{}.clone()", r));
            }
            match self.defs.get(name) {
                Some(DefKind::Fn) => return Ok(format!("fnv(f_{})", munge(name))),
                Some(DefKind::Var) => {
                    return Ok(format!("d_{}.with(|v| v.borrow().clone())", munge(name)))
                }
                None => {}
            }
            if let Some(r) = self.refers.get(name) {
                return Ok(if is_runtime_var(r) { format!("{r}(&[])") } else { format!("fnb({r})") });
            }
            let core = format!("c_{}", munge(name));
            if has_rt(&core) {
                return Ok(format!("fnb({})", core));
            }
            return err(f, format!("unable to resolve symbol '{}'", name));
        }
        if let Some(r) = self.qualified(name) {
            return Ok(if is_runtime_var(&r) { format!("{r}(&[])") } else { format!("fnb({r})") });
        }
        err(f, format!("unable to resolve symbol '{}'", name))
    }

    /// `alias/name` -> the runtime function, when it exists.
    fn qualified(&self, name: &str) -> Option<String> {
        let (ns, n) = name.split_once('/')?;
        let prefix = self.aliases.get(ns).map(String::as_str).or_else(|| lib_prefix(ns))?;
        let r = format!("{}{}", prefix, munge(n));
        if has_rt(&r) {
            Some(r)
        } else {
            None
        }
    }

    fn list_form(&mut self, f: &Form, xs: &[Form], env: &Env) -> R<String> {
        if xs.is_empty() {
            return Ok("listv(vec![])".to_string());
        }
        let head = &xs[0];
        let args = &xs[1..];
        if let K::Sym(name) = &head.k {
            if env.lookup(name).is_none() {
                if matches!(name.as_str(), "rust/expr" | "rust/call") {
                    let Some(Form { k: K::Str(code), .. }) = args.first() else {
                        return err(f, format!("{name} needs a literal Rust string"));
                    };
                    let argv = self.exprs(&args[1..], env)?;
                    return Ok(crate::rt::clj_rust_expression(name, code, &argv));
                }
                if name == "rust/item" {
                    return err(f, "rust/item is only allowed at the top level");
                }
                if let Some(code) = self.special(f, name, args, env)? {
                    return Ok(code);
                }
            }
            if name.starts_with('.') || name.ends_with('.') || name.contains('/') && name.starts_with(char::is_uppercase) {
                return err(f, format!("interop '{}' is not supported yet", name));
            }
            let argv = self.exprs(args, env)?;
            if let Some(r) = env.lookup(name) {
                return Ok(format!("call(&{}, &[{}])", r, argv));
            }
            if let Some(DefKind::Fn) = self.defs.get(name) {
                return Ok(format!("f_{}(&[{}])", munge(name), argv));
            }
            if let Some(DefKind::Var) = self.defs.get(name) {
                return Ok(format!(
                    "call(&d_{}.with(|v| v.borrow().clone()), &[{}])",
                    munge(name),
                    argv
                ));
            }
            if let Some(r) = self.refers.get(name) {
                return Ok(format!("{}(&[{}])", r, argv));
            }
            if name.contains('/') && name != "/" {
                if let Some(r) = self.qualified(name) {
                    return Ok(format!("{}(&[{}])", r, argv));
                }
                return err(f, format!("unable to resolve symbol '{}'", name));
            }
            let core = format!("c_{}", munge(name));
            if has_rt(&core) {
                return Ok(format!("{}(&[{}])", core, argv));
            }
            return err(f, format!("unable to resolve symbol '{}'", name));
        }
        // Calling a computed value: keyword, map, fn expression, ...
        let callee = self.expr(head, env)?;
        let argv = self.exprs(args, env)?;
        Ok(format!("call(&{}, &[{}])", callee, argv))
    }

    /// Special forms. Returns None when `name` is not a special form.
    fn special(&mut self, f: &Form, name: &str, args: &[Form], env: &Env) -> R<Option<String>> {
        let code = match name {
            "quote" => {
                let Some(x) = args.first() else { return err(f, "quote needs a form") };
                self.quoted(x)?
            }
            "if" | "if-not" => {
                if args.len() < 2 || args.len() > 3 {
                    return err(f, format!("{} takes 2 or 3 forms", name));
                }
                let test = self.expr(&args[0], env)?;
                let then = self.expr(&args[1], env)?;
                let els = match args.get(2) {
                    Some(e) => self.expr(e, env)?,
                    None => "V::Nil".to_string(),
                };
                let (a, b) = if name == "if" { (then, els) } else { (els, then) };
                format!("(if truthy(&{}) {{ {} }} else {{ {} }})", test, a, b)
            }
            "when" | "when-not" => {
                if args.is_empty() {
                    return err(f, format!("{} needs a test", name));
                }
                let test = self.expr(&args[0], env)?;
                let body = self.do_block(&args[1..], env)?;
                let (a, b) = if name == "when" {
                    (body, "V::Nil".to_string())
                } else {
                    ("V::Nil".to_string(), body)
                };
                format!("(if truthy(&{}) {{ {} }} else {{ {} }})", test, a, b)
            }
            "cond" => {
                if args.len() % 2 != 0 {
                    return err(f, "cond needs an even number of forms");
                }
                self.cond_chain(f, args, env)?
            }
            "case" => self.case_form(f, args, env)?,
            "do" => self.do_block(args, env)?,
            "let" | "let*" => self.let_form(f, args, env)?,
            "loop" => self.loop_form(f, args, env)?,
            "recur" => self.recur_form(f, args, env)?,
            "fn" | "fn*" => match args.first().map(|x| &x.k) {
                Some(K::Sym(name)) => {
                    let name = name.clone();
                    let arities = self.arities(f, &args[1..])?;
                    self.named_closure(f, &name, &arities, env)?
                }
                _ => {
                    let arities = self.arities(f, args)?;
                    self.closure(f, &arities, env)?
                }
            },
            "and" => self.and_chain(args, env)?,
            "or" => self.or_chain(args, env)?,
            "->" | "->>" => {
                let Some(first) = args.first() else { return err(f, "-> needs a value") };
                let mut cur = first.clone();
                for step in &args[1..] {
                    cur = match &step.k {
                        K::List(parts) => {
                            let mut items = parts.clone();
                            if name == "->" {
                                items.insert(1, cur);
                            } else {
                                items.push(cur);
                            }
                            form(K::List(items), step.line)
                        }
                        _ => {
                            let items = if name == "->" {
                                vec![step.clone(), cur]
                            } else {
                                vec![step.clone(), cur]
                            };
                            form(K::List(items), step.line)
                        }
                    };
                }
                self.expr(&cur, env)?
            }
            "doseq" => self.doseq_form(f, args, env)?,
            "dotimes" => self.dotimes_form(f, args, env)?,
            "when-let" | "if-let" => self.if_let_form(f, name, args, env)?,
            "try" => self.try_form(f, args, env)?,
            "binding" => self.binding_form(f, args, env)?,
            "throw" => {
                let Some(x) = args.first() else { return err(f, "throw needs a value") };
                format!("throw_val({})", self.expr(x, env)?)
            }
            "comment" => "V::Nil".to_string(),
            "declare" => "V::Nil".to_string(),
            "def" | "defonce" | "defn" | "defn-" | "defmacro" | "ns" | "defprotocol"
            | "defrecord" | "deftype" | "defmulti" | "defmethod" => {
                return err(f, format!("'{}' is only supported at the top level", name))
            }
            _ => return Ok(None),
        };
        Ok(Some(code))
    }

    fn cond_chain(&mut self, f: &Form, clauses: &[Form], env: &Env) -> R<String> {
        if clauses.is_empty() {
            return Ok("V::Nil".to_string());
        }
        let _ = f;
        let test = self.expr(&clauses[0], env)?;
        let then = self.expr(&clauses[1], env)?;
        let rest = self.cond_chain(f, &clauses[2..], env)?;
        Ok(format!("(if truthy(&{}) {{ {} }} else {{ {} }})", test, then, rest))
    }

    fn case_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let Some(scrutinee) = args.first() else { return err(f, "case needs a value") };
        let tmp = self.fresh("t");
        let mut clauses = &args[1..];
        let default = if clauses.len() % 2 == 1 {
            let d = self.expr(&clauses[clauses.len() - 1], env)?;
            clauses = &clauses[..clauses.len() - 1];
            d
        } else {
            format!(
                "fail(\"No matching clause: \")"
            )
        };
        let mut chain = default;
        // Build from the last clause backwards so the first one is tested first.
        let pairs: Vec<(&Form, &Form)> = clauses.chunks(2).map(|c| (&c[0], &c[1])).collect();
        for (test, result) in pairs.iter().rev() {
            let consts: Vec<&Form> = match &test.k {
                K::List(xs) => xs.iter().collect(),
                _ => vec![*test],
            };
            let mut conds = Vec::new();
            for c in consts {
                conds.push(format!("eq(&{}, &{})", tmp, self.quoted(c)?));
            }
            let cond = if conds.is_empty() {
                "false".to_string()
            } else {
                conds.join(" || ")
            };
            let body = self.expr(result, env)?;
            chain = format!("if {} {{ {} }} else {{ {} }}", cond, body, chain);
        }
        Ok(format!(
            "{{ let {} = {}; {} }}",
            tmp,
            self.expr(scrutinee, env)?,
            chain
        ))
    }

    /// `{ stmts; last }`; an empty body is nil.
    fn do_block(&mut self, forms: &[Form], env: &Env) -> R<String> {
        if forms.is_empty() {
            return Ok("V::Nil".to_string());
        }
        let mut parts = Vec::new();
        for f in &forms[..forms.len() - 1] {
            parts.push(format!("let _ = {};", self.expr(f, env)?));
        }
        parts.push(self.expr(&forms[forms.len() - 1], env)?);
        Ok(format!("{{ {} }}", parts.join(" ")))
    }

    fn let_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let Some(K::Vector(bindings)) = args.first().map(|x| &x.k) else {
            return err(f, "let needs a binding vector");
        };
        if bindings.len() % 2 != 0 {
            return err(f, "let needs an even number of binding forms");
        }
        let mut env2 = env.clone();
        let mut stmts = Vec::new();
        for pair in bindings.chunks(2) {
            let value = self.expr(&pair[1], &env2)?;
            self.bind(&pair[0], value, &mut env2, &mut stmts)?;
        }
        let body = self.do_block(&args[1..], &env2)?;
        Ok(format!("{{ {} {} }}", stmts.join(" "), body))
    }

    fn loop_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let Some(K::Vector(bindings)) = args.first().map(|x| &x.k) else {
            return err(f, "loop needs a binding vector");
        };
        if bindings.len() % 2 != 0 {
            return err(f, "loop needs an even number of binding forms");
        }
        let label = self.fresh("'lp");
        let mut env_outer = env.clone();
        let mut outer = Vec::new();
        let mut pnames = Vec::new();
        let mut pats = Vec::new();
        for pair in bindings.chunks(2) {
            let init = self.expr(&pair[1], &env_outer)?;
            let p = self.fresh("p");
            outer.push(format!("let mut {} = {};", p, init));
            self.bind(&pair[0], format!("{}.clone()", p), &mut env_outer, &mut outer)?;
            pnames.push(p);
            pats.push(pair[0].clone());
        }
        let mut inner_env = env.clone();
        inner_env.recur = Some(Recur {
            label: label.clone(),
            params: pnames.clone(),
            in_try: false,
        });
        let mut inner = Vec::new();
        for (p, pat) in pnames.iter().zip(pats.iter()) {
            self.bind(pat, format!("{}.clone()", p), &mut inner_env, &mut inner)?;
        }
        let body = self.do_block(&args[1..], &inner_env)?;
        Ok(format!(
            "{{ {} {}: loop {{ {} break {}; }} }}",
            outer.join(" "),
            label,
            inner.join(" "),
            body
        ))
    }

    fn recur_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let Some(target) = env.recur.clone() else {
            return err(f, "recur used outside a loop or function");
        };
        if args.len() != target.params.len() {
            return err(
                f,
                format!(
                    "recur takes {} arguments, got {}",
                    target.params.len(),
                    args.len()
                ),
            );
        }
        let mut code = String::from("{ ");
        let mut temps = Vec::new();
        for a in args {
            let t = self.fresh("r");
            code.push_str(&format!("let {} = {}; ", t, self.expr(a, env)?));
            temps.push(t);
        }
        if target.in_try {
            self.try_recurs += 1;
            code.push_str(&format!("set_try_recur(vec![{}]); V::Nil }}", temps.join(", ")));
            return Ok(code);
        }
        for (p, t) in target.params.iter().zip(temps.iter()) {
            code.push_str(&format!("{} = {}; ", p, t));
        }
        code.push_str(&format!("continue {}; }}", target.label));
        Ok(code)
    }

    fn and_chain(&mut self, args: &[Form], env: &Env) -> R<String> {
        match args.len() {
            0 => Ok("V::Bool(true)".to_string()),
            1 => self.expr(&args[0], env),
            _ => {
                let t = self.fresh("a");
                let first = self.expr(&args[0], env)?;
                let rest = self.and_chain(&args[1..], env)?;
                Ok(format!(
                    "{{ let {t} = {first}; if truthy(&{t}) {{ {rest} }} else {{ {t} }} }}"
                ))
            }
        }
    }

    fn or_chain(&mut self, args: &[Form], env: &Env) -> R<String> {
        match args.len() {
            0 => Ok("V::Nil".to_string()),
            1 => self.expr(&args[0], env),
            _ => {
                let t = self.fresh("o");
                let first = self.expr(&args[0], env)?;
                let rest = self.or_chain(&args[1..], env)?;
                Ok(format!(
                    "{{ let {t} = {first}; if truthy(&{t}) {{ {t} }} else {{ {rest} }} }}"
                ))
            }
        }
    }

    fn closure(&mut self, f: &Form, arities: &[(Vec<Form>, Vec<Form>)], env: &Env) -> R<String> {
        // Copy every visible local so the closure owns its own values.
        let mut copies = String::new();
        let mut seen = HashSet::new();
        for (_, r) in &env.locals {
            if seen.insert(r.clone()) {
                copies.push_str(&format!("let {r} = {r}.clone(); "));
            }
        }
        let inner_env = Env {
            locals: env.locals.clone(),
            recur: None,
        };
        let body = self.fn_arms(f, arities, &inner_env)?;
        Ok(format!(
            "{{ {}fnv(move |args: &[V]| -> V {}) }}",
            copies, body
        ))
    }

    /// `(fn name [..] ..)`: the closure refers to itself through a shared
    /// cell that is filled in once the closure exists.
    fn named_closure(
        &mut self,
        f: &Form,
        name: &str,
        arities: &[(Vec<Form>, Vec<Form>)],
        env: &Env,
    ) -> R<String> {
        let cell = self.fresh("cell");
        let cap = self.fresh("cap");
        let rname = format!("l_{}", munge(name));
        let mut copies = String::new();
        let mut seen = HashSet::new();
        for (_, r) in &env.locals {
            if seen.insert(r.clone()) {
                copies.push_str(&format!("let {r} = {r}.clone(); "));
            }
        }
        let mut inner_env = Env {
            locals: env.locals.clone(),
            recur: None,
        };
        inner_env.locals.push((name.to_string(), rname.clone()));
        let body = self.fn_arms(f, arities, &inner_env)?;
        Ok(format!(
            "{{ let {cell} = Rc::new(RefCell::new(V::Nil)); let {cap} = {cell}.clone(); \
             let fv = {{ {copies}fnv(move |args: &[V]| -> V {{ let {rname} = {cap}.borrow().clone(); {body} }}) }}; \
             *{cell}.borrow_mut() = fv.clone(); fv }}"
        ))
    }

    /// `#(...)`: rewrite % / %N / %& into ordinary parameters.
    /// Binds a destructuring pattern to `value` (an expression of type V),
    /// appending `let` statements and extending env.
    fn bind(
        &mut self,
        pat: &Form,
        value: String,
        env: &mut Env,
        out: &mut Vec<String>,
    ) -> R<()> {
        match &pat.k {
            K::Sym(name) if name == "_" => out.push(format!("let _ = {};", value)),
            K::Sym(name) => {
                let r = format!("l_{}", munge(name));
                out.push(format!("let mut {} = {};", r, value));
                env.locals.push((name.clone(), r));
            }
            K::Vector(pats) => {
                let tmp = self.fresh("t");
                out.push(format!("let mut {} = {};", tmp, value));
                let mut i = 0;
                while i < pats.len() {
                    if sym_name(&pats[i]) == Some("&") {
                        let Some(rest) = pats.get(i + 1) else {
                            return err(pat, "'&' needs a binding after it");
                        };
                        self.bind(rest, format!("drop_seq(&{}, {})", tmp, i), env, out)?;
                        break;
                    }
                    self.bind(&pats[i], format!("nth_nil(&{}, {})", tmp, i), env, out)?;
                    i += 1;
                }
            }
            K::Map(pairs) => {
                let tmp = self.fresh("t");
                out.push(format!("let mut {} = {};", tmp, value));
                // :or defaults, keyed by the bound symbol's name.
                let mut defaults: Vec<(String, Form)> = Vec::new();
                for pair in pairs.chunks(2) {
                    if let K::Kw(k) = &pair[0].k {
                        if k == "or" {
                            if let K::Map(ds) = &pair[1].k {
                                for d in ds.chunks(2) {
                                    if let Some(n) = sym_name(&d[0]) {
                                        defaults.push((n.to_string(), d[1].clone()));
                                    }
                                }
                            }
                        }
                    }
                }
                let default_for = |name: &str| defaults.iter().find(|(n, _)| n == name).map(|(_, d)| d.clone());
                for pair in pairs.chunks(2) {
                    let (pk, pv) = (&pair[0], &pair[1]);
                    if let K::Kw(k) = &pk.k {
                        match k.as_str() {
                            "or" => continue,
                            "as" => {
                                self.bind(pv, tmp.clone(), env, out)?;
                                continue;
                            }
                            "keys" | "strs" | "syms" => {
                                let K::Vector(names) = &pv.k else {
                                    return err(pv, format!(":{} needs a vector", k));
                                };
                                for n in names {
                                    let Some(name) = sym_name(n) else {
                                        return err(n, "destructuring key must be a symbol");
                                    };
                                    let key = match k.as_str() {
                                        "keys" => format!("kw({:?})", name),
                                        "strs" => format!("s({:?})", name),
                                        _ => format!("sym({:?})", name),
                                    };
                                    let v = match default_for(name) {
                                        Some(d) => format!(
                                            "c_get(&[{}.clone(), {}, {}])",
                                            tmp,
                                            key,
                                            self.expr(&d, env)?
                                        ),
                                        None => format!("c_get(&[{}.clone(), {}])", tmp, key),
                                    };
                                    self.bind(n, v, env, out)?;
                                }
                                continue;
                            }
                            _ => return err(pk, format!("unsupported map destructuring key :{}", k)),
                        }
                    }
                    // {pattern key} form
                    let key = self.expr(pv, env)?;
                    let v = match sym_name(pk).and_then(&default_for) {
                        Some(d) => format!(
                            "c_get(&[{}.clone(), {}, {}])",
                            tmp,
                            key,
                            self.expr(&d, env)?
                        ),
                        None => format!("c_get(&[{}.clone(), {}])", tmp, key),
                    };
                    self.bind(pk, v, env, out)?;
                }
            }
            _ => return err(pat, "unsupported binding form"),
        }
        Ok(())
    }

    fn doseq_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let Some(K::Vector(bindings)) = args.first().map(|x| &x.k) else {
            return err(f, "doseq needs a binding vector");
        };
        if bindings.len() % 2 != 0 {
            return err(f, "doseq needs an even number of binding forms");
        }
        let mut steps: Vec<(&str, &Form, &Form)> = Vec::new();
        for pair in bindings.chunks(2) {
            if let K::Kw(k) = &pair[0].k {
                steps.push((k.as_str(), &pair[1], &pair[1]));
            } else {
                steps.push(("bind", &pair[0], &pair[1]));
            }
        }
        let stmt = self.doseq_step(&steps, 0, &args[1..], env)?;
        Ok(format!("{{ {} V::Nil }}", stmt))
    }

    fn doseq_step(
        &mut self,
        steps: &[(&str, &Form, &Form)],
        i: usize,
        body: &[Form],
        env: &Env,
    ) -> R<String> {
        if i == steps.len() {
            let code = self.do_block(body, env)?;
            return Ok(format!("let _ = {};", code));
        }
        let (kind, a, b) = steps[i];
        match kind {
            "bind" => {
                let tmp = self.fresh("it");
                let coll = self.expr(b, env)?;
                let mut env2 = env.clone();
                let mut stmts = Vec::new();
                self.bind(a, format!("{}.clone()", tmp), &mut env2, &mut stmts)?;
                let inner = self.doseq_step(steps, i + 1, body, &env2)?;
                Ok(format!(
                    "for {} in items(&{}) {{ {} {} }}",
                    tmp,
                    coll,
                    stmts.join(" "),
                    inner
                ))
            }
            "when" => {
                let test = self.expr(a, env)?;
                let inner = self.doseq_step(steps, i + 1, body, env)?;
                Ok(format!("if truthy(&{}) {{ {} }}", test, inner))
            }
            "let" => {
                let K::Vector(bs) = &a.k else {
                    return err(a, ":let needs a binding vector");
                };
                let mut env2 = env.clone();
                let mut stmts = Vec::new();
                for pair in bs.chunks(2) {
                    let value = self.expr(&pair[1], &env2)?;
                    self.bind(&pair[0], value, &mut env2, &mut stmts)?;
                }
                let inner = self.doseq_step(steps, i + 1, body, &env2)?;
                Ok(format!("{{ {} {} }}", stmts.join(" "), inner))
            }
            other => err(a, format!("doseq modifier {} is not supported yet", other)),
        }
    }

    fn dotimes_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
            return err(f, "dotimes needs a binding vector");
        };
        if bs.len() != 2 {
            return err(f, "dotimes takes one binding");
        }
        let n = self.expr(&bs[1], env)?;
        let idx = self.fresh("i");
        let mut env2 = env.clone();
        let mut stmts = Vec::new();
        self.bind(&bs[0], format!("V::Int({})", idx), &mut env2, &mut stmts)?;
        let body = self.do_block(&args[1..], &env2)?;
        Ok(format!(
            "{{ let _n = to_i64(&{}); for {} in 0.._n {{ {} let _ = {}; }} V::Nil }}",
            n,
            idx,
            stmts.join(" "),
            body
        ))
    }

    fn if_let_form(&mut self, f: &Form, name: &str, args: &[Form], env: &Env) -> R<String> {
        let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
            return err(f, format!("{} needs a binding vector", name));
        };
        if bs.len() != 2 {
            return err(f, format!("{} takes one binding", name));
        }
        let value = self.expr(&bs[1], env)?;
        let t = self.fresh("t");
        let mut env2 = env.clone();
        let mut stmts = Vec::new();
        self.bind(&bs[0], format!("{}.clone()", t), &mut env2, &mut stmts)?;
        let then = self.do_block(&args[1..2.min(args.len())], &env2)?;
        let els = if name == "if-let" {
            match args.get(2) {
                Some(e) => self.expr(e, env)?,
                None => "V::Nil".to_string(),
            }
        } else {
            "V::Nil".to_string()
        };
        let then = if name == "when-let" {
            self.do_block(&args[1..], &env2)?
        } else {
            then
        };
        Ok(format!(
            "{{ let {t} = {value}; if truthy(&{t}) {{ {} {} }} else {{ {els} }} }}",
            stmts.join(" "),
            then
        ))
    }

    /// `(binding [*v* x] body)`: the globals take the new values while the
    /// body runs, and get their old values back afterwards, even on a throw.
    fn binding_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let Some(K::Vector(bs)) = args.first().map(|x| &x.k) else {
            return err(f, "binding needs a binding vector");
        };
        if bs.len() % 2 != 0 {
            return err(f, "binding needs an even number of binding forms");
        }
        let mut code = String::from("{ ");
        let mut vars = Vec::new();
        for pair in bs.chunks(2) {
            let Some(name) = sym_name(&pair[0]) else {
                return err(&pair[0], "binding expects a var name");
            };
            let var = if self.defs.get(name) == Some(&DefKind::Var) {
                format!("d_{}", munge(name))
            } else if let Some(runtime) = self.qualified(name).or_else(|| self.refers.get(name).cloned())
                .filter(|runtime| is_runtime_var(runtime))
            {
                format!("{runtime}_VAR")
            } else {
                return err(&pair[0], format!("unable to resolve var '{}' in binding", name));
            };
            let t = self.fresh("b");
            code.push_str(&format!("let {} = {}; ", t, self.expr(&pair[1], env)?));
            vars.push((var, t));
        }
        for (var, t) in &vars {
            code.push_str(&format!("{var}.push_binding({t}); "));
        }
        let recurs_before = self.try_recurs;
        let mut body_env = env.clone();
        if let Some(target) = &mut body_env.recur {
            target.in_try = true;
        }
        let body = self.do_block(&args[1..], &body_env)?;
        let r = self.fresh("res");
        code.push_str(&format!("let {r} = catch_clj(|| {body}); "));
        for (var, _) in vars.iter().rev() {
            code.push_str(&format!("{var}.pop_binding(); "));
        }
        code.push_str(&format!("match {r} {{ Ok(v) => v, Err(e) => throw_val(e) }} }}"));
        Ok(self.continue_parked_recur(code, &r, &env.recur, recurs_before))
    }

    /// After a closure-wrapped body (`try`, `binding`): a recur parked inside
    /// it continues the enclosing loop here, unless this form is itself
    /// inside another closure-wrapped body.
    fn continue_parked_recur(&mut self, code: String, r: &str, outer: &Option<Recur>, before: usize) -> String {
        if self.try_recurs == before {
            return code;
        }
        let Some(target) = outer else { return code };
        if target.in_try {
            return code;
        }
        let ra = self.fresh("ra");
        let mut assign = String::new();
        for (i, p) in target.params.iter().enumerate() {
            assign.push_str(&format!("{p} = {ra}[{i}].clone(); "));
        }
        format!(
            "{{ let {r} = {code}; if let Some({ra}) = take_try_recur() {{ {assign}continue {}; }} {r} }}",
            target.label
        )
    }

    fn try_form(&mut self, f: &Form, args: &[Form], env: &Env) -> R<String> {
        let outer_recur = env.recur.clone();
        let mut body = Vec::new();
        let mut catch: Option<(&Form, &[Form])> = None;
        let mut finally: Option<&[Form]> = None;
        for a in args {
            match &a.k {
                K::List(xs) if sym_name(&xs[0]) == Some("catch") => {
                    if xs.len() < 3 {
                        return err(a, "catch needs a type, a binding and a body");
                    }
                    if catch.is_some() {
                        return err(a, "only one catch clause is supported");
                    }
                    catch = Some((&xs[2], &xs[3..]));
                }
                K::List(xs) if sym_name(&xs[0]) == Some("finally") => {
                    finally = Some(&xs[1..]);
                }
                _ => {
                    if catch.is_some() || finally.is_some() {
                        return err(a, "forms after catch/finally are not allowed");
                    }
                    body.push(a.clone());
                }
            }
        }
        let recurs_before = self.try_recurs;
        let mut body_env = env.clone();
        if let Some(target) = &mut body_env.recur {
            target.in_try = true;
        }
        let env = &body_env;
        let body_code = self.do_block(&body, env)?;
        let r = self.fresh("res");
        let mut code = format!("{{ let mut {r} = catch_clj(|| {body_code}); ");
        if let Some((bind_pat, cbody)) = catch {
            let ex = self.fresh("ex");
            let mut env2 = env.clone();
            let mut stmts = Vec::new();
            self.bind(bind_pat, format!("{}.clone()", ex), &mut env2, &mut stmts)?;
            let cb = self.do_block(cbody, &env2)?;
            code.push_str(&format!(
                "{r} = match {r} {{ Ok(v) => Ok(v), Err({ex}) => catch_clj(|| {{ {} {} }}) }}; ",
                stmts.join(" "),
                cb
            ));
        }
        if let Some(fb) = finally {
            let fcode = self.do_block(fb, env)?;
            code.push_str(&format!("let _ = {}; ", fcode));
        }
        code.push_str(&format!(
            "match {r} {{ Ok(v) => v, Err(e) => throw_val(e) }} }}"
        ));
        let _ = f;
        Ok(self.continue_parked_recur(code, &r, &outer_recur, recurs_before))
    }

    // -----------------------------------------------------------------------
    // Top-level helpers
    // -----------------------------------------------------------------------

    #[allow(dead_code)]
    fn names(&self) -> Vec<&String> {
        self.defs.keys().collect()
    }
}

/// Compiles one program: reads with reader::Reader, expands macros, then
/// generates Rust. `base_dir` is where required .clj namespaces are looked up.
pub fn compile_source(src: &str, base_dir: &std::path::Path, invoke_main: bool, mapped: bool) -> R<String> {
    compile_source_with_dce(src, base_dir, invoke_main, mapped, false)
}

pub fn compile_source_with_dce(
    src: &str, base_dir: &std::path::Path, invoke_main: bool, mapped: bool, dce: bool,
) -> R<String> {
    let mut reader = crate::reader::Reader::new(src);
    let mut forms = Vec::new();
    while let Some(f) = reader.next_form()? {
        forms.push(f);
    }
    let forms = crate::macros::expand_program(forms, base_dir)?;
    let mut c = Compiler::new();
    c.mapped = mapped;
    c.repl = !invoke_main;
    c.compile_program(&forms, invoke_main, dce)
}
