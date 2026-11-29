//! Task and play rules (third group).

use super::helpers::rule_meta;
use crate::errors::{MatchError, TransformMeta};
use crate::file_utils::Lintable;
use crate::rules::{Ctx, Rule, TaskMatch};
use crate::utils::Task;
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::sync::Arc;

// ---- key-order ----

fn sort_index(name: &str) -> i32 {
    match name {
        "name" => 0,
        "block" => 2,
        "rescue" => 3,
        "always" => 4,
        _ => 1,
    }
}

/// Stable sort by the task property order.
pub fn sort_task_keys(keys: &[String]) -> Vec<String> {
    let mut sorted = keys.to_vec();
    sorted.sort_by_key(|k| sort_index(k));
    sorted
}

pub struct KeyOrderRule;
impl Rule for KeyOrderRule {
    rule_meta!(
        "KeyOrderRule",
        "key-order",
        "Ensure specific order of keys in mappings.",
        "",
        "LOW",
        ["formatting"],
        "6.6.2"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![(
            "key-order[task]".into(),
            "You can improve the task key order".into(),
        )]
    }
    fn has_transform(&self) -> bool {
        true
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" {
            return vec![];
        }
        let Some(m) = data.as_map() else { return vec![] };
        let keys: Vec<String> = m.items.iter().map(|(k, _)| k.py_str()).collect();
        let sorted = sort_task_keys(&keys);
        if keys != sorted {
            return vec![ctx
                .m(file)
                .msg(format!(
                    "You can improve the play key order to: {}",
                    sorted.join(", ")
                ))
                .tag("key-order[play]")
                .meta(TransformMeta::Text(sorted.join("\n")))
                .data(data)
                .build()];
        }
        vec![]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let Some(raw) = task.raw.as_map() else {
            return TaskMatch::None;
        };
        if raw.items.iter().any(|(k, _)| !k.is_str()) {
            ctx.raise("object has no attribute 'startswith'");
            return TaskMatch::None;
        }
        let keys: Vec<String> = raw
            .keys()
            .filter(|k| !k.starts_with('_'))
            .map(String::from)
            .collect();
        let sorted = sort_task_keys(&keys);
        if keys != sorted {
            return TaskMatch::Many(vec![ctx
                .m(file)
                .msg(format!(
                    "You can improve the task key order to: {}",
                    sorted.join(", ")
                ))
                .tag("key-order[task]")
                .meta(TransformMeta::Text(sorted.join("\n")))
                .build()]);
        }
        TaskMatch::None
    }
}

// ---- no-jinja-when ----

fn when_is_valid(when: &Node) -> bool {
    match &when.v {
        Value::Seq(items) => !items.iter().any(|item| {
            item.as_str()
                .map(|s| s.contains("{{") && s.contains("}}"))
                .unwrap_or(false)
        }),
        Value::Str(s) => !s.contains("{{") && !s.contains("}}"),
        _ => true,
    }
}

pub struct NoFormattingInWhenRule;
impl Rule for NoFormattingInWhenRule {
    rule_meta!(
        "NoFormattingInWhenRule",
        "no-jinja-when",
        "No Jinja2 in when.",
        "``when`` is a raw Jinja2 expression, remove redundant {{ }} from variable(s).",
        "HIGH",
        ["deprecations"],
        "6.20.0"
    );
    fn has_transform(&self) -> bool {
        true
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        let mut errors = Vec::new();
        let Some(roles) = data.get("roles").filter(|r| !r.is_null()) else {
            return errors;
        };
        let items: Vec<&Node> = match &roles.v {
            Value::Seq(s) => s.iter().collect(),
            Value::Map(_) | Value::Str(_) => vec![],
            _ => {
                ctx.raise(format!("'{}' object is not iterable", roles.py_type_name()));
                return errors;
            }
        };
        for role in items {
            let Some(when) = role.get("when") else { continue };
            if !when_is_valid(when) {
                errors.push(
                    ctx.m(file)
                        .details(format!("{{'when': {}}}", role.py_repr_internal()))
                        .data(role)
                        .build(),
                );
            }
        }
        errors
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        match task.raw.get("when") {
            Some(w) if !when_is_valid(w) => TaskMatch::True,
            _ => TaskMatch::None,
        }
    }
}

// ---- deprecated-local-action ----

pub struct TaskNoLocalActionRule;
impl Rule for TaskNoLocalActionRule {
    rule_meta!(
        "TaskNoLocalActionRule",
        "deprecated-local-action",
        "Do not use 'local_action', use 'delegate_to: localhost'.",
        "Do not use ``local_action``, use ``delegate_to: localhost``",
        "MEDIUM",
        ["deprecations"],
        "4.0.0"
    );
    fn has_transform(&self) -> bool {
        true
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        if task.raw.get("local_action").is_some() {
            TaskMatch::True
        } else {
            TaskMatch::None
        }
    }
}

// ---- role-name ----

static ROLE_NAME_REGEX: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[a-z][a-z0-9_]*$").unwrap());

fn contains_slash(n: &Node) -> Result<bool, String> {
    match &n.v {
        Value::Str(s) => Ok(s.contains('/')),
        Value::Seq(items) => Ok(items.iter().any(|i| i.as_str() == Some("/"))),
        Value::Map(m) => Ok(m.contains_key("/")),
        _ => Err(format!("argument of type '{}' is not iterable", n.py_type_name())),
    }
}

fn infer_role_name(meta: &std::path::Path, default: &str) -> Result<String, String> {
    if meta.is_file() {
        let text = std::fs::read_to_string(meta).map_err(|e| e.to_string())?;
        let data = crate::yaml::load(&text, None).map_err(|e| e.to_string())?;
        if let Some(d) = data {
            if let Some(name) = d.get("galaxy_info").and_then(|g| g.get("role_name")) {
                return Ok(name.py_str());
            }
        }
    }
    Ok(default.to_string())
}

pub struct RoleNames;
impl RoleNames {
    fn check(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        let mut result = Vec::new();
        if !["meta", "role", "playbook"].contains(&file.kind.as_str()) {
            return result;
        }
        let data = file.data();
        let path_msg = |name: &str| format!("Avoid using paths when importing roles. ({name})");
        if file.kind == "meta" && data.as_ref().map(|d| d.truthy()).unwrap_or(false) {
            let data = data.unwrap();
            if !data.is_map() {
                ctx.raise("object has no attribute 'get'");
                return vec![];
            }
            let deps: Vec<Node> = match data.get("dependencies").map(|d| (&d.v, d.py_type_name())) {
                None => vec![],
                Some((Value::Seq(s), _)) => s.clone(),
                Some((Value::Map(m), _)) => m.items.iter().map(|(k, _)| k.clone()).collect(),
                Some((Value::Str(s), _)) => s.chars().map(|c| Node::str(&c.to_string())).collect(),
                Some((_, t)) => {
                    ctx.raise(format!("'{t}' object is not iterable"));
                    return vec![];
                }
            };
            for role in &deps {
                let role_name = match &role.v {
                    Value::Map(m) => match m.get("role") {
                        Some(r) => r.clone(),
                        None => {
                            ctx.raise("'role'");
                            return vec![];
                        }
                    },
                    Value::Str(_) => role.clone(),
                    _ => {
                        ctx.raise("Role dependency has unexpected type.");
                        return vec![];
                    }
                };
                match contains_slash(&role_name) {
                    Ok(true) => result.push(
                        ctx.m(file)
                            .msg(path_msg(&role_name.py_str()))
                            .data(&role_name)
                            .tag("role-name[path]")
                            .build(),
                    ),
                    Ok(false) => {}
                    Err(e) => {
                        ctx.raise(e);
                        return vec![];
                    }
                }
            }
            return result;
        }
        if file.kind == "playbook" {
            let Some(data) = data else {
                ctx.raise("'NoneType' object is not iterable");
                return vec![];
            };
            let plays: Vec<&Node> = match &data.v {
                Value::Seq(s) => s.iter().collect(),
                _ => vec![],
            };
            for play in plays {
                let Some(pm) = play.as_map() else {
                    if play.is_null() {
                        ctx.raise("argument of type 'NoneType' is not iterable");
                        return vec![];
                    }
                    continue;
                };
                let Some(roles) = pm.get("roles") else { continue };
                let (mut line, mut column) = match play.pos {
                    Some(p) => (p.line, Some(p.col)),
                    None => (1, None),
                };
                let items: Vec<&Node> = match &roles.v {
                    Value::Seq(s) => s.iter().collect(),
                    Value::Null => {
                        ctx.raise("'NoneType' object is not iterable");
                        return vec![];
                    }
                    _ => vec![],
                };
                for role in items {
                    let role_name: Option<Node> = match &role.v {
                        Value::Map(m) => {
                            if let Some(p) = role.pos {
                                line = p.line;
                                column = Some(p.col);
                            }
                            match m.get("role") {
                                Some(r) => Some(r.clone()),
                                None => {
                                    ctx.raise("'role'");
                                    return vec![];
                                }
                            }
                        }
                        Value::Str(_) => Some(role.clone()),
                        _ => None,
                    };
                    let Some(name) = role_name.as_ref().and_then(|r| r.as_str()) else {
                        ctx.raise("Role dependency has unexpected type.");
                        return vec![];
                    };
                    if name.contains('/') {
                        result.push(
                            ctx.m(file)
                                .msg(path_msg(name))
                                .line(line)
                                .col(column)
                                .tag("role-name[path]")
                                .build(),
                        );
                    }
                }
            }
            return result;
        }
        let inferred = if file.kind == "role" {
            let default = file
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            infer_role_name(&file.path.join("meta").join("main.yml"), &default)
        } else {
            let resolved = crate::pyutil::resolve(&file.path);
            let default = resolved
                .ancestors()
                .nth(2)
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            infer_role_name(&file.path, &default)
        };
        let role_name = match inferred {
            Ok(n) => n,
            Err(e) => {
                ctx.raise(e);
                return vec![];
            }
        };
        let role_name = role_name
            .strip_prefix("ansible-role-")
            .unwrap_or(&role_name)
            .to_string();
        if !role_name.is_empty() && !ROLE_NAME_REGEX.is_match(&role_name) {
            result.push(
                ctx.m(file)
                    .msg(format!(
                        "Role name {role_name} does not match ``^[a-z][a-z0-9_]*$`` pattern."
                    ))
                    .build(),
            );
        }
        result
    }
}
impl Rule for RoleNames {
    rule_meta!(
        "RoleNames",
        "role-name",
        "Role name {0} does not match ``^[a-z][a-z0-9_]*$`` pattern.",
        "Role names are now limited to contain only lowercase alphanumeric characters, plus underline and start with an alpha character.",
        "HIGH",
        ["deprecations", "metadata"],
        "6.8.5"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![(
            "role-name[path]".into(),
            "Avoid using paths when importing roles.".into(),
        )]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        const NAMES: &[&str] = &[
            "ansible.builtin.import_role",
            "ansible.builtin.include_role",
            "ansible.legacy.import_role",
            "ansible.legacy.include_role",
            "import_role",
            "include_role",
        ];
        if !NAMES.contains(&task.module()) {
            return TaskMatch::None;
        }
        let Some(name) = task.arg("name") else {
            return TaskMatch::None;
        };
        match contains_slash(name) {
            Ok(true) => TaskMatch::Many(vec![ctx
                .m(file)
                .msg(format!(
                    "Avoid using paths when importing roles. ({})",
                    name.py_str()
                ))
                .line(task.line())
                .tag("role-name[path]")
                .build()]),
            Ok(false) => TaskMatch::None,
            Err(e) => {
                ctx.raise(e);
                TaskMatch::None
            }
        }
    }
    fn matchdir(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        self.check(file, ctx)
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        self.check(file, ctx)
    }
}

// ---- galaxy ----

pub struct GalaxyRule;
impl Rule for GalaxyRule {
    rule_meta!(
        "GalaxyRule",
        "galaxy",
        "Rule for checking collections.",
        "Confirm that collection's units are valid.",
        "MEDIUM",
        ["metadata"],
        "6.11.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        [
            ("galaxy[tags]", "galaxy.yaml must have one of the required tags"),
            ("galaxy[tags-format]", "galaxy.yaml one or more tags are not formatted properly."),
            ("galaxy[tags-length]", "galaxy.yaml one or more tags exceed character length."),
            ("galaxy[tags-count]", "galaxy.yaml has too many tags."),
            ("galaxy[no-changelog]", "No changelog found. Please add a changelog file. Refer to the galaxy.md file for more info."),
            ("galaxy[version-missing]", "galaxy.yaml should have version tag."),
            ("galaxy[no-runtime]", "meta/runtime.yml file not found."),
            ("galaxy[invalid-dependency-version]", "Invalid collection metadata. Dependency version spec range is invalid"),
            ("galaxy[no-repository]", "galaxy.yaml should have a repository key for publication to Galaxy. See https://docs.ansible.com/projects/ansible/latest/dev_guide/collections_galaxy_meta.html"),
            ("galaxy[no-license]", "galaxy.yaml should have a license or license_file key for publication to Galaxy. See https://docs.ansible.com/projects/ansible/latest/dev_guide/collections_galaxy_meta.html"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        static TAG_NAME_REGEXP: Lazy<fancy_regex::Regex> =
            Lazy::new(|| fancy_regex::Regex::new(r"^(?!.*__)[a-z][0-9a-z_]*$").unwrap());
        const REQUIRED: &[&str] = &[
            "application", "cloud", "database", "eda", "infrastructure", "linux", "monitoring",
            "networking", "security", "storage", "tools", "windows",
        ];
        const MAX_TAGS_COUNT: usize = 20;
        const MAX_LENGTH_TAG: usize = 64;
        if file.kind != "galaxy" {
            return vec![];
        }
        let mut results = Vec::new();
        let base_path = crate::pyutil::resolve(file.path.parent().unwrap_or(std::path::Path::new(".")));
        let changelog_found = [
            base_path.join("changelogs").join("changelog.yaml"),
            base_path.join("changelogs").join("changelog.yml"),
            base_path.join("CHANGELOG.rst"),
            base_path.join("CHANGELOG.md"),
        ]
        .iter()
        .any(|p| p.is_file());
        let tag_nodes: Vec<Node> = match data.get("tags").map(|t| (&t.v, t.py_type_name())) {
            None => vec![],
            Some((Value::Seq(s), _)) => s.clone(),
            Some((Value::Str(s), _)) => s.chars().map(|c| Node::str(&c.to_string())).collect(),
            Some((_, t)) => {
                ctx.raise(format!("'{t}' object is not iterable"));
                return vec![];
            }
        };
        let mut tags: Vec<String> = Vec::new();
        for t in &tag_nodes {
            match t.as_str() {
                Some(s) => tags.push(s.to_string()),
                None => {
                    ctx.raise(format!("expected string or bytes-like object, got '{}'", t.py_type_name()));
                    return vec![];
                }
            }
        }
        let invalid_format: Vec<&String> = tags
            .iter()
            .filter(|t| {
                let s = t.strip_suffix('\n').unwrap_or(t);
                !TAG_NAME_REGEXP.is_match(s).unwrap_or(false)
            })
            .collect();
        let invalid_length: Vec<&String> = tags
            .iter()
            .filter(|t| t.chars().count() > MAX_LENGTH_TAG)
            .collect();
        if let Some(deps) = data.get("dependencies").filter(|d| d.truthy()) {
            match deps.as_map() {
                Some(m) => {
                    for (dep, ver) in &m.items {
                        if ver.py_str().trim().is_empty() {
                            results.push(
                                ctx.m(file)
                                    .msg(format!(
                                        "Invalid collection metadata. Dependency version spec range is invalid for '{}'.",
                                        dep.py_str()
                                    ))
                                    .tag("galaxy[invalid-dependency-version]")
                                    .build(),
                            );
                        }
                    }
                }
                None => {
                    ctx.raise("object has no attribute 'items'");
                    return vec![];
                }
            }
        }
        if !changelog_found {
            results.push(
                ctx.m(file)
                    .msg("No changelog found. Please add a changelog file. Refer to the galaxy.md file for more info.")
                    .tag("galaxy[no-changelog]")
                    .build(),
            );
        }
        if tags.is_empty() || !tags.iter().any(|t| REQUIRED.contains(&t.as_str())) {
            let list: Vec<String> = REQUIRED.iter().map(|t| format!("'{t}'")).collect();
            results.push(
                ctx.m(file)
                    .msg(format!(
                        "galaxy.yaml must have one of the required tags: [{}]",
                        list.join(", ")
                    ))
                    .tag("galaxy[tags]")
                    .build(),
            );
        }
        if !invalid_format.is_empty() {
            results.push(
                ctx.m(file)
                    .msg(format!(
                        "galaxy.yaml must have properly formatted tags. Invalid tags: {}",
                        invalid_format.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",")
                    ))
                    .tag("galaxy[tags-format]")
                    .build(),
            );
        }
        if !invalid_length.is_empty() {
            results.push(
                ctx.m(file)
                    .msg(format!(
                        "galaxy.yaml tags must not exceed {MAX_LENGTH_TAG} characters. Invalid tags: {}",
                        invalid_length.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",")
                    ))
                    .tag("galaxy[tags-length]")
                    .build(),
            );
        }
        if tags.len() > MAX_TAGS_COUNT {
            results.push(
                ctx.m(file)
                    .msg(format!(
                        "galaxy.yaml exceeds {MAX_TAGS_COUNT} tags. Current count: {}",
                        tags.len()
                    ))
                    .tag("galaxy[tags-count]")
                    .build(),
            );
        }
        let has = |k: &str| data.get(k).is_some();
        if !has("version") {
            results.push(
                ctx.m(file)
                    .msg("galaxy.yaml should have version tag.")
                    .data(data)
                    .tag("galaxy[version-missing]")
                    .build(),
            );
            return results;
        }
        if !base_path.join("meta").join("runtime.yml").is_file() {
            results.push(
                ctx.m(file)
                    .msg("meta/runtime.yml file not found.")
                    .tag("galaxy[no-runtime]")
                    .build(),
            );
        }
        if !has("repository") {
            results.push(
                ctx.m(file)
                    .msg("galaxy.yaml should have a repository key for publication to Galaxy. See https://docs.ansible.com/projects/ansible/latest/dev_guide/collections_galaxy_meta.html")
                    .tag("galaxy[no-repository]")
                    .build(),
            );
        }
        if !has("license") && !has("license_file") {
            results.push(
                ctx.m(file)
                    .msg("galaxy.yaml should have a license or license_file key for publication to Galaxy. See https://docs.ansible.com/projects/ansible/latest/dev_guide/collections_galaxy_meta.html")
                    .tag("galaxy[no-license]")
                    .build(),
            );
        }
        results
    }
}

// ---- no-free-form ----

pub struct NoFreeFormRule;
impl Rule for NoFreeFormRule {
    rule_meta!(
        "NoFreeFormRule",
        "no-free-form",
        "Rule for detecting discouraged free-form syntax for action modules.",
        "Avoid free-form inside files as it can produce subtle bugs.",
        "MEDIUM",
        ["syntax", "risk"],
        "6.8.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "no-free-form[raw]".into(),
                "Avoid embedding `executable=` inside raw calls, use explicit args dictionary instead.".into(),
            ),
            (
                "no-free-form[raw-non-string]".into(),
                "Passing a non string value to `raw` module is neither documented or supported.".into(),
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
        static CMD_SHELL_RE: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"(chdir|creates|executable|removes|stdin|stdin_add_newline|warn)=").unwrap()
        });
        const INCLUSION: &[&str] = &[
            "include", "include_tasks", "import_playbook", "import_tasks",
            "ansible.builtin.include", "ansible.builtin.include_tasks",
            "ansible.builtin.import_playbook", "ansible.builtin.import_tasks",
        ];
        let mut results = Vec::new();
        let action = task.action();
        if INCLUSION.contains(&action) {
            return TaskMatch::None;
        }
        let action_value = task.raw.get(action);
        if task.module() == "raw" {
            match action_value.and_then(|v| v.as_str()) {
                Some(s) => {
                    if s.contains("executable=") {
                        results.push(
                            ctx.m(file)
                                .msg("Avoid embedding `executable=` inside raw calls, use explicit args dictionary instead.")
                                .line(task.line())
                                .tag("no-free-form[raw]")
                                .build(),
                        );
                    }
                }
                None => results.push(
                    ctx.m(file)
                        .msg("Passing a non string value to `raw` module is neither documented or supported.")
                        .line(task.line())
                        .tag("no-free-form[raw-non-string]")
                        .build(),
                ),
            }
        } else if let Some(s) = action_value.and_then(|v| v.as_str()) {
            if s.contains('=') {
                let is_cmd = [
                    "ansible.builtin.command",
                    "ansible.builtin.shell",
                    "ansible.windows.win_command",
                    "ansible.windows.win_shell",
                    "command",
                    "shell",
                    "win_command",
                    "win_shell",
                ]
                .contains(&task.module());
                let fail = if is_cmd { CMD_SHELL_RE.is_match(s) } else { true };
                if fail {
                    results.push(
                        ctx.m(file)
                            .msg(format!(
                                "Avoid using free-form when calling module actions. ({action})"
                            ))
                            .line(task.line())
                            .details(action)
                            .build(),
                    );
                }
            }
        }
        if results.is_empty() {
            TaskMatch::None
        } else {
            TaskMatch::Many(results)
        }
    }
}
