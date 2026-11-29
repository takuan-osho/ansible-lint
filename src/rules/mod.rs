//! Rule interface, common matching procedures and the rules collection.

use crate::config::{self, Options};
use crate::errors::MatchError;
use crate::file_utils::{DataState, Lintable};
use crate::utils::{Task, TaskList};
use crate::yaml::{Node, Value};
use std::cell::RefCell;
use std::sync::Arc;

pub mod builtin;

pub const RULE_DOC_URL: &str = "https://docs.ansible.com/projects/lint/rules/";

/// What a rule returns for one task.
pub enum TaskMatch {
    None,
    /// A match with the default message.
    True,
    /// A match with this message.
    Msg(String),
    One(MatchError),
    Many(Vec<MatchError>),
}

/// Context handed to rule methods.
pub struct Ctx<'a> {
    pub options: &'a Options,
    pub ansible: &'a dyn crate::ansible::AnsibleBackend,
    pub yamllint: &'a crate::yamllint::YamlLintConfig,
    pub rule: &'static dyn Rule,
    pub rules: &'a RulesCollection,
    /// Set by a rule to emulate an exception of the original: the results of
    /// the current entry point are dropped and a warning is logged.
    pub exception: RefCell<Option<String>>,
}

/// Builder for a match (`create_matcherror` of the original).
pub struct MatchBuilder<'a> {
    ctx: &'a Ctx<'a>,
    file: &'a Arc<Lintable>,
    message: Option<String>,
    tag: Option<String>,
    lineno: usize,
    column: Option<usize>,
    details: String,
    data: Option<&'a Node>,
    data_missing_pos: bool,
    transform_meta: Option<crate::errors::TransformMeta>,
}

impl<'a> MatchBuilder<'a> {
    pub fn msg(mut self, m: impl Into<String>) -> Self {
        self.message = Some(m.into());
        self
    }
    pub fn tag(mut self, t: impl Into<String>) -> Self {
        self.tag = Some(t.into());
        self
    }
    pub fn line(mut self, l: usize) -> Self {
        self.lineno = l;
        self
    }
    pub fn col(mut self, c: Option<usize>) -> Self {
        self.column = c;
        self
    }
    pub fn details(mut self, d: impl Into<String>) -> Self {
        self.details = d.into();
        self
    }
    /// Take the position from this value when no line is given.
    pub fn data(mut self, d: &'a Node) -> Self {
        self.data = Some(d);
        self
    }
    /// The original was given data without position information.
    pub fn data_without_pos(mut self) -> Self {
        self.data_missing_pos = true;
        self
    }
    pub fn meta(mut self, m: crate::errors::TransformMeta) -> Self {
        self.transform_meta = Some(m);
        self
    }
    pub fn build(self) -> MatchError {
        let mut lineno = self.lineno;
        let mut column = self.column;
        if lineno == 1 && column.is_none() {
            if let Some(d) = self.data {
                match d.pos {
                    Some(p) => {
                        lineno = if p.line == 0 { 1 } else { p.line };
                        column = Some(p.col);
                    }
                    None => {
                        // Booleans and nulls carry no origin: the original
                        // fails with an attribute error here.
                        *self.ctx.exception.borrow_mut() =
                            Some("'NoneType' object has no attribute 'line_num'".into());
                    }
                }
            } else if self.data_missing_pos {
                *self.ctx.exception.borrow_mut() =
                    Some("'NoneType' object has no attribute 'line_num'".into());
            }
        }
        let mut m = MatchError::new(
            self.ctx.rule,
            self.file,
            self.message,
            self.tag,
            lineno,
            column,
            self.details,
        );
        m.transform_meta = self.transform_meta;
        m
    }
}

impl<'a> Ctx<'a> {
    /// Start building a match for `file`.
    pub fn m(&'a self, file: &'a Arc<Lintable>) -> MatchBuilder<'a> {
        MatchBuilder {
            ctx: self,
            file,
            message: None,
            tag: None,
            lineno: 1,
            column: None,
            details: String::new(),
            data: None,
            data_missing_pos: false,
            transform_meta: None,
        }
    }

    pub fn raise(&self, msg: impl Into<String>) {
        *self.exception.borrow_mut() = Some(msg.into());
    }
}

/// The Python exception class of a message that a rule raised. The rules
/// keep only the text, so the class is derived from the text of the Python
/// errors that the rules emulate.
fn python_exception_type(msg: &str) -> &'static str {
    let quoted = msg.len() >= 2
        && msg.starts_with('\'')
        && msg.ends_with('\'')
        && !msg[1..msg.len() - 1].contains('\'');
    if quoted {
        "KeyError"
    } else if msg.contains("has no attribute") {
        "AttributeError"
    } else if msg.contains("index out of range") {
        "IndexError"
    } else if msg.contains("not in tuple") {
        "ValueError"
    } else if msg.contains("is not iterable")
        || msg.contains("has no len()")
        || msg.contains("not subscriptable")
        || msg.contains("JSON serializable")
        || msg.contains("unhashable")
        || msg.contains("expected string or bytes-like")
        || msg.contains("unexpected type")
    {
        "TypeError"
    } else {
        "Exception"
    }
}

/// `_logger.debug("Ignored exception details", exc_info=True)`: the frames
/// of the original are not known, only the header and the exception.
fn log_exception_details(msg: &str) {
    crate::log_debug!(
        "Ignored exception details\nTraceback (most recent call last):\n  File \"<unknown>\", line 0, in <unknown>\n{}: {}",
        python_exception_type(msg),
        msg
    );
}

pub trait Rule: Send + Sync {
    fn id(&self) -> &'static str;
    /// Class name of the original (used in a warning message).
    fn class_name(&self) -> &'static str {
        "Rule"
    }
    fn shortdesc(&self) -> String;
    fn description(&self) -> String {
        String::new()
    }
    fn severity(&self) -> &'static str {
        ""
    }
    fn tags(&self) -> Vec<&'static str>;
    fn version_changed(&self) -> &'static str {
        ""
    }
    /// Sub-ids and their descriptions.
    fn ids(&self) -> Vec<(String, String)> {
        vec![(self.id().to_string(), self.shortdesc())]
    }
    fn has_dynamic_tags(&self) -> bool {
        false
    }
    /// Internal rule: never removed by profiles, no access to options.
    fn unloadable(&self) -> bool {
        false
    }
    fn order(&self) -> i32 {
        5
    }
    fn url(&self) -> String {
        format!("{RULE_DOC_URL}{}/", self.id())
    }
    /// True if the rule implements `matchtask`.
    fn has_matchtask(&self) -> bool {
        false
    }
    fn matchtask(&self, _task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        TaskMatch::None
    }
    fn matchplay(&self, _file: &Arc<Lintable>, _data: &Node, _ctx: &Ctx) -> Vec<MatchError> {
        vec![]
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        default_matchyaml(self, file, ctx)
    }
    /// Override of the whole task matching (rarely needed).
    fn matchtasks(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        default_matchtasks(self, file, ctx)
    }
    fn matchdir(&self, _file: &Arc<Lintable>, _ctx: &Ctx) -> Vec<MatchError> {
        vec![]
    }
    /// True if the rule can fix its matches (`--fix`).
    fn has_transform(&self) -> bool {
        false
    }
}

/// `"skip_ansible_lint" in tags` of Python: a TypeError (the `Err`) when
/// the value cannot be searched.
fn tags_contain_skip(tags: Option<&Node>) -> Result<bool, String> {
    let Some(t) = tags else { return Ok(false) };
    match &t.v {
        Value::Str(s) => Ok(s.contains("skip_ansible_lint")),
        Value::Seq(items) => Ok(items
            .iter()
            .any(|n| n.as_str() == Some("skip_ansible_lint"))),
        Value::Map(m) => Ok(m.contains_key("skip_ansible_lint")),
        Value::Null => Err("argument of type 'NoneType' is not iterable".into()),
        Value::Bool(_) => Err("argument of type 'bool' is not iterable".into()),
        Value::Int(_) => Err("argument of type '_AnsibleTaggedInt' is not iterable".into()),
        Value::Float(_) => Err("argument of type '_AnsibleTaggedFloat' is not iterable".into()),
        Value::Date(_) => Err("argument of type '_AnsibleTaggedDate' is not iterable".into()),
        Value::Vault(_) => Ok(false),
    }
}

/// Tasks of a file, normalized once and cached.
pub fn tasks_of(file: &Arc<Lintable>, options: &Options) -> Arc<TaskList> {
    if let Some(t) = file.tasks_cache.lock().unwrap().as_ref() {
        return t.clone();
    }
    let mut list = TaskList::default();
    if let Some(data) = file.data() {
        crate::utils::task_in_list(
            &data,
            &file.filename,
            &file.kind,
            ".",
            &mut list,
            options.skip_action_validation,
            None,
        );
    }
    let arc = Arc::new(list);
    *file.tasks_cache.lock().unwrap() = Some(arc.clone());
    arc
}

fn enrich(m: &mut MatchError, task: &Arc<Task>) {
    m.task = Some(task.clone());
    if m.details.is_empty() {
        m.details = format!("Task/Handler: {}", task.display());
    }
    m.lineno = m.lineno.max(task.line() + m.lintable.line_offset);
}

pub fn default_matchtasks<R: Rule + ?Sized>(
    rule: &R,
    file: &Arc<Lintable>,
    ctx: &Ctx,
) -> Vec<MatchError> {
    let mut matches = Vec::new();
    // The internal rules are not `AnsibleLintRule`s: they do not walk the tasks.
    if rule.unloadable() {
        return matches;
    }
    // Rules without `matchtask` walk the tasks too: the original normalizes
    // every task for them (this reports parser errors and the deprecations
    // of ansible-core, even when only other rules are selected).
    if !["handlers", "tasks", "playbook"].contains(&file.kind.as_str())
        || file.base_kind != "text/yaml"
    {
        return matches;
    }
    let list = tasks_of(file, ctx.options);
    for task in &list.tasks {
        if let Some(err) = &task.error {
            let lintable = Lintable::new(&task.filename);
            let mut m = MatchError::new(
                ctx.rules.internal("parser-error"),
                &lintable,
                Some(err.message.clone()),
                None,
                err.line,
                err.column,
                String::new(),
            );
            m.match_type = Some("task");
            return vec![m];
        }
        if task.skip_tags().iter().any(|t| t == rule.id()) || task.get("action").is_none() {
            continue;
        }
        match tags_contain_skip(task.get("tags")) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => {
                // the original ends the method with this exception
                ctx.raise(e);
                return vec![];
            }
        }
        let task = task.clone();
        let outcome = rule.matchtask(&task, file, ctx);
        if ctx.exception.borrow().is_some() {
            // an exception of `matchtask` ends the whole entry point
            return vec![];
        }
        match outcome {
            TaskMatch::None => {}
            TaskMatch::Many(ms) => {
                for mut m in ms {
                    if task.skip_tags().contains(&m.tag) {
                        continue;
                    }
                    enrich(&mut m, &task);
                    matches.push(m);
                }
            }
            TaskMatch::One(mut m) => {
                if task.skip_tags().contains(&m.tag) {
                    continue;
                }
                enrich(&mut m, &task);
                matches.push(m);
            }
            r => {
                let message = match r {
                    TaskMatch::Msg(s) => Some(s),
                    _ => None,
                };
                let mut m = MatchError::new(
                    ctx.rule,
                    file,
                    message,
                    None,
                    task.line(),
                    None,
                    String::new(),
                );
                enrich(&mut m, &task);
                matches.push(m);
            }
        }
    }
    if let Some(e) = &list.error {
        // A runtime error while enumerating tasks ends the entry point.
        ctx.raise(e.clone());
    }
    matches
}

fn should_skip_play(play: &Node, rule_id: &str) -> Result<bool, String> {
    let Some(m) = play.as_map() else { return Ok(true) };
    if m.skipped_rules.iter().any(|r| r == rule_id) {
        return Ok(true);
    }
    tags_contain_skip(m.get("tags"))
}

pub fn default_matchyaml<R: Rule + ?Sized>(
    rule: &R,
    file: &Arc<Lintable>,
    ctx: &Ctx,
) -> Vec<MatchError> {
    let mut matches = Vec::new();
    if rule.unloadable() || file.base_kind != "text/yaml" {
        return matches;
    }
    let data = match file.data_state() {
        DataState::Loaded(Some(d)) => d,
        _ => return matches,
    };
    if let Value::Str(s) = &data.v {
        if s.starts_with("$ANSIBLE_VAULT") {
            return matches;
        }
        let m = MatchError::new(
            ctx.rules.internal("load-failure"),
            file,
            None,
            None,
            1,
            None,
            String::new(),
        );
        return vec![m];
    }
    if !data.truthy() {
        return matches;
    }
    match &data.v {
        Value::Map(_) => {
            let skip = match should_skip_play(&data, rule.id()) {
                Ok(b) => b,
                Err(e) => {
                    ctx.raise(e);
                    return vec![];
                }
            };
            if !skip {
                let mut found = rule.matchplay(file, &data, ctx);
                for m in found.iter_mut() {
                    if m.match_type.is_none() {
                        m.match_type = Some("play");
                    }
                }
                matches.extend(found);
            }
        }
        Value::Seq(items) => {
            for play in items {
                match should_skip_play(play, rule.id()) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(e) => {
                        ctx.raise(e);
                        return vec![];
                    }
                }
                let mut found = rule.matchplay(file, play, ctx);
                for m in found.iter_mut() {
                    if m.match_type.is_none() {
                        m.match_type = Some("play");
                    }
                }
                matches.extend(found);
            }
        }
        _ => {}
    }
    matches
}

// ---- internal rules ----

macro_rules! internal_rule {
    ($name:ident, $id:literal, $short:literal, $desc:literal, $sev:literal, $tags:expr, $ver:literal, $ids:expr) => {
        pub struct $name;
        impl Rule for $name {
            fn id(&self) -> &'static str {
                $id
            }
            fn class_name(&self) -> &'static str {
                stringify!($name)
            }
            fn shortdesc(&self) -> String {
                $short.to_string()
            }
            fn description(&self) -> String {
                $desc.to_string()
            }
            fn severity(&self) -> &'static str {
                $sev
            }
            fn tags(&self) -> Vec<&'static str> {
                $tags.to_vec()
            }
            fn version_changed(&self) -> &'static str {
                $ver
            }
            fn unloadable(&self) -> bool {
                true
            }
            fn order(&self) -> i32 {
                0
            }
            fn ids(&self) -> Vec<(String, String)> {
                let ids: &[(&str, &str)] = $ids;
                if ids.is_empty() {
                    vec![($id.to_string(), $short.to_string())]
                } else {
                    ids.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
                }
            }
            fn matchyaml(&self, _file: &Arc<Lintable>, _ctx: &Ctx) -> Vec<MatchError> {
                vec![]
            }
        }
    };
}

internal_rule!(
    RuntimeErrorRule,
    "internal-error",
    "Unexpected internal error",
    "",
    "VERY_HIGH",
    ["core"],
    "5.0.0",
    &[]
);
internal_rule!(
    AnsibleParserErrorRule,
    "parser-error",
    "AnsibleParserError.",
    "Ansible parser fails; this usually indicates an invalid file.",
    "VERY_HIGH",
    ["core"],
    "5.0.0",
    &[]
);
internal_rule!(
    LoadingFailureRule,
    "load-failure",
    "Failed to load or parse file.",
    "Linter failed to process a file, possible invalid file.",
    "VERY_HIGH",
    ["core", "unskippable"],
    "4.3.0",
    &[("load-failure[not-found]", "File not found")]
);
internal_rule!(
    WarningRule,
    "warning",
    "Other warnings detected during run.",
    "",
    "LOW",
    ["core", "experimental"],
    "6.8.0",
    &[]
);

pub static INTERNAL_ERROR: RuntimeErrorRule = RuntimeErrorRule;
pub static PARSER_ERROR: AnsibleParserErrorRule = AnsibleParserErrorRule;
pub static LOAD_FAILURE: LoadingFailureRule = LoadingFailureRule;
pub static WARNING: WarningRule = WarningRule;

// ---- collection ----

pub struct RulesCollection {
    pub rules: Vec<&'static dyn Rule>,
}

pub const TAG_DESCRIPTIONS: &[(&str, &str)] = &[
    ("command-shell", "Specific to use of command and shell modules"),
    ("core", "Related to internal implementation of the linter"),
    ("deprecations", "Indicate use of features that are removed from Ansible"),
    ("experimental", "Newly introduced rules, by default triggering only warnings"),
    ("formatting", "Related to code-style"),
    (
        "idempotency",
        "Possible indication that consequent runs would produce different results",
    ),
    ("idiom", "Anti-pattern detected, likely to cause undesired behavior"),
    ("metadata", "Invalid metadata, likely related to galaxy, collections or roles"),
    ("opt-in", "Rules that are not used unless manually added to `enable_list`"),
    (
        "security",
        "Rules related to potential security issues, like exposing credentials",
    ),
    ("syntax", "Related to wrong or deprecated syntax"),
    ("unpredictability", "Warn about code that might not work in a predictable way"),
    ("unskippable", "Indicate a fatal error that cannot be ignored or disabled"),
    ("yaml", "External linter which will also produce its own rule codes"),
];

impl RulesCollection {
    pub fn new(options: &Options, builtin: Vec<&'static dyn Rule>) -> RulesCollection {
        let mut rules: Vec<&'static dyn Rule> =
            vec![&INTERNAL_ERROR, &PARSER_ERROR, &LOAD_FAILURE, &WARNING];
        let use_builtin = options.rulesdirs.iter().any(|d| d == "<builtin>");
        if use_builtin {
            let mut seen = std::collections::HashSet::new();
            for r in builtin {
                if !seen.insert(r.id()) {
                    continue;
                }
                if options.profile.is_some()
                    || !r.tags().contains(&"opt-in")
                    || options.enable_list.iter().any(|e| e == r.id())
                    || options.list_rules
                    || options.list_tags
                {
                    rules.push(r);
                }
            }
        }
        rules.sort_by(|a, b| a.order().cmp(&b.order()).then(a.id().cmp(b.id())));
        let mut c = RulesCollection { rules };
        if let Some(profile) = &options.profile {
            if !options.list_rules && !options.list_tags {
                c.filter_rules_with_profile(profile, &options.enable_list);
            }
        }
        c
    }

    fn filter_rules_with_profile(&mut self, profile_name: &str, enable_list: &[String]) {
        crate::log_debug!("Filtering rules with profile {profile_name}");
        let mut included: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut current = config::get_profile(profile_name);
        while let Some(p) = current {
            for r in &p.rules {
                included.insert(r.name.clone());
            }
            current = p.extends.as_deref().and_then(config::get_profile);
        }
        self.rules.retain(|r| {
            if r.unloadable() {
                return true;
            }
            if !included.contains(r.id()) && !enable_list.iter().any(|e| e == r.id()) {
                crate::log_debug!(
                    "Unloading {} rule due to not being part of {} profile or enable_list.",
                    r.id(),
                    profile_name
                );
                return false;
            }
            true
        });
    }

    pub fn get(&self, id: &str) -> Option<&'static dyn Rule> {
        self.rules.iter().copied().find(|r| r.id() == id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// One of the four internal rules (always present).
    pub fn internal(&self, id: &str) -> &'static dyn Rule {
        match id {
            "parser-error" => &PARSER_ERROR,
            "load-failure" => &LOAD_FAILURE,
            "warning" => &WARNING,
            _ => &INTERNAL_ERROR,
        }
    }

    fn should_run_rule(rule: &dyn Rule, tags: &[String], skip_list: &[String]) -> bool {
        if rule.id() == "syntax-check" {
            return false;
        }
        let prefix = format!("{}[", rule.id());
        let is_targeted = tags.iter().any(|t| t.starts_with(&prefix));
        let rtags = rule.tags();
        let in_tags = |name: &str| tags.iter().any(|t| t == name);
        if !tags.is_empty()
            && !rule.has_dynamic_tags()
            && !(rtags.iter().any(|t| in_tags(t)) || in_tags(rule.id()))
            && !is_targeted
        {
            return false;
        }
        if !tags.is_empty()
            && !is_targeted
            && !(rtags.iter().any(|t| in_tags(t)) || rule.ids().iter().any(|(k, _)| in_tags(k)))
        {
            return false;
        }
        let in_skip = |name: &str| skip_list.iter().any(|t| t == name);
        !(rtags.iter().any(|t| in_skip(t)) || in_skip(rule.id()))
    }

    fn match_included_by_tags(m: &MatchError, tags: &[String]) -> bool {
        if tags.iter().any(|t| *t == m.tag || t == m.rule.id()) {
            return true;
        }
        let prefix = format!("{}[", m.rule.id());
        m.rule.tags().iter().any(|rt| tags.iter().any(|t| t == rt))
            && !tags.iter().any(|t| t.starts_with(&prefix))
    }

    /// Run all the rules against the given lintable.
    pub fn run(
        &self,
        file: &Arc<Lintable>,
        env: &crate::runner::LintEnv,
        tags: &[String],
        skip_list: &[String],
    ) -> Vec<MatchError> {
        let mut matches: Vec<MatchError> = Vec::new();
        if !file.is_dir() {
            if let Err(e) = file.content() {
                return vec![MatchError::new(
                    &LOAD_FAILURE,
                    file,
                    Some(e.message.clone()),
                    Some(format!("load-failure[{}]", e.type_name)),
                    1,
                    None,
                    String::new(),
                )];
            }
        }
        for rule in &self.rules {
            if Self::should_run_rule(*rule, tags, skip_list) {
                matches.extend(self.getmatches(*rule, file, env));
            }
        }
        if tags.is_empty() && skip_list.is_empty() {
            return matches;
        }
        matches
            .into_iter()
            .filter(|m| {
                if !tags.is_empty() {
                    Self::match_included_by_tags(m, tags)
                } else {
                    !skip_list.contains(&m.tag)
                }
            })
            .collect()
    }

    /// Call the entry points of one rule for one lintable.
    pub fn getmatches(
        &self,
        rule: &'static dyn Rule,
        file: &Arc<Lintable>,
        env: &crate::runner::LintEnv,
    ) -> Vec<MatchError> {
        let ctx = Ctx {
            options: env.options,
            ansible: env.ansible,
            yamllint: env.yamllint,
            rule,
            rules: self,
            exception: RefCell::new(None),
        };
        let mut out = Vec::new();
        let mut call = |name: &'static str,
                        match_type: &'static str,
                        f: &dyn Fn() -> Vec<MatchError>| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            let exc = ctx.exception.borrow_mut().take();
            match (result, exc) {
                (Ok(mut ms), None) => {
                    for m in ms.iter_mut() {
                        if m.match_type.is_none() {
                            m.match_type = Some(match_type);
                        }
                    }
                    out.extend(ms);
                }
                (Ok(_), Some(e)) => {
                    crate::log_warning!(
                        "Ignored exception from {}.{} while processing {}: {}",
                        rule.class_name(),
                        name,
                        file.repr(),
                        e
                    );
                    log_exception_details(&e);
                }
                (Err(p), _) => {
                    let msg = p
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "panic".to_string());
                    crate::log_warning!(
                        "Ignored exception from {}.{} while processing {}: {}",
                        rule.class_name(),
                        name,
                        file.repr(),
                        msg
                    );
                    log_exception_details(&msg);
                }
            }
        };
        if file.is_dir() {
            call("matchdir", "dir", &|| rule.matchdir(file, &ctx));
        } else {
            call("matchtasks", "task", &|| rule.matchtasks(file, &ctx));
            call("matchyaml", "yaml", &|| rule.matchyaml(file, &ctx));
        }
        out
    }

    /// Tags of rules that implement a transform.
    pub fn known_transform_tags(&self) -> Vec<String> {
        let mut tags = std::collections::BTreeSet::new();
        for r in &self.rules {
            if r.has_transform() {
                tags.insert(r.id().to_string());
                for t in r.tags() {
                    tags.insert(t.to_string());
                }
            }
        }
        tags.into_iter().collect()
    }

    /// Text for `-T`.
    pub fn list_tags(&self) -> Result<String, String> {
        let mut tags: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for rule in &self.rules {
            let rtags = rule.tags();
            if !rtags
                .iter()
                .any(|t| TAG_DESCRIPTIONS.iter().any(|(k, _)| k == t))
            {
                return Err(format!(
                    "Rule {} does not have any of the required tags: {}",
                    rule.class_name(),
                    TAG_DESCRIPTIONS
                        .iter()
                        .map(|(k, _)| *k)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            for tag in rtags {
                // The original assigns (does not extend): the last rule wins.
                tags.insert(
                    tag.to_string(),
                    rule.ids().into_iter().map(|(k, _)| k).collect(),
                );
            }
        }
        let mut result = String::from("# List of tags and rules they cover\n");
        for (tag, mut names) in tags {
            match TAG_DESCRIPTIONS.iter().find(|(k, _)| *k == tag) {
                Some((_, desc)) => result.push_str(&format!("{tag}:  # {desc}\n")),
                None => result.push_str(&format!("{tag}:\n")),
            }
            names.sort();
            for name in names {
                result.push_str(&format!("  - {name}\n"));
            }
        }
        Ok(result)
    }
}

/// `unjinja`: replace Jinja blocks by fixed words.
pub fn unjinja(text: &str) -> String {
    use once_cell::sync::Lazy;
    use regex::Regex;
    static EXPR: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)\{\{.+?\}\}").unwrap());
    static STMT: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)\{%.+?%\}").unwrap());
    static COMMENT: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)\{#.+?#\}").unwrap());
    let t = EXPR.replace_all(text, "JINJA_EXPRESSION");
    let t = STMT.replace_all(&t, "JINJA_STATEMENT");
    COMMENT.replace_all(&t, "JINJA_COMMENT").into_owned()
}
