//! `--fix`: rule specific transforms followed by reformatting.
//!
//! A port of `ansiblelint/transformer.py`, of the `transform` methods of
//! the rules and of the fix related parts of `__main__.py`.

use crate::config::{Fatal, Options, RC_INVALID_CONFIG};
use crate::errors::{compare, MatchError, TransformMeta};
use crate::file_utils::Lintable;
use crate::rules::RulesCollection;
use crate::runner::{get_matches, LintEnv, LintResult};
use crate::utils::PathKey;
use crate::yaml::rt_data::{Entry, FormattedYaml, RMap, RScalar, RSeq, Slots, RV, SK};
use crate::yaml::rt_parse::RtError;
use crate::{log_debug, log_error};
use once_cell::sync::Lazy;
use std::collections::BTreeSet;
use std::sync::Arc;

const FIX_NA_MSG: &str = "Rule specific fix not available for:";
const FIX_NOT_APPLIED_MSG: &str = "Rule specific fix not applied for:";
const FIX_FAILED_MSG: &str = "Rule specific fix failed for:";
const FIX_ISSUE_MSG: &str =
    "Please file an issue for this with the task or playbook that caused the error.";

const PLAYBOOK_TASK_KEYWORDS: &[&str] = &["tasks", "handlers", "pre_tasks", "post_tasks"];
const NESTED_TASK_KEYS: &[&str] = &["block", "always", "rescue"];

type TResult<T> = Result<T, String>;

/// `Transformer.effective_write_set`
pub fn effective_write_set(write_list: &[String]) -> BTreeSet<String> {
    let mut list: &[String] = write_list;
    if let Some(mut index) = write_list.iter().rposition(|v| v == "none") {
        if write_list.len() > index + 1 {
            index += 1;
        }
        list = &write_list[index..];
    }
    if list.iter().any(|v| v == "all") {
        return ["all".to_string()].into_iter().collect();
    }
    list.iter().cloned().collect()
}

fn only(set: &BTreeSet<String>, value: &str) -> bool {
    set.len() == 1 && set.contains(value)
}

// ------------------------------------------------------------------ paths

fn line_of(v: &RV) -> TResult<usize> {
    v.line().ok_or_else(|| "expected lc.line to be an int".to_string())
}

/// `get_path_to_play`
pub fn get_path_to_play(file: &Lintable, lineno: usize, data: &RV) -> TResult<Vec<PathKey>> {
    if lineno < 1 {
        return Err(format!("expected lineno >= 1, got {lineno}"));
    }
    let RV::Seq(seq) = data else { return Ok(vec![]) };
    if file.kind != "playbook" {
        return Ok(vec![]);
    }
    let line_index = lineno - 1;
    if line_index == 0 {
        return Ok(vec![]);
    }
    let mut prev_play_line_index = seq.lc.0;
    let last_play_index = seq.items.len();
    let mut last = None;
    for (play_index, play) in seq.items.iter().enumerate() {
        last = Some(play_index);
        let next_play_index = play_index + 1;
        let next_play_line_index = if last_play_index > next_play_index {
            Some(line_of(&seq.items[next_play_index])?)
        } else {
            None
        };
        let line = line_of(play)?;
        if line == line_index {
            return Ok(vec![PathKey::Index(play_index)]);
        }
        if play_index > 0 && prev_play_line_index < line_index && line_index < line {
            return Ok(vec![PathKey::Index(play_index - 1)]);
        }
        if next_play_index == last_play_index
            && line_index <= line
            && next_play_line_index.map(|n| line_index < n).unwrap_or(true)
        {
            return Ok(vec![PathKey::Index(play_index)]);
        }
        prev_play_line_index = line;
    }
    Ok(last.map(|i| vec![PathKey::Index(i)]).unwrap_or_default())
}

/// `get_path_to_task`
pub fn get_path_to_task(file: &Lintable, lineno: usize, data: &RV) -> TResult<Vec<PathKey>> {
    if lineno < 1 {
        return Err(format!("expected lineno >= 1, got {lineno}"));
    }
    if !["tasks", "handlers", "playbook"].contains(&file.kind.as_str()) {
        return Ok(vec![]);
    }
    let RV::Seq(seq) = data else {
        return Err("expected ruamel_data to be a CommentedSeq".to_string());
    };
    if file.kind == "playbook" {
        path_in_playbook(lineno, seq)
    } else {
        path_in_tasks_block(lineno, seq, None)
    }
}

fn path_in_playbook(lineno: usize, data: &RSeq) -> TResult<Vec<PathKey>> {
    let last_play_index = data.items.len();
    for (play_index, play) in data.items.iter().enumerate() {
        let next_play_index = play_index + 1;
        let next_play_line_index = if last_play_index > next_play_index {
            Some(line_of(&data.items[next_play_index])?)
        } else {
            None
        };
        // a line index of 0 counts as "none" here, as in the original
        if let Some(n) = next_play_line_index {
            if n != 0 && lineno > n {
                continue;
            }
        }
        let RV::Map(play) = play else {
            return Err("play is not a mapping".to_string());
        };
        for tasks_keyword in PLAYBOOK_TASK_KEYWORDS {
            let Some(pos) = play.position(tasks_keyword) else { continue };
            if !play.items[pos].value.truthy() {
                continue;
            }
            let next_block_line_index = match play.items.get(pos + 1) {
                None => None,
                Some(e) => Some(e.lc.ok_or_else(|| "no position for the key".to_string())?[0]),
            };
            let last_lineno_in_block = next_block_line_index.or(next_play_line_index);
            let RV::Seq(block) = &play.items[pos].value else {
                return Err("tasks is not a sequence".to_string());
            };
            let task_path = path_in_tasks_block(lineno, block, last_lineno_in_block)?;
            if !task_path.is_empty() {
                let mut out = vec![
                    PathKey::Index(play_index),
                    PathKey::Key(tasks_keyword.to_string()),
                ];
                out.extend(task_path);
                return Ok(out);
            }
        }
    }
    Ok(vec![])
}

fn path_in_tasks_block(
    lineno: usize,
    tasks_block: &RSeq,
    last_lineno: Option<usize>,
) -> TResult<Vec<PathKey>> {
    let line_index = lineno as i64 - 1;
    let last_line_index = last_lineno.map(|l| l as i64 - 1);
    let mut prev_task_line_index = tasks_block.lc.0 as i64;
    let last_task_index = tasks_block.items.len();
    let item_line = |idx: usize| -> TResult<i64> {
        let item = &tasks_block.items[idx];
        if item.is_null() {
            tasks_block
                .item_lc
                .get(idx)
                .map(|lc| lc.0 as i64)
                .ok_or_else(|| "no position for the item".to_string())
        } else {
            line_of(item).map(|l| l as i64)
        }
    };
    for (task_index, task) in tasks_block.items.iter().enumerate() {
        let next_task_index = task_index + 1;
        let next_task_line_index = if last_task_index > next_task_index {
            Some(item_line(next_task_index)?)
        } else {
            None
        };
        let task_line = item_line(task_index)?;
        match task {
            RV::Map(m) => {
                if m.items
                    .iter()
                    .any(|e| e.key.as_str().map(|k| NESTED_TASK_KEYS.contains(&k)).unwrap_or(false))
                {
                    let sub = path_in_nested(lineno, m, next_task_line_index)?;
                    if !sub.is_empty() {
                        let mut out = vec![PathKey::Index(task_index)];
                        out.extend(sub);
                        return Ok(out);
                    }
                }
            }
            v if v.is_null() => {}
            _ => return Err("task is not a mapping".to_string()),
        }
        if task_line == line_index {
            return Ok(vec![PathKey::Index(task_index)]);
        }
        if task_index > 0 && prev_task_line_index < line_index && line_index < task_line {
            return Ok(vec![PathKey::Index(task_index - 1)]);
        }
        if next_task_index == last_task_index
            && line_index > task_line
            && next_task_line_index.map(|n| line_index < n).unwrap_or(true)
            && last_line_index.map(|l| line_index <= l).unwrap_or(true)
        {
            return Ok(vec![PathKey::Index(task_index)]);
        }
        prev_task_line_index = task_line;
    }
    Ok(vec![])
}

fn path_in_nested(
    lineno: usize,
    task: &RMap,
    next_task_line_index: Option<i64>,
) -> TResult<Vec<PathKey>> {
    for (idx, e) in task.items.iter().enumerate() {
        let Some(task_key) = e.key.as_str() else { continue };
        if !NESTED_TASK_KEYS.contains(&task_key) || !e.value.truthy() {
            continue;
        }
        let next_task_key_line_index = match task.items.get(idx + 1) {
            Some(next) => {
                let lc = next.lc.ok_or_else(|| "no position for the key".to_string())?;
                if lc[2] < lineno {
                    continue;
                }
                Some(lc[0] as i64)
            }
            None => None,
        };
        let last_lineno_in_block = next_task_key_line_index.or(next_task_line_index);
        let RV::Seq(block) = &e.value else {
            return Err("nested block is not a sequence".to_string());
        };
        let sub = path_in_tasks_block(
            lineno,
            block,
            last_lineno_in_block.map(|l| l.max(0) as usize),
        )?;
        if !sub.is_empty() {
            let mut out = vec![PathKey::Key(task_key.to_string())];
            out.extend(sub);
            return Ok(out);
        }
    }
    Ok(vec![])
}

// ------------------------------------------------------------- transforms

/// `TransformMixin.seek`
fn seek<'a>(path: &[PathKey], data: &'a mut RV) -> TResult<&'a mut RV> {
    let mut target = data;
    for segment in path {
        target = match (segment, target) {
            (PathKey::Key(k), RV::Map(m)) => {
                m.get_mut(k).ok_or_else(|| format!("KeyError: '{k}'"))?
            }
            (PathKey::Index(i), RV::Seq(s)) => s
                .items
                .get_mut(*i)
                .ok_or_else(|| "IndexError: list index out of range".to_string())?,
            _ => return Err("cannot descend into the data".to_string()),
        };
    }
    Ok(target)
}

fn need_map(v: &mut RV) -> TResult<&mut RMap> {
    match v {
        RV::Map(m) => Ok(m),
        _ => Err("the target of the fix is not a mapping".to_string()),
    }
}

/// The part of a string between the n-th and the next separator
/// (`text.split(sep)[n]`).
fn split_nth<'a>(text: &'a str, sep: char, n: usize) -> TResult<&'a str> {
    text.split(sep)
        .nth(n)
        .ok_or_else(|| "IndexError: list index out of range".to_string())
}

fn normalize_value(val: &str) -> RV {
    let chars: Vec<char> = val.chars().collect();
    if chars.len() >= 2 && chars[0] == chars[chars.len() - 1] && (chars[0] == '"' || chars[0] == '\'')
    {
        let inner: String = chars[1..chars.len() - 1].iter().collect();
        return RV::Scalar(RScalar {
            style: Some(chars[0]),
            ..RScalar::new_str(&inner)
        });
    }
    RV::str(val)
}

fn has_unmatched_quote(val: &str) -> bool {
    let chars: Vec<char> = val.chars().collect();
    match chars.first() {
        Some(c) if *c == '"' || *c == '\'' => chars.len() == 1 || chars[chars.len() - 1] != *c,
        _ => false,
    }
}

fn new_map(items: Vec<(String, RV)>) -> RV {
    RV::Map(RMap {
        items: items
            .into_iter()
            .map(|(k, v)| Entry {
                key: RV::str(&k),
                value: v,
                lc: None,
            })
            .collect(),
        ..Default::default()
    })
}

/// `NoFreeFormRule._parse_module_opts` and `_sorted_module_opts`
fn parse_module_opts(value: &str) -> RV {
    let Ok(parts) = crate::utils::split_args(value) else {
        return new_map(vec![("cmd".to_string(), RV::str(value))]);
    };
    let mut opts: Vec<(String, RV)> = Vec::new();
    let mut cmd_parts: Vec<String> = Vec::new();
    for part in parts {
        if let Some((key, raw_value)) = part.split_once('=') {
            if has_unmatched_quote(raw_value) {
                return new_map(vec![("cmd".to_string(), RV::str(value))]);
            }
            let v = normalize_value(raw_value);
            match opts.iter_mut().find(|(k, _)| k == key) {
                Some(e) => e.1 = v,
                None => opts.push((key.to_string(), v)),
            }
        } else {
            cmd_parts.push(part);
        }
    }
    if !cmd_parts.is_empty() {
        let v = RV::str(&cmd_parts.join(" "));
        match opts.iter_mut().find(|(k, _)| k == "cmd") {
            Some(e) => e.1 = v,
            None => opts.push(("cmd".to_string(), v)),
        }
    }
    let keys: Vec<String> = opts.iter().map(|(k, _)| k.clone()).collect();
    let sorted = crate::rules::builtin::tasks3::sort_task_keys(&keys);
    let mut out = Vec::new();
    for k in sorted {
        if let Some(p) = opts.iter().position(|(key, _)| *key == k) {
            out.push(opts.remove(p));
        }
    }
    new_map(out)
}

static RE_JINJA: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"\{\{ (.*?) \}\}").unwrap());
static RE_QUOTED_STRING: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'"#).unwrap());

fn strip_redundant_jinja(value: &str) -> String {
    for quoted in RE_QUOTED_STRING.find_iter(value) {
        let q = quoted.as_str();
        let inner = &q[1..q.len() - 1];
        if inner.contains("{{") {
            return value.to_string();
        }
    }
    RE_JINJA.replace_all(value, "$1").into_owned()
}

/// `_transform_when_value` applied to the value of a key. Returns true if
/// the value changed.
fn transform_when_value(map: &mut RMap, key: &str) -> bool {
    let Some(pos) = map.position(key) else { return false };
    match &mut map.items[pos].value {
        RV::Seq(seq) => {
            let mut changed = false;
            for item in seq.items.iter_mut() {
                if let Some(s) = item.as_str() {
                    let new_item = strip_redundant_jinja(s);
                    if new_item != s {
                        if let RV::Scalar(sc) = item {
                            // `value[index] = new_item` keeps the quoting
                            sc.text = new_item;
                            sc.fold_pos.clear();
                            sc.comment = None;
                            sc.anchor = None;
                        }
                        changed = true;
                    }
                }
            }
            changed
        }
        v => match v.as_str() {
            Some(s) => {
                let new_value = strip_redundant_jinja(s);
                if new_value != s {
                    map.set(key, RV::str(&new_value));
                    true
                } else {
                    false
                }
            }
            None => false,
        },
    }
}

const WHEN_KEYS: &[&str] = &["when", "changed_when", "failed_when"];

fn transform_when_keys(task: &mut RMap) -> bool {
    let mut changed = false;
    let keys: Vec<String> = task
        .items
        .iter()
        .filter_map(|e| e.key.as_str().map(String::from))
        .collect();
    for key in keys {
        let is_roles_list = key == "roles" && matches!(task.get(&key), Some(RV::Seq(_)));
        if is_roles_list {
            if let Some(RV::Seq(roles)) = task.get_mut(&key) {
                for role in roles.items.iter_mut() {
                    let RV::Map(role) = role else { continue };
                    let role_keys: Vec<String> = role
                        .items
                        .iter()
                        .filter_map(|e| e.key.as_str().map(String::from))
                        .collect();
                    for rk in role_keys {
                        if WHEN_KEYS.contains(&rk.as_str()) && transform_when_value(role, &rk) {
                            changed = true;
                        }
                    }
                }
            }
        } else if WHEN_KEYS.contains(&key.as_str()) && transform_when_value(task, &key) {
            changed = true;
        }
    }
    changed
}

fn update_task_name(task_name: &str) -> String {
    let cap = |s: &str| -> String {
        let mut chars = s.chars();
        match chars.next() {
            Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
            None => String::new(),
        }
    };
    if let Some(p) = task_name.rfind('|') {
        let (file_name, rest) = (&task_name[..p], &task_name[p + 1..]);
        return format!("{} | {}", file_name.trim(), cap(rest.trim()));
    }
    cap(task_name)
}

/// `PartialBecomeRule._attach_comment_end`
fn attach_comment_end(obj: &mut RV, comment: Slots) {
    match obj {
        RV::Map(m) => {
            let Some(last) = m.items.len().checked_sub(1) else { return };
            if !m.items[last].value.is_collection() {
                let id = m.items[last].key.key_id();
                m.ca_items.retain(|(k, _)| *k != id);
                m.ca_items.push((id, comment));
                return;
            }
            attach_comment_end(&mut m.items[last].value, comment);
        }
        RV::Seq(s) => {
            let Some(last) = s.items.len().checked_sub(1) else { return };
            if !s.items[last].is_collection() {
                let idx = s.items.len();
                s.ca_items.retain(|(i, _)| *i != idx);
                s.ca_items.push((idx, comment));
                return;
            }
            attach_comment_end(&mut s.items[last], comment);
        }
        _ => {}
    }
}

/// The tasks of a block list, nested blocks first (`PartialBecomeRule._dive`).
/// Collects the paths of the tasks.
fn dive(data: &RV, prefix: &mut Vec<PathKey>, out: &mut Vec<Vec<PathKey>>) -> TResult<()> {
    let RV::Seq(seq) = data else {
        return Err("TypeError: object is not iterable".to_string());
    };
    for (i, item) in seq.items.iter().enumerate() {
        let RV::Map(m) = item else {
            return Err("task is not a mapping".to_string());
        };
        prefix.push(PathKey::Index(i));
        for nested in ["block", "rescue", "always"] {
            if let Some(v) = m.get(nested) {
                prefix.push(PathKey::Key(nested.to_string()));
                dive(v, prefix, out)?;
                prefix.pop();
            }
        }
        out.push(prefix.clone());
        prefix.pop();
    }
    Ok(())
}

/// `PartialBecomeRule._transform_play`
fn partial_become_play(play: &mut RV) -> TResult<()> {
    let task_groups = ["tasks", "pre_tasks", "post_tasks", "handlers"];
    let mut paths: Vec<Vec<PathKey>> = Vec::new();
    {
        let RV::Map(pm) = &*play else {
            return Err("play is not a mapping".to_string());
        };
        for group in task_groups {
            if let Some(v) = pm.get(group) {
                let mut prefix = vec![PathKey::Key(group.to_string())];
                dive(v, &mut prefix, &mut paths)?;
            }
        }
    }
    // not eligible when a task includes something or notifies a handler
    for p in &paths {
        let task = need_map(seek(p, play)?)?;
        let has_include = task.items.iter().any(|e| e.key.key_str().contains("include"));
        if has_include || task.contains("notify") {
            return Ok(());
        }
    }
    let mut remove_play_become_user = false;
    for p in &paths {
        let (b_in_p, bu_in_p, play_become, play_become_user) = {
            let pm = need_map(play)?;
            (
                pm.contains("become"),
                pm.contains("become_user"),
                pm.get("become").cloned(),
                pm.get("become_user").cloned(),
            )
        };
        let task_rv = seek(p, play)?;
        let (b_in_t, bu_in_t) = {
            let task = need_map(task_rv)?;
            (task.contains("become"), task.contains("become_user"))
        };
        if b_in_t && !bu_in_t && bu_in_p {
            let mut comment = None;
            {
                let task = need_map(task_rv)?;
                if task.items.last().and_then(|e| e.key.as_str()) == Some("become") {
                    comment = task.pop_comment("become");
                }
                let become_index = task.position("become").unwrap_or(0);
                task.insert(
                    become_index + 1,
                    "become_user",
                    play_become_user.clone().unwrap_or_else(RV::null),
                );
            }
            if let Some(c) = comment {
                attach_comment_end(task_rv, c);
            }
            remove_play_become_user = true;
        }
        if bu_in_t && !b_in_t && b_in_p {
            let task = need_map(task_rv)?;
            let become_user_index = task.position("become_user").unwrap_or(0);
            task.insert(
                become_user_index,
                "become",
                play_become.clone().unwrap_or_else(RV::null),
            );
        }
        if bu_in_t && !b_in_t && !b_in_p {
            let mut comment = None;
            {
                let task = need_map(task_rv)?;
                if task.items.last().and_then(|e| e.key.as_str()) == Some("become_user") {
                    comment = task.pop_comment("become_user");
                }
                task.pop("become_user");
            }
            if let Some(c) = comment {
                attach_comment_end(task_rv, c);
            }
        }
    }
    if remove_play_become_user {
        need_map(play)?.pop("become_user");
    }
    Ok(())
}

fn become_state(obj: &RV) -> TResult<(bool, bool)> {
    match obj {
        RV::Map(m) => Ok((m.contains("become"), m.contains("become_user"))),
        RV::Scalar(s) if s.kind == SK::Str => {
            // `"become" in "text"` is a substring test in the original
            Ok((s.text.contains("become"), s.text.contains("become_user")))
        }
        _ => Err("TypeError: argument is not iterable".to_string()),
    }
}

/// Rename a key of a mapping and keep the order of the keys.
fn rename_keys(map: &mut RMap, f: impl Fn(&str) -> Option<String>) {
    for e in map.items.iter_mut() {
        if let Some(k) = e.key.as_str() {
            if let Some(new_key) = f(k) {
                e.key = RV::str(&new_key);
            }
        }
    }
}

/// The `transform` method of the rule of a match.
fn rule_transform(m: &mut MatchError, file: &Lintable, data: Option<&mut RV>) -> TResult<()> {
    let rule_id = m.rule.id();
    let tag = m.tag.clone();
    // a file that is not YAML gives the rules a string
    let Some(data) = data else {
        return match rule_id {
            "yaml" => {
                if tag == "yaml[comments]" {
                    m.fixed = true;
                }
                Ok(())
            }
            "jinja" | "key-order" | "partial-become" => Ok(()),
            _ => Err("AttributeError: 'str' object cannot be transformed".to_string()),
        };
    };
    match rule_id {
        "command-instead-of-shell" => {
            if tag == "command-instead-of-shell" {
                let task = need_map(seek(&m.yaml_path, data)?)?;
                rename_keys(task, |k| {
                    k.contains("shell").then(|| "ansible.builtin.command".to_string())
                });
                m.fixed = true;
            }
        }
        "deprecated-local-action" => {
            let task_location = format!("{}:{}", file.name, m.lineno);
            let original = need_map(seek(&m.yaml_path, data)?)?;
            let mut target = RMap::new();
            let mut failure: Option<String> = None;
            for e in &original.items {
                if e.key.as_str() == Some("local_action") {
                    match &e.value {
                        RV::Map(v) => {
                            let Some(module) = v.get("module") else {
                                failure = Some(format!(
                                    "No 'module' key in local_action in task at {task_location}"
                                ));
                                break;
                            };
                            let rest: Vec<Entry> = v
                                .items
                                .iter()
                                .filter(|x| x.key.as_str() != Some("module"))
                                .cloned()
                                .collect();
                            let args = if rest.is_empty() {
                                RV::null()
                            } else {
                                RV::Map(RMap {
                                    items: rest,
                                    ..Default::default()
                                })
                            };
                            let id = module.key_id();
                            match target.items.iter().position(|x| x.key.key_id() == id) {
                                Some(p) => target.items[p].value = args,
                                None => target.items.push(Entry {
                                    key: module.clone(),
                                    value: args,
                                    lc: None,
                                }),
                            }
                        }
                        RV::Scalar(sc) if sc.kind == SK::Str => {
                            if sc.text.trim().is_empty() {
                                failure = Some(format!(
                                    "Empty local_action string in task at {task_location}"
                                ));
                                break;
                            }
                            let (module, args) = match sc.text.split_once(' ') {
                                Some((a, b)) => (a, RV::str(b)),
                                None => (sc.text.as_str(), RV::null()),
                            };
                            target.set(module, args);
                        }
                        other => {
                            let type_name = match other {
                                RV::Seq(_) => "CommentedSeq",
                                RV::Scalar(sc) => match sc.kind {
                                    SK::Null => "NoneType",
                                    SK::Bool(_) => "bool",
                                    SK::Int(_) => "int",
                                    SK::Float(_) => "ScalarFloat",
                                    _ => "TaggedScalar",
                                },
                                _ => "object",
                            };
                            failure = Some(format!(
                                "Unsupported local_action type '{type_name}' in task at {task_location}"
                            ));
                            break;
                        }
                    }
                    target.set("delegate_to", RV::str("localhost"));
                } else {
                    let id = e.key.key_id();
                    match target.items.iter().position(|x| x.key.key_id() == id) {
                        Some(p) => target.items[p].value = e.value.clone(),
                        None => target.items.push(e.clone()),
                    }
                }
            }
            if let Some(msg) = failure {
                m.fixed = false;
                m.message = msg;
                return Ok(());
            }
            m.fixed = true;
            original.items = target.items;
        }
        "fqcn" => {
            if m.rule.ids().iter().any(|(id, _)| *id == tag) {
                let (current, new) = match tag.as_str() {
                    "fqcn[action-core]" => {
                        let part = split_nth(&m.message, '(', 1)?;
                        let chars: Vec<char> = part.chars().collect();
                        let cur: String =
                            chars[..chars.len().saturating_sub(2)].iter().collect();
                        (cur, split_nth(&m.details, '`', 1)?.to_string())
                    }
                    "fqcn[action]" => (
                        split_nth(&m.details, '`', 1)?.to_string(),
                        split_nth(&m.message, '`', 1)?.to_string(),
                    ),
                    "fqcn[canonical]" => (
                        split_nth(&m.message, '`', 3)?.to_string(),
                        split_nth(&m.message, '`', 1)?.to_string(),
                    ),
                    _ => (String::new(), String::new()),
                };
                match seek(&m.yaml_path, data)? {
                    RV::Map(task) => {
                        let found = task.contains(&current);
                        rename_keys(task, |k| (k == current).then(|| new.clone()));
                        if found {
                            if let Some(c) = task.pop_comment(&current) {
                                task.set_comment(&new, c);
                            }
                        }
                    }
                    RV::Seq(_) => {}
                    _ => return Err("TypeError: object has no len()".to_string()),
                }
                m.fixed = true;
            }
        }
        "jinja" => {
            if tag != "jinja[spacing]" {
                return Ok(());
            }
            let Some(TransformMeta::JinjaSpacing {
                key,
                tokens,
                expected,
            }) = m.transform_meta.clone()
            else {
                return Ok(());
            };
            let Some(leaf) = key.last().cloned() else { return Ok(()) };
            let obj = seek(&m.yaml_path, data)?;
            // the first item with this key and value, below the top level
            fn find(
                v: &RV,
                leaf: &str,
                value: &str,
                path: &mut Vec<PathKey>,
                top: bool,
            ) -> Option<Vec<PathKey>> {
                const IGNORED: &[&str] = &["block", "ansible.builtin.block", "ansible.legacy.block"];
                match v {
                    RV::Map(m) => {
                        for e in &m.items {
                            let k = e.key.key_str();
                            if top && IGNORED.contains(&k.as_str()) {
                                continue;
                            }
                            if k == leaf && e.value.as_str() == Some(value) && !path.is_empty() {
                                let mut p = path.clone();
                                p.push(PathKey::Key(k));
                                return Some(p);
                            }
                            if e.value.is_collection() {
                                path.push(PathKey::Key(k));
                                let r = find(&e.value, leaf, value, path, false);
                                path.pop();
                                if r.is_some() {
                                    return r;
                                }
                            }
                        }
                        None
                    }
                    RV::Seq(s) => {
                        for (i, item) in s.items.iter().enumerate() {
                            if i.to_string() == leaf
                                && item.as_str() == Some(value)
                                && !path.is_empty()
                            {
                                let mut p = path.clone();
                                p.push(PathKey::Index(i));
                                return Some(p);
                            }
                            if item.is_collection() {
                                path.push(PathKey::Index(i));
                                let r = find(item, leaf, value, path, false);
                                path.pop();
                                if r.is_some() {
                                    return r;
                                }
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            if let Some(path) = find(obj, &leaf, &tokens, &mut Vec::new(), true) {
                let (parent_path, last) = path.split_at(path.len() - 1);
                match seek(parent_path, obj) {
                    Ok(RV::Map(parent)) => {
                        if let PathKey::Key(k) = &last[0] {
                            parent.set(k, RV::str(&expected));
                            m.fixed = true;
                        }
                    }
                    Ok(RV::Seq(parent)) => {
                        if let PathKey::Index(i) = &last[0] {
                            let mut new = RV::str(&expected);
                            crate::yaml::rt_data::keep_string_style(&parent.items[*i], &mut new);
                            parent.items[*i] = new;
                            m.fixed = true;
                        }
                    }
                    _ => log_error!("Unable to transform {tokens} -> {expected}"),
                }
            }
        }
        "key-order" => {
            let Some(TransformMeta::Text(fixed)) = m.transform_meta.clone() else {
                return Ok(());
            };
            if tag == "key-order[play]" || tag == "key-order[task]" {
                let map = need_map(seek(&m.yaml_path, data)?)?;
                for key in fixed.split('\n') {
                    if let Some(v) = map.pop(key) {
                        map.items.push(Entry {
                            key: RV::str(key),
                            value: v,
                            lc: None,
                        });
                    }
                }
                m.fixed = true;
            }
        }
        "name" => {
            if tag == "name[casing]" {
                let orig = {
                    let task = need_map(seek(&m.yaml_path, data)?)?;
                    task.get("name").cloned()
                };
                let Some(orig) = orig else { return Ok(()) };
                if !orig.truthy() {
                    return Ok(());
                }
                let Some(orig_name) = orig.as_str().map(String::from) else {
                    return Err("TypeError: the task name is not a string".to_string());
                };
                let updated = update_task_name(&orig_name);
                if let RV::Seq(plays) = data {
                    for item in plays.items.iter_mut() {
                        let RV::Map(play) = item else { continue };
                        let Some(tasks) = play.get_mut("tasks") else { continue };
                        let RV::Seq(tasks) = tasks else {
                            return Err("TypeError: tasks is not iterable".to_string());
                        };
                        for task in tasks.items.iter_mut() {
                            let RV::Map(task) = task else {
                                return Err("TypeError: task is not a mapping".to_string());
                            };
                            match task.get_mut("notify") {
                                Some(RV::Seq(list)) => {
                                    for n in list.items.iter_mut() {
                                        if n.as_str() == Some(orig_name.as_str()) {
                                            let mut new = RV::str(&updated);
                                            crate::yaml::rt_data::keep_string_style(n, &mut new);
                                            *n = new;
                                        }
                                    }
                                }
                                Some(v) if v.as_str() == Some(orig_name.as_str()) => {
                                    task.set("notify", RV::str(&updated));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let task = need_map(seek(&m.yaml_path, data)?)?;
                task.set("name", RV::str(&updated));
                m.fixed = true;
            }
        }
        "no-free-form" => {
            if !tag.contains("no-free-form") {
                return Ok(());
            }
            let task = need_map(seek(&m.yaml_path, data)?)?;
            if tag == "no-free-form" {
                let target_module = m.details.clone();
                for e in task.items.iter_mut() {
                    if e.key.as_str() == Some(target_module.as_str()) {
                        if let Some(v) = e.value.as_str() {
                            e.value = parse_module_opts(v);
                        }
                    }
                }
                m.fixed = true;
            } else if tag == "no-free-form[raw]" {
                // the original takes every item out and puts it back, so a
                // new `args` key lands right after the module key
                for _ in 0..task.items.len() {
                    let mut e = task.items.remove(0);
                    let v = e.value.as_str().map(String::from);
                    match v {
                        Some(v) if v.contains("executable") => {
                            let (raw_value, exec) = match crate::utils::split_args(&v) {
                                Err(_) => (v.clone(), None),
                                Ok(parts) => {
                                    let mut exec = None;
                                    let mut raw_parts = Vec::new();
                                    for part in parts {
                                        match part.strip_prefix("executable=") {
                                            Some(raw) => exec = Some(normalize_value(raw)),
                                            None => raw_parts.push(part),
                                        }
                                    }
                                    (raw_parts.join(" "), exec)
                                }
                            };
                            e.value = RV::str(&raw_value);
                            task.items.push(e);
                            if let Some(x) = exec {
                                let args = new_map(vec![("executable".to_string(), x)]);
                                match task.position("args") {
                                    Some(p) => task.items[p].value = args,
                                    None => task.items.push(Entry {
                                        key: RV::str("args"),
                                        value: args,
                                        lc: None,
                                    }),
                                }
                            }
                        }
                        _ => task.items.push(e),
                    }
                }
                m.fixed = true;
            }
        }
        "no-jinja-when" => {
            if tag != "no-jinja-when" {
                return Ok(());
            }
            if let RV::Map(task) = seek(&m.yaml_path, data)? {
                m.fixed = transform_when_keys(task);
            }
        }
        "no-log-password" => {
            if tag == "no-log-password" {
                let task = need_map(seek(&m.yaml_path, data)?)?;
                task.set("no_log", RV::bool(true));
                m.fixed = true;
            }
        }
        "partial-become" => {
            if !matches!(data, RV::Seq(_)) {
                return Ok(());
            }
            let check = |data: &mut RV, path: &[PathKey]| -> TResult<bool> {
                let (b, bu) = become_state(seek(path, data)?)?;
                Ok((b && bu) || (!b && !bu))
            };
            if check(data, &m.yaml_path)? {
                m.fixed = true;
                return Ok(());
            }
            if let RV::Seq(plays) = data {
                for play in plays.items.iter_mut() {
                    partial_become_play(play)?;
                }
            }
            if check(data, &m.yaml_path)? {
                m.fixed = true;
            }
        }
        "yaml" => {
            if tag == "yaml[comments]" {
                m.fixed = true;
            }
        }
        _ => {}
    }
    Ok(())
}

// ------------------------------------------------------------ transformer

pub struct Transformer<'a> {
    write_set: BTreeSet<String>,
    write_exclude_set: BTreeSet<String>,
    fix_comment_spaces: bool,
    options: &'a Options,
    yamllint: &'a crate::yamllint::YamlLintConfig,
}

impl<'a> Transformer<'a> {
    pub fn new(options: &'a Options, yamllint: &'a crate::yamllint::YamlLintConfig) -> Self {
        let listed = |tag: &str| {
            options.skip_list.iter().any(|t| t == tag) || options.warn_list.iter().any(|t| t == tag)
        };
        Transformer {
            write_set: effective_write_set(options.write_list()),
            write_exclude_set: effective_write_set(&options.write_exclude_list),
            fix_comment_spaces: !(listed("yaml[comments]") || listed("yaml")),
            options,
            yamllint,
        }
    }

    fn should_preserve_long_lines(&self) -> bool {
        if only(&self.write_set, "all") || self.write_set.contains("yaml") {
            return false;
        }
        self.options
            .warn_list
            .iter()
            .any(|t| t == "yaml[line-length]" || t == "yaml")
    }

    pub fn run(&self, result: &mut LintResult) -> Result<(), Fatal> {
        // matches per file, in the order of the examined files
        let mut files: Vec<Arc<Lintable>> = result.files.clone();
        let mut per_file: Vec<Vec<usize>> = vec![Vec::new(); files.len()];
        for (idx, m) in result.matches.iter().enumerate() {
            if m.ignored {
                continue;
            }
            let pos = files
                .iter()
                .position(|f| f.filename == m.filename || f.name == m.filename)
                .or_else(|| files.iter().position(|f| Arc::ptr_eq(f, &m.lintable)));
            match pos {
                Some(p) => per_file[p].push(idx),
                None => {
                    files.push(m.lintable.clone());
                    per_file.push(vec![idx]);
                }
            }
        }
        for (file, mut idxs) in files.into_iter().zip(per_file) {
            idxs.sort_by(|a, b| compare(&result.matches[*a], &result.matches[*b]));
            let mut file_is_yaml = file.base_kind == "text/yaml";
            let data = match file.content() {
                Ok(c) => c.to_string(),
                // a binary file or a directory
                Err(e) if e.type_name == "unicodedecodeerror" || e.type_name == "isadirectoryerror" => {
                    file_is_yaml = false;
                    String::new()
                }
                // any other error ends the original with a traceback
                Err(e) => {
                    let name = match e.type_name.as_str() {
                        "filenotfounderror" => "FileNotFoundError",
                        "permissionerror" => "PermissionError",
                        _ => "OSError",
                    };
                    return Err(Fatal::runtime(format!(
                        "Traceback (most recent call last):\n{name}: {}",
                        e.message
                    )));
                }
            };
            if file_is_yaml {
                let yaml = FormattedYaml::new(
                    self.yamllint.fmt_config(),
                    file.is_owned_by_ansible(),
                    self.fix_comment_spaces,
                );
                let mut doc = match yaml.load(&data) {
                    Ok(Some(doc)) => doc,
                    Ok(None) | Err(RtError::Composer(_)) => {
                        log_debug!(
                            "Ignored reformatting {} because current implementation in ruamel.yaml would drop comments. See https://sourceforge.net/p/ruamel-yaml/tickets/460/",
                            file.repr()
                        );
                        continue;
                    }
                    Err(RtError::Parser(_)) => {
                        log_error!("Invalid yaml, verify the file contents and try again.");
                        continue;
                    }
                    Err(RtError::Scanner(e)) => {
                        // the original stops with a traceback here
                        log_error!("Invalid yaml, verify the file contents and try again. {e}");
                        continue;
                    }
                    Err(RtError::Constructor(e)) => {
                        log_error!("Invalid yaml, verify the file contents and try again. {e}");
                        continue;
                    }
                };
                if !only(&self.write_set, "none") {
                    // `ruamel_data or data`: an empty collection is replaced
                    // by the text
                    if doc.data.truthy() {
                        self.do_transforms(&file, Some(&mut doc.data), true, &idxs, result);
                    } else {
                        self.do_transforms(&file, None, true, &idxs, result);
                    }
                }
                let width = if self.should_preserve_long_lines() {
                    Some(i64::MAX / 4)
                } else {
                    None
                };
                file.set_content(&yaml.dumps(&mut doc, width));
            } else if !only(&self.write_set, "none") {
                self.do_transforms(&file, None, false, &idxs, result);
            }
            if file.updated() {
                if let Err(e) = file.write(false) {
                    log_error!("Failed to write {}: {e}", file.repr());
                }
            }
        }
        Ok(())
    }

    fn do_transforms(
        &self,
        file: &Arc<Lintable>,
        mut data: Option<&mut RV>,
        file_is_yaml: bool,
        idxs: &[usize],
        result: &mut LintResult,
    ) {
        for &idx in idxs {
            let m = &mut result.matches[idx];
            let match_id = format!(
                "{}/{} {}:{}",
                m.tag,
                m.match_type.unwrap_or("None"),
                m.filename,
                m.lineno
            );
            if !m.rule.has_transform() {
                log_debug!("{FIX_NA_MSG} {match_id}");
                continue;
            }
            let mut definition: BTreeSet<String> =
                m.rule.tags().iter().map(|t| t.to_string()).collect();
            definition.insert(m.rule.id().to_string());
            if !definition.is_disjoint(&self.write_exclude_set)
                || only(&self.write_exclude_set, "all")
            {
                log_debug!("{FIX_NA_MSG} {match_id} because of write_exclude_list");
                continue;
            }
            if definition.is_disjoint(&self.write_set) && !only(&self.write_set, "all") {
                log_debug!("{FIX_NA_MSG} {match_id} because of write_list");
                continue;
            }
            if file_is_yaml && m.yaml_path.is_empty() {
                if let Some(d) = data.as_deref() {
                    let path = if m.match_type == Some("play") {
                        Some(get_path_to_play(file, m.lineno, d))
                    } else if m.task.is_some()
                        || ["tasks", "handlers", "playbook"].contains(&file.kind.as_str())
                    {
                        Some(get_path_to_task(file, m.lineno, d))
                    } else {
                        None
                    };
                    match path {
                        Some(Ok(p)) => m.yaml_path = p,
                        Some(Err(e)) => {
                            // the original stops with a traceback here
                            log_error!("{FIX_FAILED_MSG} {match_id}");
                            log_error!("{e}");
                            log_error!("{FIX_ISSUE_MSG}");
                            continue;
                        }
                        None => {}
                    }
                }
            }
            if m.tag == "yaml[comments]" && !self.fix_comment_spaces {
                log_debug!("{FIX_NA_MSG} {match_id} (comment spacing disabled)");
                continue;
            }
            if let Err(e) = rule_transform(m, file, data.as_deref_mut()) {
                log_error!("{FIX_FAILED_MSG} {match_id}");
                log_error!("{e}");
                log_error!("{FIX_ISSUE_MSG}");
                continue;
            }
            if m.fixed {
                log_debug!("Fixed, removed: {match_id}");
            } else {
                log_error!("{FIX_NOT_APPLIED_MSG} {match_id}");
            }
        }
    }
}

// ------------------------------------------------------------------ rerun

fn is_warn_list_match(m: &MatchError, warn_list: &[String]) -> bool {
    warn_list.iter().any(|w| {
        *w == m.tag || w == m.rule.id() || m.rule.tags().iter().any(|t| t == w)
    })
}

/// `fix` of `__main__.py`: transforms, then the re-check of `yaml` matches.
pub fn fix(
    options: &Options,
    result: &mut LintResult,
    rules: &RulesCollection,
    env: &LintEnv,
) -> Result<(), Fatal> {
    let mut acceptable: Vec<String> = vec!["all".to_string(), "none".to_string()];
    acceptable.extend(rules.known_transform_tags());
    let unknown: Vec<String> = options
        .write_list()
        .iter()
        .filter(|t| !acceptable.contains(t))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !unknown.is_empty() {
        acceptable.sort();
        log_error!(
            "Found invalid value(s) ({}) for --fix arguments, must be one of: {}. Valid values are limited by the configured profile.",
            unknown.join(", "),
            acceptable.join(", ")
        );
        return Err(Fatal::exit(RC_INVALID_CONFIG));
    }
    if !options.skip_list.iter().any(|t| t == "yaml") {
        Transformer::new(options, env.yamllint).run(result)?;
    }
    let match_count = result.matches.len();
    let mut resolved: Vec<(String, String)> = Vec::new();
    let mut claimed: Vec<(String, String, usize)> = Vec::new();
    let mut idx = result.matches.len();
    while idx > 0 {
        idx -= 1;
        log_debug!(
            "Fixing: ({} of {}) {}",
            match_count - idx,
            match_count,
            result.matches[idx].repr()
        );
        if result.matches[idx].fixed {
            result.matches.remove(idx);
            continue;
        }
        if result.matches[idx].rule.id() != "yaml" {
            continue;
        }
        let uid = (
            result.matches[idx].rule.id().to_string(),
            result.matches[idx].filename.clone(),
        );
        let warn = is_warn_list_match(&result.matches[idx], &options.warn_list);
        if resolved.contains(&uid) && !warn {
            result.matches.remove(idx);
            continue;
        }
        let mut opts = options.clone();
        opts.tags = vec![uid.0.clone()];
        opts.lintables = vec![uid.1.clone()];
        opts.skip_ansible_syntax_check = true;
        let new_env = LintEnv {
            options: &opts,
            ansible: env.ansible,
            yamllint: env.yamllint,
        };
        let new_results = get_matches(rules, &new_env)?;
        if warn {
            let m = &result.matches[idx];
            let best = new_results
                .matches
                .iter()
                .filter(|n| {
                    n.tag == m.tag
                        && n.filename == m.filename
                        && !claimed.contains(&(n.tag.clone(), n.filename.clone(), n.lineno))
                })
                .min_by_key(|n| (n.lineno as i64 - m.lineno as i64).abs());
            if let Some(best) = best {
                claimed.push((best.tag.clone(), best.filename.clone(), best.lineno));
                result.matches[idx] = best.clone();
            } else {
                log_debug!("Warn-list match not reproduced on rerun: {}", m.repr());
            }
            continue;
        }
        if new_results.matches.is_empty() {
            result.matches.remove(idx);
            resolved.push(uid);
            continue;
        }
        let m = &result.matches[idx];
        if new_results.matches.iter().any(|n| n.same_as(m)) {
            continue;
        }
        result.matches.remove(idx);
    }
    Ok(())
}
