//! Skips from `# noqa` comments.
//!
//! The original walks the comments that ruamel.yaml attached to each node.
//! This port gets the same result from the token stream: a comment block
//! belongs to the mapping that contains the token before it.

use crate::config::{normalize_tag, NESTED_TASK_KEYS, PLAYBOOK_TASK_KEYWORDS, RENAMED_TAGS};
use crate::yaml::comments::{comment_blocks, CommentBlock};
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

static NOQA_COMMENT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*# noqa(?:[\s:]|$)").unwrap());
static NOQA_COMMENT_LINE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\s*# noqa(?:[\s:].*)?$").unwrap());

/// An outdated tag found in a `# noqa` comment.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutdatedTag {
    pub old: String,
    pub new: String,
}

/// Tags listed after `# noqa` on a line. Outdated names are replaced, and
/// reported through `outdated`.
pub fn get_rule_skips_from_line(line: &str, outdated: &mut Vec<OutdatedTag>) -> Vec<String> {
    let noqa_text = match line.find("# noqa") {
        Some(i) => &line[i + 6..],
        None => "",
    };
    let mut result = Vec::new();
    for v in noqa_text
        .trim_start_matches(|c| c == ' ' || c == ':')
        .split_whitespace()
    {
        if let Some((_, new)) = RENAMED_TAGS.iter().find(|(old, _)| *old == v) {
            outdated.push(OutdatedTag {
                old: v.to_string(),
                new: new.to_string(),
            });
            result.push(new.to_string());
        } else {
            result.push(v.to_string());
        }
    }
    result
}

/// A warning about an outdated tag: (old tag) -> list of (file key, line).
/// The runner turns the first occurrence of each old tag into a match.
pub static OUTDATED_TAG_WARNINGS: Lazy<Mutex<HashMap<String, Vec<(String, usize, String)>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn block_skip_tags(block: &CommentBlock, sink: &mut Vec<OutdatedTag>) -> Vec<String> {
    // Each comment line is looked at separately.
    let mut out = Vec::new();
    for c in &block.comments {
        out.extend(get_rule_skips_from_line(&c.text, sink));
    }
    out.into_iter().map(|t| normalize_tag(&t)).collect()
}

struct Skips {
    blocks: Vec<CommentBlock>,
}

impl Skips {
    /// Tags of all attached comment blocks whose owner token is in `span`.
    fn tags_in(&self, span: (usize, usize)) -> Vec<String> {
        let mut sink = Vec::new();
        let mut out = Vec::new();
        for b in &self.blocks {
            if let Some(owner) = b.owner_index {
                if owner >= span.0 && owner < span.1 {
                    out.extend(block_skip_tags(b, &mut sink));
                }
            }
        }
        out
    }

    fn all_tags(&self) -> Vec<String> {
        let mut sink = Vec::new();
        let mut out = Vec::new();
        for b in &self.blocks {
            if b.owner_index.is_some() {
                out.extend(block_skip_tags(b, &mut sink));
            }
        }
        out
    }
}

fn is_nested_task(task: &Node) -> bool {
    match task.as_map() {
        Some(m) => NESTED_TASK_KEYS.iter().any(|k| m.contains_key(k)),
        None => false,
    }
}

fn apply_to_task(task: &mut Node, skips: &Skips) {
    if !task.is_map() {
        return;
    }
    if is_nested_task(task) {
        for k in NESTED_TASK_KEYS {
            if let Some(sub) = task.as_map_mut().and_then(|m| m.get_mut(k)) {
                if let Some(items) = sub.as_seq_mut() {
                    for st in items.iter_mut() {
                        apply_to_task(st, skips);
                    }
                }
            }
        }
    }
    if let Some(m) = task.as_map_mut() {
        if let Some(span) = m.span {
            m.skipped_rules = skips.tags_in(span);
        }
    }
}

/// Attach skipped rules to the data and return the line skips.
pub fn append_skipped_rules(
    data: &mut Node,
    content: &str,
    kind: &str,
) -> HashMap<usize, HashSet<String>> {
    let (tokens, err) = crate::yaml::tokenize(content);
    let mut line_skips: BTreeMap<usize, HashSet<String>> = BTreeMap::new();
    if err.is_some() {
        return HashMap::new();
    }
    let ndocs = tokens
        .iter()
        .filter(|t| matches!(t.kind, crate::yaml::TokenKind::DocumentStart))
        .count();
    let blocks = comment_blocks(content, &tokens);
    let mut outdated = Vec::new();
    let multi_doc = ndocs > 1;
    if !multi_doc {
        for b in &blocks {
            // A block is one comment token in the original: only its start
            // can register a line skip.
            let mut value = String::new();
            for (i, c) in b.comments.iter().enumerate() {
                if i > 0 {
                    value.push('\n');
                }
                value.push_str(&c.text);
            }
            if NOQA_COMMENT_RE.is_match(&value) {
                let line = b.comments[0].line;
                let tags = get_rule_skips_from_line(value.trim(), &mut outdated);
                line_skips.entry(line).or_default().extend(tags);
            }
        }
    }
    // A line with only a noqa comment also applies to the next non-empty line.
    let lines: Vec<&str> = content.lines().collect();
    let keys: Vec<usize> = line_skips.keys().copied().collect();
    for line_no in keys {
        let Some(text) = lines.get(line_no - 1) else { continue };
        if NOQA_COMMENT_LINE_RE.is_match(text) {
            let mut next = line_no;
            while next < lines.len() && lines[next].trim().is_empty() {
                next += 1;
            }
            if next >= lines.len() {
                continue;
            }
            let tags = line_skips[&line_no].clone();
            line_skips.entry(next + 1).or_default().extend(tags);
        }
    }
    if !outdated.is_empty() {
        // Remember where outdated tags were seen (reported once per tag).
        let mut w = OUTDATED_TAG_WARNINGS.lock().unwrap();
        for b in &blocks {
            for c in &b.comments {
                let mut sink = Vec::new();
                get_rule_skips_from_line(&c.text, &mut sink);
                for o in sink {
                    w.entry(o.old.clone()).or_default().push((
                        data.as_map()
                            .and_then(|m| m.file.as_deref())
                            .or_else(|| {
                                data.as_seq()
                                    .and_then(|s| s.iter().find_map(|n| n.as_map()))
                                    .and_then(|m| m.file.as_deref())
                            })
                            .unwrap_or("")
                            .to_string(),
                        c.line,
                        o.new.clone(),
                    ));
                }
            }
        }
    }

    let skips = Skips {
        blocks: if multi_doc { Vec::new() } else { blocks },
    };
    match kind {
        "yaml" | "requirements" | "vars" | "meta" | "reno" | "test-meta" | "galaxy" => {
            let all = skips.all_tags();
            match &mut data.v {
                Value::Map(m) => m.skipped_rules = all,
                Value::Seq(items) => {
                    if !all.is_empty() {
                        if let Some(Value::Map(m)) = items.first_mut().map(|n| &mut n.v) {
                            m.skipped_rules = all;
                        }
                    }
                }
                _ => {}
            }
        }
        "tasks" | "handlers" => {
            if let Some(items) = data.as_seq_mut() {
                for task in items.iter_mut() {
                    apply_to_task(task, &skips);
                }
            }
        }
        "playbook" => {
            // Every play must be a mapping, or nothing is done (the original
            // gives up on an attribute error).
            let ok = data
                .as_seq()
                .map(|plays| {
                    plays.iter().all(|p| {
                        p.is_map()
                            && PLAYBOOK_TASK_KEYWORDS.iter().all(|k| match p.get(k) {
                                None => true,
                                Some(v) => v.is_seq(),
                            })
                    })
                })
                .unwrap_or(false);
            if ok {
                if let Some(plays) = data.as_seq_mut() {
                    for play in plays.iter_mut() {
                        for key in PLAYBOOK_TASK_KEYWORDS {
                            if let Some(items) = play
                                .as_map_mut()
                                .and_then(|m| m.get_mut(key))
                                .and_then(|v| v.as_seq_mut())
                            {
                                for task in items.iter_mut() {
                                    apply_to_task(task, &skips);
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    line_skips.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_from_line() {
        let mut o = Vec::new();
        assert_eq!(
            get_rule_skips_from_line("command: ls  # noqa: fqcn no-changed-when", &mut o),
            vec!["fqcn", "no-changed-when"]
        );
        assert!(get_rule_skips_from_line("# noqa", &mut o).is_empty());
        assert_eq!(get_rule_skips_from_line("x # noqa 301", &mut o), vec!["no-changed-when"]);
        assert_eq!(o.len(), 1);
    }
}
