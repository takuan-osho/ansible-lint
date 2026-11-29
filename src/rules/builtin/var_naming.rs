//! `var-naming` rule.

use super::helpers::rule_meta;
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::rules::{default_matchyaml, Ctx, Rule, TaskMatch};
use crate::runner::{has_jinja, is_fqcn};
use crate::skip_utils::get_rule_skips_from_line;
use crate::utils::{Task, ANNOTATION_KEYS};
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::sync::Arc;

/// Reserved names of ansible-core 2.22 (`ansible.vars.reserved`).
const RESERVED_NAMES: &[&str] = &[
    "action", "always", "any_errors_fatal", "args", "async", "async_val", "become", "become_exe",
    "become_flags", "become_method", "become_user", "block", "changed_when", "check_mode",
    "collections", "connection", "cycler", "debugger", "delay", "delegate_facts", "delegate_to",
    "dict", "diff", "environment", "fact_path", "failed_when", "force_handlers", "gather_facts",
    "gather_timeout", "handlers", "hosts", "ignore_errors", "ignore_unreachable", "joiner",
    "lipsum", "local_action", "lookup", "loop", "loop_control", "loop_with",
    "max_fail_percentage", "module_defaults", "name", "namespace", "no_log", "notify", "now",
    "omit", "order", "poll", "port", "post_tasks", "pre_tasks", "q", "query", "range",
    "register", "remote_user", "rescue", "retries", "roles", "run_once", "serial", "strategy",
    "tags", "tasks", "throttle", "timeout", "undef", "until", "validate_argspec", "vars",
    "vars_files", "vars_prompt", "when", "with_",
];

const PYTHON_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
    "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try",
    "while", "with", "yield",
];

const READ_ONLY_NAMES: &[&str] = &[
    "ansible_check_mode", "ansible_collection_name", "ansible_config_file",
    "ansible_dependent_role_names", "ansible_diff_mode", "ansible_forks", "ansible_index_var",
    "ansible_inventory_sources", "ansible_limit", "ansible_local", "ansible_loop",
    "ansible_loop_var", "ansible_parent_role_names", "ansible_parent_role_paths",
    "ansible_play_batch", "ansible_play_hosts", "ansible_play_hosts_all", "ansible_play_name",
    "ansible_play_role_names", "ansible_playbook_python", "ansible_role_name",
    "ansible_role_names", "ansible_run_tags", "ansible_search_path", "ansible_skip_tags",
    "ansible_verbosity", "ansible_version", "group_names", "groups", "hostvars",
    "inventory_dir", "inventory_file", "inventory_hostname", "inventory_hostname_short", "omit",
    "play_hosts", "playbook_dir", "role_name", "role_names", "role_path",
];

const ALLOWED_SPECIAL_NAMES: &[&str] = &[
    "ansible_facts", "ansible_become_user", "ansible_connection", "ansible_host",
    "ansible_python_interpreter", "ansible_user", "ansible_remote_tmp",
];

const PLAYBOOK_ROLE_KEYWORDS: &[&str] = &[
    "any_errors_fatal", "become", "become_exe", "become_flags", "become_method", "become_user",
    "check_mode", "collections", "connection", "debugger", "delegate_facts", "delegate_to",
    "diff", "environment", "ignore_errors", "ignore_unreachable", "module_defaults", "name",
    "role", "no_log", "port", "remote_user", "run_once", "tags", "throttle", "timeout", "vars",
    "when",
];

static RE_IS_FQCN_OR_NAME: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\w+(\.\w+){2,100}$|^\w+$").unwrap());

const DEFAULT_PATTERN: &str = "^[a-z_][a-z0-9_]*$";

#[derive(Clone)]
struct Prefix {
    value: String,
    from_fqcn: bool,
}

fn parse_prefix(fqcn: &str) -> Prefix {
    Prefix {
        value: if fqcn.contains('.') {
            String::new()
        } else {
            fqcn.rsplit('/').next().unwrap_or("").to_string()
        },
        from_fqcn: is_fqcn(fqcn),
    }
}

pub struct VariableNamingRule;

impl VariableNamingRule {
    fn pattern(ctx: &Ctx) -> String {
        ctx.options
            .var_naming_pattern
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| DEFAULT_PATTERN.to_string())
    }

    /// Return a match if the variable name is not valid.
    fn check<'a>(
        &self,
        ident: &'a Node,
        prefix: Option<&Prefix>,
        file: &'a Arc<Lintable>,
        ctx: &'a Ctx<'a>,
    ) -> Option<MatchError> {
        let Some(name) = ident.as_str() else {
            return Some(
                ctx.m(file)
                    .tag("var-naming[non-string]")
                    .msg("Variables names must be strings.")
                    .build(),
            );
        };
        if ANNOTATION_KEYS.contains(&name) || ALLOWED_SPECIAL_NAMES.contains(&name) {
            return None;
        }
        let err = |tag: &str, msg: String| {
            let mut b = ctx.m(file).tag(tag).msg(msg);
            match ident.pos {
                Some(p) => b = b.line(p.line).col(Some(p.col)),
                None => b = b.data_without_pos(),
            }
            Some(b.build())
        };
        if !name.is_ascii() {
            return err(
                "var-naming[non-ascii]",
                format!("Variables names must be ASCII. ({name})"),
            );
        }
        if PYTHON_KEYWORDS.contains(&name) {
            return err(
                "var-naming[no-keyword]",
                format!("Variables names must not be Python keywords. ({name})"),
            );
        }
        if RESERVED_NAMES.contains(&name) {
            return err(
                "var-naming[no-reserved]",
                format!("Variables names must not be Ansible reserved names. ({name})"),
            );
        }
        if READ_ONLY_NAMES.contains(&name) {
            return err(
                "var-naming[read-only]",
                format!("This special variable is read-only. ({name})"),
            );
        }
        if name.contains("{{") {
            return None;
        }
        let pattern = Self::pattern(ctx);
        let matches_pattern = fancy_regex::Regex::new(&format!("^(?:{pattern})"))
            .ok()
            .and_then(|re| re.is_match(name).ok())
            .unwrap_or(true);
        if !matches_pattern && !prefix.map(|p| p.from_fqcn).unwrap_or(false) {
            return err(
                "var-naming[pattern]",
                format!("Variables names should match {pattern} regex. ({name})"),
            );
        }
        if let Some(p) = prefix {
            let stripped = name.trim_start_matches('_');
            if !stripped.starts_with("ansible_")
                && !stripped.starts_with(&format!("{}_", p.value))
                && !has_jinja(&p.value)
                && RE_IS_FQCN_OR_NAME.is_match(&p.value)
            {
                return err(
                    "var-naming[no-role-prefix]",
                    format!(
                        "Variables names from within roles should use {}_ as a prefix.",
                        p.value
                    ),
                );
            }
        }
        None
    }

    /// Keys of a "vars"-like value, as nodes.
    fn keys_of(value: Option<&Node>, ctx: &Ctx) -> Option<Vec<Node>> {
        match value.map(|v| (&v.v, v.py_type_name())) {
            None => Some(vec![]),
            Some((Value::Map(m), _)) => Some(m.items.iter().map(|(k, _)| k.clone()).collect()),
            Some((Value::Seq(s), _)) => Some(s.clone()),
            Some((Value::Str(s), _)) => Some(s.chars().map(|c| Node::str(&c.to_string())).collect()),
            Some((_, t)) => {
                ctx.raise(format!("'{t}' object is not iterable"));
                None
            }
        }
    }

    fn filter_noqa(&self, file: &Arc<Lintable>, raw: Vec<MatchError>) -> Vec<MatchError> {
        if raw.is_empty() {
            return raw;
        }
        let content = file.content().map(|c| c.to_string()).unwrap_or_default();
        let lines: Vec<&str> = content.lines().collect();
        let mut sink = Vec::new();
        raw.into_iter()
            .filter(|m| {
                let line = lines.get(m.lineno.saturating_sub(1)).copied().unwrap_or("");
                let skips = get_rule_skips_from_line(line, &mut sink);
                !skips.iter().any(|s| s == "var-naming" || *s == m.tag)
            })
            .collect()
    }
}

impl Rule for VariableNamingRule {
    rule_meta!(
        "VariableNamingRule",
        "var-naming",
        "All variables should be named using only lowercase and underscores.",
        "",
        "MEDIUM",
        ["idiom"],
        "5.0.10"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "var-naming[no-reserved]".into(),
                "Variables names must not be Ansible reserved names.".into(),
            ),
            (
                "var-naming[no-jinja]".into(),
                "Variables names must not contain jinja2 templating.".into(),
            ),
            (
                "var-naming[pattern]".into(),
                format!("Variables names should match {DEFAULT_PATTERN} regex."),
            ),
        ]
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        let mut raw: Vec<MatchError> = Vec::new();
        if !data.truthy()
            || !["tasks", "handlers", "playbook", "vars"].contains(&file.kind.as_str())
        {
            return vec![];
        }
        let Some(keys) = Self::keys_of(data.get("vars"), ctx) else {
            return vec![];
        };
        for key in &keys {
            if let Some(m) = self.check(key, None, file, ctx) {
                raw.push(m);
            }
        }
        let roles: Vec<Node> = match data.get("roles").map(|r| (&r.v, r.py_type_name())) {
            None => vec![],
            Some((Value::Seq(s), _)) => s.clone(),
            Some((Value::Str(_), _)) => vec![],
            Some((Value::Map(m), _)) => m.items.iter().map(|(k, _)| k.clone()).collect(),
            Some((_, t)) => {
                ctx.raise(format!("'{t}' object is not iterable"));
                return vec![];
            }
        };
        for role in &roles {
            if role.is_str() {
                continue;
            }
            let Some(rm) = role.as_map() else {
                ctx.raise("object has no attribute 'get'");
                return vec![];
            };
            let role_fqcn = rm.get("role").or_else(|| rm.get("name"));
            let Some(fq) = role_fqcn.and_then(|r| r.as_str()) else {
                ctx.raise(format!(
                    "argument of type '{}' is not iterable",
                    role_fqcn.map(|r| r.py_type_name()).unwrap_or("NoneType")
                ));
                return vec![];
            };
            let prefix = parse_prefix(fq);
            for (key, _) in &rm.items {
                let ks = key.py_str();
                if !PLAYBOOK_ROLE_KEYWORDS.contains(&ks.as_str()) {
                    if let Some(mut m) = self.check(key, Some(&prefix), file, ctx) {
                        m.message.push_str(&format!(" (vars: {ks})"));
                        raw.push(m);
                    }
                }
            }
            let Some(keys) = Self::keys_of(rm.get("vars"), ctx) else {
                return vec![];
            };
            for key in &keys {
                if let Some(mut m) = self.check(key, Some(&prefix), file, ctx) {
                    m.message.push_str(&format!(" (vars: {})", key.py_str()));
                    raw.push(m);
                }
            }
        }
        self.filter_noqa(file, raw)
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let mut results = Vec::new();
        let mut task_prefix = Prefix {
            value: String::new(),
            from_fqcn: false,
        };
        let role_prefix = Prefix {
            value: file.role.clone(),
            from_fqcn: false,
        };
        let module = task.module();
        if module == "include_role" || module == "import_role" {
            match task.arg("name") {
                None => task_prefix = parse_prefix(""),
                Some(n) => match n.as_str() {
                    Some(s) => task_prefix = parse_prefix(s),
                    None => {
                        ctx.raise(format!("argument of type '{}' is not iterable", n.py_type_name()));
                        return TaskMatch::None;
                    }
                },
            }
        }
        let Some(keys) = Self::keys_of(task.get("vars"), ctx) else {
            return TaskMatch::None;
        };
        for key in &keys {
            if let Some(mut m) = self.check(key, Some(&task_prefix), file, ctx) {
                m.message.push_str(&format!(" (vars: {})", key.py_str()));
                results.push(m);
            }
        }
        if module == "set_fact" {
            if let Some(a) = task.action_map() {
                for (key, _) in &a.items {
                    let Some(ks) = key.as_str() else { continue };
                    if ks.starts_with("__") || ks == "cacheable" {
                        continue;
                    }
                    if let Some(mut m) = self.check(key, Some(&role_prefix), file, ctx) {
                        m.lineno = task.line() + file.line_offset;
                        m.message.push_str(&format!(" (set_fact: {ks})"));
                        results.push(m);
                    }
                }
            }
        }
        if let Some(reg) = task.get("register").filter(|r| r.truthy()) {
            let keys: Vec<Node> = match &reg.v {
                Value::Map(m) => m.items.iter().map(|(k, _)| k.clone()).collect(),
                _ => vec![reg.clone()],
            };
            for key in &keys {
                if key.as_str().map(|s| s.starts_with("__")).unwrap_or(false) {
                    continue;
                }
                if let Some(mut m) = self.check(key, Some(&role_prefix), file, ctx) {
                    m.message
                        .push_str(&format!(" (register: {})", key.py_str()));
                    m.lineno = task.line() + file.line_offset;
                    results.push(m);
                }
            }
        }
        if results.is_empty() {
            TaskMatch::None
        } else {
            TaskMatch::Many(results)
        }
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        let data = file.data();
        if file.kind == "vars" && data.as_ref().map(|d| d.truthy()).unwrap_or(false) {
            // `parse_yaml_from_file`: a vault file is decrypted here
            let data = match crate::vault::load_yaml_file(&file.path) {
                Ok(Some(d)) => Arc::new(d),
                Ok(None) => data.unwrap(),
                Err(e) => {
                    ctx.raise(e);
                    return vec![];
                }
            };
            let Some(m) = data.as_map() else {
                ctx.raise(format!(
                    "Content if vars file {} is not a dictionary.",
                    file.repr()
                ));
                return vec![];
            };
            let prefix = Prefix {
                value: file.role.clone(),
                from_fqcn: false,
            };
            let mut raw = Vec::new();
            for (key, _) in &m.items {
                if let Some(mut me) = self.check(key, Some(&prefix), file, ctx) {
                    me.message.push_str(&format!(" (vars: {})", key.py_str()));
                    raw.push(me);
                }
            }
            return self.filter_noqa(file, raw);
        }
        default_matchyaml(self, file, ctx)
    }
}
