//! YAML style checks: a port of yamllint 1.38 (GPL-3.0-or-later,
//! Copyright (C) 2016 Adrien Vergé).
//!
//! The `yaml` rule of ansible-lint is yamllint run with a bundled
//! configuration. The checks work on the token stream of the scanner, which
//! produces the same tokens and marks as PyYAML.

use crate::file_utils::GitIgnoreSpec;
use crate::yaml::scanner::{Mark, Scanner, Token, TokenKind};
use crate::yaml::{Node, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub enum Opt {
    Bool(bool),
    Int(i64),
    Str(String),
    List(Vec<String>),
}

pub struct RuleConf {
    pub level: String,
    pub opts: HashMap<String, Opt>,
    pub ignore: Option<GitIgnoreSpec>,
    /// The order of the keys of the Python dict of the original (`level`
    /// included); only used to print the configuration.
    pub order: Vec<String>,
}

impl RuleConf {
    fn int(&self, key: &str) -> i64 {
        match self.opts.get(key) {
            Some(Opt::Int(i)) => *i,
            _ => -1,
        }
    }
    fn bool(&self, key: &str) -> bool {
        matches!(self.opts.get(key), Some(Opt::Bool(true)))
    }
    fn get(&self, key: &str) -> Option<&Opt> {
        self.opts.get(key)
    }
}

/// Rules in the order yamllint runs them.
pub const RULE_IDS: &[&str] = &[
    "anchors",
    "braces",
    "brackets",
    "colons",
    "commas",
    "comments",
    "comments-indentation",
    "document-end",
    "document-start",
    "empty-lines",
    "empty-values",
    "float-values",
    "hyphens",
    "indentation",
    "key-duplicates",
    "key-ordering",
    "line-length",
    "new-line-at-end-of-file",
    "new-lines",
    "octal-values",
    "quoted-strings",
    "trailing-spaces",
    "truthy",
];

/// Rules this port implements.
const SUPPORTED: &[&str] = &[
    "anchors",
    "braces",
    "brackets",
    "colons",
    "commas",
    "comments",
    "comments-indentation",
    "document-end",
    "document-start",
    "empty-lines",
    "empty-values",
    "float-values",
    "hyphens",
    "indentation",
    "key-duplicates",
    "key-ordering",
    "line-length",
    "new-line-at-end-of-file",
    "new-lines",
    "octal-values",
    "trailing-spaces",
    "truthy",
];

fn rule_type(id: &str) -> &'static str {
    match id {
        "comments" | "comments-indentation" => "comment",
        "empty-lines" | "line-length" | "new-line-at-end-of-file" | "new-lines"
        | "trailing-spaces" => "line",
        _ => "token",
    }
}

fn defaults(id: &str) -> Vec<(&'static str, Opt)> {
    let b = Opt::Bool;
    let i = Opt::Int;
    match id {
        "anchors" => vec![
            ("forbid-undeclared-aliases", b(true)),
            ("forbid-duplicated-anchors", b(false)),
            ("forbid-unused-anchors", b(false)),
        ],
        "braces" | "brackets" => vec![
            ("forbid", b(false)),
            ("min-spaces-inside", i(0)),
            ("max-spaces-inside", i(0)),
            ("min-spaces-inside-empty", i(-1)),
            ("max-spaces-inside-empty", i(-1)),
        ],
        "colons" => vec![("max-spaces-before", i(0)), ("max-spaces-after", i(1))],
        "commas" => vec![
            ("max-spaces-before", i(0)),
            ("min-spaces-after", i(1)),
            ("max-spaces-after", i(1)),
        ],
        "comments" => vec![
            ("require-starting-space", b(true)),
            ("ignore-shebangs", b(true)),
            ("min-spaces-from-content", i(2)),
        ],
        "document-end" | "document-start" => vec![("present", b(true))],
        "empty-lines" => vec![("max", i(2)), ("max-start", i(0)), ("max-end", i(0))],
        "empty-values" => vec![
            ("forbid-in-block-mappings", b(true)),
            ("forbid-in-flow-mappings", b(true)),
            ("forbid-in-block-sequences", b(true)),
        ],
        "float-values" => vec![
            ("require-numeral-before-decimal", b(false)),
            ("forbid-scientific-notation", b(false)),
            ("forbid-nan", b(false)),
            ("forbid-inf", b(false)),
        ],
        "hyphens" => vec![("max-spaces-after", i(1))],
        "indentation" => vec![
            ("spaces", Opt::Str("consistent".into())),
            ("indent-sequences", b(true)),
            ("check-multi-line-strings", b(false)),
        ],
        "key-duplicates" => vec![("forbid-duplicated-merge-keys", b(false))],
        "key-ordering" => vec![("ignored-keys", Opt::List(vec![]))],
        "line-length" => vec![
            ("max", i(80)),
            ("allow-non-breakable-words", b(true)),
            ("allow-non-breakable-inline-mappings", b(false)),
        ],
        "new-lines" => vec![("type", Opt::Str("unix".into()))],
        "octal-values" => vec![
            ("forbid-implicit-octal", b(true)),
            ("forbid-explicit-octal", b(true)),
        ],
        "truthy" => vec![
            (
                "allowed-values",
                Opt::List(vec!["true".into(), "false".into()]),
            ),
            ("check-keys", b(true)),
        ],
        _ => vec![],
    }
}

pub struct YamlLintConfig {
    /// `None`: the rule is disabled.
    pub rules: Vec<(String, Option<RuleConf>)>,
    pub ignore: Option<GitIgnoreSpec>,
    /// Why the configuration cannot be used with `--fix` (empty if it can).
    pub incompatible: String,
}

#[derive(Debug)]
pub struct ConfigError(pub String);

/// A raw rule entry: disabled, or a mapping of options.
#[derive(Clone)]
enum Raw {
    Disabled,
    Map(Vec<(String, Node)>),
}

fn parse_raw_rules(text: &str) -> Result<(Vec<(String, Raw)>, Option<String>, Option<Node>), ConfigError> {
    let data = crate::yaml::load_safe(text)
        .map_err(|e| ConfigError(format!("invalid config: {e}")))?
        .ok_or_else(|| ConfigError("invalid config: not a mapping".into()))?;
    let Some(map) = data.as_map() else {
        return Err(ConfigError("invalid config: not a mapping".into()));
    };
    let mut rules = Vec::new();
    if let Some(r) = map.get("rules") {
        let Some(rm) = r.as_map() else {
            return Err(ConfigError("invalid config: rules should be a mapping".into()));
        };
        for (k, v) in rm.iter() {
            if !RULE_IDS.contains(&k) {
                return Err(ConfigError(format!("invalid config: no such rule: \"{k}\"")));
            }
            let raw = match &v.v {
                Value::Str(s) if s == "enable" => Raw::Map(vec![]),
                Value::Str(s) if s == "disable" => Raw::Disabled,
                Value::Bool(false) => Raw::Disabled,
                Value::Map(m) => Raw::Map(m.iter().map(|(a, b)| (a.to_string(), b.clone())).collect()),
                _ => {
                    return Err(ConfigError(format!(
                        "invalid config: rule \"{k}\": should be either \"enable\", \"disable\" or a mapping"
                    )))
                }
            };
            rules.push((k.to_string(), raw));
        }
    }
    let extends = map.get("extends").map(|e| e.py_str());
    Ok((rules, extends, map.get("ignore").cloned()))
}

fn to_opt(v: &Node) -> Opt {
    match &v.v {
        Value::Bool(b) => Opt::Bool(*b),
        Value::Int(i) => Opt::Int(*i),
        Value::Seq(s) => Opt::List(s.iter().map(|n| n.py_str()).collect()),
        _ => Opt::Str(v.py_str()),
    }
}

fn ignore_spec(v: &Node) -> Option<GitIgnoreSpec> {
    match &v.v {
        Value::Str(s) => Some(GitIgnoreSpec::from_lines(s.lines())),
        Value::Seq(items) => Some(GitIgnoreSpec::from_lines(
            items.iter().map(|n| n.py_str()).collect::<Vec<_>>(),
        )),
        _ => None,
    }
}

const DEFAULT_CONF: &str = include_str!("../data/yamllint-default.yaml");
const ANSIBLE_LINT_CONF: &str = include_str!("../data/.yamllint");

impl YamlLintConfig {
    /// Settings of the YAML formatter (`FormattedYAML._defaults_from_yamllint_config`).
    pub fn fmt_config(&self) -> crate::yaml::rt_data::FmtConfig {
        let mut config = crate::yaml::rt_data::FmtConfig::default();
        for (rule, conf) in &self.rules {
            let Some(conf) = conf else { continue };
            match rule.as_str() {
                "document-start" => config.explicit_start = conf.bool("present"),
                "document-end" => config.explicit_end = conf.bool("present"),
                "line-length" => config.width = conf.int("max"),
                "braces" => {
                    let min = conf.int("min-spaces-inside");
                    if min != 0 {
                        config.min_spaces_inside = min;
                    }
                    let max = conf.int("max-spaces-inside");
                    if max != 0 {
                        config.max_spaces_inside = max;
                    }
                }
                "indentation" => {
                    config.indent_sequences =
                        !matches!(conf.get("indent-sequences"), Some(Opt::Bool(false)));
                }
                "quoted-strings" => match conf.get("quote-type") {
                    Some(Opt::Str(s)) if s == "single" => config.preferred_quote = '\'',
                    Some(Opt::Str(s)) if s == "double" => config.preferred_quote = '"',
                    _ => {}
                },
                _ => {}
            }
        }
        config
    }

    /// Python `repr()` of the rules dict of the original.
    pub fn py_repr(&self) -> String {
        use crate::yaml::value::py_str_repr as s;
        let items: Vec<String> = self
            .rules
            .iter()
            .map(|(id, conf)| {
                let val = match conf {
                    None => "False".to_string(),
                    Some(c) => {
                        let parts: Vec<String> = c
                            .order
                            .iter()
                            .filter_map(|k| {
                                let v = if k == "level" {
                                    s(&c.level)
                                } else {
                                    match c.opts.get(k)? {
                                        Opt::Bool(true) => "True".into(),
                                        Opt::Bool(false) => "False".into(),
                                        Opt::Int(i) => i.to_string(),
                                        Opt::Str(x) => s(x),
                                        Opt::List(l) => format!(
                                            "[{}]",
                                            l.iter().map(|x| s(x)).collect::<Vec<_>>().join(", ")
                                        ),
                                    }
                                };
                                Some(format!("{}: {v}", s(k)))
                            })
                            .collect();
                        format!("{{{}}}", parts.join(", "))
                    }
                };
                format!("{}: {val}", s(id))
            })
            .collect();
        format!("{{{}}}", items.join(", "))
    }

    /// Parse a configuration text (with its `extends` chain).
    fn from_text(text: &str) -> Result<YamlLintConfig, ConfigError> {
        let (raw, extends, ignore) = parse_raw_rules(text)?;
        let mut base = match extends.as_deref() {
            None => YamlLintConfig {
                rules: Vec::new(),
                ignore: None,
                incompatible: String::new(),
            },
            Some("default") => YamlLintConfig::from_text(DEFAULT_CONF)?,
            Some("relaxed") => {
                return Err(ConfigError(
                    "invalid config: the 'relaxed' base configuration is not bundled".into(),
                ))
            }
            Some(path) => {
                let t = std::fs::read_to_string(crate::pyutil::expanduser(path))
                    .map_err(|e| ConfigError(format!("invalid config: {e}")))?;
                YamlLintConfig::from_text(&t)?
            }
        };
        base.apply(raw);
        if let Some(i) = ignore {
            base.ignore = ignore_spec(&i);
        }
        Ok(base)
    }

    /// Merge raw rule entries on top of this configuration.
    fn apply(&mut self, raw: Vec<(String, Raw)>) {
        for (id, entry) in raw {
            let pos = self.rules.iter().position(|(k, _)| *k == id);
            match entry {
                Raw::Disabled => match pos {
                    Some(p) => self.rules[p].1 = None,
                    None => self.rules.push((id, None)),
                },
                Raw::Map(items) => {
                    let existing = pos.and_then(|p| self.rules[p].1.take());
                    let mut conf = existing.unwrap_or_else(|| {
                        // the keys of the file first, then `level` and the
                        // defaults that the file does not mention
                        let mut order: Vec<String> = Vec::new();
                        for (k, _) in &items {
                            if k != "ignore" && k != "ignore-from-file" && !order.contains(k) {
                                order.push(k.clone());
                            }
                        }
                        if !order.iter().any(|k| k == "level") {
                            order.push("level".into());
                        }
                        for (k, _) in defaults(&id) {
                            if !order.iter().any(|o| o == k) {
                                order.push(k.to_string());
                            }
                        }
                        RuleConf {
                            level: "error".into(),
                            opts: defaults(&id).into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
                            ignore: None,
                            order,
                        }
                    });
                    for (k, v) in items {
                        match k.as_str() {
                            "level" => conf.level = v.py_str(),
                            "ignore" => conf.ignore = ignore_spec(&v),
                            "ignore-from-file" => {}
                            _ => {
                                if !conf.order.contains(&k) {
                                    conf.order.push(k.clone());
                                }
                                conf.opts.insert(k, to_opt(&v));
                            }
                        }
                    }
                    match pos {
                        Some(p) => self.rules[p].1 = Some(conf),
                        None => self.rules.push((id, Some(conf))),
                    }
                }
            }
        }
    }

    /// The bundled configuration of ansible-lint, extended by a user file.
    pub fn load(yamllint_file: Option<&str>) -> YamlLintConfig {
        let mut config =
            YamlLintConfig::from_text(ANSIBLE_LINT_CONF).expect("bundled yamllint config is valid");
        let mut locations: Vec<String> = vec![
            ".yamllint".into(),
            ".yamllint.yaml".into(),
            ".yamllint.yml".into(),
            std::env::var("YAMLLINT_CONFIG_FILE").unwrap_or_default(),
            format!(
                "{}/yamllint/config",
                std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| "~/.config".into())
            ),
        ];
        if let Some(f) = yamllint_file {
            locations.insert(0, f.to_string());
        }
        let mut loaded_file: Option<String> = None;
        for path in locations {
            if path.is_empty() {
                continue;
            }
            let file = crate::pyutil::expanduser(&path);
            if std::path::Path::new(&file).is_file() {
                crate::log_debug!(
                    "Loading custom {file} config file, this extends our internal yamllint config."
                );
                match std::fs::read_to_string(&file)
                    .map_err(|e| ConfigError(e.to_string()))
                    .and_then(|t| Self::custom_over(config_take(&mut config), &t))
                {
                    Ok(c) => config = c,
                    Err(e) => {
                        crate::log_error!("{}", e.0);
                        config = YamlLintConfig::from_text(ANSIBLE_LINT_CONF)
                            .expect("bundled yamllint config is valid");
                    }
                }
                loaded_file = Some(file);
                break;
            }
        }
        config.validate_compatibility(loaded_file.as_deref());
        crate::log_debug!("Effective yamllint rules used: {}", config.py_repr());
        for (id, conf) in &config.rules {
            if conf.is_some() && !SUPPORTED.contains(&id.as_str()) {
                crate::log_warning!(
                    "The yamllint rule '{id}' is enabled but this port does not implement it yet; it is skipped."
                );
            }
        }
        config
    }

    /// `custom.extend(base)`: the custom file is parsed on its own (with its
    /// own `extends`), then merged on top of the bundled configuration.
    fn custom_over(base: YamlLintConfig, text: &str) -> Result<YamlLintConfig, ConfigError> {
        let custom = YamlLintConfig::from_text(text)?;
        let mut out = base;
        for (id, conf) in custom.rules {
            let pos = out.rules.iter().position(|(k, _)| *k == id);
            match (pos, conf) {
                (Some(p), Some(c)) => match out.rules[p].1.as_mut() {
                    Some(existing) => {
                        existing.level = c.level;
                        for k in &c.order {
                            if !existing.order.contains(k) {
                                existing.order.push(k.clone());
                            }
                        }
                        for (k, v) in c.opts {
                            existing.opts.insert(k, v);
                        }
                        if c.ignore.is_some() {
                            existing.ignore = c.ignore;
                        }
                    }
                    None => out.rules[p].1 = Some(c),
                },
                (Some(p), None) => out.rules[p].1 = None,
                (None, c) => out.rules.push((id, c)),
            }
        }
        if custom.ignore.is_some() {
            // the base ignore wins when it exists
            if out.ignore.is_none() {
                out.ignore = custom.ignore;
            }
        }
        Ok(out)
    }

    fn rule(&self, id: &str) -> Option<&RuleConf> {
        self.rules
            .iter()
            .find(|(k, _)| k == id)
            .and_then(|(_, c)| c.as_ref())
    }

    fn validate_compatibility(&mut self, loaded_file: Option<&str>) {
        let mut errors = Vec::new();
        let check_int = |s: &Self, rule: &str, key: &str, expected: i64| -> bool {
            match s.rule(rule) {
                Some(c) => c.get(key) == Some(&Opt::Int(expected)),
                None => false,
            }
        };
        let check_bool = |s: &Self, rule: &str, key: &str, expected: bool| -> bool {
            match s.rule(rule) {
                Some(c) => c.get(key) == Some(&Opt::Bool(expected)),
                None => false,
            }
        };
        if !check_int(self, "comments", "min-spaces-from-content", 1) {
            errors.push("comments.min-spaces-from-content must be 1".to_string());
        }
        if self.rule("comments-indentation").is_some() {
            errors.push("comments-indentation must be false".to_string());
        }
        if !check_int(self, "braces", "min-spaces-inside", 0) {
            errors.push("braces.min-spaces-inside must be 0".to_string());
        }
        if !check_int(self, "braces", "max-spaces-inside", 1) {
            errors.push("braces.max-spaces-inside must be 1".to_string());
        }
        if !check_bool(self, "octal-values", "forbid-implicit-octal", true) {
            errors.push("octal-values.forbid-implicit-octal must be true".to_string());
        }
        if !check_bool(self, "octal-values", "forbid-explicit-octal", true) {
            errors.push("octal-values.forbid-explicit-octal must be true".to_string());
        }
        if !errors.is_empty() {
            self.incompatible = format!(
                "Found incompatible custom yamllint configuration ({}), please either remove the file or edit it to comply with:\n  - {}.\n\nRead https://docs.ansible.com/projects/lint/rules/yaml/ for more details regarding why we have these requirements. Fix mode will not be available.",
                loaded_file.unwrap_or("None"),
                errors.join("\n  - ")
            );
        }
    }
}

fn config_take(c: &mut YamlLintConfig) -> YamlLintConfig {
    std::mem::replace(
        c,
        YamlLintConfig {
            rules: Vec::new(),
            ignore: None,
            incompatible: String::new(),
        },
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub line: usize,
    pub column: usize,
    pub desc: String,
    /// `None` for a syntax error.
    pub rule: Option<&'static str>,
    pub level: String,
}

struct Line {
    line_no: usize,
    start: usize,
    end: usize,
}

struct Comment {
    line_no: usize,
    column_no: usize,
    pointer: usize,
    /// End index of the token before the comment.
    before_end: Mark,
    before_is_stream_start: bool,
    /// Start of the token before the comment.
    before_start: Mark,
    /// Start column of the token after the comment (0 for the stream end).
    after_col: usize,
    /// The comment before this one in the same gap: (column, is inline).
    comment_before: Option<(usize, bool)>,
}

enum Elem<'a> {
    Token {
        line_no: usize,
        curr: &'a Token,
        prev: Option<&'a Token>,
        next: Option<&'a Token>,
        nextnext: Option<&'a Token>,
    },
    Comment(Comment),
    Line(Line),
}

fn line_generator(buf: &[char]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut line_no = 1;
    let mut cur = 0;
    for (i, c) in buf.iter().enumerate() {
        if *c == '\n' {
            let end = if i > 0 && buf[i - 1] == '\r' { i - 1 } else { i };
            lines.push(Line {
                line_no,
                start: cur,
                end,
            });
            cur = i + 1;
            line_no += 1;
        }
    }
    lines.push(Line {
        line_no,
        start: cur,
        end: buf.len(),
    });
    lines
}

fn comments_between(buf: &[char], t1: &Token, t2: Option<&Token>) -> Vec<Comment> {
    let mut out = Vec::new();
    let is_stream_start = matches!(t1.kind, TokenKind::StreamStart);
    let end = match t2 {
        None => buf.len(),
        Some(t2) => {
            if t1.end.line == t2.start.line
                && !is_stream_start
                && !matches!(t2.kind, TokenKind::StreamEnd)
            {
                return out;
            }
            t2.start.index.min(buf.len())
        }
    };
    let mut line_no = t1.end.line + 1;
    let mut column_no = t1.end.column + 1;
    let mut pointer = t1.end.index;
    let slice = &buf[pointer.min(end)..end];
    let after_col = match t2 {
        Some(t) if !matches!(t.kind, TokenKind::StreamEnd) => t.start.column,
        _ => 0,
    };
    let mut comment_before: Option<(usize, bool)> = None;
    for line in slice.split(|c| *c == '\n') {
        if let Some(pos) = line.iter().position(|c| *c == '#') {
            let c = Comment {
                line_no,
                column_no: column_no + pos,
                pointer: pointer + pos,
                before_end: t1.end,
                before_is_stream_start: is_stream_start,
                before_start: t1.start,
                after_col,
                comment_before,
            };
            comment_before = Some((c.column_no, c.is_inline(buf)));
            out.push(c);
        }
        pointer += line.len() + 1;
        line_no += 1;
        column_no = 1;
    }
    out
}

impl Comment {
    fn text(&self, buf: &[char]) -> String {
        let end = buf[self.pointer..]
            .iter()
            .position(|c| *c == '\n' || *c == '\0')
            .map(|p| self.pointer + p)
            .unwrap_or(buf.len());
        buf[self.pointer..end].iter().collect()
    }
    fn is_inline(&self, buf: &[char]) -> bool {
        !self.before_is_stream_start
            && self.line_no == self.before_end.line + 1
            && self.before_end.index > 0
            && buf[self.before_end.index - 1] != '\n'
    }
}

fn at(buf: &[char], i: usize) -> char {
    *buf.get(i).unwrap_or(&'\0')
}

fn spaces_after(
    token: &Token,
    next: Option<&Token>,
    min: i64,
    max: i64,
    min_desc: &str,
    max_desc: &str,
) -> Option<(usize, usize, String)> {
    let next = next?;
    if token.end.line == next.start.line {
        let spaces = next.start.index as i64 - token.end.index as i64;
        if max != -1 && spaces > max {
            return Some((token.start.line + 1, next.start.column, max_desc.to_string()));
        } else if min != -1 && spaces < min {
            return Some((
                token.start.line + 1,
                next.start.column + 1,
                min_desc.to_string(),
            ));
        }
    }
    None
}

fn spaces_before(
    buf: &[char],
    token: &Token,
    prev: Option<&Token>,
    min: i64,
    max: i64,
    min_desc: &str,
    max_desc: &str,
) -> Option<(usize, usize, String)> {
    let prev = prev?;
    if prev.end.line == token.start.line
        && (prev.end.index == 0 || at(buf, prev.end.index - 1) != '\n')
    {
        let spaces = token.start.index as i64 - prev.end.index as i64;
        if max != -1 && spaces > max {
            return Some((token.start.line + 1, token.start.column, max_desc.to_string()));
        } else if min != -1 && spaces < min {
            return Some((
                token.start.line + 1,
                token.start.column + 1,
                min_desc.to_string(),
            ));
        }
    }
    None
}

fn get_real_end_line(buf: &[char], token: &Token) -> usize {
    let mut end_line = token.end.line + 1;
    if !matches!(token.kind, TokenKind::Scalar { .. }) {
        return end_line;
    }
    let mut pos = token.end.index as i64 - 1;
    while pos >= token.start.index as i64 - 1 && pos >= 0 {
        let c = at(buf, pos as usize);
        if !" \t\n\r\x0b\x0c".contains(c) {
            break;
        }
        if c == '\n' {
            end_line -= 1;
        }
        pos -= 1;
    }
    end_line
}

fn is_explicit_key(buf: &[char], token: &Token) -> bool {
    token.start.index < token.end.index && at(buf, token.start.index) == '?'
}

// ---- indentation rule ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum PType {
    Root,
    BMap,
    FMap,
    BSeq,
    FSeq,
    BEnt,
    Key,
    Val,
}

#[derive(Clone, Debug)]
struct Parent {
    ptype: PType,
    indent: i64,
    line_indent: Option<i64>,
    explicit_key: bool,
    implicit_block_seq: bool,
}

impl Parent {
    fn new(ptype: PType, indent: i64) -> Parent {
        Parent {
            ptype,
            indent,
            line_indent: None,
            explicit_key: false,
            implicit_block_seq: false,
        }
    }
}

#[derive(Clone, PartialEq)]
enum IndentSeq {
    True,
    False,
    Whatever,
    Consistent,
}

struct IndentCtx {
    stack: Vec<Parent>,
    cur_line: i64,
    cur_line_indent: i64,
    /// `None`: "consistent" and not detected yet.
    spaces: Option<i64>,
    indent_sequences: IndentSeq,
}

/// Outcome of the indentation check of one token: an assertion of the
/// original failed.
struct AssertFailed;

fn is_kind(t: Option<&Token>, f: impl Fn(&TokenKind) -> bool) -> bool {
    t.map(|t| f(&t.kind)).unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
fn indentation_check(
    buf: &[char],
    conf: &RuleConf,
    token: &Token,
    prev: Option<&Token>,
    next: Option<&Token>,
    nextnext: Option<&Token>,
    ctx: &mut Option<IndentCtx>,
    out: &mut Vec<(usize, usize, String)>,
) -> Result<(), AssertFailed> {
    if ctx.is_none() {
        *ctx = Some(IndentCtx {
            stack: vec![Parent::new(PType::Root, 0)],
            cur_line: -1,
            cur_line_indent: 0,
            spaces: match conf.get("spaces") {
                Some(Opt::Int(i)) => Some(*i),
                _ => None,
            },
            indent_sequences: match conf.get("indent-sequences") {
                Some(Opt::Bool(true)) => IndentSeq::True,
                Some(Opt::Bool(false)) => IndentSeq::False,
                Some(Opt::Str(s)) if s == "whatever" => IndentSeq::Whatever,
                Some(Opt::Str(s)) if s == "consistent" => IndentSeq::Consistent,
                _ => IndentSeq::True,
            },
        });
    }
    let c = ctx.as_mut().unwrap();
    let is_visible = !matches!(
        token.kind,
        TokenKind::StreamStart | TokenKind::StreamEnd | TokenKind::BlockEnd
    ) && !matches!(&token.kind, TokenKind::Scalar { value, .. } if value.is_empty());
    let first_in_line = is_visible && (token.start.line as i64 + 1) > c.cur_line;

    fn detect_indent(c: &mut IndentCtx, base: i64, next: &Token) -> i64 {
        if c.spaces.is_none() {
            c.spaces = Some(next.start.column as i64 - base);
        }
        base + c.spaces.unwrap()
    }
    let top = |c: &IndentCtx| c.stack.last().cloned().ok_or(AssertFailed);

    let mut found_indentation = 0i64;
    if first_in_line {
        found_indentation = token.start.column as i64;
        let t = top(c)?;
        let mut expected = t.indent;
        if matches!(
            token.kind,
            TokenKind::FlowMappingEnd | TokenKind::FlowSequenceEnd
        ) {
            expected = t.line_indent.unwrap_or(0);
        } else if t.ptype == PType::Key
            && t.explicit_key
            && !matches!(token.kind, TokenKind::Value)
        {
            expected = detect_indent(c, expected, token);
        }
        if found_indentation != expected {
            let message = if expected < 0 {
                format!(
                    "wrong indentation: expected at least {}",
                    found_indentation + 1
                )
            } else {
                format!("wrong indentation: expected {expected} but found {found_indentation}")
            };
            out.push((
                token.start.line + 1,
                found_indentation as usize + 1,
                message,
            ));
        }
    }

    if let TokenKind::Scalar { plain, style, .. } = &token.kind {
        if conf.bool("check-multi-line-strings") && token.start.line != token.end.line {
            let mut expected_indent: Option<i64> = None;
            let mut line_no = token.start.line + 1;
            let mut line_start = token.start.index;
            loop {
                let limit = token.end.index.saturating_sub(1).min(buf.len());
                let found = if line_start <= limit {
                    buf[line_start..limit].iter().position(|ch| *ch == '\n')
                } else {
                    None
                };
                let Some(off) = found else { break };
                line_start = line_start + off + 1;
                line_no += 1;
                let mut indent = 0usize;
                while at(buf, line_start + indent) == ' ' {
                    indent += 1;
                }
                if at(buf, line_start + indent) == '\n' {
                    continue;
                }
                if expected_indent.is_none() {
                    let found_indent = indent as i64;
                    let mut detect = |c: &mut IndentCtx, base: i64| -> i64 {
                        if c.spaces.is_none() {
                            c.spaces = Some(found_indent - base);
                        }
                        base + c.spaces.unwrap()
                    };
                    let col = token.start.column as i64;
                    let e = if *plain {
                        col
                    } else if matches!(style, Some('"') | Some('\'')) {
                        col + 1
                    } else {
                        let t = top(c)?;
                        match t.ptype {
                            PType::BEnt => detect(c, col),
                            PType::Key => {
                                if !t.explicit_key {
                                    return Err(AssertFailed);
                                }
                                detect(c, col)
                            }
                            PType::Val => {
                                let second = c
                                    .stack
                                    .get(c.stack.len().wrapping_sub(2))
                                    .cloned()
                                    .ok_or(AssertFailed)?;
                                if (token.start.line as i64 + 1) > c.cur_line {
                                    detect(c, t.indent)
                                } else if second.explicit_key {
                                    detect(c, col)
                                } else {
                                    detect(c, second.indent)
                                }
                            }
                            _ => detect(c, t.indent),
                        }
                    };
                    expected_indent = Some(e);
                }
                if Some(indent as i64) != expected_indent {
                    out.push((
                        line_no,
                        indent + 1,
                        format!(
                            "wrong indentation: expected {} but found {indent}",
                            expected_indent.unwrap()
                        ),
                    ));
                }
            }
        }
    }

    if is_visible {
        c.cur_line = get_real_end_line(buf, token) as i64;
        if first_in_line {
            c.cur_line_indent = found_indentation;
        }
    }

    match &token.kind {
        TokenKind::BlockMappingStart => {
            let n = next.ok_or(AssertFailed)?;
            if !matches!(n.kind, TokenKind::Key) || n.start.line != token.start.line {
                return Err(AssertFailed);
            }
            c.stack
                .push(Parent::new(PType::BMap, token.start.column as i64));
        }
        TokenKind::FlowMappingStart | TokenKind::FlowSequenceStart => {
            let n = next.ok_or(AssertFailed)?;
            let indent = if n.start.line == token.start.line {
                n.start.column as i64
            } else {
                let base = c.cur_line_indent;
                detect_indent(c, base, n)
            };
            let mut p = Parent::new(
                if matches!(token.kind, TokenKind::FlowMappingStart) {
                    PType::FMap
                } else {
                    PType::FSeq
                },
                indent,
            );
            p.line_indent = Some(c.cur_line_indent);
            c.stack.push(p);
        }
        TokenKind::BlockSequenceStart => {
            let n = next.ok_or(AssertFailed)?;
            if !matches!(n.kind, TokenKind::BlockEntry) || n.start.line != token.start.line {
                return Err(AssertFailed);
            }
            c.stack
                .push(Parent::new(PType::BSeq, token.start.column as i64));
        }
        TokenKind::BlockEntry
            if !is_kind(next, |k| {
                matches!(k, TokenKind::BlockEntry | TokenKind::BlockEnd)
            }) =>
        {
            let n = next.ok_or(AssertFailed)?;
            if top(c)?.ptype != PType::BSeq {
                let mut p = Parent::new(PType::BSeq, token.start.column as i64);
                p.implicit_block_seq = true;
                c.stack.push(p);
            }
            let indent = if n.start.line == token.end.line || n.start.column == token.start.column
            {
                n.start.column as i64
            } else {
                detect_indent(c, token.start.column as i64, n)
            };
            c.stack.push(Parent::new(PType::BEnt, indent));
        }
        TokenKind::Key => {
            let indent = top(c)?.indent;
            let mut p = Parent::new(PType::Key, indent);
            p.explicit_key = is_explicit_key(buf, token);
            c.stack.push(p);
        }
        TokenKind::Value => {
            let t = top(c)?;
            if t.ptype != PType::Key {
                return Err(AssertFailed);
            }
            let mut n = next;
            if is_kind(n, |k| matches!(k, TokenKind::Anchor(_) | TokenKind::Tag(..))) {
                let (nx, p, nn) = (
                    n.ok_or(AssertFailed)?,
                    prev.ok_or(AssertFailed)?,
                    nextnext.ok_or(AssertFailed)?,
                );
                if nx.start.line == p.start.line && nx.start.line < nn.start.line {
                    n = nextnext;
                }
            }
            if !is_kind(n, |k| {
                matches!(
                    k,
                    TokenKind::BlockEnd
                        | TokenKind::FlowMappingEnd
                        | TokenKind::FlowSequenceEnd
                        | TokenKind::Key
                )
            }) {
                let n = n.ok_or(AssertFailed)?;
                let p = prev.ok_or(AssertFailed)?;
                let indent = if t.explicit_key {
                    detect_indent(c, t.indent, n)
                } else if n.start.line == p.start.line {
                    n.start.column as i64
                } else if matches!(
                    n.kind,
                    TokenKind::BlockSequenceStart | TokenKind::BlockEntry
                ) {
                    match c.indent_sequences {
                        IndentSeq::False => t.indent,
                        IndentSeq::True => {
                            if c.spaces.is_none() && n.start.column as i64 - t.indent == 0 {
                                -1
                            } else {
                                detect_indent(c, t.indent, n)
                            }
                        }
                        _ => {
                            if n.start.column as i64 == t.indent {
                                if c.indent_sequences == IndentSeq::Consistent {
                                    c.indent_sequences = IndentSeq::False;
                                }
                                t.indent
                            } else {
                                if c.indent_sequences == IndentSeq::Consistent {
                                    c.indent_sequences = IndentSeq::True;
                                }
                                detect_indent(c, t.indent, n)
                            }
                        }
                    }
                } else {
                    detect_indent(c, t.indent, n)
                };
                c.stack.push(Parent::new(PType::Val, indent));
            }
        }
        _ => {}
    }

    let mut consumed = false;
    loop {
        let t = top(c)?;
        let second = if c.stack.len() >= 2 {
            Some(c.stack[c.stack.len() - 2].clone())
        } else {
            None
        };
        if t.ptype == PType::FSeq && matches!(token.kind, TokenKind::FlowSequenceEnd) && !consumed
        {
            c.stack.pop();
            consumed = true;
        } else if t.ptype == PType::FMap
            && matches!(token.kind, TokenKind::FlowMappingEnd)
            && !consumed
        {
            c.stack.pop();
            consumed = true;
        } else if matches!(t.ptype, PType::BMap | PType::BSeq)
            && matches!(token.kind, TokenKind::BlockEnd)
            && !t.implicit_block_seq
            && !consumed
        {
            c.stack.pop();
            consumed = true;
        } else if t.ptype == PType::BEnt
            && !matches!(token.kind, TokenKind::BlockEntry)
            && second.as_ref().map(|s| s.implicit_block_seq).unwrap_or(false)
            && !matches!(token.kind, TokenKind::Anchor(_) | TokenKind::Tag(..))
            && !is_kind(next, |k| matches!(k, TokenKind::BlockEntry))
        {
            c.stack.pop();
            c.stack.pop();
        } else if t.ptype == PType::BEnt
            && is_kind(next, |k| {
                matches!(k, TokenKind::BlockEntry | TokenKind::BlockEnd)
            })
        {
            c.stack.pop();
        } else if t.ptype == PType::Val
            && !matches!(token.kind, TokenKind::Value)
            && !matches!(token.kind, TokenKind::Anchor(_) | TokenKind::Tag(..))
        {
            if second.map(|s| s.ptype) != Some(PType::Key) {
                return Err(AssertFailed);
            }
            c.stack.pop();
            c.stack.pop();
        } else if t.ptype == PType::Key
            && is_kind(next, |k| {
                matches!(
                    k,
                    TokenKind::BlockEnd
                        | TokenKind::FlowMappingEnd
                        | TokenKind::FlowSequenceEnd
                        | TokenKind::Key
                )
            })
        {
            c.stack.pop();
        } else {
            break;
        }
    }
    Ok(())
}

// ---- rule state ----

#[derive(Default)]
struct KeyDupParent {
    is_map: bool,
    keys: Vec<String>,
}

#[derive(Default)]
struct Context {
    anchors: HashMap<String, (usize, usize, bool)>,
    anchors_order: Vec<String>,
    key_dup_stack: Vec<KeyDupParent>,
    indent: Option<IndentCtx>,
    yaml_spec_version: Option<(String, String)>,
    bad_truthy: Option<HashSet<String>>,
    document_start_seen: bool,
}

const TRUTHY_1_1: &[&str] = &[
    "YES", "Yes", "yes", "NO", "No", "no", "TRUE", "True", "true", "FALSE", "False", "false",
    "ON", "On", "on", "OFF", "Off", "off",
];
const TRUTHY_1_2: &[&str] = &["TRUE", "True", "true", "FALSE", "False", "false"];

#[allow(clippy::too_many_arguments)]
fn check_token(
    id: &'static str,
    conf: &RuleConf,
    buf: &[char],
    token: &Token,
    prev: Option<&Token>,
    next: Option<&Token>,
    nextnext: Option<&Token>,
    ctx: &mut Context,
) -> Vec<(usize, usize, String)> {
    let mut out: Vec<(usize, usize, String)> = Vec::new();
    match id {
        "anchors" => {
            let undeclared = conf.bool("forbid-undeclared-aliases");
            let duplicated = conf.bool("forbid-duplicated-anchors");
            let unused = conf.bool("forbid-unused-anchors");
            let any = undeclared || duplicated || unused;
            if any
                && matches!(
                    token.kind,
                    TokenKind::StreamStart | TokenKind::DocumentStart | TokenKind::DocumentEnd
                )
            {
                ctx.anchors.clear();
                ctx.anchors_order.clear();
            }
            if let TokenKind::Alias(name) = &token.kind {
                if undeclared && !ctx.anchors.contains_key(name) {
                    out.push((
                        token.start.line + 1,
                        token.start.column + 1,
                        format!("found undeclared alias \"{name}\""),
                    ));
                }
            }
            if let TokenKind::Anchor(name) = &token.kind {
                if duplicated && ctx.anchors.contains_key(name) {
                    out.push((
                        token.start.line + 1,
                        token.start.column + 1,
                        format!("found duplicated anchor \"{name}\""),
                    ));
                }
            }
            if unused {
                if is_kind(next, |k| {
                    matches!(
                        k,
                        TokenKind::StreamEnd | TokenKind::DocumentStart | TokenKind::DocumentEnd
                    )
                }) {
                    for name in &ctx.anchors_order {
                        if let Some((l, c, used)) = ctx.anchors.get(name) {
                            if !used {
                                out.push((l + 1, c + 1, format!("found unused anchor \"{name}\"")));
                            }
                        }
                    }
                } else if let TokenKind::Alias(name) = &token.kind {
                    if let Some(a) = ctx.anchors.get_mut(name) {
                        a.2 = true;
                    }
                }
            }
            if any {
                if let TokenKind::Anchor(name) = &token.kind {
                    if !ctx.anchors.contains_key(name) {
                        ctx.anchors_order.push(name.clone());
                    }
                    ctx.anchors
                        .insert(name.clone(), (token.start.line, token.start.column, false));
                }
            }
        }
        "braces" | "brackets" => {
            let (start, end, what, forbidden) = if id == "braces" {
                (
                    TokenKind::FlowMappingStart,
                    TokenKind::FlowMappingEnd,
                    "braces",
                    "forbidden flow mapping",
                )
            } else {
                (
                    TokenKind::FlowSequenceStart,
                    TokenKind::FlowSequenceEnd,
                    "brackets",
                    "forbidden flow sequence",
                )
            };
            let is_start = token.kind == start;
            let is_end = token.kind == end;
            let next_is_end = is_kind(next, |k| *k == end);
            let forbid_true = conf.get("forbid") == Some(&Opt::Bool(true));
            let forbid_non_empty =
                matches!(conf.get("forbid"), Some(Opt::Str(s)) if s == "non-empty");
            if forbid_true && is_start {
                out.push((
                    token.start.line + 1,
                    token.end.column + 1,
                    forbidden.to_string(),
                ));
            } else if forbid_non_empty && is_start && !next_is_end {
                out.push((
                    token.start.line + 1,
                    token.end.column + 1,
                    forbidden.to_string(),
                ));
            } else if is_start && next_is_end {
                let pick = |empty: &str, normal: &str| {
                    if conf.int(empty) != -1 {
                        conf.int(empty)
                    } else {
                        conf.int(normal)
                    }
                };
                if let Some(p) = spaces_after(
                    token,
                    next,
                    pick("min-spaces-inside-empty", "min-spaces-inside"),
                    pick("max-spaces-inside-empty", "max-spaces-inside"),
                    &format!("too few spaces inside empty {what}"),
                    &format!("too many spaces inside empty {what}"),
                ) {
                    out.push(p);
                }
            } else if is_start {
                if let Some(p) = spaces_after(
                    token,
                    next,
                    conf.int("min-spaces-inside"),
                    conf.int("max-spaces-inside"),
                    &format!("too few spaces inside {what}"),
                    &format!("too many spaces inside {what}"),
                ) {
                    out.push(p);
                }
            } else if is_end && !is_kind(prev, |k| *k == start) {
                if let Some(p) = spaces_before(
                    buf,
                    token,
                    prev,
                    conf.int("min-spaces-inside"),
                    conf.int("max-spaces-inside"),
                    &format!("too few spaces inside {what}"),
                    &format!("too many spaces inside {what}"),
                ) {
                    out.push(p);
                }
            }
        }
        "colons" => {
            let alias_glued = match prev {
                Some(p) => {
                    matches!(p.kind, TokenKind::Alias(_))
                        && token.start.index as i64 - p.end.index as i64 == 1
                }
                None => false,
            };
            if matches!(token.kind, TokenKind::Value) && !alias_glued {
                if let Some(p) = spaces_before(
                    buf,
                    token,
                    prev,
                    -1,
                    conf.int("max-spaces-before"),
                    "",
                    "too many spaces before colon",
                ) {
                    out.push(p);
                }
                if let Some(p) = spaces_after(
                    token,
                    next,
                    -1,
                    conf.int("max-spaces-after"),
                    "",
                    "too many spaces after colon",
                ) {
                    out.push(p);
                }
            }
            if matches!(token.kind, TokenKind::Key) && is_explicit_key(buf, token) {
                if let Some(p) = spaces_after(
                    token,
                    next,
                    -1,
                    conf.int("max-spaces-after"),
                    "",
                    "too many spaces after question mark",
                ) {
                    out.push(p);
                }
            }
        }
        "commas" => {
            if matches!(token.kind, TokenKind::FlowEntry) {
                let prev_line_before = prev.map(|p| p.end.line < token.start.line).unwrap_or(false);
                if prev.is_some() && conf.int("max-spaces-before") != -1 && prev_line_before {
                    out.push((
                        token.start.line + 1,
                        token.start.column.max(1),
                        "too many spaces before comma".to_string(),
                    ));
                } else if let Some(p) = spaces_before(
                    buf,
                    token,
                    prev,
                    -1,
                    conf.int("max-spaces-before"),
                    "",
                    "too many spaces before comma",
                ) {
                    out.push(p);
                }
                if let Some(p) = spaces_after(
                    token,
                    next,
                    conf.int("min-spaces-after"),
                    conf.int("max-spaces-after"),
                    "too few spaces after comma",
                    "too many spaces after comma",
                ) {
                    out.push(p);
                }
            }
        }
        "document-start" => {
            if conf.bool("present") {
                if matches!(
                    prev.map(|p| &p.kind),
                    Some(TokenKind::StreamStart)
                        | Some(TokenKind::DocumentEnd)
                        | Some(TokenKind::Directive { .. })
                ) && !matches!(
                    token.kind,
                    TokenKind::DocumentStart | TokenKind::Directive { .. } | TokenKind::StreamEnd
                ) {
                    out.push((
                        token.start.line + 1,
                        1,
                        "missing document start \"---\"".to_string(),
                    ));
                }
            } else if matches!(token.kind, TokenKind::DocumentStart) {
                out.push((
                    token.start.line + 1,
                    token.start.column + 1,
                    "found forbidden document start \"---\"".to_string(),
                ));
            }
            let _ = ctx.document_start_seen;
        }
        "document-end" => {
            if conf.bool("present") {
                let is_stream_end = matches!(token.kind, TokenKind::StreamEnd);
                let is_start = matches!(token.kind, TokenKind::DocumentStart);
                let prev_is_end_or_stream_start = matches!(
                    prev.map(|p| &p.kind),
                    Some(TokenKind::DocumentEnd) | Some(TokenKind::StreamStart)
                );
                let prev_is_end_or_start = prev_is_end_or_stream_start
                    || matches!(prev.map(|p| &p.kind), Some(TokenKind::Directive { .. }));
                if is_stream_end && !prev_is_end_or_stream_start {
                    out.push((
                        token.start.line,
                        1,
                        "missing document end \"...\"".to_string(),
                    ));
                } else if is_start && !prev_is_end_or_start {
                    out.push((
                        token.start.line + 1,
                        1,
                        "missing document end \"...\"".to_string(),
                    ));
                }
            } else if matches!(token.kind, TokenKind::DocumentEnd) {
                out.push((
                    token.start.line + 1,
                    token.start.column + 1,
                    "found forbidden document end \"...\"".to_string(),
                ));
            }
        }
        "empty-values" => {
            let is_value = matches!(token.kind, TokenKind::Value);
            if conf.bool("forbid-in-block-mappings")
                && is_value
                && is_kind(next, |k| matches!(k, TokenKind::Key | TokenKind::BlockEnd))
            {
                out.push((
                    token.start.line + 1,
                    token.end.column + 1,
                    "empty value in block mapping".to_string(),
                ));
            }
            if conf.bool("forbid-in-flow-mappings")
                && is_value
                && is_kind(next, |k| {
                    matches!(k, TokenKind::FlowEntry | TokenKind::FlowMappingEnd)
                })
            {
                out.push((
                    token.start.line + 1,
                    token.end.column + 1,
                    "empty value in flow mapping".to_string(),
                ));
            }
            if conf.bool("forbid-in-block-sequences")
                && matches!(token.kind, TokenKind::BlockEntry)
                && is_kind(next, |k| {
                    matches!(
                        k,
                        TokenKind::Key | TokenKind::BlockEnd | TokenKind::BlockEntry
                    )
                })
            {
                out.push((
                    token.start.line + 1,
                    token.end.column + 1,
                    "empty value in block sequence".to_string(),
                ));
            }
        }
        "float-values" => {
            use once_cell::sync::Lazy;
            use regex::Regex;
            static NUMERAL: Lazy<Regex> =
                Lazy::new(|| Regex::new(r"^[-+]?(\.[0-9]+)([eE][-+]?[0-9]+)?\n?$").unwrap());
            static SCIENTIFIC: Lazy<Regex> = Lazy::new(|| {
                Regex::new(r"^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)\n?$").unwrap()
            });
            static INF: Lazy<Regex> =
                Lazy::new(|| Regex::new(r"^[-+]?(\.inf|\.Inf|\.INF)\n?$").unwrap());
            static NAN: Lazy<Regex> =
                Lazy::new(|| Regex::new(r"^(\.nan|\.NaN|\.NAN)\n?$").unwrap());
            if is_kind(prev, |k| matches!(k, TokenKind::Tag(..))) {
                return out;
            }
            if let TokenKind::Scalar {
                value, style: None, ..
            } = &token.kind
            {
                let mut add = |desc: String| {
                    out.push((token.start.line + 1, token.start.column + 1, desc))
                };
                if conf.bool("forbid-nan") && NAN.is_match(value) {
                    add(format!("forbidden not a number value \"{value}\""));
                }
                if conf.bool("forbid-inf") && INF.is_match(value) {
                    add(format!("forbidden infinite value \"{value}\""));
                }
                if conf.bool("forbid-scientific-notation") && SCIENTIFIC.is_match(value) {
                    add(format!("forbidden scientific notation \"{value}\""));
                }
                if conf.bool("require-numeral-before-decimal") && NUMERAL.is_match(value) {
                    add(format!("forbidden decimal missing 0 prefix \"{value}\""));
                }
            }
        }
        "key-ordering" => match &token.kind {
            TokenKind::BlockMappingStart | TokenKind::FlowMappingStart => {
                ctx.key_dup_stack.push(KeyDupParent {
                    is_map: true,
                    keys: vec![],
                })
            }
            TokenKind::BlockSequenceStart | TokenKind::FlowSequenceStart => {
                ctx.key_dup_stack.push(KeyDupParent {
                    is_map: false,
                    keys: vec![],
                })
            }
            TokenKind::BlockEnd | TokenKind::FlowMappingEnd | TokenKind::FlowSequenceEnd => {
                ctx.key_dup_stack.pop();
            }
            TokenKind::Key => {
                if let Some(Token {
                    kind: TokenKind::Scalar { value, .. },
                    start,
                    ..
                }) = next
                {
                    let ignored = match conf.get("ignored-keys") {
                        Some(Opt::List(l)) => l
                            .iter()
                            .any(|r| crate::jsonschema::re_search(r, value)),
                        _ => false,
                    };
                    if let Some(top) = ctx.key_dup_stack.last_mut() {
                        if top.is_map && !ignored {
                            // `strcoll` in the "C" locale: code point order
                            if top.keys.iter().any(|k| value.as_str() < k.as_str()) {
                                out.push((
                                    start.line + 1,
                                    start.column + 1,
                                    format!("wrong ordering of key \"{value}\" in mapping"),
                                ));
                            } else {
                                top.keys.push(value.clone());
                            }
                        }
                    }
                }
            }
            _ => {}
        },
        "hyphens" => {
            if matches!(token.kind, TokenKind::BlockEntry) {
                if let Some(p) = spaces_after(
                    token,
                    next,
                    -1,
                    conf.int("max-spaces-after"),
                    "",
                    "too many spaces after hyphen",
                ) {
                    out.push(p);
                }
            }
        }
        "indentation" => {
            if indentation_check(buf, conf, token, prev, next, nextnext, &mut ctx.indent, &mut out)
                .is_err()
            {
                out.push((
                    token.start.line + 1,
                    token.start.column + 1,
                    "cannot infer indentation: unexpected token".to_string(),
                ));
            }
        }
        "key-duplicates" => match &token.kind {
            TokenKind::BlockMappingStart | TokenKind::FlowMappingStart => {
                ctx.key_dup_stack.push(KeyDupParent {
                    is_map: true,
                    keys: vec![],
                })
            }
            TokenKind::BlockSequenceStart | TokenKind::FlowSequenceStart => {
                ctx.key_dup_stack.push(KeyDupParent {
                    is_map: false,
                    keys: vec![],
                })
            }
            TokenKind::BlockEnd | TokenKind::FlowMappingEnd | TokenKind::FlowSequenceEnd => {
                ctx.key_dup_stack.pop();
            }
            TokenKind::Key => {
                if let Some(Token {
                    kind: TokenKind::Scalar { value, .. },
                    start,
                    ..
                }) = next
                {
                    if let Some(top) = ctx.key_dup_stack.last_mut() {
                        if top.is_map {
                            if top.keys.contains(value)
                                && (value != "<<" || conf.bool("forbid-duplicated-merge-keys"))
                            {
                                out.push((
                                    start.line + 1,
                                    start.column + 1,
                                    format!("duplication of key \"{value}\" in mapping"),
                                ));
                            } else {
                                top.keys.push(value.clone());
                            }
                        }
                    }
                }
            }
            _ => {}
        },
        "octal-values" => {
            if is_kind(prev, |k| matches!(k, TokenKind::Tag(..))) {
                return out;
            }
            if let TokenKind::Scalar {
                value, style: None, ..
            } = &token.kind
            {
                let is_octal = |s: &str| !s.is_empty() && s.chars().all(|c| ('0'..='7').contains(&c));
                if conf.bool("forbid-implicit-octal")
                    && value.chars().all(|c| c.is_ascii_digit())
                    && value.len() > 1
                    && value.starts_with('0')
                    && is_octal(&value[1..])
                {
                    out.push((
                        token.start.line + 1,
                        token.end.column + 1,
                        format!("forbidden implicit octal value \"{value}\""),
                    ));
                }
                if conf.bool("forbid-explicit-octal")
                    && value.len() > 2
                    && value.starts_with("0o")
                    && is_octal(&value[2..])
                {
                    out.push((
                        token.start.line + 1,
                        token.end.column + 1,
                        format!("forbidden explicit octal value \"{value}\""),
                    ));
                }
            }
        }
        "truthy" => {
            if let TokenKind::Directive {
                name,
                value: Some(v),
            } = &token.kind
            {
                if name == "YAML" {
                    ctx.yaml_spec_version = Some(v.clone());
                }
            } else if matches!(token.kind, TokenKind::DocumentEnd) {
                ctx.yaml_spec_version = None;
                ctx.bad_truthy = None;
            }
            if is_kind(prev, |k| matches!(k, TokenKind::Tag(..))) {
                return out;
            }
            if !conf.bool("check-keys")
                && is_kind(prev, |k| matches!(k, TokenKind::Key))
                && matches!(token.kind, TokenKind::Scalar { .. })
            {
                return out;
            }
            if let TokenKind::Scalar {
                value, style: None, ..
            } = &token.kind
            {
                let allowed: Vec<String> = match conf.get("allowed-values") {
                    Some(Opt::List(l)) => l.clone(),
                    _ => vec!["true".into(), "false".into()],
                };
                if ctx.bad_truthy.is_none() {
                    let is_12 = ctx
                        .yaml_spec_version
                        .as_ref()
                        .map(|(a, b)| a == "1" && b == "2")
                        .unwrap_or(false);
                    let base: &[&str] = if is_12 { TRUTHY_1_2 } else { TRUTHY_1_1 };
                    ctx.bad_truthy = Some(
                        base.iter()
                            .filter(|v| !allowed.iter().any(|a| a == *v))
                            .map(|v| v.to_string())
                            .collect(),
                    );
                }
                if ctx.bad_truthy.as_ref().unwrap().contains(value) {
                    let mut sorted = allowed.clone();
                    sorted.sort();
                    out.push((
                        token.start.line + 1,
                        token.start.column + 1,
                        format!("truthy value should be one of [{}]", sorted.join(", ")),
                    ));
                }
            }
        }
        _ => {}
    }
    out
}

fn check_comment(
    id: &str,
    conf: &RuleConf,
    buf: &[char],
    comment: &Comment,
) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    if id == "comments-indentation" {
        if !comment.before_is_stream_start && comment.before_end.line + 1 == comment.line_no {
            return out;
        }
        let next_line_indent = comment.after_col;
        let mut prev_line_indent = if comment.before_is_stream_start {
            0
        } else {
            // indent of the line the token before starts in
            let mut start = comment.before_start.index.min(buf.len());
            while start > 0 && buf[start - 1] != '\n' {
                start -= 1;
            }
            let mut content = start;
            while at(buf, content) == ' ' {
                content += 1;
            }
            content - start
        };
        prev_line_indent = prev_line_indent.max(next_line_indent);
        if let Some((col, inline)) = comment.comment_before {
            if !inline {
                prev_line_indent = col - 1;
            }
        }
        if comment.column_no - 1 != prev_line_indent && comment.column_no - 1 != next_line_indent
        {
            out.push((
                comment.line_no,
                comment.column_no,
                "comment not indented like content".to_string(),
            ));
        }
        return out;
    }
    let min = conf.int("min-spaces-from-content");
    if min != -1
        && comment.is_inline(buf)
        && (comment.pointer as i64 - comment.before_end.index as i64) < min
    {
        out.push((
            comment.line_no,
            comment.column_no,
            format!("too few spaces before comment: expected {min}"),
        ));
    }
    if conf.bool("require-starting-space") {
        let mut text_start = comment.pointer + 1;
        while at(buf, text_start) == '#' && text_start < buf.len() {
            text_start += 1;
        }
        if text_start < buf.len() {
            if conf.bool("ignore-shebangs")
                && comment.line_no == 1
                && comment.column_no == 1
                && at(buf, text_start) == '!'
            {
                return out;
            } else if ![' ', '\n', '\r', '\0'].contains(&at(buf, text_start)) {
                let column = comment.column_no + text_start - comment.pointer;
                out.push((
                    comment.line_no,
                    column,
                    "missing starting space in comment".to_string(),
                ));
            }
        }
    }
    out
}

fn check_line(
    id: &str,
    conf: &RuleConf,
    text: &[char],
    line: &Line,
) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let len = text.len();
    match id {
        "line-length" => {
            let max = conf.int("max");
            let length = (line.end - line.start) as i64;
            if length > max {
                let allow_words = conf.bool("allow-non-breakable-words")
                    || conf.bool("allow-non-breakable-inline-mappings");
                if allow_words {
                    let mut start = line.start;
                    while start < line.end && text[start] == ' ' {
                        start += 1;
                    }
                    if start != line.end {
                        if text[start] == '#' {
                            while at(text, start) == '#' {
                                start += 1;
                            }
                            start += 1;
                        } else if text[start] == '-' {
                            start += 2;
                        }
                        let has_space = start < line.end
                            && text[start.min(line.end)..line.end].iter().any(|c| *c == ' ');
                        if !has_space {
                            return out;
                        }
                        if conf.bool("allow-non-breakable-inline-mappings") {
                            let content: String = text[line.start..line.end].iter().collect();
                            if inline_mapping_is_unbreakable(&content) {
                                return out;
                            }
                        }
                    }
                }
                out.push((
                    line.line_no,
                    max as usize + 1,
                    format!("line too long ({length} > {max} characters)"),
                ));
            }
        }
        "trailing-spaces" => {
            if line.end == 0 {
                return out;
            }
            let mut pos = line.end;
            while pos > line.start && " \t\n\r\x0b\x0c".contains(text[pos - 1]) {
                pos -= 1;
            }
            if pos != line.end && (text[pos] == ' ' || text[pos] == '\t') {
                out.push((
                    line.line_no,
                    pos - line.start + 1,
                    "trailing spaces".to_string(),
                ));
            }
        }
        "new-lines" => {
            let newline: &str = match conf.get("type") {
                Some(Opt::Str(s)) if s == "dos" => "\r\n",
                _ => "\n",
            };
            if line.start == 0 && len > line.end {
                let got: String = text[line.end..(line.end + newline.len()).min(len)]
                    .iter()
                    .collect();
                if got != newline {
                    let c = if newline == "\n" { "\\n" } else { "\\r\\n" };
                    out.push((
                        1,
                        line.end - line.start + 1,
                        format!("wrong new line character: expected {c}"),
                    ));
                }
            }
        }
        "new-line-at-end-of-file" => {
            if line.end == len && line.end > line.start {
                out.push((
                    line.line_no,
                    line.end - line.start + 1,
                    "no new line character at the end of file".to_string(),
                ));
            }
        }
        "empty-lines" => {
            if line.start == line.end && line.end < len {
                let slice = |a: usize, b: usize| -> String { text[a..b.min(len)].iter().collect() };
                if line.end + 2 <= len && slice(line.end, line.end + 2) == "\n\n" {
                    return out;
                } else if line.end + 4 <= len && slice(line.end, line.end + 4) == "\r\n\r\n" {
                    return out;
                }
                let mut blank_lines = 0i64;
                let mut start = line.start;
                while start >= 2 && slice(start - 2, start) == "\r\n" {
                    blank_lines += 1;
                    start -= 2;
                }
                while start >= 1 && text[start - 1] == '\n' {
                    blank_lines += 1;
                    start -= 1;
                }
                let mut max = conf.int("max");
                if start == 0 {
                    blank_lines += 1;
                    max = conf.int("max-start");
                }
                if (line.end == len - 1 && text[line.end] == '\n')
                    || (len >= 2 && line.end == len - 2 && slice(line.end, line.end + 2) == "\r\n")
                {
                    if line.end == 0 {
                        return out;
                    }
                    max = conf.int("max-end");
                }
                if blank_lines > max {
                    out.push((
                        line.line_no,
                        1,
                        format!("too many blank lines ({blank_lines} > {max})"),
                    ));
                }
            }
        }
        _ => {}
    }
    out
}

/// `check_inline_mapping` of the line-length rule.
fn inline_mapping_is_unbreakable(content: &str) -> bool {
    let mut s = Scanner::new(content);
    let chars: Vec<char> = content.chars().collect();
    loop {
        match s.get_token() {
            Ok(Some(t)) => {
                if matches!(t.kind, TokenKind::BlockMappingStart) {
                    loop {
                        match s.get_token() {
                            Ok(Some(t2)) => {
                                if matches!(t2.kind, TokenKind::Value) {
                                    if let Ok(Some(t3)) = s.get_token() {
                                        if matches!(t3.kind, TokenKind::Scalar { .. }) {
                                            return !chars[t3.start.column.min(chars.len())..]
                                                .iter()
                                                .any(|c| *c == ' ');
                                        }
                                    }
                                }
                            }
                            _ => return false,
                        }
                    }
                }
            }
            _ => return false,
        }
    }
}

fn directive_rules(comment: &str, prefix_len: usize) -> Vec<String> {
    let rest: String = comment.chars().skip(prefix_len).collect();
    rest.trim_end()
        .split(' ')
        .skip(1)
        .map(|item| item.chars().skip(5).collect())
        .collect()
}

/// Lint a YAML text. Returns the problems in the order yamllint yields them.
pub fn run(text: &str, conf: &YamlLintConfig, filepath: Option<&str>) -> Vec<Problem> {
    use once_cell::sync::Lazy;
    use regex::Regex;
    static DISABLE_FILE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^#\s*yamllint disable-file\s*\n?$").unwrap());
    static DISABLE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^# yamllint disable( rule:\S+)*\s*$").unwrap());
    static ENABLE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^# yamllint enable( rule:\S+)*\s*$").unwrap());
    static DISABLE_LINE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^# yamllint disable-line( rule:\S+)*\s*$").unwrap());

    let mut result = Vec::new();
    if let (Some(fp), Some(ig)) = (filepath, &conf.ignore) {
        if ig.match_file(fp) {
            return result;
        }
    }
    let chars: Vec<char> = text.chars().collect();
    let lines = line_generator(&chars);
    let first: String = chars[lines[0].start..lines[0].end].iter().collect();
    if DISABLE_FILE.is_match(&first) {
        return result;
    }
    // enabled rules, in yamllint order
    let enabled: Vec<(&'static str, &RuleConf)> = RULE_IDS
        .iter()
        .filter_map(|id| {
            let c = conf.rule(id)?;
            if !SUPPORTED.contains(id) {
                return None;
            }
            if let (Some(fp), Some(ig)) = (filepath, &c.ignore) {
                if ig.match_file(fp) {
                    return None;
                }
            }
            Some((*id, c))
        })
        .collect();
    let all_rule_ids: HashSet<&str> = enabled.iter().map(|(id, _)| *id).collect();

    // syntax error (parse only)
    let syntax_error: Option<Problem> = {
        let mut p = crate::yaml::parser::Parser::new(text);
        p.allow_duplicate_anchors = true;
        p.check_aliases = false;
        match p.parse_stream() {
            Ok(_) => None,
            Err(e) => Some(Problem {
                line: e.problem_mark.line + 1,
                column: e.problem_mark.column + 1,
                desc: format!(
                    "syntax error: {} (syntax)",
                    e.py_problem.as_deref().unwrap_or(&e.problem)
                ),
                rule: None,
                level: "error".into(),
            }),
        }
    };

    // tokens (the buffer of the scanner ends with a NUL character)
    let (tokens, _err) = crate::yaml::tokenize(text);
    let mut buf = chars.clone();
    buf.push('\0');

    // elements ordered by line
    let mut tok_elems: Vec<Elem> = Vec::new();
    for i in 0..tokens.len() {
        let curr = &tokens[i];
        let prev = if i > 0 { Some(&tokens[i - 1]) } else { None };
        let next = tokens.get(i + 1);
        let nextnext = tokens.get(i + 2);
        tok_elems.push(Elem::Token {
            line_no: curr.start.line + 1,
            curr,
            prev,
            next,
            nextnext,
        });
        for c in comments_between(&buf, curr, next) {
            tok_elems.push(Elem::Comment(c));
        }
    }
    let mut elems: Vec<Elem> = Vec::new();
    {
        let mut ti = tok_elems.into_iter().peekable();
        let mut li = lines.into_iter().peekable();
        loop {
            let t_line = ti.peek().map(|e| match e {
                Elem::Token { line_no, .. } => *line_no,
                Elem::Comment(c) => c.line_no,
                Elem::Line(l) => l.line_no,
            });
            let l_line = li.peek().map(|l| l.line_no);
            match (t_line, l_line) {
                (None, None) => break,
                (None, Some(_)) => elems.push(Elem::Line(li.next().unwrap())),
                (Some(t), Some(l)) if t > l => elems.push(Elem::Line(li.next().unwrap())),
                _ => elems.push(ti.next().unwrap()),
            }
        }
    }

    let mut ctxs: HashMap<&'static str, Context> = HashMap::new();
    let mut cache: Vec<Problem> = Vec::new();
    let mut disabled: HashSet<String> = HashSet::new();
    let mut disabled_for_line: HashSet<String> = HashSet::new();
    let mut disabled_for_next_line: HashSet<String> = HashSet::new();
    let mut cosmetic: Vec<Problem> = Vec::new();

    for elem in &elems {
        match elem {
            Elem::Token {
                curr,
                prev,
                next,
                nextnext,
                ..
            } => {
                for (id, rc) in enabled.iter().filter(|(id, _)| rule_type(id) == "token") {
                    let ctx = ctxs.entry(*id).or_default();
                    for (line, column, desc) in
                        check_token(id, rc, &buf, curr, *prev, *next, *nextnext, ctx)
                    {
                        cache.push(Problem {
                            line,
                            column,
                            desc,
                            rule: Some(*id),
                            level: rc.level.clone(),
                        });
                    }
                }
            }
            Elem::Comment(comment) => {
                for (id, rc) in enabled.iter().filter(|(id, _)| rule_type(id) == "comment") {
                    for (line, column, desc) in check_comment(id, rc, &buf, comment) {
                        cache.push(Problem {
                            line,
                            column,
                            desc,
                            rule: Some(*id),
                            level: rc.level.clone(),
                        });
                    }
                }
                let text = comment.text(&buf);
                if DISABLE.is_match(&text) {
                    let rules = directive_rules(&text, 18);
                    if rules.is_empty() {
                        disabled = all_rule_ids.iter().map(|s| s.to_string()).collect();
                    } else {
                        for id in rules {
                            if all_rule_ids.contains(id.as_str()) {
                                disabled.insert(id);
                            }
                        }
                    }
                } else if ENABLE.is_match(&text) {
                    let rules = directive_rules(&text, 17);
                    if rules.is_empty() {
                        disabled.clear();
                    } else {
                        for id in rules {
                            disabled.remove(&id);
                        }
                    }
                }
                if DISABLE_LINE.is_match(&text) {
                    let rules = directive_rules(&text, 23);
                    let target = if comment.is_inline(&buf) {
                        &mut disabled_for_line
                    } else {
                        &mut disabled_for_next_line
                    };
                    if rules.is_empty() {
                        *target = all_rule_ids.iter().map(|s| s.to_string()).collect();
                    } else {
                        for id in rules {
                            if all_rule_ids.contains(id.as_str()) {
                                target.insert(id);
                            }
                        }
                    }
                }
            }
            Elem::Line(line) => {
                for (id, rc) in enabled.iter().filter(|(id, _)| rule_type(id) == "line") {
                    for (l, column, desc) in check_line(id, rc, &chars, line) {
                        cache.push(Problem {
                            line: l,
                            column,
                            desc,
                            rule: Some(*id),
                            level: rc.level.clone(),
                        });
                    }
                }
                for p in cache.drain(..) {
                    let r = p.rule.unwrap_or("");
                    if !(disabled_for_line.contains(r) || disabled.contains(r)) {
                        cosmetic.push(p);
                    }
                }
                disabled_for_line = std::mem::take(&mut disabled_for_next_line);
            }
        }
    }

    let mut syntax_error = syntax_error;
    for problem in cosmetic {
        if let Some(se) = &syntax_error {
            if se.line <= problem.line && se.column <= problem.column {
                result.push(syntax_error.take().unwrap());
                continue;
            }
        }
        result.push(problem);
    }
    if let Some(se) = syntax_error {
        result.push(se);
    }
    result
}
