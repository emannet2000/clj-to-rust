//! Reader: Clojure source text -> forms with line numbers.

#[derive(Clone, Debug)]
pub struct Form {
    pub k: K,
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Debug)]
pub enum K {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Ratio(i64, i64),
    Str(String),
    Char(char),
    Kw(String),
    Sym(String),
    List(Vec<Form>),
    Vector(Vec<Form>),
    Map(Vec<Form>),
    Set(Vec<Form>),
    Quote(Box<Form>),
    Deref(Box<Form>),
    /// `#( ... )` anonymous function shorthand; holds the body forms.
    FnLit(Vec<Form>),
    /// `` `x `` (only meaningful inside macro bodies).
    SyntaxQuote(Box<Form>),
    /// `~x`
    Unquote(Box<Form>),
    /// `~@x`
    UnquoteSplice(Box<Form>),
}

pub struct Reader {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    column: usize,
}

fn is_delim(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | ';')
}

impl Reader {
    pub fn new(src: &str) -> Self {
        Reader {
            chars: src.chars().collect(),
            pos: 0,
            line: 1,
            column: 1,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.pos).copied();
        if let Some(ch) = c {
            self.pos += 1;
            if ch == '\n' {
                self.line += 1;
                self.column = 1;
            } else {
                self.column += 1;
            }
        }
        c
    }

    fn err<T>(&self, msg: &str) -> Result<T, String> {
        Err(format!("line {}: {}", self.line, msg))
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() || c == ',' {
                self.bump();
            } else if c == ';' {
                while let Some(c) = self.peek() {
                    if c == '\n' {
                        break;
                    }
                    self.bump();
                }
            } else {
                break;
            }
        }
    }

    /// Next top-level form, or None at end of input.
    pub fn next_form(&mut self) -> Result<Option<Form>, String> {
        loop {
            self.skip_ws();
            if self.peek().is_none() {
                return Ok(None);
            }
            if let Some(form) = self.read_elements(false)?.pop() {
                return Ok(Some(form));
            }
        }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    fn read_seq(&mut self, close: char) -> Result<Vec<Form>, String> {
        let mut out = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                None => return self.err(&format!("unexpected end of input, expected '{}'", close)),
                Some(c) if c == close => {
                    self.bump();
                    return Ok(out);
                }
                Some(_) => out.extend(self.read_elements(true)?),
            }
        }
    }

    fn read_elements(&mut self, in_collection: bool) -> Result<Vec<Form>, String> {
        match self.chars.get(self.pos..self.pos + 2) {
            Some(['#', '_']) => {
                self.bump();
                self.bump();
                self.read_required()?;
                return Ok(Vec::new());
            }
            Some(['#', '?']) => {}
            _ => return self.read().map(|form| vec![form]),
        }
        self.bump();
        self.bump();
        let splice = self.peek() == Some('@');
        if splice {
            self.bump();
            if !in_collection {
                return self.err("splicing reader conditional requires an enclosing collection");
            }
        }
        self.skip_ws();
        if self.bump() != Some('(') {
            return self.err("reader conditional requires a list of feature/form pairs");
        }
        let mut selected = None;
        let mut fallback = None;
        loop {
            self.skip_ws();
            if self.peek() == Some(')') {
                self.bump();
                break;
            }
            let K::Kw(key) = self.read()?.k else {
                return self.err("reader conditional feature must be a keyword");
            };
            self.skip_ws();
            if matches!(self.peek(), None | Some(')')) {
                return self.err("reader conditional requires feature/form pairs");
            }
            let form = self.read_elements(false)?.pop();
            match key.as_str() {
                "clj2rust" if selected.is_none() => selected = Some(form),
                "default" if fallback.is_none() => fallback = Some(form),
                _ => {}
            }
        }
        let Some(form) = selected.or(fallback).flatten() else { return Ok(Vec::new()) };
        if splice {
            match form.k {
                K::List(forms) | K::Vector(forms) => Ok(forms),
                _ => self.err("splicing reader conditional requires a list or vector"),
            }
        } else {
            Ok(vec![form])
        }
    }

    fn read_required(&mut self) -> Result<Form, String> {
        self.next_form()?.ok_or_else(|| format!("line {}: unexpected end of input", self.line))
    }

    fn read(&mut self) -> Result<Form, String> {
        self.skip_ws();
        let line = self.line;
        let column = self.column;
        let c = match self.peek() {
            None => return self.err("unexpected end of input"),
            Some(c) => c,
        };
        let k = match c {
            '(' => {
                self.bump();
                K::List(self.read_seq(')')?)
            }
            '[' => {
                self.bump();
                K::Vector(self.read_seq(']')?)
            }
            '{' => {
                self.bump();
                let xs = self.read_seq('}')?;
                if xs.len() % 2 != 0 {
                    return self.err("map literal must contain an even number of forms");
                }
                K::Map(xs)
            }
            ')' | ']' | '}' => return self.err(&format!("unmatched '{}'", c)),
            '"' => {
                self.bump();
                K::Str(self.read_string()?)
            }
            '\'' => {
                self.bump();
                K::Quote(Box::new(self.read_required()?))
            }
            '@' => {
                self.bump();
                K::Deref(Box::new(self.read_required()?))
            }
            '^' => {
                // Metadata is accepted and ignored.
                self.bump();
                let _meta = self.read_required()?;
                return self.read_required();
            }
            '`' => {
                self.bump();
                K::SyntaxQuote(Box::new(self.read_required()?))
            }
            '~' => {
                self.bump();
                if self.peek() == Some('@') {
                    self.bump();
                    K::UnquoteSplice(Box::new(self.read_required()?))
                } else {
                    K::Unquote(Box::new(self.read_required()?))
                }
            }
            '#' => {
                self.bump();
                match self.peek() {
                    Some('(') => {
                        self.bump();
                        // The body is one call form: #(f a b) == (fn [...] (f a b)).
                        let body = K::List(self.read_seq(')')?);
                        K::FnLit(vec![Form { k: body, line, column }])
                    }
                    Some('{') => {
                        self.bump();
                        K::Set(self.read_seq('}')?)
                    }
                    Some('"') => {
                        // #"re" reads as (re-pattern "re"); backslashes stay
                        // as written for the regex engine.
                        self.bump();
                        let mut raw = String::new();
                        loop {
                            match self.bump() {
                                None => return self.err("unterminated regex"),
                                Some('"') => break,
                                Some('\\') => {
                                    raw.push('\\');
                                    match self.bump() {
                                        Some(c) => raw.push(c),
                                        None => return self.err("unterminated regex"),
                                    }
                                }
                                Some(c) => raw.push(c),
                            }
                        }
                        let at = |k| Form { k, line, column };
                        K::List(vec![at(K::Sym("re-pattern".into())), at(K::Str(raw))])
                    }
                    _ => return self.err("unsupported dispatch form '#'"),
                }
            }
            '\\' => {
                self.bump();
                let mut tok = String::new();
                while let Some(c) = self.peek() {
                    if is_delim(c) && !tok.is_empty() {
                        break;
                    }
                    tok.push(c);
                    self.bump();
                    if tok.chars().count() == 1 && !tok.chars().next().unwrap().is_alphabetic() {
                        break;
                    }
                }
                K::Char(match tok.as_str() {
                    "space" => ' ',
                    "newline" => '\n',
                    "tab" => '\t',
                    "return" => '\r',
                    t if t.chars().count() == 1 => t.chars().next().unwrap(),
                    _ => return self.err(&format!("unsupported character \\{}", tok)),
                })
            }
            _ => {
                let tok = self.read_token();
                return Ok(Form {
                    k: parse_atom(&tok).map_err(|m| format!("line {}: {}", line, m))?,
                    line,
                    column,
                });
            }
        };
        Ok(Form { k, line, column })
    }

    fn read_token(&mut self) -> String {
        let mut tok = String::new();
        while let Some(c) = self.peek() {
            if is_delim(c) || (matches!(c, '\'' | '`' | '~' | '@' | '^') && !tok.is_empty()) {
                break;
            }
            tok.push(c);
            self.bump();
        }
        tok
    }

    fn read_string(&mut self) -> Result<String, String> {
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return self.err("unterminated string"),
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('u') => {
                        let mut hex = String::new();
                        for _ in 0..4 {
                            match self.bump() {
                                Some(h) => hex.push(h),
                                None => return self.err("bad unicode escape"),
                            }
                        }
                        match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            Some(ch) => out.push(ch),
                            None => return self.err("bad unicode escape"),
                        }
                    }
                    Some(other) => return self.err(&format!("unsupported escape \\{}", other)),
                    None => return self.err("unterminated string"),
                },
                Some(c) => out.push(c),
            }
        }
    }
}

fn parse_atom(tok: &str) -> Result<K, String> {
    match tok {
        "nil" => return Ok(K::Nil),
        "true" => return Ok(K::Bool(true)),
        "false" => return Ok(K::Bool(false)),
        _ => {}
    }
    if let Some(rest) = tok.strip_prefix(':') {
        // ::name is kept as ":name" and resolved against the namespace by
        // the macro expander.
        if rest.is_empty() || rest == ":" || rest.starts_with("::") {
            return Err(format!("unsupported keyword {}", tok));
        }
        return Ok(K::Kw(rest.to_string()));
    }
    let first = tok.chars().next().unwrap_or(' ');
    let numeric_start = first.is_ascii_digit()
        || ((first == '-' || first == '+')
            && tok.chars().nth(1).map_or(false, |c| c.is_ascii_digit()));
    if numeric_start {
        if let Some((p, q)) = tok.split_once('/') {
            if let (Ok(p), Ok(q)) = (p.parse::<i64>(), q.parse::<i64>()) {
                if q == 0 {
                    return Err("ratio denominator is zero".into());
                }
                return Ok(K::Ratio(p, q));
            }
        }
        if let Ok(i) = tok.parse::<i64>() {
            return Ok(K::Int(i));
        }
        if let Ok(f) = tok.parse::<f64>() {
            return Ok(K::Float(f));
        }
        return Err(format!("unsupported number {}", tok));
    }
    Ok(K::Sym(tok.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nested_forms_with_lines() {
        let mut r = Reader::new("(a [1 2.5]\n  {:k \"v\"})");
        let f = r.next_form().unwrap().unwrap();
        assert_eq!(f.line, 1);
        match f.k {
            K::List(xs) => {
                assert_eq!(xs.len(), 3);
                assert_eq!(xs[2].line, 2);
            }
            _ => panic!("expected list"),
        }
        assert!(r.next_form().unwrap().is_none());
    }
}
