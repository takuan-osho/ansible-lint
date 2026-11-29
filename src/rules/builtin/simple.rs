//! Small task and play rules.

use super::helpers::{convert_to_boolean, eq_str, rule_meta, truthy, BUILTINS};
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::rules::{unjinja, Ctx, Rule, TaskMatch};
use crate::utils::{get_cmd_args, get_first_cmd_arg, is_nested_task, nested_items_path, PathKey, Task};
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

// ---- playbook-extension ----

pub struct PlaybookExtensionRule {
    done: Mutex<HashSet<String>>,
}
impl PlaybookExtensionRule {
    pub fn new() -> Self {
        PlaybookExtensionRule {
            done: Mutex::new(HashSet::new()),
        }
    }
}
impl Rule for PlaybookExtensionRule {
    rule_meta!(
        "PlaybookExtensionRule",
        "playbook-extension",
        "Use \".yml\" or \".yaml\" playbook extension.",
        "Playbooks should have the \".yml\" or \".yaml\" extension",
        "MEDIUM",
        ["formatting"],
        "4.0.0"
    );
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" {
            return vec![];
        }
        let path = file.path.to_string_lossy().into_owned();
        let ext = file
            .path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        if ext != "yml" && ext != "yaml" && self.done.lock().unwrap().insert(path) {
            return vec![ctx.m(file).build()];
        }
        vec![]
    }
}

// ---- ignore-errors ----

pub struct IgnoreErrorsRule;
impl Rule for IgnoreErrorsRule {
    rule_meta!(
        "IgnoreErrorsRule",
        "ignore-errors",
        "Use failed_when and specify error conditions instead of using ignore_errors.",
        "Instead of ignoring all errors, ignore the errors only when using ``{{ ansible_check_mode }}``, register the errors using ``register``, or use ``failed_when:`` and specify acceptable error conditions to reduce the risk of ignoring important failures.",
        "LOW",
        ["unpredictability"],
        "5.0.7"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        let ie = task.get("ignore_errors");
        if truthy(ie) && !eq_str(ie, "{{ ansible_check_mode }}") && !truthy(task.get("register"))
        {
            TaskMatch::True
        } else {
            TaskMatch::None
        }
    }
}

// ---- avoid-implicit ----

pub struct AvoidImplicitRule;
impl Rule for AvoidImplicitRule {
    rule_meta!(
        "AvoidImplicitRule",
        "avoid-implicit",
        "Avoid implicit behaviors",
        "Items which are templated should use ``template`` instead of ``copy`` with ``content`` to ensure correctness.",
        "MEDIUM",
        ["unpredictability"],
        "6.8.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        if task.module() == "copy" {
            if let Some(content) = task.arg("content") {
                if !content.is_str() {
                    return TaskMatch::True;
                }
            }
        }
        TaskMatch::None
    }
}

// ---- latest ----

pub struct LatestRule;
impl Rule for LatestRule {
    rule_meta!(
        "LatestRule",
        "latest",
        "Result of the command may vary on subsequent runs.",
        "All version control checkouts must point to an explicit commit or tag, not just ``latest``",
        "MEDIUM",
        ["idempotency"],
        "6.5.2"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "latest[git]".into(),
                "Use a commit hash or tag instead of 'latest' for git".into(),
            ),
            (
                "latest[hg]".into(),
                "Use a commit hash or tag instead of 'latest' for hg".into(),
            ),
        ]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let default_or = |key: &str, default: &str| match task.arg(key) {
            None => true,
            Some(n) => n.as_str() == Some(default),
        };
        if task.module() == "git" && default_or("version", "HEAD") {
            return TaskMatch::One(ctx.m(file).tag("latest[git]").build());
        }
        if task.module() == "hg" && default_or("revision", "default") {
            return TaskMatch::One(ctx.m(file).tag("latest[hg]").build());
        }
        TaskMatch::None
    }
}

// ---- no-relative-paths ----

pub struct RoleRelativePath;
impl Rule for RoleRelativePath {
    rule_meta!(
        "RoleRelativePath",
        "no-relative-paths",
        "The src argument should not use a relative path.",
        "The ``copy`` and ``template`` modules should not use relative path for ``src``.",
        "HIGH",
        ["idiom"],
        "4.0.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let folder = match task.module() {
            "copy" | "win_copy" => "files",
            "template" => "templates",
            "win_template" => "win_templates",
            _ => return TaskMatch::None,
        };
        let Some(src) = task.arg("src") else {
            return TaskMatch::None;
        };
        let needle = format!("../{folder}");
        let found = match &src.v {
            Value::Str(s) => s.contains(&needle),
            Value::Seq(items) => items.iter().any(|i| i.as_str() == Some(needle.as_str())),
            Value::Map(m) => m.contains_key(&needle),
            _ => {
                ctx.raise(format!(
                    "argument of type '{}' is not iterable",
                    src.py_repr()
                ));
                false
            }
        };
        if found {
            TaskMatch::True
        } else {
            TaskMatch::None
        }
    }
}

// ---- jinja-template-extension ----

pub struct JinjaTemplateExtensionRule;
impl Rule for JinjaTemplateExtensionRule {
    rule_meta!(
        "JinjaTemplateExtensionRule",
        "jinja-template-extension",
        "Template files should have a .j2 extension.",
        "Template source files should end in ``.j2`` to clearly distinguish them from static files and enable proper editor syntax highlighting.",
        "LOW",
        ["formatting", "opt-in"],
        "6.22.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        if !["ansible.builtin.template", "ansible.legacy.template", "template"]
            .contains(&task.module())
        {
            return TaskMatch::None;
        }
        let Some(src) = task.arg("src").and_then(|s| s.as_str()) else {
            return TaskMatch::None;
        };
        if src.is_empty() || src.contains("{{") {
            return TaskMatch::None;
        }
        if !src.ends_with(".j2") {
            return TaskMatch::Msg("Template source file should have a .j2 extension".into());
        }
        TaskMatch::None
    }
}

// ---- only-builtins ----

pub struct OnlyBuiltinsRule;
impl Rule for OnlyBuiltinsRule {
    rule_meta!(
        "OnlyBuiltinsRule",
        "only-builtins",
        "Use only builtin actions.",
        "Check whether the playbook uses anything but ``ansible.builtin``",
        "MEDIUM",
        ["opt-in", "experimental"],
        "6.14.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let module = task.action();
        let allowed_collection = ["ansible.builtin", "ansible.legacy"]
            .iter()
            .map(|s| s.to_string())
            .chain(ctx.options.only_builtins_allow_collections.iter().cloned())
            .any(|prefix| module.starts_with(&format!("{prefix}.")));
        let allowed_module = BUILTINS.contains(&module)
            || ctx
                .options
                .only_builtins_allow_modules
                .iter()
                .any(|m| m == module);
        if !(allowed_collection || allowed_module) && !is_nested_task(&task.normalized) {
            TaskMatch::True
        } else {
            TaskMatch::None
        }
    }
}

// ---- empty-string-compare / literal-compare ----

fn when_matches(task: &Task, re: &Regex) -> Result<bool, String> {
    for (k, v, _, _) in nested_items_path(&task.normalized, &[]) {
        if k != PathKey::Key("when".into()) {
            continue;
        }
        match &v.v {
            Value::Str(s) => {
                if re.is_match(s) {
                    return Ok(true);
                }
            }
            Value::Bool(_) => {}
            Value::Seq(items) => {
                for item in items {
                    if let Some(s) = item.as_str() {
                        if re.is_match(s) {
                            return Ok(true);
                        }
                    }
                }
            }
            Value::Map(m) => {
                for (key, _) in m.iter() {
                    if re.is_match(key) {
                        return Ok(true);
                    }
                }
            }
            Value::Null => return Err("'NoneType' object is not iterable".into()),
            Value::Int(_) => return Err("'_AnsibleTaggedInt' object is not iterable".into()),
            Value::Float(_) => return Err("'_AnsibleTaggedFloat' object is not iterable".into()),
            Value::Date(_) => return Err("'_AnsibleTaggedDate' object is not iterable".into()),
            _ => {}
        }
    }
    Ok(false)
}

pub struct ComparisonToEmptyStringRule;
impl Rule for ComparisonToEmptyStringRule {
    rule_meta!(
        "ComparisonToEmptyStringRule",
        "empty-string-compare",
        "Don't compare to empty string.",
        "Use ``when: var|length > 0`` rather than ``when: var != \"\"`` (or conversely ``when: var|length == 0`` rather than ``when: var == \"\"``)",
        "HIGH",
        ["idiom", "opt-in"],
        "4.0.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        static RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"[=!]= ?("{2}|'{2})"#).unwrap());
        match when_matches(task, &RE) {
            Ok(true) => TaskMatch::True,
            Ok(false) => TaskMatch::None,
            Err(e) => {
                ctx.raise(e);
                TaskMatch::None
            }
        }
    }
}

pub struct ComparisonToLiteralBoolRule;
impl Rule for ComparisonToLiteralBoolRule {
    rule_meta!(
        "ComparisonToLiteralBoolRule",
        "literal-compare",
        "Don't compare to literal True/False.",
        "Use ``when: var`` rather than ``when: var == True`` (or conversely ``when: not var``)",
        "HIGH",
        ["idiom"],
        "4.0.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        static RE: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"[=!]= ?(True|true|False|false)").unwrap());
        match when_matches(task, &RE) {
            Ok(true) => TaskMatch::True,
            Ok(false) => TaskMatch::None,
            Err(e) => {
                ctx.raise(e);
                TaskMatch::None
            }
        }
    }
}

// ---- meta-incorrect ----

pub struct MetaChangeFromDefaultRule;
impl Rule for MetaChangeFromDefaultRule {
    rule_meta!(
        "MetaChangeFromDefaultRule",
        "meta-incorrect",
        "meta/main.yml default values should be changed.",
        "You should set appropriate values in meta/main.yml for these fields: author, company, description, license",
        "HIGH",
        ["metadata"],
        "4.0.0"
    );
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        const FIELD_DEFAULTS: &[(&str, &str)] = &[
            ("author", "your name"),
            ("description", "your description"),
            ("company", "your company (optional)"),
            ("license", "license (GPLv2, CC-BY, etc)"),
            ("license", "license (GPL-2.0-or-later, MIT, etc)"),
        ];
        if file.kind != "meta" {
            return vec![];
        }
        let Some(data) = file.data() else { return vec![] };
        if !data.truthy() {
            return vec![];
        }
        if !data.is_map() {
            ctx.raise("object has no attribute 'get'");
            return vec![];
        }
        let Some(galaxy_info) = data.get("galaxy_info").filter(|g| g.truthy()) else {
            return vec![];
        };
        if !galaxy_info.is_map() {
            ctx.raise("object has no attribute 'get'");
            return vec![];
        }
        let mut results = Vec::new();
        for (field, default) in FIELD_DEFAULTS {
            if eq_str(galaxy_info.get(field), default) {
                results.push(
                    ctx.m(file)
                        .msg(format!("Should change default metadata: {field}"))
                        .data(&data)
                        .build(),
                );
            }
        }
        results
    }
}

// ---- risky-shell-pipe ----

pub struct ShellWithoutPipefail;
impl Rule for ShellWithoutPipefail {
    rule_meta!(
        "ShellWithoutPipefail",
        "risky-shell-pipe",
        "Shells that use pipes should set the pipefail option.",
        "Without the pipefail option set, a shell command that implements a pipeline can fail and still return 0. If any part of the pipeline other than the terminal command fails, the whole pipeline will still return 0, which may be considered a success by Ansible. Pipefail is available in the bash shell.",
        "MEDIUM",
        ["command-shell"],
        "4.1.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        static PIPEFAIL: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"(?m)^\s*set.*[+-][A-Za-z]*o\s*pipefail").unwrap());
        static PIPE: Lazy<fancy_regex::Regex> =
            Lazy::new(|| fancy_regex::Regex::new(r"(?<!\|)\|(?!\|)").unwrap());
        if task.module() != "shell" {
            return TaskMatch::None;
        }
        if truthy(task.get("ignore_errors")) {
            return TaskMatch::None;
        }
        let cmd = unjinja(&get_cmd_args(task));
        if let Some(exe) = task.arg("executable") {
            match exe.as_str() {
                Some(s) => {
                    if s.contains("pwsh") {
                        return TaskMatch::None;
                    }
                }
                None => {
                    ctx.raise(format!("argument of type '{}' is not iterable", exe.py_type_name()));
                    return TaskMatch::None;
                }
            }
        }
        if PIPE.is_match(&cmd).unwrap_or(false) && !PIPEFAIL.is_match(&cmd) {
            match convert_to_boolean(task.arg("ignore_errors")) {
                Ok(false) => return TaskMatch::True,
                Ok(true) => {}
                Err(e) => ctx.raise(e),
            }
        }
        TaskMatch::None
    }
}

// ---- no-prompting ----

pub struct NoPromptingRule;
impl Rule for NoPromptingRule {
    rule_meta!(
        "NoPromptingRule",
        "no-prompting",
        "Disallow prompting.",
        "Disallow the use of vars_prompt or ansible.builtin.pause to betteraccommodate unattended playbook runs and use in CI pipelines.",
        "VERY_LOW",
        ["opt-in"],
        "6.0.3"
    );
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" {
            return vec![];
        }
        let Some(vars_prompt) = data.get("vars_prompt").filter(|v| v.truthy()) else {
            return vec![];
        };
        let first = match &vars_prompt.v {
            Value::Seq(items) => items.first(),
            _ => None,
        };
        let Some(first) = first else {
            ctx.raise("vars_prompt is not subscriptable");
            return vec![];
        };
        vec![ctx.m(file).msg("Play uses vars_prompt").data(first).build()]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        if ["pause", "ansible.builtin.pause"].contains(&task.action())
            && !(truthy(task.arg("minutes")) || truthy(task.arg("seconds")))
        {
            TaskMatch::True
        } else {
            TaskMatch::None
        }
    }
}

// ---- run-once ----

pub struct RunOnce;
impl Rule for RunOnce {
    rule_meta!(
        "RunOnce",
        "run-once",
        "Run once should use strategy other than free.",
        "When using run_once, we should avoid using strategy as free.",
        "MEDIUM",
        ["idiom"],
        "6.12.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "run-once[task]".into(),
                "Using run_once may behave differently if strategy is set to free.".into(),
            ),
            ("run-once[play]".into(), "Play uses strategy: free".into()),
        ]
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" || !data.truthy() {
            return vec![];
        }
        let strategy = data.get("strategy");
        let run_once = truthy(data.get("run_once"));
        if (!truthy(strategy) && !run_once) || !eq_str(strategy, "free") {
            return vec![];
        }
        vec![ctx
            .m(file)
            .msg("Play uses strategy: free")
            .tag("run-once[play]")
            .line(1)
            .build()]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        if file.kind != "playbook" || !truthy(task.get("run_once")) {
            return TaskMatch::None;
        }
        TaskMatch::Many(vec![ctx
            .m(file)
            .msg("Using run_once may behave differently if strategy is set to free.")
            .tag("run-once[task]")
            .line(task.line())
            .build()])
    }
}

// ---- inline-env-var ----

pub struct EnvVarsInCommandRule;
impl Rule for EnvVarsInCommandRule {
    rule_meta!(
        "EnvVarsInCommandRule",
        "inline-env-var",
        "Command module does not accept setting environment variables inline.",
        "Use ``environment:`` to set environment variables.",
        "VERY_HIGH",
        ["command-shell", "idiom"],
        "5.0.11"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        const EXPECTED: &[&str] = &[
            "argv",
            "chdir",
            "creates",
            "executable",
            "expand_argument_vars",
            "removes",
            "stdin",
            "stdin_add_newline",
            "strip_empty_ends",
            "cmd",
            "__ansible_module__",
            "__ansible_module_original__",
            "_raw_params",
            "__line__",
            "__file__",
        ];
        if task.module() != "command" {
            return TaskMatch::None;
        }
        let Some(first) = get_first_cmd_arg(task) else {
            return TaskMatch::None;
        };
        let unexpected = task
            .action_map()
            .map(|a| a.items.iter().any(|(k, _)| !EXPECTED.contains(&k.py_str().as_str())))
            .unwrap_or(false);
        if unexpected || first.contains('=') {
            TaskMatch::True
        } else {
            TaskMatch::None
        }
    }
}

// ---- no-changed-when ----

pub struct CommandHasChangesCheckRule;
impl Rule for CommandHasChangesCheckRule {
    rule_meta!(
        "CommandHasChangesCheckRule",
        "no-changed-when",
        "Commands should not change things if nothing needs doing.",
        "",
        "HIGH",
        ["command-shell", "idempotency"],
        "6.14.5"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        const COMMANDS: &[&str] = &[
            "ansible.builtin.command",
            "ansible.builtin.shell",
            "ansible.builtin.raw",
            "ansible.legacy.command",
            "ansible.legacy.shell",
            "ansible.legacy.raw",
            "command",
            "shell",
            "raw",
        ];
        let poll_zero = matches!(task.get("poll").map(|n| &n.v), Some(Value::Int(0)))
            || matches!(task.get("poll").map(|n| &n.v), Some(Value::Bool(false)));
        if COMMANDS.contains(&task.module())
            && task.raw.get("changed_when").is_none()
            && task.arg("creates").is_none()
            && task.arg("removes").is_none()
            && !(task.contains("async") && poll_zero)
        {
            return TaskMatch::Many(vec![ctx.m(file).build()]);
        }
        TaskMatch::None
    }
}
