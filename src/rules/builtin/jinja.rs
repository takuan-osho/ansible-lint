//! `jinja` rule: invalid templates and template spacing.
//!
//! Template evaluation and the Jinja2 lexer run in the Python helper
//! (they need ansible-core and jinja2). The spacing rules themselves are
//! native: see `pyfmt`.

use super::helpers::rule_meta;
use crate::errors::{MatchError, TransformMeta};
use crate::file_utils::Lintable;
use crate::pyfmt::blacken;
use crate::rules::{default_matchyaml, Ctx, Rule, TaskMatch};
use crate::runner::has_jinja;
use crate::utils::{nested_items_path, PathKey, Task};
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use serde_json::{json, Value as J};
use std::sync::{Arc, Mutex};

/// Filters that were replaced by a stand-in while evaluating templates.
pub static MOCKED_FILTERS: Lazy<Mutex<Vec<String>>> = Lazy::new(|| Mutex::new(Vec::new()));

const KEYWORDS_WITH_IMPLICIT_TEMPLATE: &[&str] = &["changed_when", "failed_when", "until", "when"];

#[derive(Debug, Clone)]
struct Token {
    lineno: i64,
    token_type: String,
    value: String,
}

fn cook(value: &str, implicit: bool) -> String {
    if !implicit {
        return value.to_string();
    }
    if value.starts_with("{{") && value.ends_with("}}") {
        return value.to_string();
    }
    format!("{{{{ {value} }}}}")
}

fn uncook(value: &str, implicit: bool) -> String {
    if !implicit {
        return value.to_string();
    }
    let chars: Vec<char> = value.chars().collect();
    if chars.len() < 6 {
        return String::new();
    }
    chars[3..chars.len() - 3].iter().collect()
}

enum ProcessError {
    /// The expression cannot be formatted: leave the template unchanged.
    Skip,
}

fn format_expression(expr_str: &str, last_is_whitespace: bool) -> Result<String, ProcessError> {
    if expr_str.contains('\n') {
        return Err(ProcessError::Skip);
    }
    let stripped = expr_str.trim_start();
    let leading = " ".repeat(expr_str.chars().count() - stripped.chars().count());
    let mut out = format!(
        "{leading}{}",
        blacken(stripped).map_err(|_| ProcessError::Skip)?
    );
    if !last_is_whitespace && !out.starts_with(' ') {
        out.insert(0, ' ');
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    Ok(out)
}

fn process_jinja_tokens(lexed: &[Token]) -> Result<Vec<Token>, ProcessError> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut expr_str: Option<String> = None;
    let mut expr_type: Option<String> = None;
    let mut verb_skipped = true;
    let mut lineno = 1;
    for token in lexed {
        let is_verb = expr_type
            .as_deref()
            .map(|t| t.starts_with("{%"))
            .unwrap_or(false)
            && (token.token_type == "name" || token.token_type == "whitespace")
            && !verb_skipped;
        if is_verb {
            tokens.push(token.clone());
            if token.token_type != "whitespace" {
                verb_skipped = true;
            }
        } else if ["variable_begin", "comment_begin", "block_begin"]
            .contains(&token.token_type.as_str())
        {
            tokens.push(token.clone());
            expr_type = Some(token.value.clone());
            expr_str = Some(String::new());
            verb_skipped = false;
        } else if ["variable_end", "comment_end", "block_end"].contains(&token.token_type.as_str())
            && expr_str.is_some()
        {
            let last_ws = tokens
                .last()
                .map(|t| t.token_type == "whitespace")
                .unwrap_or(false);
            let formatted = format_expression(expr_str.as_deref().unwrap(), last_ws)?;
            tokens.push(Token {
                lineno,
                token_type: "data".into(),
                value: formatted,
            });
            tokens.push(token.clone());
            expr_str = None;
            expr_type = None;
        } else if let Some(s) = expr_str.as_mut() {
            s.push_str(&token.value);
        } else {
            tokens.push(token.clone());
        }
        lineno = token.lineno;
    }
    Ok(tokens)
}

fn unlex(tokens: &[Token], original_line_ending: Option<&str>) -> String {
    let mut result = String::new();
    let mut last_lineno = 1;
    let mut last_value = String::new();
    for t in tokens {
        if t.lineno > last_lineno && !last_value.contains('\n') {
            result.push('\n');
        }
        result.push_str(&t.value);
        last_lineno = t.lineno;
        last_value = t.value.clone();
    }
    match original_line_ending {
        Some(le) if le != "\n" => result.replace('\n', le),
        _ => result,
    }
}

fn is_block_indent_only_change(original: &str, reformatted: &str) -> bool {
    static RE: Lazy<fancy_regex::Regex> =
        Lazy::new(|| fancy_regex::Regex::new(r"(?m)^[ \t]+(?=\{%)").unwrap());
    RE.replace_all(original, "") == RE.replace_all(reformatted, "")
}

/// One string to check: the value, the key it belongs to, and the helper's
/// answer.
struct Lexed {
    tokens: Option<Vec<Token>>,
    lex_error: Option<String>,
}

pub struct JinjaRule;

impl JinjaRule {
    fn is_implicit(key: &PathKey, file: &Lintable) -> bool {
        // The original compares the kind with "task", which no file has, so
        // only playbooks get implicit templates (kept for compatibility).
        matches!(key, PathKey::Key(k) if KEYWORDS_WITH_IMPLICIT_TEMPLATE.contains(&k.as_str()))
            && (file.kind == "playbook" || file.kind == "task")
    }

    /// (reformatted text, details, tag)
    fn check_whitespace(
        &self,
        text: &str,
        implicit: bool,
        lexed: Option<&Lexed>,
        ctx: &Ctx,
    ) -> (String, String, &'static str) {
        let original_line_ending = if text.contains("\r\n") { Some("\r\n") } else { None };
        let cooked = cook(text, implicit);
        if !has_jinja(&cooked) {
            return (cooked, String::new(), "spacing");
        }
        let Some(lexed) = lexed else {
            return (text.to_string(), String::new(), "spacing");
        };
        if let Some(e) = &lexed.lex_error {
            return (String::new(), e.clone(), "invalid");
        }
        let Some(raw_tokens) = &lexed.tokens else {
            return (text.to_string(), String::new(), "spacing");
        };
        let tokens = match process_jinja_tokens(raw_tokens) {
            Ok(t) => t,
            Err(ProcessError::Skip) => return (text.to_string(), String::new(), "spacing"),
        };
        let reformatted = unlex(&tokens, original_line_ending);
        let failed = reformatted != cooked;
        if failed {
            // a rewrite must not turn a valid template into an invalid one
            let ok = ctx
                .ansible
                .helper_request(&json!({"op": "jinja_parse", "texts": [reformatted, cooked]}))
                .ok()
                .and_then(|v| {
                    let a = v["ok"][0].as_bool()?;
                    let b = v["ok"][1].as_bool()?;
                    Some((a, b))
                });
            if let Some((reformatted_ok, original_ok)) = ok {
                if !reformatted_ok && original_ok {
                    return (text.to_string(), String::new(), "spacing");
                }
            }
            if is_block_indent_only_change(&cooked, &reformatted) {
                return (text.to_string(), String::new(), "spacing");
            }
        }
        let reformatted = uncook(&reformatted, implicit);
        let details = if failed {
            format!("Jinja2 template rewrite recommendation: `{reformatted}`.")
        } else {
            String::new()
        };
        (reformatted, details, "spacing")
    }

    fn msg(tag: &str, value: &str, reformatted: &str) -> String {
        if tag == "invalid" {
            format!("Syntax error in jinja2 template: {value}")
        } else {
            format!("Jinja2 spacing could be improved: {value} -> {reformatted}")
        }
    }

    fn parse_results(v: &J) -> Vec<(Option<String>, bool, Option<String>, Lexed)> {
        let mut out = Vec::new();
        if let Some(mocked) = v["mocked_filters"].as_array() {
            let mut m = MOCKED_FILTERS.lock().unwrap();
            for f in mocked.iter().filter_map(|x| x.as_str()) {
                if !m.iter().any(|x| x == f) {
                    m.push(f.to_string());
                }
            }
        }
        for r in v["results"].as_array().cloned().unwrap_or_default() {
            let tokens = r["tokens"].as_array().map(|ts| {
                ts.iter()
                    .map(|t| Token {
                        lineno: t[0].as_i64().unwrap_or(1),
                        token_type: t[1].as_str().unwrap_or("").to_string(),
                        value: t[2].as_str().unwrap_or("").to_string(),
                    })
                    .collect()
            });
            out.push((
                r["invalid"].as_str().map(String::from),
                r["skip"].as_bool().unwrap_or(false),
                r["error"].as_str().map(String::from),
                Lexed {
                    tokens,
                    lex_error: r["lex_error"].as_str().map(String::from),
                },
            ));
        }
        out
    }
}

/// The variables of a task for the helper. `!unsafe` strings are marked so
/// that the helper does not trust them as templates.
fn vars_to_json(n: &Node) -> J {
    if n.unsafe_tag {
        if let Some(s) = n.as_str() {
            return json!({ "__ansible_unsafe__": s });
        }
    }
    match &n.v {
        Value::Map(m) => {
            let mut out = serde_json::Map::new();
            for (k, v) in &m.items {
                out.insert(k.py_str(), vars_to_json(v));
            }
            J::Object(out)
        }
        Value::Seq(items) => J::Array(items.iter().map(vars_to_json).collect()),
        _ => n.to_json(),
    }
}

fn possibly_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%") || s.contains("{#") || s.starts_with("#jinja2:")
}

fn path_strings(path: &[PathKey], key: &PathKey) -> Vec<String> {
    path.iter()
        .chain(std::iter::once(key))
        .map(|p| match p {
            PathKey::Key(k) => k.clone(),
            PathKey::Index(i) => i.to_string(),
        })
        .collect()
}

impl Rule for JinjaRule {
    rule_meta!(
        "JinjaRule",
        "jinja",
        "Rule that looks inside jinja2 templates.",
        "",
        "LOW",
        ["formatting"],
        "6.5.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            ("jinja[invalid]".into(), "Invalid jinja2 syntax".into()),
            (
                "jinja[spacing]".into(),
                "Jinja2 spacing could be improved".into(),
            ),
        ]
    }
    fn has_transform(&self) -> bool {
        true
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let mut result = Vec::new();
        let items: Vec<(PathKey, &Node, Vec<PathKey>)> = nested_items_path(
            &task.normalized,
            &["block", "ansible.builtin.block", "ansible.legacy.block"],
        )
        .into_iter()
        .filter(|(_, v, _, _)| v.is_str())
        .map(|(k, v, p, _)| (k, v, p))
        .collect();
        // one helper request for all strings of the task that need it
        let mut request_items = Vec::new();
        let mut index_of: Vec<Option<usize>> = Vec::new();
        for (key, v, _) in &items {
            let s = v.as_str().unwrap_or("");
            let implicit = Self::is_implicit(key, file);
            let cooked = cook(s, implicit);
            let needs_check = possibly_template(s);
            let needs_lex = has_jinja(&cooked);
            if needs_check || needs_lex {
                index_of.push(Some(request_items.len()));
                request_items.push(json!({
                    "value": s,
                    "check": needs_check,
                    "lex": if needs_lex { J::String(cooked) } else { J::Null },
                }));
            } else {
                index_of.push(None);
            }
        }
        let replies = if request_items.is_empty() {
            Vec::new()
        } else {
            // the raw task keeps the `!unsafe` marks
            let variables = task
                .raw
                .get("vars")
                .filter(|v| v.is_map())
                .or_else(|| task.get("vars"))
                .map(vars_to_json)
                .unwrap_or_else(|| json!({}));
            let basedir = file
                .path
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            match ctx.ansible.helper_request(&json!({
                "op": "jinja",
                "basedir": basedir,
                "variables": variables,
                "nodeps": crate::config::nodeps(),
                "items": request_items,
            })) {
                Ok(v) => Self::parse_results(&v),
                Err(e) => {
                    ctx.raise(e);
                    return TaskMatch::None;
                }
            }
        };
        for (i, (key, v, path)) in items.iter().enumerate() {
            let s = v.as_str().unwrap_or("");
            let implicit = Self::is_implicit(key, file);
            let reply = index_of[i].and_then(|j| replies.get(j));
            if let Some((invalid, skip, error, _)) = reply {
                if let Some(e) = error {
                    ctx.raise(e.clone());
                    return TaskMatch::None;
                }
                if *skip {
                    continue;
                }
                if let Some(message) = invalid {
                    result.push(
                        ctx.m(file)
                            .msg(message.clone())
                            .data(v)
                            .tag("jinja[invalid]")
                            .build(),
                    );
                    continue;
                }
            }
            let (reformatted, details, tag) =
                self.check_whitespace(s, implicit, reply.map(|r| &r.3), ctx);
            if reformatted != s {
                result.push(
                    ctx.m(file)
                        .msg(Self::msg(tag, s, &reformatted))
                        .data(v)
                        .details(details)
                        .tag(format!("jinja[{tag}]"))
                        .meta(TransformMeta::JinjaSpacing {
                            key: path_strings(path, key),
                            tokens: s.to_string(),
                            expected: reformatted.clone(),
                        })
                        .build(),
                );
            }
        }
        if result.is_empty() {
            TaskMatch::None
        } else {
            TaskMatch::Many(result)
        }
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "vars" {
            return default_matchyaml(self, file, ctx);
        }
        let mut results = Vec::new();
        // `parse_yaml_from_file`: a vault file is decrypted here
        let data = match crate::vault::load_yaml_file(&file.path) {
            Ok(Some(d)) => Arc::new(d),
            Ok(None) => match file.data() {
                Some(d) => d,
                None => return results,
            },
            Err(e) => {
                ctx.raise(e);
                return results;
            }
        };
        if !matches!(data.v, Value::Map(_)) {
            return results;
        }
        let items: Vec<(PathKey, &Node)> = nested_items_path(&data, &[])
            .into_iter()
            .filter(|(_, v, _, _)| v.is_str())
            .map(|(k, v, _, _)| (k, v))
            .collect();
        let mut request_items = Vec::new();
        let mut index_of: Vec<Option<usize>> = Vec::new();
        for (_, v) in &items {
            let s = v.as_str().unwrap_or("");
            if has_jinja(s) {
                index_of.push(Some(request_items.len()));
                request_items.push(json!({"value": s, "check": false, "lex": s}));
            } else {
                index_of.push(None);
            }
        }
        if request_items.is_empty() {
            return results;
        }
        let replies = match ctx.ansible.helper_request(&json!({
            "op": "jinja",
            "basedir": "",
            "variables": {},
            "nodeps": false,
            "items": request_items,
        })) {
            Ok(v) => Self::parse_results(&v),
            Err(e) => {
                ctx.raise(e);
                return results;
            }
        };
        for (i, (_, v)) in items.iter().enumerate() {
            let s = v.as_str().unwrap_or("");
            let reply = index_of[i].and_then(|j| replies.get(j));
            let (reformatted, details, tag) =
                self.check_whitespace(s, false, reply.map(|r| &r.3), ctx);
            if reformatted != s {
                results.push(
                    ctx.m(file)
                        .msg(Self::msg(tag, s, &reformatted))
                        .data(v)
                        .details(details)
                        .tag(format!("jinja[{tag}]"))
                        .build(),
                );
            }
        }
        results
    }
}
