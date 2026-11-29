//! `fqcn` and `args` rules. Both need Ansible to resolve plugins.

use super::helpers::rule_meta;
use crate::ansible::ArgsOutcome;
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::rules::{Ctx, Rule, TaskMatch};
use crate::runner::has_jinja;
use crate::utils::Task;
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

// ---- fqcn ----

pub struct FQCNBuiltinsRule {
    module_aliases: Mutex<HashMap<String, String>>,
}

impl FQCNBuiltinsRule {
    pub fn new() -> Self {
        let mut m = HashMap::new();
        m.insert(
            "block/always/rescue".to_string(),
            "block/always/rescue".to_string(),
        );
        FQCNBuiltinsRule {
            module_aliases: Mutex::new(m),
        }
    }
}

impl Rule for FQCNBuiltinsRule {
    rule_meta!(
        "FQCNBuiltinsRule",
        "fqcn",
        "Use FQCN for builtin actions.",
        "Check whether actions are using using full qualified collection names.",
        "MEDIUM",
        ["formatting"],
        "6.8.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "fqcn[action-core]".into(),
                "Use FQCN for builtin module actions".into(),
            ),
            ("fqcn[action]".into(), "Use FQCN for module actions".into()),
            (
                "fqcn[canonical]".into(),
                "You should use canonical module name".into(),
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
        if file.failed() {
            return TaskMatch::None;
        }
        let Some(module_node) = task
            .action_map()
            .and_then(|a| a.get("__ansible_module_original__"))
        else {
            return TaskMatch::None;
        };
        let module = module_node.py_str();
        let known = self.module_aliases.lock().unwrap().get(&module).cloned();
        let alias = match known {
            Some(a) => a,
            None => {
                let loaded = match ctx.ansible.load_plugin(&module) {
                    Ok(l) => l,
                    Err(e) => {
                        ctx.raise(e);
                        return TaskMatch::None;
                    }
                };
                let Some(target) = loaded.resolved_fqcn else {
                    crate::log_warning!(
                        "Invalid value ({})for resolved_fqcn attribute of {} module.",
                        loaded.resolved_fqcn_repr,
                        module
                    );
                    return TaskMatch::None;
                };
                let mut aliases = self.module_aliases.lock().unwrap();
                aliases.insert(module.clone(), target.clone());
                aliases.entry(target.clone()).or_insert(target.clone());
                target
            }
        };
        let mut result = Vec::new();
        if module != alias {
            if alias.starts_with("ansible.builtin") {
                let legacy = alias.replacen("ansible.builtin.", "ansible.legacy.", 1);
                if module != legacy {
                    let (message, details) = if module == "ansible.builtin.include" {
                        (
                            format!("Avoid deprecated module ({module})"),
                            "Use `ansible.builtin.include_task` or `ansible.builtin.import_tasks` instead.".to_string(),
                        )
                    } else {
                        (
                            format!("Use FQCN for builtin module actions ({module})."),
                            format!("Use `{alias}` or `{legacy}` instead."),
                        )
                    };
                    result.push(
                        ctx.m(file)
                            .msg(message)
                            .details(details)
                            .data(module_node)
                            .tag("fqcn[action-core]")
                            .build(),
                    );
                }
            } else if module.matches('.').count() < 2 {
                result.push(
                    ctx.m(file)
                        .msg(format!("Use FQCN for module actions, such `{alias}`."))
                        .details(format!("Action `{module}` is not FQCN."))
                        .data(module_node)
                        .tag("fqcn[action]")
                        .build(),
                );
            } else if !module.starts_with("community.general.")
                || module.starts_with("community.network.")
            {
                result.push(
                    ctx.m(file)
                        .msg(format!(
                            "You should use canonical module name `{alias}` instead of `{module}`."
                        ))
                        .data(module_node)
                        .tag("fqcn[canonical]")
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
        let mut result = Vec::new();
        if file.kind == "plugin" {
            let resolved = crate::pyutil::resolve(&file.path);
            let parts: Vec<String> = resolved
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            let Some(i) = parts.iter().position(|p| p == "plugins") else {
                ctx.raise("tuple.index(x): x not in tuple");
                return result;
            };
            let plugin_type: Vec<&str> = parts.iter().skip(i).take(2).map(|s| s.as_str()).collect();
            let short_len = parts.len().saturating_sub(i + 2);
            let path_s = file.path.to_string_lossy();
            if short_len > 1 && !path_s.contains("test") {
                result.push(
                    ctx.m(file)
                        .msg(format!(
                            "Deep plugins directory is discouraged. Move '{}' directly under '{}' folder.",
                            path_s,
                            plugin_type.join("/")
                        ))
                        .tag("fqcn[deep]")
                        .build(),
                );
            }
        } else if file.kind == "playbook" {
            let Some(data) = file.data() else {
                ctx.raise("'NoneType' object is not iterable");
                return result;
            };
            if let Some(plays) = data.as_seq() {
                for play in plays {
                    if play.is_null() {
                        continue;
                    }
                    let mut found = self.matchplay(file, play, ctx);
                    for m in found.iter_mut() {
                        if m.match_type.is_none() {
                            m.match_type = Some("play");
                        }
                    }
                    result.extend(found);
                }
            }
        }
        result
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" {
            return vec![];
        }
        let has = match &data.v {
            Value::Map(m) => m.contains_key("collections"),
            Value::Str(s) => s.contains("collections"),
            Value::Seq(s) => s.iter().any(|n| n.as_str() == Some("collections")),
            _ => {
                ctx.raise(format!("argument of type '{}' is not iterable", data.py_type_name()));
                false
            }
        };
        if has {
            return vec![ctx
                .m(file)
                .msg("Avoid `collections` keyword by using FQCN for all plugins, modules, roles and playbooks.")
                .data(data)
                .tag("fqcn[keyword]")
                .build()];
        }
        vec![]
    }
}

// ---- args ----

static IGNORED_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?ms)^parameters are mutually exclusive:|^unable to evaluate string as dictionary$")
        .unwrap()
});
static RE_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(argument|option) '(?P<name>.*)' is of type").unwrap());
static RE_VALUE_OF: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"value of (?P<name>.*) must be one of:").unwrap());

pub struct ArgsRule;

/// `ignored_re.match(msg)`: the pattern must match at the start.
fn is_ignored(msg: &str) -> bool {
    IGNORED_RE.find(msg).map(|m| m.start() == 0).unwrap_or(false)
}

fn strip_dunder(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(o) => {
            o.retain(|k, _| !k.starts_with("__"));
            for (_, x) in o.iter_mut() {
                strip_dunder(x);
            }
        }
        serde_json::Value::Array(a) => {
            a.retain(|x| !x.as_str().map(|s| s.starts_with("__")).unwrap_or(false));
            for x in a.iter_mut() {
                strip_dunder(x);
            }
        }
        _ => {}
    }
}

fn not_json_serializable(n: &Node) -> bool {
    match &n.v {
        Value::Date(_) | Value::Vault(_) => true,
        Value::Seq(s) => s.iter().any(not_json_serializable),
        Value::Map(m) => m.items.iter().any(|(_, v)| not_json_serializable(v)),
        _ => false,
    }
}

impl Rule for ArgsRule {
    rule_meta!(
        "ArgsRule",
        "args",
        "Validating module arguments.",
        "Check whether tasks are using correct module options.",
        "HIGH",
        ["syntax", "experimental"],
        "6.10.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![(
            "args[module]".into(),
            "Check whether tasks are using correct module options.".into(),
        )]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let module_name = task.action().to_string();
        if module_name == "block/always/rescue" {
            return TaskMatch::None;
        }
        let loaded = match ctx.ansible.load_plugin(&module_name) {
            Ok(l) => l,
            Err(e) => {
                ctx.raise(e);
                return TaskMatch::None;
            }
        };
        if let Some(p) = &loaded.plugin_resolved_path {
            if p.ends_with(".ps1") {
                return TaskMatch::None;
            }
            if crate::mockings::is_lint_mock_module(std::path::Path::new(p)) {
                return TaskMatch::None;
            }
        }
        let Some(action) = task.action_map() else {
            return TaskMatch::None;
        };
        let mut module_args = serde_json::Map::new();
        let mut unserializable = false;
        for (k, v) in &action.items {
            let ks = k.py_str();
            if ks.starts_with("__") {
                continue;
            }
            if not_json_serializable(v) {
                unserializable = true;
            }
            module_args.insert(ks, v.to_json());
        }
        if let Some(a) = task.raw.get("args").and_then(|a| a.as_str()) {
            if has_jinja(a) {
                return TaskMatch::None;
            }
        }
        let fqcn = loaded.resolved_fqcn.clone().unwrap_or_default();
        let mut results = Vec::new();
        if fqcn == "ansible.builtin.command"
            && module_args.contains_key("cmd")
            && module_args.contains_key("argv")
        {
            // Python shows the set as `{'cmd', 'argv'}`; the order is not
            // defined there. This port always prints `cmd` first.
            let m = ctx
                .m(file)
                .msg("Module arguments {'cmd', 'argv'} are mutually exclusive")
                .line(task.line())
                .tag("args[module]")
                .build();
            if !is_ignored(&m.message) {
                return TaskMatch::Many(vec![m]);
            }
            return TaskMatch::None;
        }
        let drop: &[&str] = match fqcn.as_str() {
            "ansible.builtin.copy" => &["decrypt"],
            "ansible.builtin.service" => &["daemon_reload", "use"],
            "ansible.builtin.command" => &["cmd"],
            "ansible.posix.synchronize" => &["use_ssh_args"],
            _ => &[],
        };
        for key in drop {
            module_args.remove(*key);
        }
        if loaded.plugin_resolved_name.is_none() {
            crate::log_warning!(
                "Unable to load module {} at {}:{} for options validation",
                module_name,
                file.filename,
                task.line()
            );
            return TaskMatch::None;
        }
        if unserializable {
            ctx.raise("Object is not JSON serializable");
            return TaskMatch::None;
        }
        let mut args_json = serde_json::Value::Object(module_args);
        strip_dunder(&mut args_json);
        let outcome = match ctx.ansible.validate_module_args(
            &loaded,
            &args_json,
            fqcn == "ansible.builtin.async_status",
        ) {
            Ok(o) => o,
            Err(e) => {
                ctx.raise(e);
                return TaskMatch::None;
            }
        };
        let failed_msg = match outcome {
            ArgsOutcome::Passed | ArgsOutcome::NoMain => return TaskMatch::None,
            ArgsOutcome::NoSpec => {
                crate::log_warning!(
                    "Unable to load module {} at {}:{} for options validation",
                    module_name,
                    file.filename,
                    task.line()
                );
                return TaskMatch::None;
            }
            ArgsOutcome::Done(m) => m,
        };
        if failed_msg.is_empty() {
            return TaskMatch::None;
        }
        let error_message = match serde_json::from_str::<serde_json::Value>(&failed_msg) {
            Ok(obj) => match obj.get("msg").and_then(|m| m.as_str()) {
                Some(m) => m.to_string(),
                None => {
                    ctx.raise("'msg'");
                    return TaskMatch::None;
                }
            },
            Err(_) => failed_msg.clone(),
        };
        if let Some(c) = RE_PATTERN.captures(&error_message) {
            let key = &c["name"];
            match action.get(key) {
                Some(v) => {
                    if v.as_str().map(has_jinja).unwrap_or(false) {
                        return TaskMatch::None;
                    }
                }
                None => {
                    ctx.raise(format!("'{key}'"));
                    return TaskMatch::None;
                }
            }
        }
        if let Some(c) = RE_VALUE_OF.captures(&error_message) {
            if let Some(v) = action.get(&c["name"]) {
                if v.as_str().map(has_jinja).unwrap_or(false) {
                    return TaskMatch::None;
                }
            }
        }
        if !is_ignored(&error_message) {
            results.push(
                ctx.m(file)
                    .msg(error_message)
                    .line(task.line())
                    .tag("args[module]")
                    .build(),
            );
        }
        if results.is_empty() {
            TaskMatch::None
        } else {
            TaskMatch::Many(results)
        }
    }
}
