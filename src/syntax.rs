use crate::reader::{Form, K};

/// Turns a ClojureDart name into a Rust identifier fragment.
pub fn munge(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => out.push(c),
            '-' => out.push('_'),
            '?' => out.push_str("_Q"),
            '!' => out.push_str("_B"),
            '>' => out.push_str("_GT"),
            '<' => out.push_str("_LT"),
            '=' => out.push_str("_EQ"),
            '*' => out.push_str("_ST"),
            '+' => out.push_str("_PL"),
            '/' => out.push_str("_SL"),
            '.' => out.push_str("_DT"),
            '&' => out.push_str("_AMP"),
            '%' => out.push_str("_PCT"),
            other => out.push_str(&format!("_x{:x}_", other as u32)),
        }
    }
    out
}

fn form(k: K, line: usize) -> Form {
    Form { k, line, column: 1 }
}

/// Rewrites `%`, `%N` and `%&` symbols in a #() body.
/// `#(...)` as an ordinary `(fn [%1 .. & %&] body)` form.
pub fn fn_literal_form(f: &Form, body: &[Form]) -> Form {
    let mut max = 0usize;
    let mut rest = false;
    let body: Vec<Form> = body
        .iter()
        .map(|b| subst_percent(b, &mut max, &mut rest))
        .collect();
    let mut params = Vec::new();
    for i in 1..=max {
        params.push(form(K::Sym(format!("%{}", i)), f.line));
    }
    if rest {
        params.push(form(K::Sym("&".to_string()), f.line));
        params.push(form(K::Sym("%&".to_string()), f.line));
    }
    let mut items = vec![form(K::Sym("fn".to_string()), f.line), form(K::Vector(params), f.line)];
    items.extend(body);
    Form { k: K::List(items), line: f.line, column: f.column }
}

fn subst_percent(f: &Form, max: &mut usize, rest: &mut bool) -> Form {
    let k = match &f.k {
        K::Sym(s) if s == "%" => {
            *max = (*max).max(1);
            K::Sym("%1".to_string())
        }
        K::Sym(s) if s == "%&" => {
            *rest = true;
            K::Sym("%&".to_string())
        }
        K::Sym(s) if s.starts_with('%') && s[1..].chars().all(|c| c.is_ascii_digit()) && s.len() > 1 => {
            let n: usize = s[1..].parse().unwrap_or(1);
            *max = (*max).max(n);
            K::Sym(s.clone())
        }
        K::List(xs) => K::List(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),
        K::Vector(xs) => K::Vector(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),
        K::Map(xs) => K::Map(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),
        K::Set(xs) => K::Set(xs.iter().map(|x| subst_percent(x, max, rest)).collect()),
        K::Quote(x) => K::Quote(Box::new(subst_percent(x, max, rest))),
        K::Deref(x) => K::Deref(Box::new(subst_percent(x, max, rest))),
        K::SyntaxQuote(x) => K::SyntaxQuote(Box::new(subst_percent(x, max, rest))),
        K::Unquote(x) => K::Unquote(Box::new(subst_percent(x, max, rest))),
        K::UnquoteSplice(x) => K::UnquoteSplice(Box::new(subst_percent(x, max, rest))),
        other => other.clone(),
    };
    Form { k, line: f.line, column: f.column }
}

