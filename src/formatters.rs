//! Output formats for matches.

use crate::errors::MatchError;
use crate::pyutil;
use serde_json::{json, Map as JMap, Value as J};
use sha2::{Digest, Sha256};

/// `json.dumps(value)` of Python: `", "` and `": "` separators, ASCII only.
pub fn py_json_dumps(v: &J) -> String {
    fn esc(s: &str, out: &mut String) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\x08' => out.push_str("\\b"),
                '\x0c' => out.push_str("\\f"),
                c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                    let mut b = [0u16; 2];
                    for u in c.encode_utf16(&mut b) {
                        out.push_str(&format!("\\u{u:04x}"));
                    }
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
    fn go(v: &J, out: &mut String) {
        match v {
            J::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    go(x, out);
                }
                out.push(']');
            }
            J::Object(o) => {
                out.push('{');
                for (i, (k, x)) in o.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    esc(k, out);
                    out.push_str(": ");
                    go(x, out);
                }
                out.push('}');
            }
            J::String(s) => esc(s, out),
            J::Number(n) => {
                if n.is_f64() {
                    out.push_str(&crate::yaml::value::py_float_repr(n.as_f64().unwrap()));
                } else {
                    out.push_str(&n.to_string());
                }
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    go(v, &mut out);
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Default,
    Quiet,
    Pep8,
    Codeclimate,
    Sarif,
}

pub fn choose_format(format: Option<&str>) -> Format {
    match format {
        Some("quiet") => Format::Quiet,
        Some("pep8") => Format::Pep8,
        Some("json") | Some("codeclimate") => Format::Codeclimate,
        Some("sarif") => Format::Sarif,
        _ => Format::Default,
    }
}

pub struct Formatter {
    /// Reference directory for relative paths (`None`: show paths as they are).
    pub base_dir: Option<String>,
    pub warn_list: Vec<String>,
    pub quiet: bool,
}

impl Formatter {
    pub fn new(base_dir: &str, display_relative_path: bool, warn_list: &[String], quiet: bool) -> Formatter {
        Formatter {
            base_dir: if display_relative_path && !base_dir.is_empty() {
                Some(pyutil::abspath(base_dir))
            } else {
                None
            },
            warn_list: warn_list.to_vec(),
            quiet,
        }
    }

    pub fn format_path(&self, path: &str) -> String {
        let Some(base) = &self.base_dir else {
            return path.to_string();
        };
        if path.is_empty() {
            return path.to_string();
        }
        let rel = pyutil::relpath(path, base);
        if rel.starts_with("..") {
            return path.to_string();
        }
        rel
    }

    fn level(&self, m: &MatchError) -> &'static str {
        m.level_of(&self.warn_list)
    }

    pub fn apply(&self, format: Format, m: &MatchError) -> String {
        let level = self.level(m);
        let path = self.format_path(&m.filename);
        match format {
            Format::Quiet => format!(
                "[{level}]{}[/] [repr.path]{path}[/]:{}",
                m.rule.id(),
                m.position()
            ),
            Format::Pep8 => {
                let mut result = format!(
                    "[repr.path]{path}[/][dim]:{}:[/] [{level}][bold]{}[/]{}[/]",
                    m.position(),
                    m.tag,
                    if self.quiet {
                        String::new()
                    } else {
                        format!(": {}", m.message)
                    }
                );
                if level != "error" {
                    result.push_str(&format!(" [dim][{level}]({level})[/][/]"));
                }
                result
            }
            _ => {
                let mut result = format!(
                    "[{level}][link={}]{}[/link][dim]:[/] [{level}]{}[/]",
                    m.rule.url(),
                    m.tag,
                    m.message
                );
                if level != "error" {
                    result.push_str(&format!(" [dim][{level}]({level})[/]"));
                }
                if m.ignored {
                    result.push_str(" [dim]# ignored[/]");
                }
                result.push_str(&format!("\n[repr.path]{path}[/]:{}", m.position()));
                if !m.details.is_empty() {
                    result.push_str(&format!(" [dim]{}[/]", m.details));
                }
                result.push('\n');
                result
            }
        }
    }

    /// GitHub Actions annotation line.
    pub fn annotation(&self, m: &MatchError) -> String {
        let col = match m.column {
            Some(c) if c != 0 => format!(",col={c}"),
            _ => String::new(),
        };
        format!(
            "::{} file={},line={}{col},severity={},title={}::{}",
            self.level(m),
            self.format_path(&m.filename),
            m.lineno,
            m.severity(),
            m.tag,
            m.message
        )
    }

    pub fn codeclimate(&self, matches: &[MatchError]) -> String {
        let mut result = Vec::new();
        for m in matches {
            let mut issue = JMap::new();
            issue.insert("type".into(), json!("issue"));
            issue.insert(
                "check_name".into(),
                json!(if m.tag.is_empty() { m.rule.id() } else { &m.tag }),
            );
            issue.insert("categories".into(), json!(m.rule.tags()));
            let url = m.rule.url();
            if !url.is_empty() {
                issue.insert("url".into(), json!(url));
            }
            issue.insert(
                "severity".into(),
                json!(if self.level(m) == "warning" { "minor" } else { "major" }),
            );
            issue.insert("description".into(), json!(m.message));
            let digest = Sha256::digest(m.repr().as_bytes());
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            issue.insert("fingerprint".into(), json!(hex));
            let mut location = JMap::new();
            location.insert("path".into(), json!(self.format_path(&m.filename)));
            match m.column {
                Some(c) if c != 0 => {
                    location.insert(
                        "positions".into(),
                        json!({"begin": {"line": m.lineno, "column": c}}),
                    );
                }
                _ => {
                    location.insert("lines".into(), json!({"begin": m.lineno}));
                }
            }
            issue.insert("location".into(), J::Object(location));
            if !m.details.is_empty() {
                issue.insert("content".into(), json!({"body": m.details}));
            }
            result.push(J::Object(issue));
        }
        py_json_dumps(&J::Array(result))
    }

    pub fn sarif(&self, matches: &[MatchError]) -> String {
        let base = self
            .base_dir
            .clone()
            .unwrap_or_else(|| pyutil::path_str(&pyutil::cwd()));
        let mut root_path = format!("file://{}", percent_encode_path(&base));
        if !root_path.ends_with('/') {
            root_path.push('/');
        }
        let mut rule_tags: Vec<String> = Vec::new();
        let mut rules: Vec<J> = Vec::new();
        let mut results: Vec<J> = Vec::new();
        for m in matches {
            if !rule_tags.contains(&m.tag) {
                rule_tags.push(m.tag.clone());
                let level = match m.severity() {
                    "VERY_HIGH" | "HIGH" => "error",
                    "MEDIUM" | "LOW" | "VERY_LOW" => "warning",
                    "INFO" => "note",
                    _ => "none",
                };
                let mut r = JMap::new();
                r.insert("id".into(), json!(m.tag));
                r.insert("name".into(), json!(m.tag));
                r.insert("shortDescription".into(), json!({"text": m.message}));
                r.insert("defaultConfiguration".into(), json!({"level": level}));
                r.insert("help".into(), json!({"text": m.rule.description()}));
                r.insert("helpUri".into(), json!(m.rule.url()));
                r.insert("properties".into(), json!({"tags": m.rule.tags()}));
                rules.push(J::Object(r));
            }
            let mut region = JMap::new();
            region.insert("startLine".into(), json!(m.lineno));
            if let Some(c) = m.column.filter(|c| *c != 0) {
                region.insert("startColumn".into(), json!(c));
            }
            let mut artifact = JMap::new();
            artifact.insert("uri".into(), json!(self.format_path(&m.filename)));
            artifact.insert("uriBaseId".into(), json!("SRCROOT"));
            let mut physical = JMap::new();
            physical.insert("artifactLocation".into(), J::Object(artifact));
            physical.insert("region".into(), J::Object(region));
            let mut res = JMap::new();
            res.insert("ruleId".into(), json!(m.tag));
            res.insert("level".into(), json!(self.level(m)));
            res.insert(
                "message".into(),
                json!({"text": if m.details.is_empty() { &m.message } else { &m.details }}),
            );
            res.insert(
                "locations".into(),
                json!([{"physicalLocation": J::Object(physical)}]),
            );
            results.push(J::Object(res));
        }
        let mut driver = JMap::new();
        driver.insert("name".into(), json!("ansible-lint"));
        driver.insert("version".into(), json!(crate::config::VERSION));
        driver.insert(
            "informationUri".into(),
            json!("https://github.com/ansible/ansible-lint"),
        );
        driver.insert("rules".into(), J::Array(rules));
        let mut run = JMap::new();
        run.insert("tool".into(), json!({"driver": J::Object(driver)}));
        run.insert("columnKind".into(), json!("utf16CodeUnits"));
        run.insert("results".into(), J::Array(results));
        run.insert(
            "originalUriBaseIds".into(),
            json!({"SRCROOT": {"uri": root_path}}),
        );
        let mut report = JMap::new();
        report.insert(
            "$schema".into(),
            json!("https://schemastore.azurewebsites.net/schemas/json/sarif-2.1.0-rtm.5.json"),
        );
        report.insert("version".into(), json!("2.1.0"));
        report.insert("runs".into(), J::Array(vec![J::Object(run)]));
        py_json_dumps(&J::Object(report))
    }
}

/// Percent-encode a path like Python `Path.as_uri()`.
fn percent_encode_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || "_.-~/".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
