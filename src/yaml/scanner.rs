//! YAML 1.1 scanner.
//!
//! This is a port of the pure-Python scanner of PyYAML (MIT license,
//! Copyright (c) 2017-2021 Ingy döt Net, Copyright (c) 2006-2016 Kirill
//! Simonov). The token stream (kinds and start/end marks) is the same as the
//! one PyYAML produces, because the `yaml` rule (a port of yamllint) depends
//! on it. Error wording follows libyaml, which is what ansible-core uses when
//! it loads files.

use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mark {
    /// Offset in characters (not bytes).
    pub index: usize,
    /// 0-based line.
    pub line: usize,
    /// 0-based column, in characters.
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    StreamStart,
    StreamEnd,
    Directive {
        name: String,
        value: Option<(String, String)>,
    },
    DocumentStart,
    DocumentEnd,
    BlockSequenceStart,
    BlockMappingStart,
    BlockEnd,
    FlowSequenceStart,
    FlowMappingStart,
    FlowSequenceEnd,
    FlowMappingEnd,
    Key,
    Value,
    BlockEntry,
    FlowEntry,
    Alias(String),
    Anchor(String),
    /// (handle, suffix)
    Tag(Option<String>, String),
    Scalar {
        value: String,
        plain: bool,
        /// `None` (plain), `'`, `"`, `|`, `>`.
        style: Option<char>,
    },
    /// Only in round-trip mode.
    Comment(String),
}

/// A comment (or a run of blank lines) kept for round-trip dumping.
#[derive(Debug, Clone, PartialEq)]
pub struct CommentTok {
    pub value: String,
    pub line: usize,
    pub column: usize,
    /// Identity of the token (clones share it). 0 marks the raw header
    /// comment of a block scalar.
    pub id: u64,
}

static COMMENT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl CommentTok {
    pub fn new(value: String, line: usize, column: usize) -> CommentTok {
        CommentTok {
            value,
            line,
            column,
            id: COMMENT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }
}

/// One slot of the comment list that ruamel.yaml attaches to tokens,
/// events and nodes.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum CSlot {
    #[default]
    Empty,
    One(CommentTok),
    Many(Vec<CommentTok>),
}

impl CSlot {
    pub fn is_set(&self) -> bool {
        match self {
            CSlot::Empty => false,
            CSlot::One(_) => true,
            CSlot::Many(v) => !v.is_empty(),
        }
    }
}

/// `[post, pre]`, sometimes extended to 3 or 5 slots.
pub type Comment = Vec<CSlot>;

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub start: Mark,
    pub end: Mark,
    pub comment: Option<Comment>,
}

impl Token {
    fn add_post_comment(&mut self, c: CommentTok) {
        let cm = self.comment.get_or_insert_with(|| vec![CSlot::Empty, CSlot::Empty]);
        cm[0] = CSlot::One(c);
    }

    fn add_pre_comments(&mut self, cs: Vec<CommentTok>) {
        let cm = self.comment.get_or_insert_with(|| vec![CSlot::Empty, CSlot::Empty]);
        cm[1] = CSlot::Many(cs);
    }

    /// `Token.move_old_comment`. Returns false for a comment overlap that
    /// ruamel.yaml does not support.
    pub fn move_old_comment(&mut self, target: &mut Token, empty: bool) -> bool {
        if self.comment.is_none() {
            return true;
        }
        if matches!(target.kind, TokenKind::StreamEnd | TokenKind::DocumentStart) {
            return true;
        }
        let mut c = self.comment.take().unwrap();
        match target.comment.as_mut() {
            None => {
                if empty {
                    c = vec![
                        c[0].clone(),
                        c[1].clone(),
                        CSlot::Empty,
                        CSlot::Empty,
                        c[0].clone(),
                    ];
                }
                target.comment = Some(c);
                true
            }
            Some(tc) => {
                if (c[0].is_set() && tc[0].is_set()) || (c[1].is_set() && tc[1].is_set()) {
                    match (&mut c[1], &tc[1]) {
                        (CSlot::Many(a), CSlot::Many(b)) => a.extend(b.iter().cloned()),
                        _ => return false,
                    }
                }
                if c[0].is_set() {
                    tc[0] = c[0].clone();
                }
                if c[1].is_set() {
                    tc[1] = c[1].clone();
                }
                true
            }
        }
    }

    /// `Token.split_old_comment`
    pub fn split_old_comment(&mut self) -> Option<Comment> {
        let c = self.comment.as_mut()?;
        if !matches!(c[0], CSlot::One(_)) {
            return None;
        }
        let ret = vec![c[0].clone(), CSlot::Empty];
        if matches!(c[1], CSlot::Empty) {
            self.comment = None;
        }
        Some(ret)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct YamlError {
    pub context: Option<String>,
    pub context_mark: Option<Mark>,
    pub problem: String,
    pub problem_mark: Mark,
    /// "scanner", "parser", "composer", "constructor" or "reader".
    pub kind: &'static str,
    /// Wording of the pure-Python PyYAML parser, when it differs (yamllint
    /// reports syntax errors with it).
    pub py_problem: Option<String>,
}

impl std::fmt::Display for YamlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(c) = &self.context {
            write!(f, "{c}, ")?;
        }
        write!(
            f,
            "{} (line {}, column {})",
            self.problem,
            self.problem_mark.line + 1,
            self.problem_mark.column + 1
        )
    }
}

#[derive(Debug, Clone)]
struct SimpleKey {
    token_number: usize,
    required: bool,
    index: usize,
    line: usize,
    column: usize,
    mark: Mark,
}

pub struct Scanner {
    buf: Vec<char>,
    pointer: usize,
    line: usize,
    column: usize,

    done: bool,
    flow_level: usize,
    tokens: VecDeque<Token>,
    tokens_taken: usize,
    indent: isize,
    indents: Vec<isize>,
    allow_simple_key: bool,
    possible_simple_keys: BTreeMap<usize, SimpleKey>,
    /// Skip tabs like libyaml does (in flow context, or where a simple key
    /// cannot start). PyYAML's pure-Python scanner never skips tabs.
    pub libyaml_tabs: bool,
    /// Round-trip mode: behave like the ruamel.yaml scanner and emit
    /// comment tokens.
    pub rt: bool,
    /// Round-trip mode only: YAML 1.1 instead of 1.2.
    pub v11: bool,
    flow_context: Vec<char>,
}

const BREAKS: &str = "\r\n\u{85}\u{2028}\u{2029}";

fn is_break_z(c: char) -> bool {
    c == '\0' || BREAKS.contains(c)
}
fn is_blank_z(c: char) -> bool {
    c == ' ' || c == '\t' || is_break_z(c)
}
fn is_space_break_z(c: char) -> bool {
    c == ' ' || is_break_z(c)
}
fn is_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

type R<T> = Result<T, YamlError>;

impl Scanner {
    pub fn new(text: &str) -> Scanner {
        let mut buf: Vec<char> = text.chars().collect();
        buf.push('\0');
        let mut s = Scanner {
            buf,
            pointer: 0,
            line: 0,
            column: 0,
            done: false,
            flow_level: 0,
            tokens: VecDeque::new(),
            tokens_taken: 0,
            indent: -1,
            indents: Vec::new(),
            allow_simple_key: true,
            possible_simple_keys: BTreeMap::new(),
            libyaml_tabs: false,
            rt: false,
            v11: false,
            flow_context: Vec::new(),
        };
        let m = s.mark();
        s.tokens.push_back(Token {
            kind: TokenKind::StreamStart,
            start: m,
            end: m,
            comment: None,
        });
        s
    }

    // ---- reader ----

    #[inline]
    fn peek(&self, i: usize) -> char {
        *self.buf.get(self.pointer + i).unwrap_or(&'\0')
    }

    fn prefix(&self, l: usize) -> String {
        let end = (self.pointer + l).min(self.buf.len());
        self.buf[self.pointer..end]
            .iter()
            .filter(|c| **c != '\0' || true)
            .collect()
    }

    fn prefix_is(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, c)| self.peek(i) == c)
    }

    fn forward(&mut self, mut length: usize) {
        while length > 0 {
            if self.pointer >= self.buf.len() {
                return;
            }
            let ch = self.buf[self.pointer];
            self.pointer += 1;
            if "\n\u{85}\u{2028}\u{2029}".contains(ch) || (ch == '\r' && self.peek(0) != '\n') {
                self.line += 1;
                self.column = 0;
            } else if ch != '\u{FEFF}' {
                self.column += 1;
            }
            length -= 1;
        }
    }

    pub fn mark(&self) -> Mark {
        Mark {
            index: self.pointer,
            line: self.line,
            column: self.column,
        }
    }

    fn err<T>(&self, context: Option<(&str, Mark)>, problem: &str) -> R<T> {
        Err(YamlError {
            context: context.map(|c| c.0.to_string()),
            context_mark: context.map(|c| c.1),
            problem: problem.to_string(),
            problem_mark: self.mark(),
            kind: "scanner",
            py_problem: None,
        })
    }

    // ---- public ----

    pub fn peek_token(&mut self) -> R<Option<&Token>> {
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
        }
        Ok(self.tokens.front())
    }

    pub fn get_token(&mut self) -> R<Option<Token>> {
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
        }
        if let Some(t) = self.tokens.pop_front() {
            self.tokens_taken += 1;
            Ok(Some(t))
        } else {
            Ok(None)
        }
    }

    // ---- private ----

    fn need_more_tokens(&mut self) -> R<bool> {
        if self.done {
            return Ok(false);
        }
        if self.tokens.is_empty() {
            return Ok(true);
        }
        self.stale_possible_simple_keys()?;
        Ok(self.next_possible_simple_key() == Some(self.tokens_taken))
    }

    fn fetch_more_tokens(&mut self) -> R<()> {
        if self.rt {
            if let Some((mut value, start, end)) = self.scan_to_next_token_rt() {
                while value.ends_with(' ') {
                    value.pop();
                }
                self.tokens.push_back(Token {
                    kind: TokenKind::Comment(value),
                    start,
                    end,
                    comment: None,
                });
                return Ok(());
            }
        } else {
            self.scan_to_next_token();
        }
        self.stale_possible_simple_keys()?;
        self.unwind_indent(self.column as isize);
        let ch = self.peek(0);
        if ch == '\0' {
            return self.fetch_stream_end();
        }
        if ch == '%' && self.column == 0 {
            return self.fetch_directive();
        }
        if ch == '-' && self.check_document_indicator("---") {
            return self.fetch_document_indicator(TokenKind::DocumentStart);
        }
        if ch == '.' && self.check_document_indicator("...") {
            return self.fetch_document_indicator(TokenKind::DocumentEnd);
        }
        match ch {
            '[' => return self.fetch_flow_collection_start(TokenKind::FlowSequenceStart),
            '{' => return self.fetch_flow_collection_start(TokenKind::FlowMappingStart),
            ']' => return self.fetch_flow_collection_end(TokenKind::FlowSequenceEnd),
            '}' => return self.fetch_flow_collection_end(TokenKind::FlowMappingEnd),
            ',' => return self.fetch_flow_entry(),
            _ => {}
        }
        if ch == '-' && is_blank_z(self.peek(1)) {
            return self.fetch_block_entry();
        }
        if ch == '?' && (self.flow_level > 0 || is_blank_z(self.peek(1))) {
            return self.fetch_key();
        }
        if ch == ':' && self.check_value() {
            return self.fetch_value();
        }
        if ch == '*' {
            self.save_possible_simple_key()?;
            self.allow_simple_key = false;
            let t = self.scan_anchor(true)?;
            self.tokens.push_back(t);
            return Ok(());
        }
        if ch == '&' {
            self.save_possible_simple_key()?;
            self.allow_simple_key = false;
            let t = self.scan_anchor(false)?;
            self.tokens.push_back(t);
            return Ok(());
        }
        if ch == '!' {
            self.save_possible_simple_key()?;
            self.allow_simple_key = false;
            let t = self.scan_tag()?;
            self.tokens.push_back(t);
            return Ok(());
        }
        if (ch == '|' || ch == '>') && self.flow_level == 0 {
            self.allow_simple_key = true;
            self.remove_possible_simple_key()?;
            let t = self.scan_block_scalar(ch)?;
            self.tokens.push_back(t);
            return Ok(());
        }
        if ch == '\'' || ch == '"' {
            self.save_possible_simple_key()?;
            self.allow_simple_key = false;
            let t = self.scan_flow_scalar(ch)?;
            self.tokens.push_back(t);
            return Ok(());
        }
        if self.check_plain() {
            self.save_possible_simple_key()?;
            self.allow_simple_key = false;
            let t = self.scan_plain()?;
            self.tokens.push_back(t);
            return Ok(());
        }
        let r: R<()> = self.err(
            Some(("while scanning for the next token", self.mark())),
            "found character that cannot start any token",
        );
        r.map_err(|mut e| {
            e.py_problem = Some(format!(
                "found character {} that cannot start any token",
                crate::yaml::value::py_str_repr(&ch.to_string())
            ));
            e
        })
    }

    fn next_possible_simple_key(&self) -> Option<usize> {
        self.possible_simple_keys
            .values()
            .map(|k| k.token_number)
            .min()
    }

    fn stale_possible_simple_keys(&mut self) -> R<()> {
        let levels: Vec<usize> = self.possible_simple_keys.keys().copied().collect();
        for level in levels {
            let key = &self.possible_simple_keys[&level];
            if key.line != self.line || self.pointer - key.index > 1024 {
                if key.required {
                    let m = key.mark;
                    return self.err(
                        Some(("while scanning a simple key", m)),
                        "could not find expected ':'",
                    );
                }
                self.possible_simple_keys.remove(&level);
            }
        }
        Ok(())
    }

    fn save_possible_simple_key(&mut self) -> R<()> {
        let required = self.flow_level == 0 && self.indent == self.column as isize;
        if self.allow_simple_key {
            self.remove_possible_simple_key()?;
            let token_number = self.tokens_taken + self.tokens.len();
            let key = SimpleKey {
                token_number,
                required,
                index: self.pointer,
                line: self.line,
                column: self.column,
                mark: self.mark(),
            };
            self.possible_simple_keys.insert(self.flow_level, key);
        }
        Ok(())
    }

    fn remove_possible_simple_key(&mut self) -> R<()> {
        if let Some(key) = self.possible_simple_keys.get(&self.flow_level) {
            if key.required {
                let m = key.mark;
                return self.err(
                    Some(("while scanning a simple key", m)),
                    "could not find expected ':'",
                );
            }
            self.possible_simple_keys.remove(&self.flow_level);
        }
        Ok(())
    }

    fn unwind_indent(&mut self, column: isize) {
        if self.flow_level > 0 {
            return;
        }
        while self.indent > column {
            let mark = self.mark();
            self.indent = self.indents.pop().unwrap_or(-1);
            self.tokens.push_back(Token {
                kind: TokenKind::BlockEnd,
                start: mark,
                end: mark,
                comment: None,
            });
        }
    }

    fn add_indent(&mut self, column: usize) -> bool {
        if self.indent < column as isize {
            self.indents.push(self.indent);
            self.indent = column as isize;
            true
        } else {
            false
        }
    }

    fn push_simple(&mut self, kind: TokenKind, len: usize) {
        let start = self.mark();
        self.forward(len);
        let end = self.mark();
        self.tokens.push_back(Token { kind, start, end, comment: None });
    }

    fn fetch_stream_end(&mut self) -> R<()> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        self.possible_simple_keys.clear();
        self.push_simple(TokenKind::StreamEnd, 0);
        self.done = true;
        Ok(())
    }

    fn fetch_directive(&mut self) -> R<()> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        let t = self.scan_directive()?;
        self.tokens.push_back(t);
        Ok(())
    }

    fn check_document_indicator(&self, s: &str) -> bool {
        self.column == 0 && self.prefix_is(s) && is_blank_z(self.peek(3))
    }

    fn fetch_document_indicator(&mut self, kind: TokenKind) -> R<()> {
        self.unwind_indent(-1);
        self.remove_possible_simple_key()?;
        self.allow_simple_key = false;
        self.push_simple(kind, 3);
        Ok(())
    }

    fn fetch_flow_collection_start(&mut self, kind: TokenKind) -> R<()> {
        self.save_possible_simple_key()?;
        self.flow_context
            .push(if kind == TokenKind::FlowSequenceStart { '[' } else { '{' });
        self.flow_level += 1;
        self.allow_simple_key = true;
        self.push_simple(kind, 1);
        Ok(())
    }

    fn fetch_flow_collection_end(&mut self, kind: TokenKind) -> R<()> {
        self.remove_possible_simple_key()?;
        self.flow_context.pop();
        self.flow_level = self.flow_level.saturating_sub(1);
        self.allow_simple_key = false;
        self.push_simple(kind, 1);
        Ok(())
    }

    fn fetch_flow_entry(&mut self) -> R<()> {
        self.allow_simple_key = true;
        self.remove_possible_simple_key()?;
        self.push_simple(TokenKind::FlowEntry, 1);
        Ok(())
    }

    fn fetch_block_entry(&mut self) -> R<()> {
        if self.flow_level == 0 {
            if !self.allow_simple_key {
                return self.err(None, "block sequence entries are not allowed in this context");
            }
            if self.add_indent(self.column) {
                let mark = self.mark();
                self.tokens.push_back(Token {
                    kind: TokenKind::BlockSequenceStart,
                    start: mark,
                    end: mark,
                    comment: None,
                });
            }
        }
        self.allow_simple_key = true;
        self.remove_possible_simple_key()?;
        self.push_simple(TokenKind::BlockEntry, 1);
        Ok(())
    }

    fn fetch_key(&mut self) -> R<()> {
        if self.flow_level == 0 {
            if !self.allow_simple_key {
                return self.err(None, "mapping keys are not allowed in this context");
            }
            if self.add_indent(self.column) {
                let mark = self.mark();
                self.tokens.push_back(Token {
                    kind: TokenKind::BlockMappingStart,
                    start: mark,
                    end: mark,
                    comment: None,
                });
            }
        }
        self.allow_simple_key = self.flow_level == 0;
        self.remove_possible_simple_key()?;
        self.push_simple(TokenKind::Key, 1);
        Ok(())
    }

    fn fetch_value(&mut self) -> R<()> {
        if let Some(key) = self.possible_simple_keys.remove(&self.flow_level) {
            let pos = key.token_number - self.tokens_taken;
            self.tokens.insert(
                pos,
                Token {
                    kind: TokenKind::Key,
                    start: key.mark,
                    end: key.mark,
                    comment: None,
                },
            );
            if self.flow_level == 0 && self.add_indent(key.column) {
                self.tokens.insert(
                    pos,
                    Token {
                        kind: TokenKind::BlockMappingStart,
                        start: key.mark,
                        end: key.mark,
                        comment: None,
                    },
                );
            }
            self.allow_simple_key = false;
        } else {
            if self.flow_level == 0 {
                if !self.allow_simple_key {
                    return self.err(None, "mapping values are not allowed in this context");
                }
                if self.add_indent(self.column) {
                    let mark = self.mark();
                    self.tokens.push_back(Token {
                        kind: TokenKind::BlockMappingStart,
                        start: mark,
                        end: mark,
                        comment: None,
                    });
                }
            }
            self.allow_simple_key = self.flow_level == 0;
            self.remove_possible_simple_key()?;
        }
        self.push_simple(TokenKind::Value, 1);
        Ok(())
    }

    fn check_value(&self) -> bool {
        if self.rt && !self.v11 && self.flow_level > 0 {
            let next_ok = is_blank_z(self.peek(1));
            if self.flow_context.last() == Some(&'[') {
                if !next_ok {
                    return false;
                }
            } else if matches!(self.tokens.back().map(|t| &t.kind), Some(TokenKind::Value))
                && !next_ok
            {
                return false;
            }
            return true;
        }
        self.flow_level > 0 || is_blank_z(self.peek(1))
    }

    fn check_plain(&self) -> bool {
        let ch = self.peek(0);
        if self.rt && !self.v11 {
            if !"\0 \t\r\n\u{85}\u{2028}\u{2029}-?:,[]{}#&*!|>'\"%@`".contains(ch) {
                return true;
            }
            let ch1 = self.peek(1);
            if ch == '-' && !is_blank_z(ch1) {
                return true;
            }
            if ch == ':' && self.flow_level > 0 && ch1 != ' ' && ch1 != '\t' {
                return true;
            }
            return !is_blank_z(ch1)
                && (ch == '-' || (self.flow_level == 0 && (ch == '?' || ch == ':')));
        }
        !"\0 \t\r\n\u{85}\u{2028}\u{2029}-?:,[]{}#&*!|>'\"%@`".contains(ch)
            || (!is_blank_z(self.peek(1))
                && (ch == '-' || (self.flow_level == 0 && (ch == '?' || ch == ':'))))
    }

    /// `RoundTripScanner.scan_to_next_token`: returns a comment, or a run
    /// of blank lines, when it finds one.
    fn scan_to_next_token_rt(&mut self) -> Option<(String, Mark, Mark)> {
        if self.pointer == 0 && self.peek(0) == '\u{FEFF}' {
            self.forward(1);
        }
        loop {
            while self.peek(0) == ' ' || (self.flow_level > 0 && self.peek(0) == '\t') {
                self.forward(1);
            }
            let mut ch = self.peek(0);
            if ch == '#' {
                let start = self.mark();
                let mut comment = String::from(ch);
                self.forward(1);
                while !is_break_z(ch) {
                    ch = self.peek(0);
                    if ch == '\0' {
                        comment.push('\n');
                        break;
                    }
                    comment.push(ch);
                    self.forward(1);
                }
                let mut b = self.scan_line_break();
                while !b.is_empty() {
                    comment.push_str(&b);
                    b = self.scan_line_break();
                }
                let end = self.mark();
                if self.flow_level == 0 {
                    self.allow_simple_key = true;
                }
                return Some((comment, start, end));
            }
            if !self.scan_line_break().is_empty() {
                if self.flow_level == 0 {
                    self.allow_simple_key = true;
                }
                if self.peek(0) == '\n' {
                    let start = self.mark();
                    let mut comment = String::new();
                    loop {
                        let mut b = self.scan_line_break();
                        if b.is_empty() && (self.peek(0) == '\t' || self.peek(0) == ' ') {
                            b = self.peek(0).to_string();
                            self.forward(1);
                        }
                        if b.is_empty() {
                            break;
                        }
                        comment.push_str(&b);
                    }
                    if self.peek(0) == '#' {
                        let cut = comment.rfind('\n').unwrap_or(0);
                        comment.truncate(cut);
                        comment.push('\n');
                    }
                    let end = self.mark();
                    return Some((comment, start, end));
                }
            } else {
                return None;
            }
        }
    }

    fn rt_gather_comments(&mut self) -> R<()> {
        let mut comments: Vec<CommentTok> = Vec::new();
        if self.tokens.is_empty() {
            return Ok(());
        }
        let take = |s: &mut Scanner, comments: &mut Vec<CommentTok>| {
            if matches!(s.tokens.front().map(|t| &t.kind), Some(TokenKind::Comment(_))) {
                let t = s.tokens.pop_front().unwrap();
                s.tokens_taken += 1;
                if let TokenKind::Comment(v) = t.kind {
                    comments.push(CommentTok {
                        value: v,
                        line: t.start.line,
                        column: t.start.column,
                        id: COMMENT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    });
                }
            }
        };
        take(self, &mut comments);
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
            if self.tokens.is_empty() {
                return Ok(());
            }
            take(self, &mut comments);
        }
        if !comments.is_empty() {
            if let Some(t) = self.tokens.front_mut() {
                t.add_pre_comments(comments);
            }
        }
        if !self.done && self.tokens.len() < 2 {
            self.fetch_more_tokens()?;
        }
        Ok(())
    }

    /// `RoundTripScanner.peek_token`
    pub fn rt_peek(&mut self) -> R<&mut Token> {
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
        }
        self.rt_gather_comments()?;
        match self.tokens.front_mut() {
            Some(t) => Ok(t),
            None => Err(YamlError {
                context: None,
                context_mark: None,
                problem: "unexpected end of the token stream".into(),
                problem_mark: Mark::default(),
                kind: "scanner",
                py_problem: None,
            }),
        }
    }

    fn rt_second_is_comment(&self) -> bool {
        self.tokens.len() > 1 && matches!(self.tokens[1].kind, TokenKind::Comment(_))
    }

    fn rt_pop_second(&mut self) -> (String, Mark) {
        self.tokens_taken += 1;
        let t = self.tokens.remove(1).unwrap();
        match t.kind {
            TokenKind::Comment(v) => (v, t.start),
            _ => unreachable!(),
        }
    }

    /// `RoundTripScanner.get_token`
    pub fn rt_get(&mut self) -> R<Token> {
        while self.need_more_tokens()? {
            self.fetch_more_tokens()?;
        }
        self.rt_gather_comments()?;
        if self.tokens.is_empty() {
            return self.err(None, "unexpected end of the token stream");
        }
        if self.rt_second_is_comment() {
            let first_line = self.tokens[0].end.line;
            let second_line = self.tokens[1].start.line;
            let first_is_scalar = matches!(self.tokens[0].kind, TokenKind::Scalar { .. });
            let eligible = matches!(
                self.tokens[0].kind,
                TokenKind::Scalar { .. }
                    | TokenKind::Value
                    | TokenKind::FlowSequenceEnd
                    | TokenKind::FlowMappingEnd
            );
            if eligible && first_line == second_line {
                let (mut value, start) = self.rt_pop_second();
                self.fetch_more_tokens()?;
                while self.rt_second_is_comment() {
                    let (v1, s1) = self.rt_pop_second();
                    value.push_str(&" ".repeat(s1.column));
                    value.push_str(&v1);
                    self.fetch_more_tokens()?;
                }
                self.tokens[0].add_post_comment(CommentTok {
                    value,
                    line: start.line,
                    column: start.column,
                    id: COMMENT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                });
            } else if first_is_scalar && first_line != second_line {
                let (v, start) = self.rt_pop_second();
                let mut value = "\n".repeat(start.line - first_line);
                value.push_str(&" ".repeat(start.column));
                value.push_str(&v);
                self.fetch_more_tokens()?;
                while self.rt_second_is_comment() {
                    let (v1, s1) = self.rt_pop_second();
                    value.push_str(&" ".repeat(s1.column));
                    value.push_str(&v1);
                    self.fetch_more_tokens()?;
                }
                self.tokens[0].add_post_comment(CommentTok {
                    value,
                    line: start.line,
                    column: start.column,
                    id: COMMENT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                });
            }
        }
        self.tokens_taken += 1;
        Ok(self.tokens.pop_front().unwrap())
    }

    fn scan_to_next_token(&mut self) {
        if self.pointer == 0 && self.peek(0) == '\u{FEFF}' {
            self.forward(1);
        }
        loop {
            while self.peek(0) == ' '
                || (self.libyaml_tabs
                    && self.peek(0) == '\t'
                    && (self.flow_level > 0 || !self.allow_simple_key))
            {
                self.forward(1);
            }
            if self.peek(0) == '#' {
                while !is_break_z(self.peek(0)) {
                    self.forward(1);
                }
            }
            if !self.scan_line_break().is_empty() {
                if self.flow_level == 0 {
                    self.allow_simple_key = true;
                }
            } else {
                break;
            }
        }
    }

    fn scan_directive(&mut self) -> R<Token> {
        let start = self.mark();
        self.forward(1);
        let ctx = Some(("while scanning a directive", start));
        // name
        let mut length = 0;
        while is_alnum(self.peek(length)) {
            length += 1;
        }
        if length == 0 {
            return self.err(ctx, "could not find expected directive name");
        }
        let name = self.prefix(length);
        self.forward(length);
        if !is_space_break_z(self.peek(0)) {
            return self.err(ctx, "found unexpected non-alphabetical character");
        }
        let mut value = None;
        let end;
        if name == "YAML" {
            while self.peek(0) == ' ' {
                self.forward(1);
            }
            let major = self.scan_yaml_directive_number(start)?;
            if self.peek(0) != '.' {
                return self.err(ctx, "did not find expected digit or '.' character");
            }
            self.forward(1);
            let minor = self.scan_yaml_directive_number(start)?;
            if !is_space_break_z(self.peek(0)) {
                return self.err(ctx, "did not find expected digit or '.' character");
            }
            value = Some((major, minor));
            end = self.mark();
        } else if name == "TAG" {
            while self.peek(0) == ' ' {
                self.forward(1);
            }
            let handle = self.scan_tag_handle("directive", start)?;
            if self.peek(0) != ' ' {
                return self.err(ctx, "did not find expected whitespace");
            }
            while self.peek(0) == ' ' {
                self.forward(1);
            }
            let prefix = self.scan_tag_uri("directive", start)?;
            if !is_space_break_z(self.peek(0)) {
                return self.err(ctx, "did not find expected whitespace or line break");
            }
            value = Some((handle, prefix));
            end = self.mark();
        } else {
            end = self.mark();
            while !is_break_z(self.peek(0)) {
                self.forward(1);
            }
        }
        // ignored line
        while self.peek(0) == ' ' {
            self.forward(1);
        }
        if self.peek(0) == '#' {
            while !is_break_z(self.peek(0)) {
                self.forward(1);
            }
        }
        if !is_break_z(self.peek(0)) {
            return self.err(ctx, "did not find expected comment or line break");
        }
        self.scan_line_break();
        Ok(Token {
            kind: TokenKind::Directive { name, value },
            start,
            end,
            comment: None,
        })
    }

    fn scan_yaml_directive_number(&mut self, start: Mark) -> R<String> {
        if !self.peek(0).is_ascii_digit() {
            return self.err(
                Some(("while scanning a directive", start)),
                "did not find expected version number",
            );
        }
        let mut length = 0;
        while self.peek(length).is_ascii_digit() {
            length += 1;
        }
        let v = self.prefix(length);
        self.forward(length);
        Ok(v)
    }

    fn scan_anchor(&mut self, alias: bool) -> R<Token> {
        let start = self.mark();
        let ctx = if alias {
            "while scanning an alias"
        } else {
            "while scanning an anchor"
        };
        self.forward(1);
        let mut length = 0;
        if self.rt {
            let ok = |c: char| {
                !",[]{}".contains(c)
                    && (('\u{21}'..='\u{7E}').contains(&c)
                        || ('\u{A0}'..='\u{D7FF}').contains(&c)
                        || (('\u{E000}'..='\u{FFFD}').contains(&c) && c != '\u{FEFF}')
                        || c >= '\u{10000}')
            };
            while ok(self.peek(length)) {
                length += 1;
            }
        } else {
            while is_alnum(self.peek(length)) {
                length += 1;
            }
        }
        if length == 0 {
            return self.err(
                Some((ctx, start)),
                "did not find expected alphabetic or numeric character",
            );
        }
        let value = self.prefix(length);
        self.forward(length);
        let after = if self.rt {
            "\0 \t\r\n\u{85}\u{2028}\u{2029}?:,[]{}%@`"
        } else {
            "\0 \t\r\n\u{85}\u{2028}\u{2029}?:,]}%@`"
        };
        if !after.contains(self.peek(0)) {
            return self.err(
                Some((ctx, start)),
                "did not find expected alphabetic or numeric character",
            );
        }
        let end = self.mark();
        Ok(Token {
            kind: if alias {
                TokenKind::Alias(value)
            } else {
                TokenKind::Anchor(value)
            },
            start,
            end,
            comment: None,
        })
    }

    fn scan_tag(&mut self) -> R<Token> {
        let start = self.mark();
        let mut ch = self.peek(1);
        let handle;
        let suffix;
        if ch == '<' {
            handle = None;
            self.forward(2);
            suffix = self.scan_tag_uri("tag", start)?;
            if self.peek(0) != '>' {
                return self.err(
                    Some(("while scanning a tag", start)),
                    "did not find the expected '>'",
                );
            }
            self.forward(1);
        } else if is_blank_z(ch) {
            handle = None;
            suffix = "!".to_string();
            self.forward(1);
        } else {
            let mut length = 1;
            let mut use_handle = false;
            while !is_space_break_z(ch) {
                if ch == '!' {
                    use_handle = true;
                    break;
                }
                length += 1;
                ch = self.peek(length);
            }
            if use_handle {
                handle = Some(self.scan_tag_handle("tag", start)?);
            } else {
                handle = Some("!".to_string());
                self.forward(1);
            }
            suffix = self.scan_tag_uri("tag", start)?;
        }
        if !is_space_break_z(self.peek(0)) {
            return self.err(
                Some(("while scanning a tag", start)),
                "did not find expected whitespace or line break",
            );
        }
        let end = self.mark();
        Ok(Token {
            kind: TokenKind::Tag(handle, suffix),
            start,
            end,
            comment: None,
        })
    }

    fn scan_block_scalar(&mut self, style: char) -> R<Token> {
        let folded = style == '>';
        let mut chunks = String::new();
        let start = self.mark();
        let ctx = Some(("while scanning a block scalar", start));
        self.forward(1);
        // indicators
        let mut chomping: Option<bool> = None;
        let mut increment: Option<usize> = None;
        let ch = self.peek(0);
        if ch == '+' || ch == '-' {
            chomping = Some(ch == '+');
            self.forward(1);
            let ch = self.peek(0);
            if ch.is_ascii_digit() {
                let inc = ch.to_digit(10).unwrap() as usize;
                if inc == 0 {
                    return self.err(ctx, "found an indentation indicator equal to 0");
                }
                increment = Some(inc);
                self.forward(1);
            }
        } else if ch.is_ascii_digit() {
            let inc = ch.to_digit(10).unwrap() as usize;
            if inc == 0 {
                return self.err(ctx, "found an indentation indicator equal to 0");
            }
            increment = Some(inc);
            self.forward(1);
            let ch = self.peek(0);
            if ch == '+' || ch == '-' {
                chomping = Some(ch == '+');
                self.forward(1);
            }
        }
        if !is_space_break_z(self.peek(0)) {
            return self.err(ctx, "did not find expected comment or line break");
        }
        // ignored line
        let mut block_scalar_comment: Option<String> = None;
        let mut ignored_prefix = String::new();
        while self.peek(0) == ' ' {
            ignored_prefix.push(' ');
            self.forward(1);
        }
        if self.peek(0) == '#' {
            let mut c = ignored_prefix;
            while !is_break_z(self.peek(0)) {
                c.push(self.peek(0));
                self.forward(1);
            }
            block_scalar_comment = Some(c);
        }
        if !is_break_z(self.peek(0)) {
            return self.err(ctx, "did not find expected comment or line break");
        }
        self.scan_line_break();

        let mut min_indent = self.indent + 1;
        if min_indent < 1 && !(self.rt && increment.is_none()) {
            min_indent = 1;
        }
        let rt_zero_indent = self.rt && min_indent == 0;
        let min_indent = min_indent as usize;
        let indent;
        let mut breaks: Vec<String>;
        let mut end;
        match increment {
            None => {
                // scan_block_scalar_indentation
                let mut chunks_b = Vec::new();
                let mut max_indent = 0;
                let mut end_mark = self.mark();
                while " \r\n\u{85}\u{2028}\u{2029}".contains(self.peek(0)) {
                    if self.peek(0) != ' ' {
                        chunks_b.push(self.scan_line_break());
                        end_mark = self.mark();
                    } else {
                        self.forward(1);
                        if self.column > max_indent {
                            max_indent = self.column;
                        }
                    }
                }
                breaks = chunks_b;
                end = end_mark;
                indent = min_indent.max(max_indent);
            }
            Some(inc) => {
                indent = min_indent + inc - 1;
                let (b, e) = self.scan_block_scalar_breaks(indent);
                breaks = b;
                end = e;
            }
        }
        let mut line_break = String::new();
        while self.column == indent && self.peek(0) != '\0' {
            for b in &breaks {
                chunks.push_str(b);
            }
            if rt_zero_indent
                && (self.check_document_indicator("---") || self.check_document_indicator("..."))
            {
                break;
            }
            let leading_non_space = !" \t".contains(self.peek(0));
            let mut length = 0;
            while !is_break_z(self.peek(length)) {
                length += 1;
            }
            chunks.push_str(&self.prefix(length));
            self.forward(length);
            line_break = self.scan_line_break();
            let (b, e) = self.scan_block_scalar_breaks(indent);
            breaks = b;
            end = e;
            if self.column == indent && self.peek(0) != '\0' {
                if self.rt && folded && line_break == "\n" {
                    chunks.push('\u{7}');
                }
                if folded
                    && line_break == "\n"
                    && leading_non_space
                    && !" \t".contains(self.peek(0))
                {
                    if breaks.is_empty() {
                        chunks.push(' ');
                    }
                } else {
                    chunks.push_str(&line_break);
                }
            } else {
                break;
            }
        }
        if chomping != Some(false) {
            chunks.push_str(&line_break);
        }
        if chomping == Some(true) {
            for b in &breaks {
                chunks.push_str(b);
            }
        }
        let mut token = Token {
            kind: TokenKind::Scalar {
                value: chunks,
                plain: false,
                style: Some(style),
            },
            start,
            end,
            comment: None,
        };
        if self.rt {
            if let Some(c) = block_scalar_comment {
                token.add_pre_comments(vec![CommentTok {
                    value: c,
                    line: start.line,
                    column: 0,
                    id: 0,
                }]);
            }
            if chomping != Some(true) && !breaks.is_empty() {
                let mut trailing: String = breaks.concat();
                while let Some((c, cstart, _)) = self.scan_to_next_token_rt() {
                    trailing.push_str(&" ".repeat(cstart.column));
                    trailing.push_str(&c);
                }
                token.add_post_comment(CommentTok {
                    value: trailing,
                    line: end.line,
                    column: end.column,
                    id: COMMENT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                });
            }
        }
        Ok(token)
    }

    fn scan_block_scalar_breaks(&mut self, indent: usize) -> (Vec<String>, Mark) {
        let mut chunks = Vec::new();
        let mut end = self.mark();
        while self.column < indent && self.peek(0) == ' ' {
            self.forward(1);
        }
        while BREAKS.contains(self.peek(0)) {
            chunks.push(self.scan_line_break());
            end = self.mark();
            while self.column < indent && self.peek(0) == ' ' {
                self.forward(1);
            }
        }
        (chunks, end)
    }

    fn scan_flow_scalar(&mut self, style: char) -> R<Token> {
        let double = style == '"';
        let mut chunks = String::new();
        let start = self.mark();
        let quote = self.peek(0);
        self.forward(1);
        self.scan_flow_scalar_non_spaces(double, start, &mut chunks)?;
        while self.peek(0) != quote {
            self.scan_flow_scalar_spaces(start, &mut chunks)?;
            self.scan_flow_scalar_non_spaces(double, start, &mut chunks)?;
        }
        self.forward(1);
        let end = self.mark();
        Ok(Token {
            kind: TokenKind::Scalar {
                value: chunks,
                plain: false,
                style: Some(style),
            },
            start,
            end,
            comment: None,
        })
    }

    fn scan_flow_scalar_non_spaces(
        &mut self,
        double: bool,
        start: Mark,
        chunks: &mut String,
    ) -> R<()> {
        loop {
            let mut length = 0;
            while !"'\"\\\0 \t\r\n\u{85}\u{2028}\u{2029}".contains(self.peek(length)) {
                length += 1;
            }
            if length > 0 {
                chunks.push_str(&self.prefix(length));
                self.forward(length);
            }
            let ch = self.peek(0);
            if !double && ch == '\'' && self.peek(1) == '\'' {
                chunks.push('\'');
                self.forward(2);
            } else if (double && ch == '\'') || (!double && (ch == '"' || ch == '\\')) {
                chunks.push(ch);
                self.forward(1);
            } else if double && ch == '\\' {
                self.forward(1);
                let ch = self.peek(0);
                let rep = match ch {
                    '0' => Some('\0'),
                    'a' => Some('\x07'),
                    'b' => Some('\x08'),
                    't' | '\t' => Some('\t'),
                    'n' => Some('\n'),
                    'v' => Some('\x0B'),
                    'f' => Some('\x0C'),
                    'r' => Some('\r'),
                    'e' => Some('\x1B'),
                    ' ' => Some(' '),
                    '"' => Some('"'),
                    '\\' => Some('\\'),
                    '/' => Some('/'),
                    'N' => Some('\u{85}'),
                    '_' => Some('\u{A0}'),
                    'L' => Some('\u{2028}'),
                    'P' => Some('\u{2029}'),
                    _ => None,
                };
                if let Some(r) = rep {
                    chunks.push(r);
                    self.forward(1);
                } else if ch == 'x' || ch == 'u' || ch == 'U' {
                    let length = match ch {
                        'x' => 2,
                        'u' => 4,
                        _ => 8,
                    };
                    self.forward(1);
                    for k in 0..length {
                        if !self.peek(k).is_ascii_hexdigit() {
                            return self.err(
                                Some(("while parsing a quoted scalar", start)),
                                "did not find expected hexdecimal number",
                            );
                        }
                    }
                    let code = u32::from_str_radix(&self.prefix(length), 16).unwrap_or(0);
                    match char::from_u32(code) {
                        Some(c) => chunks.push(c),
                        None => {
                            return self.err(
                                Some(("while parsing a quoted scalar", start)),
                                "found invalid Unicode character escape code",
                            )
                        }
                    }
                    self.forward(length);
                } else if BREAKS.contains(ch) {
                    self.scan_line_break();
                    let b = self.scan_flow_scalar_breaks(start)?;
                    for s in b {
                        chunks.push_str(&s);
                    }
                } else {
                    return self.err(
                        Some(("while parsing a quoted scalar", start)),
                        "found unknown escape character",
                    );
                }
            } else {
                return Ok(());
            }
        }
    }

    fn scan_flow_scalar_spaces(&mut self, start: Mark, chunks: &mut String) -> R<()> {
        let mut length = 0;
        while " \t".contains(self.peek(length)) {
            length += 1;
        }
        let whitespaces = self.prefix(length);
        self.forward(length);
        let ch = self.peek(0);
        if ch == '\0' {
            return self.err(
                Some(("while scanning a quoted scalar", start)),
                "found unexpected end of stream",
            );
        } else if BREAKS.contains(ch) {
            let line_break = self.scan_line_break();
            let breaks = self.scan_flow_scalar_breaks(start)?;
            if line_break != "\n" {
                chunks.push_str(&line_break);
            } else if breaks.is_empty() {
                chunks.push(' ');
            }
            for b in breaks {
                chunks.push_str(&b);
            }
        } else {
            chunks.push_str(&whitespaces);
        }
        Ok(())
    }

    fn scan_flow_scalar_breaks(&mut self, start: Mark) -> R<Vec<String>> {
        let mut chunks = Vec::new();
        loop {
            if (self.prefix_is("---") || self.prefix_is("...")) && is_blank_z(self.peek(3)) {
                return self.err(
                    Some(("while scanning a quoted scalar", start)),
                    "found unexpected document indicator",
                );
            }
            while " \t".contains(self.peek(0)) {
                self.forward(1);
            }
            if BREAKS.contains(self.peek(0)) {
                chunks.push(self.scan_line_break());
            } else {
                return Ok(chunks);
            }
        }
    }

    fn scan_plain(&mut self) -> R<Token> {
        let mut chunks = String::new();
        let start = self.mark();
        let mut end = start;
        let indent = self.indent + 1;
        let mut spaces: Vec<String> = Vec::new();
        loop {
            let mut length = 0;
            if self.peek(0) == '#' {
                break;
            }
            loop {
                let ch = self.peek(length);
                let nxt = self.peek(length + 1);
                if self.rt {
                    if ch == ':' && !is_blank_z(nxt) {
                        // part of the scalar
                    } else if ch == '?' && !self.v11 {
                        // part of the scalar
                    } else if is_blank_z(ch)
                        || (self.flow_level == 0 && ch == ':' && is_blank_z(nxt))
                        || (self.flow_level > 0 && ",:?[]{}".contains(ch))
                    {
                        break;
                    }
                    length += 1;
                    continue;
                }
                if is_blank_z(ch)
                    || (ch == ':'
                        && (is_blank_z(nxt) || (self.flow_level > 0 && ",[]{}".contains(nxt))))
                    || (self.flow_level > 0 && ",?[]{}".contains(ch))
                {
                    break;
                }
                length += 1;
            }
            if length == 0 {
                break;
            }
            self.allow_simple_key = false;
            for s in &spaces {
                chunks.push_str(s);
            }
            chunks.push_str(&self.prefix(length));
            self.forward(length);
            end = self.mark();
            match self.scan_plain_spaces() {
                None => {
                    spaces.clear();
                    break;
                }
                Some(s) => {
                    spaces = s;
                    if spaces.is_empty()
                        || self.peek(0) == '#'
                        || (self.flow_level == 0 && (self.column as isize) < indent)
                    {
                        break;
                    }
                }
            }
        }
        let mut token = Token {
            kind: TokenKind::Scalar {
                value: chunks,
                plain: true,
                style: None,
            },
            start,
            end,
            comment: None,
        };
        if self.rt && spaces.first().map(|s| s == "\n").unwrap_or(false) {
            let mut value = spaces.concat();
            value.push('\n');
            token.add_post_comment(CommentTok {
                value,
                line: start.line,
                column: start.column,
                id: COMMENT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            });
        }
        Ok(token)
    }

    fn scan_plain_spaces(&mut self) -> Option<Vec<String>> {
        let mut chunks = Vec::new();
        let mut length = 0;
        while self.peek(length) == ' ' {
            length += 1;
        }
        let whitespaces = self.prefix(length);
        self.forward(length);
        let ch = self.peek(0);
        if BREAKS.contains(ch) {
            let line_break = self.scan_line_break();
            self.allow_simple_key = true;
            if (self.prefix_is("---") || self.prefix_is("...")) && is_blank_z(self.peek(3)) {
                return None;
            }
            let mut breaks = Vec::new();
            while " \r\n\u{85}\u{2028}\u{2029}".contains(self.peek(0)) {
                if self.peek(0) == ' ' {
                    self.forward(1);
                } else {
                    breaks.push(self.scan_line_break());
                    if (self.prefix_is("---") || self.prefix_is("..."))
                        && is_blank_z(self.peek(3))
                    {
                        return None;
                    }
                }
            }
            if line_break != "\n" {
                chunks.push(line_break);
            } else if breaks.is_empty() {
                chunks.push(" ".to_string());
            }
            chunks.extend(breaks);
        } else if !whitespaces.is_empty() {
            chunks.push(whitespaces);
        }
        Some(chunks)
    }

    fn scan_tag_handle(&mut self, name: &str, start: Mark) -> R<String> {
        let ctx = if name == "directive" {
            "while scanning a directive"
        } else {
            "while scanning a tag"
        };
        if self.peek(0) != '!' {
            return self.err(Some((ctx, start)), "did not find expected '!'");
        }
        let mut length = 1;
        let mut ch = self.peek(length);
        if ch != ' ' {
            while is_alnum(ch) {
                length += 1;
                ch = self.peek(length);
            }
            if ch != '!' {
                self.forward(length);
                return self.err(Some((ctx, start)), "did not find expected '!'");
            }
            length += 1;
        }
        let value = self.prefix(length);
        self.forward(length);
        Ok(value)
    }

    fn scan_tag_uri(&mut self, name: &str, start: Mark) -> R<String> {
        let ctx = if name == "directive" {
            "while parsing a directive"
        } else {
            "while parsing a tag"
        };
        let mut chunks = String::new();
        let mut length = 0;
        let mut ch = self.peek(length);
        while ch.is_ascii_alphanumeric() || "-;/?:@&=+$,_.!~*'()[]%".contains(ch) {
            if ch == '%' {
                chunks.push_str(&self.prefix(length));
                self.forward(length);
                length = 0;
                let mut codes = Vec::new();
                while self.peek(0) == '%' {
                    self.forward(1);
                    for k in 0..2 {
                        if !self.peek(k).is_ascii_hexdigit() {
                            return self
                                .err(Some((ctx, start)), "did not find URI escaped octet");
                        }
                    }
                    codes.push(u8::from_str_radix(&self.prefix(2), 16).unwrap_or(0));
                    self.forward(2);
                }
                match String::from_utf8(codes) {
                    Ok(s) => chunks.push_str(&s),
                    Err(_) => {
                        return self.err(Some((ctx, start)), "found an incorrect UTF-8 sequence")
                    }
                }
            } else {
                length += 1;
            }
            ch = self.peek(length);
        }
        if length > 0 {
            chunks.push_str(&self.prefix(length));
            self.forward(length);
        }
        if chunks.is_empty() {
            return self.err(Some((ctx, start)), "did not find expected tag URI");
        }
        Ok(chunks)
    }

    fn scan_line_break(&mut self) -> String {
        let ch = self.peek(0);
        if ch == '\r' || ch == '\n' || ch == '\u{85}' {
            if ch == '\r' && self.peek(1) == '\n' {
                self.forward(2);
            } else {
                self.forward(1);
            }
            "\n".to_string()
        } else if ch == '\u{2028}' || ch == '\u{2029}' {
            self.forward(1);
            ch.to_string()
        } else {
            String::new()
        }
    }
}

/// Scan a whole document into tokens. Stops at the first error.
pub fn tokenize(text: &str) -> (Vec<Token>, Option<YamlError>) {
    let mut s = Scanner::new(text);
    let mut out = Vec::new();
    loop {
        match s.get_token() {
            Ok(Some(t)) => out.push(t),
            Ok(None) => return (out, None),
            Err(e) => return (out, Some(e)),
        }
    }
}

/// `str()` of a marked YAML error in PyYAML (marks without a buffer).
pub fn marked_error_str(e: &YamlError) -> String {
    let mut lines = Vec::new();
    if let Some(c) = &e.context {
        lines.push(c.clone());
    }
    if let Some(m) = &e.context_mark {
        if m.line != e.problem_mark.line || m.column != e.problem_mark.column {
            lines.push(format!(
                "  in \"<unicode string>\", line {}, column {}",
                m.line + 1,
                m.column + 1
            ));
        }
    }
    lines.push(e.problem.clone());
    lines.push(format!(
        "  in \"<unicode string>\", line {}, column {}",
        e.problem_mark.line + 1,
        e.problem_mark.column + 1
    ));
    lines.join("\n")
}
