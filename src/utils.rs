//! Task enumeration and normalization.
//!
//! The argument splitting (`split_args`, `parse_kv`) and the action
//! resolution (`ModuleArgsParser`) are native ports of the ansible-core
//! functions (GPL-3.0-or-later), so no Ansible process is needed for them.

use crate::config::NESTED_TASK_KEYS;
use crate::yaml::{Map, Node, Pos, Value};
use once_cell::sync::Lazy;
use regex::Regex;

pub const TASK_ATTRS: &[&str] = &[
    "action", "any_errors_fatal", "args", "async", "async_val", "become", "become_exe",
    "become_flags", "become_method", "become_user", "changed_when", "check_mode", "collections",
    "connection", "debugger", "delay", "delegate_facts", "delegate_to", "diff", "environment",
    "failed_when", "ignore_errors", "ignore_unreachable", "listen", "local_action", "loop",
    "loop_control", "loop_with", "module_defaults", "name", "no_log", "notify", "poll", "port",
    "register", "remote_user", "retries", "run_once", "static", "tags", "throttle", "timeout",
    "until", "vars", "when",
];

pub const FREEFORM_ACTIONS: &[&str] = &[
    "command", "ansible.builtin.command", "ansible.legacy.command", "raw", "ansible.builtin.raw",
    "ansible.legacy.raw", "script", "ansible.builtin.script", "ansible.legacy.script", "shell",
    "ansible.builtin.shell", "ansible.legacy.shell", "win_command",
    "ansible.builtin.win_command", "ansible.legacy.win_command", "win_shell",
    "ansible.builtin.win_shell", "ansible.legacy.win_shell", "ansible.windows.win_command",
    "ansible.windows.win_shell",
];

pub const BUILTIN_TASKS: &[&str] = &[
    "meta", "include_tasks", "include_role", "import_tasks", "import_role",
];

/// Keys the original uses internally. They are skipped when walking values.
pub const ANNOTATION_KEYS: &[&str] = &[
    "__file__",
    "__line__",
    "__skipped_rules__",
    "__ansible_module__",
    "__ansible_module_original__",
];

#[derive(Debug, Clone)]
pub struct ParserError {
    pub message: String,
}

fn perr<T>(msg: impl Into<String>) -> Result<T, ParserError> {
    Err(ParserError {
        message: msg.into(),
    })
}

fn get_quote_state(token: &str, mut quote_char: Option<char>) -> Option<char> {
    let mut prev: Option<char> = None;
    for cur in token.chars() {
        if (cur == '"' || cur == '\'') && prev != Some('\\') {
            match quote_char {
                Some(q) => {
                    if cur == q {
                        quote_char = None;
                    }
                }
                None => quote_char = Some(cur),
            }
        }
        prev = Some(cur);
    }
    quote_char
}

fn count_jinja2_blocks(token: &str, cur_depth: i64, open: &str, close: &str) -> i64 {
    let num_open = token.matches(open).count() as i64;
    let num_close = token.matches(close).count() as i64;
    let mut d = cur_depth;
    if num_open != num_close {
        d += num_open - num_close;
        if d < 0 {
            d = 0;
        }
    }
    d
}

/// `ansible.parsing.splitter.split_args`.
pub fn split_args(args: &str) -> Result<Vec<String>, ParserError> {
    if args.is_empty() {
        return Ok(vec![]);
    }
    let mut params: Vec<String> = Vec::new();
    let items: Vec<&str> = args.split('\n').collect();
    let mut quote_char: Option<char> = None;
    let mut inside_quotes = false;
    let mut print_depth = 0i64;
    let mut block_depth = 0i64;
    let mut comment_depth = 0i64;
    let n_items = items.len();
    for (itemidx, item) in items.iter().enumerate() {
        let tokens: Vec<&str> = item.split(' ').collect();
        let mut line_continuation = false;
        for (idx, token) in tokens.iter().enumerate() {
            if token.is_empty() && idx != 0 {
                if params.is_empty() {
                    params.push(String::new());
                }
                params.last_mut().unwrap().push(' ');
                continue;
            }
            if *token == "\\" && !inside_quotes {
                line_continuation = true;
                continue;
            }
            let was_inside_quotes = inside_quotes;
            quote_char = get_quote_state(token, quote_char);
            inside_quotes = quote_char.is_some();
            let mut appended = false;
            let in_jinja = print_depth != 0 || block_depth != 0 || comment_depth != 0;
            if inside_quotes && !was_inside_quotes && !in_jinja {
                params.push(token.to_string());
                appended = true;
            } else if in_jinja || inside_quotes || was_inside_quotes {
                if params.is_empty() {
                    params.push(String::new());
                }
                if idx == 0 && was_inside_quotes {
                    params.last_mut().unwrap().push_str(token);
                } else {
                    if idx > 0 {
                        params.last_mut().unwrap().push(' ');
                    }
                    params.last_mut().unwrap().push_str(token);
                }
                appended = true;
            }
            let prev = print_depth;
            print_depth = count_jinja2_blocks(token, print_depth, "{{", "}}");
            if print_depth != prev && !appended {
                params.push(token.to_string());
                appended = true;
            }
            let prev = block_depth;
            block_depth = count_jinja2_blocks(token, block_depth, "{%", "%}");
            if block_depth != prev && !appended {
                params.push(token.to_string());
                appended = true;
            }
            let prev = comment_depth;
            comment_depth = count_jinja2_blocks(token, comment_depth, "{#", "#}");
            if comment_depth != prev && !appended {
                params.push(token.to_string());
                appended = true;
            }
            if print_depth == 0
                && block_depth == 0
                && comment_depth == 0
                && !inside_quotes
                && !appended
                && !token.is_empty()
            {
                params.push(token.to_string());
            }
        }
        if n_items > 1 && itemidx != n_items - 1 && !line_continuation {
            if params.is_empty() {
                params.push(String::new());
            }
            params.last_mut().unwrap().push('\n');
        }
    }
    if print_depth != 0 || block_depth != 0 || comment_depth != 0 || inside_quotes {
        return perr(format!(
            "failed at splitting arguments, either an unbalanced jinja2 block or quotes: {args}"
        ));
    }
    Ok(params)
}

static ESCAPE_SEQUENCE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(\\U[a-fA-F0-9]{8}|\\u[a-fA-F0-9]{4}|\\x[a-fA-F0-9]{2}|\\N\{[^}]+\}|\\[\\'"abfnrtv])"#,
    )
    .unwrap()
});

fn decode_escapes(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    ESCAPE_SEQUENCE_RE
        .replace_all(s, |caps: &regex::Captures| {
            let m = &caps[0];
            let body = &m[1..];
            let first = body.chars().next().unwrap();
            match first {
                'U' | 'u' | 'x' => u32::from_str_radix(&body[1..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| m.to_string()),
                'N' => m.to_string(),
                '\\' => "\\".to_string(),
                '\'' => "'".to_string(),
                '"' => "\"".to_string(),
                'a' => "\x07".to_string(),
                'b' => "\x08".to_string(),
                'f' => "\x0c".to_string(),
                'n' => "\n".to_string(),
                'r' => "\r".to_string(),
                't' => "\t".to_string(),
                'v' => "\x0b".to_string(),
                _ => m.to_string(),
            }
        })
        .into_owned()
}

fn unquote(data: &str) -> String {
    let chars: Vec<char> = data.chars().collect();
    let n = chars.len();
    if n > 1
        && chars[0] == chars[n - 1]
        && (chars[0] == '"' || chars[0] == '\'')
        && chars[n - 2] != '\\'
    {
        return chars[1..n - 1].iter().collect();
    }
    data.to_string()
}

fn join_args(s: &[String]) -> String {
    let mut result = String::new();
    for p in s {
        if result.is_empty() || result.ends_with('\n') {
            result.push_str(p);
        } else {
            result.push(' ');
            result.push_str(p);
        }
    }
    result
}

const KV_RAW_KEEP: &[&str] = &[
    "creates",
    "removes",
    "chdir",
    "executable",
    "warn",
    "stdin",
    "stdin_add_newline",
    "strip_empty_ends",
];

/// `ansible.parsing.splitter.parse_kv`. Values keep the position of `args`.
pub fn parse_kv(args: &str, check_raw: bool, pos: Option<Pos>) -> Result<Map, ParserError> {
    let mut options = Map::new();
    let vargs = split_args(args)?;
    let mut raw_params: Vec<String> = Vec::new();
    for orig_x in &vargs {
        let x = decode_escapes(orig_x);
        if x.contains('=') {
            let chars: Vec<char> = x.chars().collect();
            let mut found = None;
            let mut pos_i = 0usize;
            loop {
                // x.index('=', pos + 1)
                let start = pos_i + 1;
                match chars.iter().skip(start).position(|c| *c == '=') {
                    Some(off) => {
                        pos_i = start + off;
                        if chars[pos_i - 1] != '\\' {
                            found = Some(pos_i);
                            break;
                        }
                    }
                    None => break,
                }
            }
            let Some(p) = found else {
                raw_params.push(x.replace("\\=", "="));
                continue;
            };
            let k: String = chars[..p].iter().collect();
            let v: String = chars[p + 1..].iter().collect();
            if check_raw && !KV_RAW_KEEP.contains(&k.as_str()) {
                raw_params.push(orig_x.clone());
            } else {
                options.insert_at(k.trim(), pos, Node::at(Value::Str(unquote(v.trim())), pos));
            }
        } else {
            raw_params.push(orig_x.clone());
        }
    }
    if !raw_params.is_empty() {
        options.insert_at(
            "_raw_params",
            pos,
            Node::at(Value::Str(join_args(&raw_params)), pos),
        );
    }
    Ok(options)
}

fn is_possibly_all_template(value: &str) -> bool {
    if value.starts_with("#jinja2:") {
        return true;
    }
    (value.starts_with("{%") || value.starts_with("{{") || value.starts_with("{#"))
        && (value.ends_with("%}") || value.ends_with("}}") || value.ends_with("#}"))
}

fn py_type_repr(n: &Node) -> String {
    match &n.v {
        Value::Null => "<class 'NoneType'>".into(),
        Value::Bool(_) => "<class 'bool'>".into(),
        Value::Int(_) => "<class 'ansible.module_utils._internal._datatag._AnsibleTaggedInt'>".into(),
        Value::Float(_) => {
            "<class 'ansible.module_utils._internal._datatag._AnsibleTaggedFloat'>".into()
        }
        Value::Str(_) => "<class 'ansible.module_utils._internal._datatag._AnsibleTaggedStr'>".into(),
        Value::Date(_) => {
            "<class 'ansible.module_utils._internal._datatag._AnsibleTaggedDate'>".into()
        }
        Value::Vault(_) => "<class 'ansible._internal._datatag._tags.EncryptedString'>".into(),
        Value::Seq(_) => {
            "<class 'ansible.module_utils._internal._datatag._AnsibleTaggedList'>".into()
        }
        Value::Map(_) => {
            "<class 'ansible.module_utils._internal._datatag._AnsibleTaggedDict'>".into()
        }
    }
}

pub struct ParsedAction {
    pub action: String,
    /// Position of the action name (the task key, or the action string).
    pub action_pos: Option<Pos>,
    pub args: Map,
    /// `None` when the task has no `delegate_to` (a sentinel in the original).
    pub delegate_to: Option<Node>,
}

/// Decides whether a task key is an action when action validation is on.
pub type ActionCheck<'a> = &'a (dyn Fn(&str) -> bool + Sync);

fn split_module_string(s: &str) -> Result<(String, String), ParserError> {
    let tokens = split_args(s)?;
    if tokens.is_empty() {
        // `tokens[0]` raises IndexError in the original
        return perr("list index out of range");
    }
    if tokens.len() > 1 {
        Ok((tokens[0].trim().to_string(), tokens[1..].join(" ")))
    } else {
        Ok((tokens[0].trim().to_string(), String::new()))
    }
}

fn update_map(target: &mut Map, source: &Map) {
    for (k, v) in &source.items {
        if let Some(existing) = target.items.iter_mut().find(|(ek, _)| ek.v == k.v) {
            existing.1 = v.clone();
        } else {
            target.items.push((k.clone(), v.clone()));
        }
    }
}

fn normalize_parameters(
    thing: &Node,
    action: Option<&str>,
    additional_args: Option<&Node>,
    task: &Map,
) -> Result<(Option<String>, Map), ParserError> {
    let task_origin = task.items.first().and_then(|(k, _)| k.pos).map(|p| (p.line, p.col));
    let task_repr = Node {
        v: Value::Map(task.clone()),
        pos: None,
        unsafe_tag: false,
    }
    .py_repr();
    let task_repr = task_repr.as_str();
    let mut final_args = Map::new();
    if let Some(aa) = additional_args {
        match &aa.v {
            Value::Str(s) if is_possibly_all_template(s) => {
                final_args.insert("_variable_params", aa.clone());
            }
            Value::Map(m) => update_map(&mut final_args, m),
            Value::Null => crate::output::deprecated(
                "Ignoring empty task `args` keyword.",
                Some("A mapping or template which resolves to a mapping is required."),
                task_origin,
                task_repr,
            ),
            _ => return perr("The value of the task `args` keyword is invalid."),
        }
    }
    let mut out_action = action.map(String::from);
    let args: Option<Map> = if let Some(action) = action {
        // new style
        match &thing.v {
            Value::Map(m) => Some(m.clone()),
            Value::Str(s) => {
                let check_raw = FREEFORM_ACTIONS.contains(&action);
                let kv = parse_kv(s, check_raw, thing.pos)?;
                if additional_args.is_some() {
                    let mut keys: Vec<String> = kv
                        .iter()
                        .map(|(k, _)| k.to_string())
                        .filter(|k| k != "_raw_params")
                        .collect();
                    keys.sort();
                    if !keys.is_empty() {
                        let list: Vec<String> =
                            keys.iter().map(|k| crate::yaml::value::py_str_repr(k)).collect();
                        crate::output::deprecated(
                            &format!("Merging legacy k=v args ({}) into task args.", list.join(", ")),
                            Some("Include all task args in the task `args` mapping."),
                            thing.pos.map(|p| (p.line, p.col)),
                            s,
                        );
                    }
                }
                Some(kv)
            }
            Value::Vault(_) => {
                let mut m = Map::new();
                m.insert("_raw_params", thing.clone());
                Some(m)
            }
            Value::Null => None,
            _ => {
                return perr(format!(
                    "unexpected parameter type in action: {}",
                    py_type_repr(thing)
                ))
            }
        }
    } else {
        // old style (action / local_action)
        let mut act = None;
        let mut args = None;
        match &thing.v {
            Value::Map(m) => {
                crate::output::deprecated(
                    "Using a mapping for `action` is deprecated.",
                    Some("Use a string value for `action`."),
                    thing.pos.map(|p| (p.line, p.col)),
                    &thing.py_repr(),
                );
                if let Some(module) = m.get("module") {
                    let (a, module_args) = split_module_string(&module.py_str())?;
                    let mut ar = m.clone();
                    let check_raw = FREEFORM_ACTIONS.contains(&a.as_str());
                    update_map(&mut ar, &parse_kv(&module_args, check_raw, module.pos)?);
                    ar.remove("module");
                    act = Some(a);
                    args = Some(ar);
                }
            }
            Value::Str(s) => {
                let (a, rest) = split_module_string(s)?;
                let check_raw = FREEFORM_ACTIONS.contains(&a.as_str());
                args = Some(parse_kv(&rest, check_raw, thing.pos)?);
                act = Some(a);
            }
            _ => {
                return perr(format!(
                    "unexpected parameter type in action: {}",
                    py_type_repr(thing)
                ))
            }
        }
        if let Some(a) = args.as_mut() {
            if !a.is_empty() && a.contains_key("args") {
                let tmp = a.remove("args").unwrap();
                match &tmp.v {
                    Value::Str(s) => update_map(a, &parse_kv(s, false, tmp.pos)?),
                    Value::Map(m) => update_map(a, m),
                    _ => {}
                }
            }
        }
        out_action = act;
        args
    };
    if let Some(a) = &args {
        let is_freeform = out_action
            .as_deref()
            .map(|x| FREEFORM_ACTIONS.contains(&x))
            .unwrap_or(false);
        if !a.is_empty() && !is_freeform {
            for (k, _) in a.iter() {
                if k.starts_with("_ansible_") {
                    return perr(format!(
                        "Invalid parameter specified beginning with keyword '_ansible_' for action '{}': '{}'. The prefix '_ansible_' is reserved for internal use only.",
                        out_action.clone().unwrap_or_else(|| "None".into()),
                        k
                    ));
                }
            }
        }
        update_map(&mut final_args, a);
    }
    Ok((out_action, final_args))
}

/// `ModuleArgsParser(task).parse()`.
pub fn parse_module_args(
    task: &Map,
    skip_action_validation: bool,
    is_action: Option<ActionCheck>,
) -> Result<ParsedAction, ParserError> {
    let mut action: Option<String> = None;
    let mut action_pos: Option<Pos> = None;
    let mut delegate_to = task.get("delegate_to").cloned();
    let mut args = Map::new();
    let additional_args = task.get("args");
    if let Some(thing) = task.get("action") {
        let (a, ar) = normalize_parameters(thing, None, additional_args, task)?;
        action = a;
        args = ar;
        action_pos = thing.get("module").map(|m| m.pos).unwrap_or(thing.pos);
    }
    if task.contains_key("local_action") {
        if action.is_some() {
            return perr("action and local_action are mutually exclusive");
        }
        let thing = task.get("local_action").unwrap();
        delegate_to = Some(Node::str("localhost"));
        let (a, ar) = normalize_parameters(thing, None, additional_args, task)?;
        action = a;
        args = ar;
        action_pos = thing.get("module").map(|m| m.pos).unwrap_or(thing.pos);
    }
    let mut first_non_task: Option<String> = None;
    for (k, value) in &task.items {
        let item = k.py_str();
        if TASK_ATTRS.contains(&item.as_str()) || item.starts_with("with_") {
            continue;
        }
        if first_non_task.is_none() {
            first_non_task = Some(item.clone());
        }
        let is_builtin_task = BUILTIN_TASKS.contains(&item.as_str())
            || item
                .strip_prefix("ansible.builtin.")
                .or_else(|| item.strip_prefix("ansible.legacy."))
                .map(|s| BUILTIN_TASKS.contains(&s))
                .unwrap_or(false);
        let is_candidate = if is_builtin_task || skip_action_validation {
            true
        } else {
            is_action.map(|f| f(&item)).unwrap_or(true)
        };
        if is_candidate {
            if let Some(a) = &action {
                return perr(format!("conflicting action statements: {a}, {item}"));
            }
            let (a, ar) = normalize_parameters(value, Some(&item), additional_args, task)?;
            action = a;
            args = ar;
            action_pos = k.pos;
        }
    }
    match action {
        Some(action) => Ok(ParsedAction {
            action,
            action_pos,
            args,
            delegate_to,
        }),
        None => match first_non_task {
            Some(bad) => perr(format!(
                "couldn't resolve module/action '{bad}'. This often indicates a misspelling, missing collection, or incorrect module path."
            )),
            None => perr("no module/action detected in task."),
        },
    }
}

/// True if the task holds a non-empty `block`, `always` or `rescue`.
pub fn is_nested_task(task: &Node) -> bool {
    match task.as_map() {
        Some(m) => NESTED_TASK_KEYS
            .iter()
            .any(|k| m.get(k).map(|v| v.truthy()).unwrap_or(false)),
        None => false,
    }
}

/// An error found while normalizing a task (`parser-error`).
#[derive(Debug, Clone)]
pub struct TaskError {
    pub message: String,
    pub line: usize,
    pub column: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Task {
    /// The task as written in the file.
    pub raw: Node,
    /// The normalized task: a mapping whose `action` key is a mapping with
    /// `__ansible_module__`, `__ansible_module_original__` and the arguments.
    pub normalized: Node,
    pub error: Option<TaskError>,
    pub filename: String,
    /// JSONPath-like position, for example `.[0].tasks[2].block[1]`.
    pub position: String,
    /// `tasks` or `handlers` (or the file kind).
    pub kind: String,
    /// True when the task has no `delegate_to` (a truthy sentinel in the
    /// original).
    pub delegate_to_missing: bool,
}

#[derive(Debug, Default)]
pub struct TaskList {
    pub tasks: Vec<std::sync::Arc<Task>>,
    /// Set when enumerating failed with a runtime error.
    pub error: Option<String>,
}

static LINE_COLUMN_REGEX: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"line (?P<line>\d+), column (?P<column>\d+)").unwrap());

impl Task {
    pub fn new(
        raw: &Node,
        filename: &str,
        position: String,
        kind: &str,
        skip_action_validation: bool,
        is_action: Option<ActionCheck>,
    ) -> Task {
        let mut task = Task {
            raw: raw.clone(),
            normalized: raw.clone(),
            error: None,
            filename: filename.to_string(),
            position,
            kind: kind.to_string(),
            delegate_to_missing: false,
        };
        match task.normalize(skip_action_validation, is_action) {
            Ok(n) => task.normalized = n,
            Err(e) => {
                task.error = Some(e);
                task.normalized = raw.clone();
            }
        }
        task
    }

    fn normalize(
        &mut self,
        skip_action_validation: bool,
        is_action: Option<ActionCheck>,
    ) -> Result<Node, TaskError> {
        const PARSED_KEYS: &[&str] = &["action", "local_action", "args", "delegate_to"];
        let raw = self.raw.as_map().cloned().unwrap_or_default();
        let mut result = Map::new();
        result.file = raw.file.clone();
        result.span = raw.span;
        result.skipped_rules = raw.skipped_rules.clone();
        let mut action_map = Map::new();
        if is_nested_task(&self.raw) {
            for (k, v) in &raw.items {
                if matches!(&k.v, Value::Str(s) if PARSED_KEYS.contains(&s.as_str())) {
                    continue;
                }
                result.items.push((k.clone(), v.clone()));
            }
            action_map.insert("__ansible_module__", Node::str("block/always/rescue"));
            action_map.insert(
                "__ansible_module_original__",
                Node::str("block/always/rescue"),
            );
            result.insert("action", Node::new(Value::Map(action_map)));
        } else {
            let parsed = match parse_module_args(&raw, skip_action_validation, is_action) {
                Ok(p) => p,
                Err(e) => {
                    let (mut line, mut column) = match self.raw.pos {
                        Some(p) => (p.line, Some(p.col)),
                        None => (0, None),
                    };
                    if line == 0 {
                        if let Some(c) = LINE_COLUMN_REGEX.captures(&e.message) {
                            line = c["line"].parse().unwrap_or(0);
                            column = c["column"].parse().ok();
                        }
                    }
                    return Err(TaskError {
                        message: e.message,
                        line: if line == 0 { 1 } else { line },
                        column: column.filter(|c| *c != 0),
                    });
                }
            };
            let mut action = parsed.action;
            let action_name_pos = parsed.action_pos;
            let mut arguments = parsed.args;
            match parsed.delegate_to {
                Some(d) => result.insert("delegate_to", d),
                None => self.delegate_to_missing = true,
            }
            if arguments.contains_key("_uses_shell") {
                action = "shell".to_string();
                arguments.remove("_uses_shell");
            }
            for (k, v) in &raw.items {
                if matches!(&k.v, Value::Str(s) if PARSED_KEYS.contains(&s.as_str()) || *s == action)
                {
                    continue;
                }
                result.items.push((k.clone(), v.clone()));
            }
            let short = action
                .strip_prefix("ansible.builtin.")
                .unwrap_or(&action)
                .to_string();
            action_map.insert("__ansible_module__", Node::str(&short));
            action_map.insert(
                "__ansible_module_original__",
                Node::at(Value::Str(action.clone()), action_name_pos),
            );
            update_map(&mut action_map, &arguments);
            // keep the position of the module arguments, when they are a mapping
            let action_pos = raw.get(&action).filter(|n| n.is_map()).and_then(|n| n.pos);
            result.insert("action", Node::at(Value::Map(action_map), action_pos));
        }
        result.insert("__ansible_action_type__", Node::str("task"));
        Ok(Node::at(Value::Map(result), self.raw.pos))
    }

    pub fn name(&self) -> Option<&str> {
        self.raw.get("name").and_then(|n| n.as_str())
    }

    /// Value of a key of the normalized task.
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.normalized.get(key)
    }

    /// The normalized `action` mapping.
    pub fn action_map(&self) -> Option<&Map> {
        self.get("action").and_then(|a| a.as_map())
    }

    /// `task["action"]["__ansible_module__"]` (short module name).
    pub fn module(&self) -> &str {
        self.action_map()
            .and_then(|a| a.get("__ansible_module__"))
            .and_then(|n| n.as_str())
            .unwrap_or("")
    }

    /// `task.action`: the module name as written.
    pub fn action(&self) -> &str {
        self.action_map()
            .and_then(|a| a.get("__ansible_module_original__"))
            .and_then(|n| n.as_str())
            .unwrap_or("")
    }

    /// An argument of the action.
    pub fn arg(&self, key: &str) -> Option<&Node> {
        self.action_map().and_then(|a| a.get(key))
    }

    /// `task.args`: the raw `args` value, or the action arguments.
    pub fn args(&self) -> Node {
        if let Some(a) = self.raw.get("args") {
            return a.clone();
        }
        let mut m = Map::new();
        if let Some(a) = self.action_map() {
            for (k, v) in &a.items {
                if matches!(&k.v, Value::Str(s) if ANNOTATION_KEYS.contains(&s.as_str())) {
                    continue;
                }
                m.items.push((k.clone(), v.clone()));
            }
        }
        Node::new(Value::Map(m))
    }

    pub fn skip_tags(&self) -> &[String] {
        self.raw
            .as_map()
            .map(|m| m.skipped_rules.as_slice())
            .unwrap_or(&[])
    }

    pub fn is_handler(&self) -> bool {
        self.kind == "handlers"
    }

    pub fn line(&self) -> usize {
        self.raw.pos.map(|p| p.line).filter(|l| *l != 0).unwrap_or(1)
    }

    /// `str(task)`, used in match details.
    pub fn display(&self) -> String {
        if let Some(name) = self.get("name") {
            if name.truthy() {
                return name.py_str();
            }
        }
        let Some(action) = self.get("action") else {
            return "None".to_string();
        };
        let Some(a) = action.as_map() else {
            return action.py_str();
        };
        let mut args: Vec<String> = Vec::new();
        for (k, v) in a.iter() {
            if [
                "__ansible_module__",
                "__ansible_module_original__",
                "_raw_params",
                "__line__",
                "__file__",
            ]
            .contains(&k)
            {
                continue;
            }
            args.push(format!("{k}={}", v.py_str()));
        }
        if let Some(rp) = a.get("_raw_params") {
            match &rp.v {
                Value::Seq(items) => {
                    for item in items {
                        for ch in item.py_str().chars() {
                            args.push(ch.to_string());
                        }
                    }
                }
                _ => args.push(rp.py_str()),
            }
        }
        format!(
            "{} {}",
            a.get("__ansible_module__").map(|n| n.py_str()).unwrap_or_default(),
            args.join(" ")
        )
    }

    /// True if the normalized task holds the key (Python `key in task`).
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

fn each_entry(
    data: &[Node],
    file: &str,
    kind: &str,
    position: &str,
    out: &mut TaskList,
    skip_action_validation: bool,
    is_action: Option<ActionCheck>,
) {
    for (index, entry) in data.iter().enumerate() {
        if !entry.truthy() {
            continue;
        }
        let pos = format!("{position}[{index}]");
        if let Some(m) = entry.as_map() {
            out.tasks.push(std::sync::Arc::new(Task::new(
                entry,
                file,
                pos.clone(),
                kind,
                skip_action_validation,
                is_action,
            )));
            for (k, v) in m.iter() {
                if NESTED_TASK_KEYS.contains(&k) && (v.is_seq() || v.is_map()) {
                    task_in_list(
                        v,
                        file,
                        kind,
                        &format!("{pos}.{k}"),
                        out,
                        skip_action_validation,
                        is_action,
                    );
                }
            }
        }
    }
}

/// Enumerate the tasks of a file (parents before their nested tasks).
pub fn task_in_list(
    data: &Node,
    file: &str,
    kind: &str,
    position: &str,
    out: &mut TaskList,
    skip_action_validation: bool,
    is_action: Option<ActionCheck>,
) {
    let Some(items) = data.as_seq() else { return };
    if kind == "playbook" {
        for (play_index, play) in items.iter().enumerate() {
            for attribute in ["tasks", "pre_tasks", "post_tasks", "handlers"] {
                let Some(m) = play.as_map() else { continue };
                match m.get(attribute) {
                    None => {}
                    Some(v) if v.is_null() => {}
                    Some(v) if v.is_seq() => {
                        let k = if attribute.contains("tasks") {
                            "tasks"
                        } else {
                            "handlers"
                        };
                        each_entry(
                            v.as_seq().unwrap(),
                            file,
                            k,
                            &format!("{position}[{play_index}].{attribute}"),
                            out,
                            skip_action_validation,
                            is_action,
                        );
                    }
                    Some(v) => {
                        if out.error.is_none() {
                            out.error = Some(format!(
                                "Key '{attribute}' defined, but bad value: '{}'",
                                v.py_str()
                            ));
                        }
                        return;
                    }
                }
            }
        }
    } else {
        each_entry(
            items,
            file,
            kind,
            position,
            out,
            skip_action_validation,
            is_action,
        );
    }
}

/// `get_cmd_args`: the command line of a command-like task.
pub fn get_cmd_args(task: &Task) -> String {
    let args = match task.arg("cmd") {
        Some(c) => c.clone(),
        None => task
            .arg("_raw_params")
            .cloned()
            .unwrap_or_else(|| Node::new(Value::Seq(vec![]))),
    };
    match &args.v {
        Value::Str(s) => s.clone(),
        Value::Seq(items) => items
            .iter()
            .map(|n| n.py_str())
            .collect::<Vec<_>>()
            .join(" "),
        _ => args.py_str(),
    }
}

pub fn get_first_cmd_arg(task: &Task) -> Option<String> {
    get_cmd_args(task)
        .split_whitespace()
        .next()
        .map(String::from)
}

pub fn get_second_cmd_arg(task: &Task) -> Option<String> {
    get_cmd_args(task)
        .split_whitespace()
        .nth(1)
        .map(String::from)
}

/// A key or an index on the way to a nested value.
#[derive(Debug, Clone, PartialEq)]
pub enum PathKey {
    Key(String),
    Index(usize),
}

/// Walk nested values: yields (key or index, value, path of the parent,
/// position of the key).
pub fn nested_items_path<'a>(
    data: &'a Node,
    ignored_keys: &[&str],
) -> Vec<(PathKey, &'a Node, Vec<PathKey>, Option<Pos>)> {
    fn inner<'a>(
        data: &'a Node,
        ignored_keys: &[&str],
        parent_path: &mut Vec<PathKey>,
        out: &mut Vec<(PathKey, &'a Node, Vec<PathKey>, Option<Pos>)>,
    ) {
        match &data.v {
            Value::Map(m) => {
                for (k, v) in &m.items {
                    let ks = k.py_str();
                    if ANNOTATION_KEYS.contains(&ks.as_str())
                        || ignored_keys.contains(&ks.as_str())
                    {
                        continue;
                    }
                    out.push((PathKey::Key(ks.clone()), v, parent_path.clone(), k.pos));
                    if v.is_map() || v.is_seq() {
                        parent_path.push(PathKey::Key(ks));
                        inner(v, &[], parent_path, out);
                        parent_path.pop();
                    }
                }
            }
            Value::Seq(items) => {
                for (i, v) in items.iter().enumerate() {
                    out.push((PathKey::Index(i), v, parent_path.clone(), None));
                    if v.is_map() || v.is_seq() {
                        parent_path.push(PathKey::Index(i));
                        inner(v, &[], parent_path, out);
                        parent_path.pop();
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut path = Vec::new();
    inner(data, ignored_keys, &mut path, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_args_basic() {
        assert_eq!(
            split_args("a=b c=\"foo bar\"").unwrap(),
            vec!["a=b", "c=\"foo bar\""]
        );
        assert_eq!(
            split_args("echo {{ a b }} x").unwrap(),
            vec!["echo", "{{ a b }}", "x"]
        );
        assert!(split_args("a 'unterminated").is_err());
    }

    #[test]
    fn parse_kv_raw() {
        let m = parse_kv("echo hi creates=/tmp/x a=b", true, None).unwrap();
        assert_eq!(m.get("_raw_params").unwrap().as_str(), Some("echo hi a=b"));
        assert_eq!(m.get("creates").unwrap().as_str(), Some("/tmp/x"));
        let m = parse_kv("src=a dest=\"b c\"", false, None).unwrap();
        assert_eq!(m.get("dest").unwrap().as_str(), Some("b c"));
    }
}
