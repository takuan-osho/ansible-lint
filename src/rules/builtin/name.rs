//! `name`, `partial-become` and `schema` rules.

use super::helpers::rule_meta;
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::glob::globmatch;
use crate::rules::{default_matchyaml, Ctx, Rule, TaskMatch};
use crate::runner::has_jinja;
use crate::utils::Task;
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::sync::Arc;

// ---- name ----

pub struct NameRule;

/// `_find_full_stem` of the original.
fn find_full_stem(lintable: &Lintable, ctx: &Ctx) -> String {
    let mut dir = std::path::PathBuf::from(&lintable.dir);
    let stem = lintable
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let kind = lintable.kind.clone();
    let name_of = |p: &std::path::Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let mut stems = vec![name_of(&dir)];
    dir = dir.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let mut glob = String::new();
    for (key, value) in &ctx.options.kinds {
        if *key == kind {
            glob = value.clone();
        }
    }
    let mut guard = 0;
    while globmatch(&dir.join(&stem).to_string_lossy(), &glob) && guard < 64 {
        stems.insert(0, name_of(&dir));
        dir = dir.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        guard += 1;
    }
    if !stems.is_empty() && !kind.is_empty() && stems[0].starts_with(&kind) {
        stems.remove(0);
    }
    stems.push(stem);
    let parts: Vec<&str> = stems.iter().map(|s| s.as_str()).filter(|s| !s.is_empty()).collect();
    parts.join("/")
}

static RE_TEMPLATED_INSIDE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^.*\{\{.*\}\}.*\w.*\n?$").unwrap());

impl NameRule {
    fn check_name<'a>(
        &self,
        name: &'a Node,
        lintable: &'a Arc<Lintable>,
        data: Option<&'a Node>,
        ctx: &'a Ctx<'a>,
    ) -> Vec<MatchError> {
        let mut results = Vec::new();
        let Some(name_s) = name.as_str() else {
            ctx.raise("object has no attribute 'startswith'");
            return results;
        };
        let mut effective: &str = name_s;
        let full_stem = find_full_stem(lintable, ctx);
        let prefix: String = full_stem
            .split('/')
            .filter(|p| !p.is_empty())
            .map(|stem| ctx.options.task_name_prefix.replace("{stem}", stem))
            .collect();
        if lintable.kind == "tasks" && full_stem != "main" {
            if !name_s.starts_with(&prefix) {
                if ctx.options.enable_list.iter().any(|e| e == "name[prefix]") {
                    let mut b = ctx
                        .m(lintable)
                        .msg(format!("Task name should start with '{prefix}'."))
                        .tag("name[prefix]");
                    if let Some(d) = data {
                        b = b.data(d);
                    }
                    results.push(b.build());
                    return results;
                }
            } else {
                effective = &name_s[prefix.len()..];
            }
        }
        if let Some(first) = effective.chars().next() {
            if first.is_alphabetic() && first.is_lowercase() && !first.is_uppercase() {
                results.push(
                    ctx.m(lintable)
                        .msg("All names should start with an uppercase letter.")
                        .data(name)
                        .tag("name[casing]")
                        .build(),
                );
            }
        }
        if RE_TEMPLATED_INSIDE.is_match(name_s) {
            results.push(
                ctx.m(lintable)
                    .msg("Jinja templates should only be at the end of 'name'")
                    .data(name)
                    .tag("name[template]")
                    .build(),
            );
        }
        results
    }
}

impl Rule for NameRule {
    rule_meta!(
        "NameRule",
        "name",
        "Rule for checking task and play names.",
        "All tasks and plays should have a distinct name for readability and for ``--start-at-task`` to work",
        "MEDIUM",
        ["idiom"],
        "6.9.1"
    );
    fn ids(&self) -> Vec<(String, String)> {
        [
            ("name[play]", "All plays should be named."),
            ("name[missing]", "All tasks should be named."),
            ("name[prefix]", "Task name should start with a prefix."),
            ("name[casing]", "All names should start with an uppercase letter."),
            ("name[template]", "Jinja templates should only be at the end of 'name'"),
            ("name[unique]", "Task names should be unique within a play."),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
    }
    fn has_transform(&self) -> bool {
        true
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" || file.failed() {
            return vec![];
        }
        let Some(name) = data.get("name") else {
            return vec![ctx
                .m(file)
                .msg("All plays should be named.")
                .tag("name[play]")
                .data(data)
                .build()];
        };
        let results = self.check_name(name, file, Some(data), ctx);
        // `name[unique]` needs the `__line__` key of tasks, which is never
        // set with ansible-core 2.19+, so it never reports there. The walk
        // over the tasks still fails on entries that are not mappings.
        for section in ["pre_tasks", "tasks", "post_tasks", "handlers"] {
            let Some(tasks) = data.get(section).filter(|t| t.truthy()) else {
                continue;
            };
            match &tasks.v {
                Value::Seq(items) => {
                    for t in items {
                        if !t.is_map() {
                            let ty = match &t.v {
                                Value::Null => "NoneType",
                                Value::Str(_) => "str",
                                Value::Seq(_) => "list",
                                Value::Int(_) => "int",
                                Value::Bool(_) => "bool",
                                _ => "object",
                            };
                            ctx.raise(format!("'{ty}' object has no attribute 'get'"));
                            return vec![];
                        }
                    }
                }
                Value::Map(_) | Value::Str(_) => {
                    ctx.raise("'str' object has no attribute 'get'");
                    return vec![];
                }
                _ => {
                    ctx.raise(format!("'{}' object is not iterable", tasks.py_type_name()));
                    return vec![];
                }
            }
        }
        results
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        if file.failed() {
            return TaskMatch::None;
        }
        let results = match task.get("name").filter(|n| n.truthy()) {
            None => vec![ctx
                .m(file)
                .msg("All tasks should be named.")
                .line(task.line())
                .tag("name[missing]")
                .build()],
            Some(name) => {
                let data = file.data();
                self.check_name(name, file, data.as_deref(), ctx)
            }
        };
        if results.is_empty() {
            TaskMatch::None
        } else {
            TaskMatch::Many(results)
        }
    }
}

// ---- partial-become ----

pub struct BecomeUserWithoutBecomeRule;
impl Rule for BecomeUserWithoutBecomeRule {
    rule_meta!(
        "BecomeUserWithoutBecomeRule",
        "partial-become",
        "``become_user`` should have a corresponding ``become`` at the same level as itself.",
        "``become_user`` should have a corresponding ``become`` at the same level as itself.",
        "VERY_HIGH",
        ["unpredictability"],
        "6.20.0"
    );
    fn has_transform(&self) -> bool {
        true
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" {
            return vec![];
        }
        if data.get("become_user").is_some() && data.get("become").is_none() {
            return vec![ctx
                .m(file)
                .msg(self.shortdesc())
                .tag("partial-become[play]")
                .data(data)
                .build()];
        }
        vec![]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        if task.contains("become_user") && !task.contains("become") {
            return TaskMatch::Many(vec![ctx
                .m(file)
                .msg(self.shortdesc())
                .tag("partial-become[task]")
                .line(task.line())
                .build()]);
        }
        TaskMatch::None
    }
}

// ---- schema ----

pub const SCHEMA_DESCRIPTION: &str = " Returned errors will not include exact line numbers, but they will mention\nthe schema name being used as a tag, like ``schema[playbook]``,\n``schema[tasks]``.\n\nThis rule is not skippable and stops further processing of the file.\n\nIf incorrect schema was picked, you might want to either:\n\n* move the file to standard location, so its file is detected correctly.\n* use ``kinds:`` option in linter config to help it pick correct file type.\n";

pub struct ValidateSchemaRule;

impl ValidateSchemaRule {
    fn field_matches(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        let mut results = Vec::new();
        let Some(value) = data.get("become_method") else {
            return results;
        };
        let values = match ctx.ansible.become_plugins() {
            Ok(v) => v,
            Err(e) => {
                ctx.raise(e);
                return results;
            }
        };
        let is_jinja = value.as_str().map(has_jinja).unwrap_or(false);
        let known = value
            .as_str()
            .map(|s| values.iter().any(|v| v == s))
            .unwrap_or(false);
        if !is_jinja && !known {
            results.push(
                ctx.m(file)
                    .msg(format!(
                        "'become_method' must be one of the currently available values: {}",
                        values.join(", ")
                    ))
                    .data(value)
                    .details(SCHEMA_DESCRIPTION)
                    .tag(format!("schema[{}]", file.kind))
                    .build(),
            );
        }
        results
    }
}

/// Validate a file against the schema of its kind.
/// Returns the error messages (`validate_file_schema` of the original).
pub fn validate_file_schema(file: &Lintable) -> Result<Vec<String>, String> {
    let Some(schema) = crate::jsonschema::get_schema(&file.kind) else {
        return Ok(vec![format!(
            "Unable to find JSON Schema '{}' for '{}' file.",
            file.kind,
            file.path.display()
        )]);
    };
    let content = file.content().map_err(|e| e.message)?;
    let data = match crate::yaml::load_safe(&content) {
        Ok(d) => d,
        Err(e) if e.kind == "constructor" => {
            return Ok(vec![format!(
                "Failed to load YAML file '{}': {}",
                file.path.display(),
                e.problem
            )])
        }
        Err(e) => return Err(e.to_string()),
    };
    fn has_date(n: &Node) -> bool {
        match &n.v {
            Value::Date(_) => true,
            Value::Seq(s) => s.iter().any(has_date),
            Value::Map(m) => m.items.iter().any(|(_, v)| has_date(v)),
            _ => false,
        }
    }
    if let Some(d) = &data {
        if has_date(d) {
            return Err("Object of type date is not JSON serializable".into());
        }
    }
    let json = data.map(|d| d.to_json()).unwrap_or(serde_json::Value::Null);
    Ok(crate::jsonschema::validate_json_data(&json, schema)
        .into_iter()
        .collect())
}

impl Rule for ValidateSchemaRule {
    rule_meta!(
        "ValidateSchemaRule",
        "schema",
        "Perform JSON Schema Validation for known lintable kinds.",
        SCHEMA_DESCRIPTION,
        "VERY_HIGH",
        ["core"],
        "25.9.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        crate::jsonschema::SCHEMA_KINDS
            .iter()
            .map(|k| (format!("schema[{k}]"), String::new()))
            .collect()
    }
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if !data.truthy()
            || !["tasks", "handlers", "playbook"].contains(&file.kind.as_str())
            || file.failed()
        {
            return vec![];
        }
        self.field_matches(file, data, ctx)
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        if file.failed() {
            return TaskMatch::None;
        }
        let mut results = self.field_matches(file, &task.raw, ctx);
        for (key, msg) in [
            (
                "with_flattened",
                "with_flattened was moved to with_community.general.flattened in 2.10",
            ),
            (
                "with_filetree",
                "with_filetree was moved to with_community.general.filetree in 2.10",
            ),
            (
                "with_cartesian",
                "with_cartesian was moved to with_community.general.flattened in 2.10",
            ),
        ] {
            if task.raw.get(key).is_some() {
                results.push(
                    ctx.m(file)
                        .msg(msg)
                        .details(SCHEMA_DESCRIPTION)
                        .tag("schema[moves]")
                        .build(),
                );
            }
        }
        if results.is_empty() {
            TaskMatch::None
        } else {
            TaskMatch::Many(results)
        }
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        if file.failed() {
            return vec![];
        }
        if crate::jsonschema::schema_text(&file.kind).is_none() {
            return vec![];
        }
        let errors = match validate_file_schema(file) {
            Ok(e) => e,
            Err(e) => {
                ctx.raise(e);
                return vec![];
            }
        };
        if let Some(error) = errors.into_iter().next() {
            if error.starts_with("Failed to load YAML file") {
                crate::log_debug!(
                    "Ignored failure to load {} for schema validation, as !vault may cause it.",
                    file.repr()
                );
                return vec![];
            }
            return vec![ctx
                .m(file)
                .msg(error)
                .details(SCHEMA_DESCRIPTION)
                .tag(format!("schema[{}]", file.kind))
                .build()];
        }
        default_matchyaml(self, file, ctx)
    }
}
