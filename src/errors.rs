//! Rule violations ("matches").

use crate::file_utils::Lintable;
use crate::rules::Rule;
use crate::utils::Task;
use std::cmp::Ordering;
use std::sync::Arc;

/// Extra data a rule attaches to a match for its transform (`--fix`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TransformMeta {
    /// (key path to the value, original template, fixed template)
    JinjaSpacing {
        key: Vec<String>,
        tokens: String,
        expected: String,
    },
    /// Generic string payload.
    Text(String),
}

#[derive(Clone)]
pub struct MatchError {
    pub message: String,
    pub lintable: Arc<Lintable>,
    /// File name for display (initialized from the lintable name).
    pub filename: String,
    pub tag: String,
    pub lineno: usize,
    pub column: Option<usize>,
    pub details: String,
    pub rule: &'static dyn Rule,
    /// The `yaml` rule sets a severity per match.
    pub severity: Option<&'static str>,
    pub ignored: bool,
    pub fixed: bool,
    /// `line`, `task`, `yaml`, `play` or `dir`.
    pub match_type: Option<&'static str>,
    pub task: Option<Arc<Task>>,
    pub yaml_path: Vec<crate::utils::PathKey>,
    pub transform_meta: Option<TransformMeta>,
    level: Option<&'static str>,
}

impl std::fmt::Debug for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.repr())
    }
}

impl MatchError {
    pub fn new(
        rule: &'static dyn Rule,
        lintable: &Arc<Lintable>,
        message: Option<String>,
        tag: Option<String>,
        lineno: usize,
        column: Option<usize>,
        details: String,
    ) -> MatchError {
        let message = match message {
            Some(m) if !m.is_empty() => m,
            _ => rule.shortdesc(),
        };
        let tag = match tag {
            Some(t) if !t.is_empty() => t,
            _ => rule.id().to_string(),
        };
        if matches!(rule.id(), "syntax-check" | "load-failure" | "internal-error") {
            lintable.mark_failed();
        }
        MatchError {
            message,
            filename: lintable.name.clone(),
            lineno: lineno.max(1) + lintable.line_offset,
            lintable: lintable.clone(),
            tag,
            column,
            details,
            rule,
            severity: None,
            ignored: false,
            fixed: false,
            match_type: None,
            task: None,
            yaml_path: Vec::new(),
            transform_meta: None,
            level: None,
        }
    }

    pub fn severity(&self) -> &'static str {
        self.severity.unwrap_or_else(|| self.rule.severity())
    }

    /// `error` or `warning`. Computed once, on first use.
    pub fn level(&mut self, warn_list: &[String]) -> &'static str {
        if let Some(l) = self.level {
            return l;
        }
        let l = self.level_of(warn_list);
        self.level = Some(l);
        l
    }

    pub fn level_of(&self, warn_list: &[String]) -> &'static str {
        if let Some(l) = self.level {
            return l;
        }
        // Internal rules have no access to the options: always a warning.
        if !self.ignored && !self.rule.unloadable() && !self.in_warn_list(warn_list) {
            "error"
        } else {
            "warning"
        }
    }

    /// True if the tag, the rule id or one of the rule tags is in the list.
    pub fn in_warn_list(&self, warn_list: &[String]) -> bool {
        warn_list.iter().any(|w| {
            *w == self.tag || w == self.rule.id() || self.rule.tags().iter().any(|t| t == w)
        })
    }

    pub fn repr(&self) -> String {
        format!(
            "[{}] ({}) matched {}:{} {}",
            self.rule.id(),
            self.message,
            self.filename,
            self.lineno,
            self.details
        )
    }

    pub fn position(&self) -> String {
        match self.column {
            Some(c) if c != 0 => format!("{}:{}", self.lineno, c),
            _ => self.lineno.to_string(),
        }
    }

    fn sort_key(&self) -> (&str, usize, &str, &str, &str, i64) {
        (
            &self.filename,
            self.lineno,
            self.rule.id(),
            &self.message,
            &self.details,
            self.column.map(|c| c as i64).unwrap_or(-1),
        )
    }

    /// Identity used to remove duplicates.
    pub fn same_as(&self, other: &MatchError) -> bool {
        self.message == other.message
            && self.lintable.name == other.lintable.name
            && self.lintable.kind == other.lintable.kind
            && self.tag == other.tag
            && self.lineno == other.lineno
            && self.details == other.details
            && self.column == other.column
            && self.ignored == other.ignored
            && self.fixed == other.fixed
            && self.transform_meta == other.transform_meta
    }

    fn dedup_key(&self) -> (String, String, String, String, usize, String, Option<usize>, bool, bool, Option<TransformMeta>) {
        (
            self.message.clone(),
            self.lintable.name.clone(),
            self.lintable.kind.clone(),
            self.tag.clone(),
            self.lineno,
            self.details.clone(),
            self.column,
            self.ignored,
            self.fixed,
            self.transform_meta.clone(),
        )
    }
}

fn cmp_str(a: &str, b: &str) -> Ordering {
    // Python compares strings by code point; so does Rust for valid UTF-8.
    a.cmp(b)
}

pub fn compare(a: &MatchError, b: &MatchError) -> Ordering {
    let (ka, kb) = (a.sort_key(), b.sort_key());
    cmp_str(ka.0, kb.0)
        .then(ka.1.cmp(&kb.1))
        .then(cmp_str(ka.2, kb.2))
        .then(cmp_str(ka.3, kb.3))
        .then(cmp_str(ka.4, kb.4))
        .then(ka.5.cmp(&kb.5))
}

/// Remove duplicates and sort (`sorted(set(matches))`).
pub fn sorted_unique(matches: Vec<MatchError>) -> Vec<MatchError> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<MatchError> = Vec::with_capacity(matches.len());
    for m in matches {
        if seen.insert(m.dedup_key()) {
            out.push(m);
        }
    }
    out.sort_by(compare);
    out
}
