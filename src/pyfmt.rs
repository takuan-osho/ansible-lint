//! Formatting of one-line Python expressions and simple statements with the
//! spacing rules of the "black" formatter.
//!
//! The `jinja[spacing]` rule of the original passes the inside of Jinja
//! blocks to black. This is a native replacement for that use: it parses the
//! text with the Python expression grammar and prints it again. Text that is
//! not valid Python (or uses a construct that is not supported here) gives an
//! error; the caller then leaves the template as it is, which is also what
//! the original does when black rejects the text.

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Num(String),
    Str(String),
    Op(String),
    End,
}

#[derive(Debug)]
pub struct FormatError(pub String);

type R<T> = Result<T, FormatError>;

fn err<T>(msg: &str) -> R<T> {
    Err(FormatError(msg.to_string()))
}

const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
    "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try",
    "while", "with", "yield",
];

const OPERATORS: &[&str] = &[
    "**=", "//=", ">>=", "<<=", "...", "!=", "==", "<=", ">=", "->", ":=", "+=", "-=", "*=", "/=",
    "%=", "&=", "|=", "^=", "@=", "**", "//", ">>", "<<", "<>", "+", "-", "*", "/", "%", "@", "&",
    "|", "^", "~", "<", ">", "(", ")", "[", "]", "{", "}", ",", ":", ".", ";", "=",
];

fn tokenize(text: &str) -> R<Vec<Tok>> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c == ' ' || c == '\t' || c == '\x0c' {
            i += 1;
            continue;
        }
        if c == '\n' || c == '\r' || c == '#' || c == '\\' {
            return err("unsupported character");
        }
        // strings (with optional prefix)
        let mut j = i;
        while j < chars.len() && j - i < 3 && "rRbBuUfF".contains(chars[j]) {
            j += 1;
        }
        if j < chars.len() && (chars[j] == '"' || chars[j] == '\'') && (j == i || is_str_prefix(&chars[i..j])) {
            let prefix: String = chars[i..j].iter().collect();
            if prefix.to_lowercase().contains('f') {
                return err("f-strings are not supported");
            }
            let raw = prefix.to_lowercase().contains('r');
            let q = chars[j];
            let triple = j + 2 < chars.len() && chars[j + 1] == q && chars[j + 2] == q;
            let mut k = if triple { j + 3 } else { j + 1 };
            let mut closed = false;
            while k < chars.len() {
                if chars[k] == '\\' {
                    let _ = raw;
                    k += 2;
                    continue;
                }
                if triple {
                    if chars[k] == q && k + 2 < chars.len() + 0 && chars.get(k + 1) == Some(&q) && chars.get(k + 2) == Some(&q) {
                        k += 3;
                        closed = true;
                        break;
                    }
                } else if chars[k] == q {
                    k += 1;
                    closed = true;
                    break;
                }
                k += 1;
            }
            if !closed || k > chars.len() {
                return err("unterminated string");
            }
            out.push(Tok::Str(chars[i..k].iter().collect()));
            i = k;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let mut k = i;
            while k < chars.len() && (chars[k].is_alphanumeric() || chars[k] == '_') {
                k += 1;
            }
            out.push(Tok::Name(chars[i..k].iter().collect()));
            i = k;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false)) {
            let mut k = i;
            let lower = |ch: char| ch.to_ascii_lowercase();
            if c == '0' && matches!(chars.get(i + 1).map(|x| lower(*x)), Some('x') | Some('o') | Some('b')) {
                k += 2;
                while k < chars.len() && (chars[k].is_ascii_hexdigit() || chars[k] == '_') {
                    k += 1;
                }
            } else {
                while k < chars.len() && (chars[k].is_ascii_digit() || chars[k] == '_') {
                    k += 1;
                }
                if k < chars.len() && chars[k] == '.' {
                    k += 1;
                    while k < chars.len() && (chars[k].is_ascii_digit() || chars[k] == '_') {
                        k += 1;
                    }
                }
                if k < chars.len() && lower(chars[k]) == 'e' {
                    let mut m = k + 1;
                    if m < chars.len() && (chars[m] == '+' || chars[m] == '-') {
                        m += 1;
                    }
                    if m < chars.len() && chars[m].is_ascii_digit() {
                        while m < chars.len() && (chars[m].is_ascii_digit() || chars[m] == '_') {
                            m += 1;
                        }
                        k = m;
                    }
                }
                if k < chars.len() && lower(chars[k]) == 'j' {
                    k += 1;
                }
            }
            // a name glued to a number is a syntax error in Python
            if k < chars.len() && (chars[k].is_alphabetic() || chars[k] == '_') {
                return err("invalid number");
            }
            out.push(Tok::Num(chars[i..k].iter().collect()));
            i = k;
            continue;
        }
        let rest: String = chars[i..(i + 3).min(chars.len())].iter().collect();
        match OPERATORS.iter().find(|op| rest.starts_with(**op)) {
            Some(op) => {
                if *op == "<>" || *op == "->" || *op == ";" {
                    return err("unsupported operator");
                }
                out.push(Tok::Op(op.to_string()));
                i += op.chars().count();
            }
            None => return err("unexpected character"),
        }
    }
    out.push(Tok::End);
    Ok(out)
}

fn is_str_prefix(p: &[char]) -> bool {
    let s: String = p.iter().collect::<String>().to_lowercase();
    matches!(
        s.as_str(),
        "r" | "u" | "b" | "br" | "rb" | "f" | "fr" | "rf"
    )
}

#[derive(Debug, Clone)]
enum E {
    Name(String),
    Num(String),
    /// Adjacent string literals.
    Str(Vec<String>),
    Ellipsis,
    Paren(Box<E>),
    /// `()` with nothing inside.
    EmptyTuple,
    Tuple(Vec<E>, bool),
    List(Vec<E>, bool),
    Set(Vec<E>, bool),
    /// (key, value); the key is `None` for `**mapping`.
    Dict(Vec<(Option<E>, E)>, bool),
    /// open bracket, element, optional dict value, clauses
    Comp(char, Box<E>, Option<Box<E>>, Vec<Clause>),
    Unary(String, Box<E>),
    Not(Box<E>),
    Bin(Box<E>, String, Box<E>),
    Ternary(Box<E>, Box<E>, Box<E>),
    Lambda(Vec<Param>, Box<E>),
    Call(Box<E>, Vec<E>, bool),
    Subscript(Box<E>, Vec<SliceItem>, bool),
    Attr(Box<E>, String),
    Star(Box<E>),
    DoubleStar(Box<E>),
    Keyword(String, Box<E>),
    Walrus(String, Box<E>),
    Await(Box<E>),
}

#[derive(Debug, Clone)]
enum Clause {
    For(E, E, bool),
    If(E),
}

#[derive(Debug, Clone)]
struct Param {
    prefix: &'static str,
    name: String,
    default: Option<E>,
}

#[derive(Debug, Clone)]
enum SliceItem {
    Index(E),
    Slice(Option<E>, Option<E>, Option<Option<E>>),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos]
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if o == op)
    }
    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Name(n) if n == kw)
    }
    fn eat_op(&mut self, op: &str) -> bool {
        if self.is_op(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect_op(&mut self, op: &str) -> R<()> {
        if self.eat_op(op) {
            Ok(())
        } else {
            err("unexpected token")
        }
    }

    /// expression: ternary or lambda
    fn expression(&mut self) -> R<E> {
        if self.is_kw("lambda") {
            return self.lambda();
        }
        let body = self.disjunction()?;
        if self.eat_kw("if") {
            let cond = self.disjunction()?;
            if !self.eat_kw("else") {
                return err("expected else");
            }
            let orelse = self.expression()?;
            return Ok(E::Ternary(Box::new(body), Box::new(cond), Box::new(orelse)));
        }
        Ok(body)
    }

    fn named_expression(&mut self) -> R<E> {
        if let Tok::Name(n) = self.peek().clone() {
            if matches!(self.toks.get(self.pos + 1), Some(Tok::Op(o)) if o == ":=")
                && !KEYWORDS.contains(&n.as_str())
            {
                self.pos += 2;
                let v = self.expression()?;
                return Ok(E::Walrus(n, Box::new(v)));
            }
        }
        self.expression()
    }

    fn lambda(&mut self) -> R<E> {
        self.pos += 1; // lambda
        let mut params = Vec::new();
        while !self.is_op(":") {
            let prefix = if self.eat_op("**") {
                "**"
            } else if self.eat_op("*") {
                "*"
            } else {
                ""
            };
            let name = match self.next() {
                Tok::Name(n) if !KEYWORDS.contains(&n.as_str()) => n,
                _ => return err("bad lambda parameter"),
            };
            let default = if self.eat_op("=") {
                Some(self.expression()?)
            } else {
                None
            };
            params.push(Param {
                prefix,
                name,
                default,
            });
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op(":")?;
        let body = self.expression()?;
        Ok(E::Lambda(params, Box::new(body)))
    }

    fn disjunction(&mut self) -> R<E> {
        let mut left = self.conjunction()?;
        while self.eat_kw("or") {
            let right = self.conjunction()?;
            left = E::Bin(Box::new(left), "or".into(), Box::new(right));
        }
        Ok(left)
    }

    fn conjunction(&mut self) -> R<E> {
        let mut left = self.inversion()?;
        while self.eat_kw("and") {
            let right = self.inversion()?;
            left = E::Bin(Box::new(left), "and".into(), Box::new(right));
        }
        Ok(left)
    }

    fn inversion(&mut self) -> R<E> {
        if self.eat_kw("not") {
            let e = self.inversion()?;
            return Ok(E::Not(Box::new(e)));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> R<E> {
        let mut left = self.bitor()?;
        loop {
            let op = match self.peek() {
                Tok::Op(o) if ["==", "!=", "<", ">", "<=", ">="].contains(&o.as_str()) => {
                    let o = o.clone();
                    self.pos += 1;
                    o
                }
                Tok::Name(n) if n == "in" => {
                    self.pos += 1;
                    "in".to_string()
                }
                Tok::Name(n) if n == "is" => {
                    self.pos += 1;
                    if self.eat_kw("not") {
                        "is not".to_string()
                    } else {
                        "is".to_string()
                    }
                }
                Tok::Name(n)
                    if n == "not"
                        && matches!(self.toks.get(self.pos + 1), Some(Tok::Name(m)) if m == "in") =>
                {
                    self.pos += 2;
                    "not in".to_string()
                }
                _ => break,
            };
            let right = self.bitor()?;
            left = E::Bin(Box::new(left), op, Box::new(right));
        }
        Ok(left)
    }

    fn binary_level(&mut self, ops: &[&str], next: fn(&mut Parser) -> R<E>) -> R<E> {
        let mut left = next(self)?;
        loop {
            let op = match self.peek() {
                Tok::Op(o) if ops.contains(&o.as_str()) => o.clone(),
                _ => break,
            };
            self.pos += 1;
            let right = next(self)?;
            left = E::Bin(Box::new(left), op, Box::new(right));
        }
        Ok(left)
    }

    fn bitor(&mut self) -> R<E> {
        self.binary_level(&["|"], Parser::bitxor)
    }
    fn bitxor(&mut self) -> R<E> {
        self.binary_level(&["^"], Parser::bitand)
    }
    fn bitand(&mut self) -> R<E> {
        self.binary_level(&["&"], Parser::shift)
    }
    fn shift(&mut self) -> R<E> {
        self.binary_level(&["<<", ">>"], Parser::sum)
    }
    fn sum(&mut self) -> R<E> {
        self.binary_level(&["+", "-"], Parser::term)
    }
    fn term(&mut self) -> R<E> {
        self.binary_level(&["*", "/", "//", "%", "@"], Parser::factor)
    }

    fn factor(&mut self) -> R<E> {
        if let Tok::Op(o) = self.peek().clone() {
            if o == "+" || o == "-" || o == "~" {
                self.pos += 1;
                let e = self.factor()?;
                return Ok(E::Unary(o, Box::new(e)));
            }
        }
        self.power()
    }

    fn power(&mut self) -> R<E> {
        let base = if self.is_kw("await") {
            self.pos += 1;
            E::Await(Box::new(self.primary()?))
        } else {
            self.primary()?
        };
        if self.eat_op("**") {
            let exp = self.factor()?;
            return Ok(E::Bin(Box::new(base), "**".into(), Box::new(exp)));
        }
        Ok(base)
    }

    fn primary(&mut self) -> R<E> {
        let mut e = self.atom()?;
        loop {
            if self.eat_op(".") {
                match self.next() {
                    Tok::Name(n) if !KEYWORDS.contains(&n.as_str()) => {
                        e = E::Attr(Box::new(e), n)
                    }
                    _ => return err("bad attribute"),
                }
            } else if self.eat_op("(") {
                let (args, trailing) = self.arguments()?;
                e = E::Call(Box::new(e), args, trailing);
            } else if self.eat_op("[") {
                let (items, trailing) = self.slices()?;
                e = E::Subscript(Box::new(e), items, trailing);
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn arguments(&mut self) -> R<(Vec<E>, bool)> {
        let mut args = Vec::new();
        let mut trailing = false;
        loop {
            if self.eat_op(")") {
                break;
            }
            trailing = false;
            let arg = if self.eat_op("**") {
                E::DoubleStar(Box::new(self.expression()?))
            } else if self.eat_op("*") {
                E::Star(Box::new(self.expression()?))
            } else if let (Tok::Name(n), Some(Tok::Op(o))) =
                (self.peek().clone(), self.toks.get(self.pos + 1))
            {
                if o == "=" && !KEYWORDS.contains(&n.as_str()) {
                    self.pos += 2;
                    E::Keyword(n, Box::new(self.expression()?))
                } else {
                    self.arg_expression()?
                }
            } else {
                self.arg_expression()?
            };
            args.push(arg);
            if self.eat_op(",") {
                trailing = true;
                continue;
            }
            self.expect_op(")")?;
            break;
        }
        Ok((args, trailing))
    }

    /// A positional argument: an expression or a generator expression.
    fn arg_expression(&mut self) -> R<E> {
        let e = self.named_expression()?;
        if self.is_kw("for") {
            let clauses = self.comp_clauses()?;
            return Ok(E::Comp('g', Box::new(e), None, clauses));
        }
        Ok(e)
    }

    fn slices(&mut self) -> R<(Vec<SliceItem>, bool)> {
        let mut items = Vec::new();
        let mut trailing = false;
        loop {
            if self.eat_op("]") {
                if items.is_empty() {
                    return err("empty subscript");
                }
                break;
            }
            trailing = false;
            items.push(self.slice_item()?);
            if self.eat_op(",") {
                trailing = true;
                continue;
            }
            self.expect_op("]")?;
            break;
        }
        Ok((items, trailing))
    }

    fn slice_item(&mut self) -> R<SliceItem> {
        let stop_here = |p: &Parser| p.is_op(":") || p.is_op("]") || p.is_op(",");
        let lower = if stop_here(self) {
            None
        } else if self.is_op("*") {
            self.pos += 1;
            Some(E::Star(Box::new(self.bitor()?)))
        } else {
            Some(self.named_expression()?)
        };
        if !self.eat_op(":") {
            return match lower {
                Some(e) => Ok(SliceItem::Index(e)),
                None => err("bad subscript"),
            };
        }
        let upper = if stop_here(self) {
            None
        } else {
            Some(self.expression()?)
        };
        let step = if self.eat_op(":") {
            if stop_here(self) {
                Some(None)
            } else {
                Some(Some(self.expression()?))
            }
        } else {
            None
        };
        Ok(SliceItem::Slice(lower, upper, step))
    }

    fn comp_clauses(&mut self) -> R<Vec<Clause>> {
        let mut clauses = Vec::new();
        loop {
            let is_async = if self.is_kw("async") {
                self.pos += 1;
                true
            } else {
                false
            };
            if self.eat_kw("for") {
                let target = self.target_list()?;
                if !self.eat_kw("in") {
                    return err("expected in");
                }
                let iter = self.disjunction()?;
                clauses.push(Clause::For(target, iter, is_async));
            } else if self.eat_kw("if") && !is_async {
                clauses.push(Clause::If(self.disjunction()?));
            } else {
                if is_async {
                    return err("bad comprehension");
                }
                break;
            }
        }
        Ok(clauses)
    }

    /// Targets of a `for` clause: `a`, `a, b`, `(a, b)`, `a.b`, `*a`.
    fn target_list(&mut self) -> R<E> {
        let mut items = Vec::new();
        let mut trailing = false;
        loop {
            let t = if self.eat_op("*") {
                E::Star(Box::new(self.bitor()?))
            } else {
                self.bitor()?
            };
            items.push(t);
            if self.eat_op(",") {
                trailing = true;
                if self.is_kw("in") {
                    break;
                }
                trailing = false;
                continue;
            }
            break;
        }
        if items.len() == 1 && !trailing {
            Ok(items.pop().unwrap())
        } else {
            Ok(E::Tuple(items, trailing))
        }
    }

    fn atom(&mut self) -> R<E> {
        match self.next() {
            Tok::Name(n) => {
                if ["True", "False", "None"].contains(&n.as_str()) {
                    Ok(E::Name(n))
                } else if KEYWORDS.contains(&n.as_str()) {
                    err("keyword")
                } else {
                    Ok(E::Name(n))
                }
            }
            Tok::Num(n) => Ok(E::Num(n)),
            Tok::Str(s) => {
                let mut parts = vec![s];
                while let Tok::Str(s2) = self.peek().clone() {
                    self.pos += 1;
                    parts.push(s2);
                }
                Ok(E::Str(parts))
            }
            Tok::Op(o) => match o.as_str() {
                "..." => Ok(E::Ellipsis),
                "(" => {
                    if self.eat_op(")") {
                        return Ok(E::EmptyTuple);
                    }
                    let first = self.star_or_named()?;
                    if self.is_kw("for") {
                        let clauses = self.comp_clauses()?;
                        self.expect_op(")")?;
                        return Ok(E::Comp('(', Box::new(first), None, clauses));
                    }
                    if self.eat_op(")") {
                        return Ok(E::Paren(Box::new(first)));
                    }
                    let (items, trailing) = self.rest_of_list(first, ")")?;
                    Ok(E::Paren(Box::new(E::Tuple(items, trailing))))
                }
                "[" => {
                    if self.eat_op("]") {
                        return Ok(E::List(vec![], false));
                    }
                    let first = self.star_or_named()?;
                    if self.is_kw("for") {
                        let clauses = self.comp_clauses()?;
                        self.expect_op("]")?;
                        return Ok(E::Comp('[', Box::new(first), None, clauses));
                    }
                    if self.eat_op("]") {
                        return Ok(E::List(vec![first], false));
                    }
                    let (items, trailing) = self.rest_of_list(first, "]")?;
                    Ok(E::List(items, trailing))
                }
                "{" => self.dict_or_set(),
                _ => err("unexpected operator"),
            },
            Tok::End => err("unexpected end"),
        }
    }

    fn star_or_named(&mut self) -> R<E> {
        if self.eat_op("*") {
            return Ok(E::Star(Box::new(self.bitor()?)));
        }
        self.named_expression()
    }

    /// After the first element: `, e, e ... <close>`.
    fn rest_of_list(&mut self, first: E, close: &str) -> R<(Vec<E>, bool)> {
        let mut items = vec![first];
        let mut trailing = false;
        loop {
            if self.eat_op(close) {
                break;
            }
            self.expect_op(",")?;
            trailing = true;
            if self.eat_op(close) {
                break;
            }
            items.push(self.star_or_named()?);
            trailing = false;
        }
        Ok((items, trailing))
    }

    fn dict_or_set(&mut self) -> R<E> {
        if self.eat_op("}") {
            return Ok(E::Dict(vec![], false));
        }
        // first element decides
        if self.eat_op("**") {
            let v = self.bitor()?;
            return self.rest_of_dict(vec![(None, v)]);
        }
        let first = self.star_or_named()?;
        if self.eat_op(":") {
            let value = self.expression()?;
            if self.is_kw("for") {
                let clauses = self.comp_clauses()?;
                self.expect_op("}")?;
                return Ok(E::Comp('{', Box::new(first), Some(Box::new(value)), clauses));
            }
            return self.rest_of_dict(vec![(Some(first), value)]);
        }
        if self.is_kw("for") {
            let clauses = self.comp_clauses()?;
            self.expect_op("}")?;
            return Ok(E::Comp('{', Box::new(first), None, clauses));
        }
        if self.eat_op("}") {
            return Ok(E::Set(vec![first], false));
        }
        let (items, trailing) = self.rest_of_list(first, "}")?;
        Ok(E::Set(items, trailing))
    }

    fn rest_of_dict(&mut self, mut items: Vec<(Option<E>, E)>) -> R<E> {
        let mut trailing = false;
        loop {
            if self.eat_op("}") {
                break;
            }
            self.expect_op(",")?;
            trailing = true;
            if self.eat_op("}") {
                break;
            }
            if self.eat_op("**") {
                let v = self.bitor()?;
                items.push((None, v));
            } else {
                let k = self.expression()?;
                self.expect_op(":")?;
                let v = self.expression()?;
                items.push((Some(k), v));
            }
            trailing = false;
        }
        Ok(E::Dict(items, trailing))
    }

    fn star_or_plain(&mut self) -> R<E> {
        if self.eat_op("*") {
            return Ok(E::Star(Box::new(self.bitor()?)));
        }
        self.expression()
    }

    /// `a, b, *c` without brackets (expression statement, assignment side).
    fn star_expressions(&mut self) -> R<E> {
        let first = self.star_or_plain()?;
        if !self.is_op(",") {
            return Ok(first);
        }
        let mut items = vec![first];
        let mut trailing = false;
        while self.eat_op(",") {
            trailing = true;
            if matches!(self.peek(), Tok::End) || self.is_op("=") {
                break;
            }
            items.push(self.star_or_plain()?);
            trailing = false;
        }
        Ok(E::Tuple(items, trailing))
    }
}

// ---- printing ----

fn normalize_number(text: &str) -> String {
    let lower = text.to_lowercase();
    if let Some(digits) = lower.strip_prefix("0x") {
        return format!("0x{}", digits.to_uppercase());
    }
    if lower.starts_with("0b") || lower.starts_with("0o") {
        return lower;
    }
    if let Some((before, after)) = lower.split_once('e') {
        let (sign, exp) = match after.strip_prefix('-') {
            Some(r) => ("-", r),
            None => ("", after.strip_prefix('+').unwrap_or(after)),
        };
        return format!("{}e{sign}{exp}", normalize_float(before));
    }
    if let Some(n) = lower.strip_suffix('j') {
        return format!("{}j", normalize_float(n));
    }
    normalize_float(&lower)
}

fn normalize_float(text: &str) -> String {
    if !text.contains('.') {
        return text.to_string();
    }
    let (before, after) = text.split_once('.').unwrap();
    format!(
        "{}.{}",
        if before.is_empty() { "0" } else { before },
        if after.is_empty() { "0" } else { after }
    )
}

/// Operand before `**` that lets the operator hug: a name, a number or an
/// attribute chain of names.
fn is_simple_power_operand(e: &E) -> bool {
    match e {
        E::Num(_) | E::Name(_) => true,
        E::Attr(inner, _) => is_attr_chain(inner),
        _ => false,
    }
}

/// Operand after `**` that lets the operator hug: a simple operand, with at
/// most one unary operator, or another power whose left side is simple.
fn is_simple_power_right(e: &E) -> bool {
    match e {
        E::Unary(_, inner) => match &**inner {
            E::Bin(a, op, _) if op == "**" => is_simple_power_operand(a),
            other => is_simple_power_operand(other),
        },
        E::Bin(a, op, _) if op == "**" => is_simple_power_operand(a),
        other => is_simple_power_operand(other),
    }
}

fn is_attr_chain(e: &E) -> bool {
    match e {
        E::Name(_) => true,
        E::Attr(inner, _) => is_attr_chain(inner),
        _ => false,
    }
}

/// A slice part that keeps `:` tight (black: "simple" subscript part).
fn is_simple_slice_part(e: &E) -> bool {
    match e {
        E::Name(_) | E::Num(_) | E::Str(_) => true,
        E::Unary(_, inner) => is_simple_slice_part(inner),
        _ => false,
    }
}

fn has_magic_trailing_comma(e: &E) -> bool {
    match e {
        E::List(items, t) | E::Set(items, t) => *t && !items.is_empty(),
        E::Dict(items, t) => *t && !items.is_empty(),
        E::Call(f, args, t) => (*t && !args.is_empty()) || has_magic_trailing_comma(f) || args.iter().any(has_magic_trailing_comma),
        E::Subscript(v, items, t) => (*t && items.len() > 1) || has_magic_trailing_comma(v),
        E::Tuple(items, t) => (*t && items.len() > 1) || items.iter().any(has_magic_trailing_comma),
        E::Paren(inner) => match &**inner {
            E::Tuple(items, t) => (*t && items.len() > 1) || items.iter().any(has_magic_trailing_comma),
            other => has_magic_trailing_comma(other),
        },
        E::Unary(_, a) | E::Not(a) | E::Star(a) | E::DoubleStar(a) | E::Keyword(_, a) | E::Walrus(_, a) | E::Await(a) | E::Attr(a, _) => has_magic_trailing_comma(a),
        E::Bin(a, _, b) => has_magic_trailing_comma(a) || has_magic_trailing_comma(b),
        E::Ternary(a, b, c) => has_magic_trailing_comma(a) || has_magic_trailing_comma(b) || has_magic_trailing_comma(c),
        E::Lambda(_, b) => has_magic_trailing_comma(b),
        _ => false,
    }
}

fn join(items: &[E]) -> String {
    items.iter().map(print).collect::<Vec<_>>().join(", ")
}

fn print(e: &E) -> String {
    match e {
        E::Name(n) => n.clone(),
        E::Num(n) => normalize_number(n),
        E::Str(parts) => parts.join(" "),
        E::Ellipsis => "...".into(),
        E::EmptyTuple => "()".into(),
        E::Paren(inner) => format!("({})", print(inner)),
        E::Tuple(items, trailing) => {
            if items.len() == 1 && *trailing {
                format!("{},", print(&items[0]))
            } else {
                join(items)
            }
        }
        E::List(items, _) => format!("[{}]", join(items)),
        E::Set(items, _) => format!("{{{}}}", join(items)),
        E::Dict(items, _) => {
            let parts: Vec<String> = items
                .iter()
                .map(|(k, v)| match k {
                    Some(k) => format!("{}: {}", print(k), print(v)),
                    None => format!("**{}", print(v)),
                })
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        E::Comp(kind, elt, value, clauses) => {
            let mut s = print(elt);
            if let Some(v) = value {
                s = format!("{s}: {}", print(v));
            }
            for c in clauses {
                match c {
                    Clause::For(t, i, is_async) => {
                        if *is_async {
                            s.push_str(" async");
                        }
                        s.push_str(&format!(" for {} in {}", print(t), print(i)));
                    }
                    Clause::If(c) => s.push_str(&format!(" if {}", print(c))),
                }
            }
            match kind {
                '[' => format!("[{s}]"),
                '{' => format!("{{{s}}}"),
                '(' => format!("({s})"),
                _ => s,
            }
        }
        E::Unary(op, inner) => match &**inner {
            // black puts parentheses between a unary operator and a power
            E::Bin(_, bop, _) if bop == "**" => format!("{op}({})", print(inner)),
            _ => format!("{op}{}", print(inner)),
        },
        E::Not(inner) => format!("not {}", print(inner)),
        E::Bin(a, op, b) => {
            if op == "**" && is_simple_power_operand(a) && is_simple_power_right(b) {
                format!("{}**{}", print(a), print(b))
            } else {
                format!("{} {op} {}", print(a), print(b))
            }
        }
        E::Ternary(body, cond, orelse) => {
            format!("{} if {} else {}", print(body), print(cond), print(orelse))
        }
        E::Lambda(params, body) => {
            let ps: Vec<String> = params
                .iter()
                .map(|p| match &p.default {
                    Some(d) => format!("{}{}={}", p.prefix, p.name, print(d)),
                    None => format!("{}{}", p.prefix, p.name),
                })
                .collect();
            if ps.is_empty() {
                format!("lambda: {}", print(body))
            } else {
                format!("lambda {}: {}", ps.join(", "), print(body))
            }
        }
        E::Call(f, args, _) => format!("{}({})", print(f), join(args)),
        E::Subscript(v, items, trailing) => {
            let part_complex =
                |p: &Option<E>| p.as_ref().map(|e| !is_simple_slice_part(e)).unwrap_or(false);
            let parts: Vec<String> = items
                .iter()
                .map(|it| match it {
                    SliceItem::Index(e) => print(e),
                    SliceItem::Slice(a, b, c) => {
                        let complex = part_complex(a)
                            || part_complex(b)
                            || c.as_ref().map(|st| part_complex(st)).unwrap_or(false);
                        let mut s = String::new();
                        let colon = |s: &mut String, next_present: bool| {
                            if complex {
                                if !s.is_empty() && !s.ends_with(':') {
                                    s.push(' ');
                                }
                                s.push(':');
                                if next_present {
                                    s.push(' ');
                                }
                            } else {
                                s.push(':');
                            }
                        };
                        if let Some(a) = a {
                            s.push_str(&print(a));
                        }
                        colon(&mut s, b.is_some());
                        if let Some(b) = b {
                            s.push_str(&print(b));
                        }
                        if let Some(step) = c {
                            colon(&mut s, step.is_some());
                            if let Some(st) = step {
                                s.push_str(&print(st));
                            }
                        }
                        s
                    }
                })
                .collect();
            let mut inner = parts.join(", ");
            if *trailing && items.len() == 1 {
                inner.push(',');
            }
            format!("{}[{}]", print(v), inner)
        }
        E::Attr(v, name) => {
            // `1 .real`: a number needs a space before the dot
            match &**v {
                // black wraps a decimal number in parentheses here
                E::Num(n)
                    if !["0x", "0b", "0o"]
                        .iter()
                        .any(|p| n.to_lowercase().starts_with(p))
                        && !n.to_lowercase().ends_with('j') =>
                {
                    format!("({}).{name}", print(v))
                }
                _ => format!("{}.{name}", print(v)),
            }
        }
        E::Star(inner) => format!("*{}", print(inner)),
        E::DoubleStar(inner) => format!("**{}", print(inner)),
        E::Keyword(name, v) => format!("{name}={}", print(v)),
        E::Walrus(name, v) => format!("{name} := {}", print(v)),
        E::Await(inner) => format!("await {}", print(inner)),
    }
}

/// Remove redundant parentheses on the right side of an assignment.
fn strip_redundant_parens(e: E) -> E {
    match e {
        E::Paren(inner) => match *inner {
            E::Tuple(..) | E::Walrus(..) | E::Star(..) => E::Paren(inner),
            other => strip_redundant_parens(other),
        },
        other => other,
    }
}

/// Format one line of Python the way black does (without string
/// normalization and without a line length limit).
pub fn blacken(text: &str) -> Result<String, FormatError> {
    let toks = tokenize(text)?;
    if toks.len() == 1 {
        return Ok(String::new());
    }
    let mut p = Parser { toks, pos: 0 };
    let first = p.star_expressions()?;
    let mut parts = vec![first];
    let mut ops: Vec<String> = Vec::new();
    const AUG: &[&str] = &[
        "+=", "-=", "*=", "/=", "//=", "%=", "@=", "&=", "|=", "^=", ">>=", "<<=", "**=",
    ];
    loop {
        match p.peek().clone() {
            Tok::End => break,
            Tok::Op(o) if o == "=" => {
                p.pos += 1;
                parts.push(p.star_expressions()?);
                ops.push(o);
            }
            Tok::Op(o) if AUG.contains(&o.as_str()) && ops.is_empty() => {
                p.pos += 1;
                parts.push(p.star_expressions()?);
                ops.push(o);
                if !matches!(p.peek(), Tok::End) {
                    return err("unexpected token");
                }
            }
            _ => return err("unexpected token"),
        }
    }
    if parts.iter().any(has_magic_trailing_comma) {
        // black would split the line here
        return err("magic trailing comma");
    }
    let n = parts.len();
    let mut out = String::new();
    for (i, part) in parts.into_iter().enumerate() {
        let part = if i > 0 { strip_redundant_parens(part) } else { part };
        if i > 0 {
            out.push_str(&format!(" {} ", ops[i - 1]));
        }
        // a bare one-element tuple in an assignment gets parentheses
        if n > 1 && matches!(&part, E::Tuple(items, true) if items.len() == 1) {
            out.push_str(&format!("({})", print(&part)));
        } else {
            out.push_str(&print(&part));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing() {
        let cases = [
            ("foo", "foo"),
            ("a|b", "a | b"),
            ("a+b", "a + b"),
            ("f( a,b )", "f(a, b)"),
            ("x[ 'a' ]", "x['a']"),
            ("{'a':1}", "{'a': 1}"),
            ("a if b else c", "a if b else c"),
            ("x**2", "x**2"),
            ("x ** f(2)", "x ** f(2)"),
            ("a[1:2]", "a[1:2]"),
            ("a[x+1:]", "a[x + 1 :]"),
            ("not  x", "not x"),
            ("-  x", "-x"),
            ("a . b", "a.b"),
            ("x = (1)", "x = 1"),
            ("k,v in d.items()", "k, v in d.items()"),
            ("f(a = 1, * b, ** c)", "f(a=1, *b, **c)"),
            ("lambda x:x", "lambda x: x"),
            ("", ""),
        ];
        for (input, want) in cases {
            assert_eq!(blacken(input).unwrap(), want, "input: {input}");
        }
        assert!(blacken("a if b").is_err());
        assert!(blacken("item.0").is_err());
        assert!(blacken("a ~ b").is_err());
    }
}
