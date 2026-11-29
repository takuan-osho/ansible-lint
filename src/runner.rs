//! Runner: collects lintables, runs the syntax check, follows includes and
//! runs the rules.
//!
//! Loading, syntax checks and rule execution run in parallel (one unit of
//! work per file). The result is sorted at the end, so the output order is
//! the same as in the original.

use crate::ansible::AnsibleBackend;
use crate::config::{Fatal, Options};
use crate::errors::{sorted_unique, MatchError};
use crate::file_utils::{
    discover_lintables, find_role_dir, path_is_inside, DataState, Lintable, LintableArgs,
};
use crate::glob;
use crate::pyutil;
use crate::rules::RulesCollection;
use crate::utils::{split_args, Task};
use crate::yaml::{Map, Node, Value};
use once_cell::sync::Lazy;
use rayon::prelude::*;
use regex::Regex;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub struct LintResult {
    pub matches: Vec<MatchError>,
    pub files: Vec<Arc<Lintable>>,
}

/// Everything the rules and the runner need to know about the run.
pub struct LintEnv<'a> {
    pub options: &'a Options,
    pub ansible: &'a dyn AnsibleBackend,
    pub yamllint: &'a crate::yamllint::YamlLintConfig,
}

const INCLUSION_ACTION_NAMES: &[&str] = &[
    "include",
    "include_tasks",
    "import_playbook",
    "import_tasks",
    "ansible.builtin.include",
    "ansible.builtin.include_tasks",
    "ansible.builtin.import_playbook",
    "ansible.builtin.import_tasks",
];

const ROLE_IMPORT_ACTION_NAMES: &[&str] = &[
    "ansible.builtin.import_role",
    "ansible.builtin.include_role",
    "ansible.legacy.import_role",
    "ansible.legacy.include_role",
    "import_role",
    "include_role",
];

static RE_HAS_JINJA: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)\{[\{%#].*[%#\}]\}").unwrap());
static RE_IS_FQCN: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\w+(\.\w+){2,100}$").unwrap());
static RE_STRIP_ANSI: Lazy<Regex> = Lazy::new(|| Regex::new(r"\x1b[^m]*m").unwrap());

pub fn has_jinja(value: &str) -> bool {
    RE_HAS_JINJA.is_match(value)
}

pub fn is_fqcn(value: &str) -> bool {
    RE_IS_FQCN.is_match(value)
}

fn parse_fqcn(name: &str) -> Vec<String> {
    if !is_fqcn(name) {
        return vec![String::new(), String::new(), name.to_string()];
    }
    name.split('.').map(String::from).collect()
}

/// Ansible `DataLoader.path_dwim`.
pub fn path_dwim(basedir: &str, given: &str) -> String {
    let given = {
        let chars: Vec<char> = given.chars().collect();
        let n = chars.len();
        if n > 1
            && chars[0] == chars[n - 1]
            && (chars[0] == '"' || chars[0] == '\'')
            && chars[n - 2] != '\\'
        {
            chars[1..n - 1].iter().collect::<String>()
        } else {
            given.to_string()
        }
    };
    let path = if given.starts_with('/') || given.starts_with('~') {
        given
    } else {
        format!("{}/{}", pyutil::abspath(basedir), given)
    };
    pyutil::abspath(&pyutil::expanduser(&pyutil::expandvars(&path)))
}

fn tokenize(value: &str) -> (Vec<String>, Vec<(String, String)>) {
    if !value.is_empty() && !value.contains('=') {
        return (vec![value.to_string()], vec![]);
    }
    let parts = split_args(value).unwrap_or_default();
    let mut args = Vec::new();
    let mut kwargs = Vec::new();
    for part in parts {
        match part.split_once('=') {
            Some((k, v)) => kwargs.push((k.to_string(), v.to_string())),
            None => args.push(part),
        }
    }
    (args, kwargs)
}

/// A failure while looking for children (a raised `MatchError`).
struct ChildError {
    message: Option<String>,
    lintable: Arc<Lintable>,
    /// The tag keeps the id of the rule the error was created with, while
    /// the match itself is reported by `load-failure`.
    tag: &'static str,
}

/// Number of worker threads (CPU count, limited by cgroups on Linux).
pub fn threads() -> usize {
    let os_cpu_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let read = |p: &str| std::fs::read_to_string(p).ok();
    let mut quota_period: Option<(String, String)> = None;
    if let Some(s) = read("/sys/fs/cgroup/cpu.max") {
        let mut it = s.split_whitespace();
        if let (Some(q), Some(p)) = (it.next(), it.next()) {
            quota_period = Some((q.to_string(), p.to_string()));
        }
    } else if let (Some(q), Some(p)) = (
        read("/sys/fs/cgroup/cpu/cpu.cfs_quota_us"),
        read("/sys/fs/cgroup/cpu/cpu.cfs_period_us"),
    ) {
        quota_period = Some((q.trim().to_string(), p.trim().to_string()));
    }
    if let Some((q, p)) = quota_period {
        if let (Ok(q), Ok(p)) = (q.parse::<f64>(), p.parse::<f64>()) {
            if q > 0.0 && p > 0.0 {
                return ((q / p).ceil() as usize).clamp(1, os_cpu_count);
            }
        }
    }
    os_cpu_count
}

pub struct Runner<'a> {
    pub rules: &'a RulesCollection,
    pub env: &'a LintEnv<'a>,
    pub lintables: Vec<Arc<Lintable>>,
    keys: HashSet<(String, String)>,
    tags: Vec<String>,
    skip_list: Vec<String>,
    exclude_paths: Vec<String>,
    project_dir: Option<String>,
    skip_ansible_syntax_check: bool,
    pub checked_files: Vec<Arc<Lintable>>,
}

struct KnownError {
    tag: &'static str,
    regex: Regex,
}

static OUTPUT_PATTERNS: Lazy<Vec<KnownError>> = Lazy::new(|| {
    let prefix = r"\[ERROR\]: ";
    let detail = r"\nOrigin: (?P<filename>[\w/\.\-]+):(?P<line>\d+):(?P<column>\d+)";
    let mk = |tag: &'static str, re: String| KnownError {
        tag,
        regex: Regex::new(&format!("(?ms){re}")).unwrap(),
    };
    vec![
        mk(
            "missing-file",
            r"(?P<title>Unable to retrieve file contents)\n(?P<details>Could not find or access '(?P<value>.*)'[^\n]*)".to_string(),
        ),
        mk(
            "no-file",
            format!(r"^{prefix}(?P<title>No file specified for [^\n]*){detail}"),
        ),
        mk("empty-playbook", "Empty playbook, nothing to do".to_string()),
        mk(
            "malformed",
            format!(
                r"^(statically imported: (?P<filename>[\w/\.\-]+)\n)?{prefix}(?P<title>A malformed block was encountered while loading (?:a )?block[^\n]*)"
            ),
        ),
        mk(
            "unknown-module",
            format!(r"^{prefix}(?P<title>couldn't resolve module/action [^\n]*){detail}"),
        ),
        mk("specific", format!(r"^{prefix}(?P<title>[^\n]*){detail}")),
    ]
});

impl<'a> Runner<'a> {
    pub fn new(
        lintables: Vec<Arc<Lintable>>,
        rules: &'a RulesCollection,
        env: &'a LintEnv<'a>,
    ) -> Runner<'a> {
        let options = env.options;
        let mut r = Runner {
            rules,
            env,
            lintables: Vec::new(),
            keys: HashSet::new(),
            tags: options.tags.clone(),
            skip_list: options.skip_list.clone(),
            exclude_paths: Vec::new(),
            project_dir: Some(pyutil::abspath(options.project_dir())),
            skip_ansible_syntax_check: options.skip_ansible_syntax_check,
            checked_files: Vec::new(),
        };
        let had_directory = lintables.iter().any(|l| l.is_dir());
        for item in lintables {
            item.explicit.store(true, Ordering::SeqCst);
            r.add(item);
        }
        r.expand_dirs();
        if had_directory {
            let snapshot = r.lintables.clone();
            for l in extend_with_roles(&snapshot) {
                r.add(l);
            }
        }
        if !options.exclude_paths.is_empty() {
            let paths: Vec<String> = options
                .exclude_paths
                .iter()
                .map(|p| pyutil::expandvars(&pyutil::expanduser(p.trim())))
                .collect();
            let abs: Vec<String> = paths.iter().map(|p| pyutil::abspath(p)).collect();
            r.exclude_paths = paths.into_iter().chain(abs).collect();
        }
        r
    }

    fn add(&mut self, l: Arc<Lintable>) -> bool {
        if self.keys.insert(l.key()) {
            self.lintables.push(l);
            true
        } else {
            false
        }
    }

    fn remove(&mut self, l: &Arc<Lintable>) {
        let key = l.key();
        self.keys.remove(&key);
        self.lintables.retain(|x| x.key() != key);
    }

    fn expand_dirs(&mut self) {
        if !self.lintables.iter().any(|l| l.is_dir()) {
            return;
        }
        let all_files = discover_lintables(self.env.options);
        let initial = self.lintables.len();
        let dirs: Vec<Arc<Lintable>> = self
            .lintables
            .iter()
            .filter(|l| l.is_dir())
            .cloned()
            .collect();
        for item in dirs {
            for filename in &all_files {
                if path_is_inside(Path::new(filename), &item.path) {
                    self.add(Lintable::new(filename));
                }
            }
        }
        let expanded = self.lintables.len() - initial;
        if expanded > 0 {
            crate::log_warning!(
                "Directory expansion discovered {expanded} file(s). If this is more than expected, use 'exclude_paths' in your ansible-lint configuration to narrow the scope. See: https://docs.ansible.com/projects/lint/configuring/"
            );
        }
    }

    pub fn is_excluded(&self, lintable: &Lintable) -> bool {
        if lintable.explicit.load(Ordering::SeqCst) {
            return false;
        }
        let abs_path = pyutil::path_str(&lintable.abspath);
        if let Some(pd) = &self.project_dir {
            if !pd.is_empty() && !abs_path.starts_with(pd.as_str()) {
                crate::log_debug!(
                    "Skipping {abs_path} as it is outside of the project directory."
                );
                return true;
            }
        }
        if let Some(cache_dir) = &self.env.options.cache_dir {
            if pyutil::resolve(&lintable.abspath).starts_with(pyutil::resolve(cache_dir)) {
                crate::log_debug!(
                    "Skipping {abs_path} as it is inside the runtime cache directory."
                );
                return true;
            }
        }
        let path_s = pyutil::path_str(&lintable.path);
        let repr = lintable.repr();
        self.exclude_paths.iter().any(|p| {
            abs_path.starts_with(p.as_str())
                || glob::path_match(&path_s, p)
                || glob::fnmatch(&abs_path, p)
                || glob::fnmatch(&repr, p)
        })
    }

    fn is_excluded_by_paths(&self, lintable: &Lintable) -> bool {
        let abs_path = pyutil::path_str(&lintable.abspath);
        self.exclude_paths
            .iter()
            .any(|p| abs_path.starts_with(p.as_str()) || glob::fnmatch(&abs_path, p))
    }

    fn build_load_failure_match(&self, lintable: &Arc<Lintable>) -> MatchError {
        let exc = lintable
            .exc
            .lock()
            .unwrap()
            .clone()
            .expect("load failure has a cause");
        let mut line = 1;
        let mut column = None;
        let mut detail = String::new();
        let mut sub_tag = String::new();
        let mut message = None;
        // only scanner and parser errors of the cause give `load-failure[yaml]`
        if let (Some(y), true) = (&exc.yaml, exc.yaml_is_cause) {
            if y.kind == "scanner" || y.kind == "parser" {
            sub_tag = "yaml".into();
            if !exc.arg0.is_empty() {
                message = Some(exc.arg0.clone());
            }
            detail = y.problem.clone();
            line = y.problem_mark.line + 1;
            column = Some(y.problem_mark.column + 1);
            }
        }
        let cause_str = match (&exc.yaml, exc.yaml_is_cause) {
            (Some(y), true) => crate::yaml::scanner::marked_error_str(y),
            _ => "None".to_string(),
        };
        MatchError::new(
            self.rules.internal("load-failure"),
            lintable,
            Some(message.unwrap_or_else(|| exc.message.clone())),
            Some(format!(
                "load-failure[{}]",
                if sub_tag.is_empty() { &exc.type_name } else { &sub_tag }
            )),
            line,
            column,
            if detail.is_empty() { cause_str } else { detail },
        )
    }

    fn filter_excluded_matches(&self, matches: Vec<MatchError>) -> Vec<MatchError> {
        matches
            .into_iter()
            .filter(|m| {
                if self.is_excluded(&m.lintable) {
                    return false;
                }
                let skips = m.lintable.line_skips.lock().unwrap();
                !skips
                    .get(&m.lineno)
                    .map(|s| s.contains(&m.tag))
                    .unwrap_or(false)
            })
            .collect()
    }

    pub fn run(&mut self) -> Vec<MatchError> {
        let mut matches = self.run_inner();
        // Outdated tags found in noqa comments become warnings (one per tag).
        let warnings: Vec<(String, Vec<(String, usize, String)>)> = {
            let mut w = crate::skip_utils::OUTDATED_TAG_WARNINGS.lock().unwrap();
            let mut v: Vec<_> = w.drain().collect();
            v.sort();
            v
        };
        for (old, mut places) in warnings {
            places.sort();
            if let Some((file, line, new)) = places.into_iter().next() {
                let lintable = Lintable::new(&file);
                matches.push(MatchError::new(
                    self.rules.internal("warning"),
                    &lintable,
                    Some(format!(
                        "Replaced outdated tag '{old}' with '{new}', replace it to avoid future errors"
                    )),
                    Some("warning[outdated-tag]".into()),
                    line,
                    None,
                    String::new(),
                ));
            }
        }
        crate::output::flush_deferred();
        matches.sort_by(crate::errors::compare);
        matches
    }

    fn run_inner(&mut self) -> Vec<MatchError> {
        let mut matches: Vec<MatchError> = Vec::new();

        // Load every file once, in parallel.
        // The log lines of every file are kept and printed below in file
        // order, like the original (which loads the files one by one).
        let mut load_logs: Vec<Vec<crate::output::Rec>> = self
            .lintables
            .par_iter()
            .map(|l| {
                crate::output::capture(|| {
                    if !l.is_dir() {
                        let _ = l.data_state();
                    }
                })
                .1
            })
            .collect();

        // remove excluded files and report load failures
        for (idx, lintable) in self.lintables.clone().into_iter().enumerate() {
            if self.is_excluded(&lintable) {
                crate::log_debug!("Excluded {}", lintable.repr());
                self.remove(&lintable);
                continue;
            }
            crate::output::replay(std::mem::take(&mut load_logs[idx]));
            let failed = matches!(lintable.data_state(), DataState::LoadFailed)
                && lintable.exc.lock().unwrap().is_some();
            if failed {
                if self.is_excluded_by_paths(&lintable) {
                    self.remove(&lintable);
                    continue;
                }
                matches.push(self.build_load_failure_match(&lintable));
                lintable.stop_processing.store(true, Ordering::SeqCst);
            }
            if !lintable.exists() {
                matches.push(MatchError::new(
                    self.rules.internal("load-failure"),
                    &lintable,
                    Some("File or directory not found.".into()),
                    Some("load-failure[not-found]".into()),
                    1,
                    None,
                    String::new(),
                ));
            }
        }

        // syntax check (parallel)
        if !self.skip_ansible_syntax_check {
            let files: Vec<Arc<Lintable>> = self
                .lintables
                .iter()
                .filter(|l| {
                    ["playbook", "role", "pattern"].contains(&l.kind.as_str())
                        && !l.stop_processing.load(Ordering::SeqCst)
                })
                .cloned()
                .collect();
            self.env.ansible.prepare_syntax_checks(files.len());
            let results: Vec<(Vec<MatchError>, Vec<crate::output::Rec>)> = files
                .par_iter()
                .map(|l| crate::output::capture(|| self.syntax_check_matches(l)))
                .collect();
            for (r, logs) in results {
                crate::output::replay(logs);
                matches.extend(r);
            }
            matches = self.filter_excluded_matches(matches);
        }

        // follow includes
        matches.extend(self.emit_matches());

        for m in &matches {
            if m.lintable.failed() {
                m.lintable.stop_processing.store(true, Ordering::SeqCst);
                let key = m.lintable.key();
                if let Some(l) = self.lintables.iter().find(|l| l.key() == key) {
                    l.stop_processing.store(true, Ordering::SeqCst);
                    l.mark_failed();
                }
            }
        }

        // run the rules (parallel, one job per file)
        let checked: HashSet<(String, String)> =
            self.checked_files.iter().map(|l| l.key()).collect();
        let todo: Vec<Arc<Lintable>> = self
            .lintables
            .iter()
            .filter(|f| {
                !(checked.contains(&f.key())
                    || f.kind.is_empty()
                    || f.failed()
                    || f.stop_processing.load(Ordering::SeqCst))
            })
            .cloned()
            .collect();
        let rule_matches: Vec<(Vec<MatchError>, Vec<crate::output::Rec>)> = todo
            .par_iter()
            .map(|file| {
                crate::output::capture(|| {
                    crate::log_debug!(
                        "Examining {} of type {}",
                        crate::file_utils::normpath(&pyutil::path_str(&file.path)),
                        file.kind
                    );
                    self.rules.run(file, self.env, &self.tags, &self.skip_list)
                })
            })
            .collect();
        for (r, logs) in rule_matches {
            crate::output::replay(logs);
            matches.extend(r);
        }
        for l in &self.lintables {
            if !checked.contains(&l.key()) {
                self.checked_files.push(l.clone());
            }
        }

        let matches = self.filter_excluded_matches(matches);
        sorted_unique(matches)
    }

    fn syntax_check_matches(&self, lintable: &Arc<Lintable>) -> Vec<MatchError> {
        let Some(default_rule) = self.rules.get("syntax-check") else {
            return vec![];
        };
        if !["playbook", "role"].contains(&lintable.kind.as_str()) {
            return vec![];
        }
        let options = self.env.options;
        let mut tmp: Option<PathBuf> = None;
        let playbook_path: PathBuf = if lintable.kind == "role" {
            let text = format!(
                "\n---\n- name: Temporary playbook for role syntax check\n  hosts: localhost\n  tasks:\n    - ansible.builtin.import_role:\n        name: {}\n",
                lintable.path.display()
            );
            match crate::file_utils::make_temp_file("play", ".yml", &text) {
                Ok(p) => {
                    tmp = Some(p.clone());
                    p
                }
                Err(_) => return vec![],
            }
        } else {
            lintable.path.clone()
        };
        let extra_vars = options
            .extra_vars
            .as_ref()
            .filter(|e| e.truthy())
            .map(|e| crate::formatters::py_json_dumps(&e.to_json()));
        let start = std::time::Instant::now();
        let run = self
            .env
            .ansible
            .syntax_check(&playbook_path, extra_vars.as_deref());
        crate::log_info!(
            "Executing syntax check on {} {} ({:.2}s)",
            lintable.kind,
            lintable.path.display(),
            start.elapsed().as_secs_f64()
        );
        let mut results = Vec::new();
        if run.rc != 0 {
            let stderr = RE_STRIP_ANSI.replace_all(&run.stderr, "").into_owned();
            let stdout = RE_STRIP_ANSI.replace_all(&run.stdout, "").into_owned();
            let mut details = if !stderr.is_empty() {
                if !stdout.is_empty() {
                    format!("{stderr}\n{stdout}")
                } else {
                    stderr.clone()
                }
            } else {
                stdout.clone()
            };
            let mut filename = lintable.clone();
            let mut lineno = 1;
            let mut column = None;
            let mut ignore_rc = false;
            for pattern in OUTPUT_PATTERNS.iter() {
                if let Some(c) = pattern.regex.captures(&stderr) {
                    let title = c
                        .name("title")
                        .map(|m| m.as_str())
                        .unwrap_or_else(|| c.get(0).unwrap().as_str())
                        .to_string();
                    details = c
                        .name("details")
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default();
                    lineno = c
                        .name("line")
                        .and_then(|m| m.as_str().parse().ok())
                        .unwrap_or(1);
                    let has_filename_group = pattern
                        .regex
                        .capture_names()
                        .flatten()
                        .any(|n| n == "filename");
                    filename = lintable.clone();
                    if has_filename_group {
                        if let Some(f) = c.name("filename").map(|m| m.as_str()) {
                            if !f.is_empty()
                                && pyutil::abspath(&pyutil::path_str(&lintable.path)) != f
                                && lintable.filename != f
                            {
                                filename = Lintable::new(f);
                            }
                        }
                    }
                    column = Some(
                        c.name("column")
                            .and_then(|m| m.as_str().parse().ok())
                            .unwrap_or(1),
                    );
                    if ["unknown-module", "specific"].contains(&pattern.tag)
                        && crate::config::nodeps()
                    {
                        ignore_rc = true;
                    } else {
                        results.push(MatchError::new(
                            default_rule,
                            &filename,
                            Some(title),
                            Some(format!("syntax-check[{}]", pattern.tag)),
                            lineno,
                            column,
                            details.clone(),
                        ));
                    }
                    break;
                }
            }
            if results.is_empty() && !ignore_rc {
                let mut cmd = vec![
                    "ansible-playbook".to_string(),
                    "--syntax-check".to_string(),
                    "-vv".to_string(),
                    pyutil::path_str(&playbook_path),
                ];
                if let Some(ev) = &extra_vars {
                    cmd.push("--extra-vars".into());
                    cmd.push(ev.clone());
                }
                results.push(MatchError::new(
                    self.rules.internal("internal-error"),
                    &filename,
                    Some(format!(
                        "Unexpected error code {} from execution of: {}",
                        run.rc,
                        cmd.join(" ")
                    )),
                    None,
                    lineno,
                    column,
                    details,
                ));
            }
        }
        if let Some(t) = tmp {
            let _ = std::fs::remove_file(t);
        }
        results
    }

    /// Follow includes, imports and roles; add the children to the set.
    fn emit_matches(&mut self) -> Vec<MatchError> {
        let mut out = Vec::new();
        let mut visited: HashSet<(String, String)> = HashSet::new();
        loop {
            let pending: Vec<Arc<Lintable>> = self
                .lintables
                .iter()
                .filter(|l| !visited.contains(&l.key()))
                .cloned()
                .collect();
            if pending.is_empty() {
                break;
            }
            for lintable in pending {
                visited.insert(lintable.key());
                if lintable.failed() || !lintable.exists() {
                    continue;
                }
                match self.find_children(&lintable) {
                    Ok(children) => {
                        for child in children {
                            if self.is_excluded(&child) {
                                continue;
                            }
                            self.add(child);
                        }
                    }
                    Err(e) => {
                        let mut m = MatchError::new(
                            self.rules.internal("load-failure"),
                            &e.lintable,
                            e.message,
                            Some(e.tag.to_string()),
                            1,
                            None,
                            String::new(),
                        );
                        if m.filename.is_empty() {
                            m.filename = pyutil::path_str(&lintable.path);
                        }
                        out.push(m);
                    }
                }
            }
        }
        out
    }

    fn find_children(&self, lintable: &Arc<Lintable>) -> Result<Vec<Arc<Lintable>>, ChildError> {
        if !lintable.exists() {
            return Ok(vec![]);
        }
        let fail = |message: Option<String>| ChildError {
            message,
            lintable: lintable.clone(),
            tag: "load-failure",
        };
        // Plugins next to the examined files can be used by them.
        {
            let parent = lintable.path.parent().unwrap_or(Path::new("."));
            let p = pyutil::path_str(parent);
            let playbook_dir = if p.is_empty() { ".".to_string() } else { p };
            let resolved = pyutil::path_str(&pyutil::resolve(parent));
            self.env.ansible.add_plugin_dirs(&[playbook_dir, resolved]);
        }
        let data: Arc<Node> = if lintable.kind == "role" {
            let mut role = Map::new();
            role.insert("role", Node::str(&pyutil::path_str(&lintable.path)));
            let mut m = Map::new();
            m.insert(
                "roles",
                Node::new(Value::Seq(vec![Node::new(Value::Map(role))])),
            );
            Arc::new(Node::new(Value::Map(m)))
        } else if lintable.kind == "plugin" {
            return Ok(self.plugin_children(lintable));
        } else if !["playbook", "tasks"].contains(&lintable.kind.as_str()) {
            return Ok(vec![]);
        } else if lintable.is_dir() {
            // the original reads the file again here, and a directory
            // cannot be read
            return Err(fail(None));
        } else {
            match lintable.data_state() {
                DataState::Loaded(Some(d)) => d,
                DataState::Loaded(None) => return Ok(vec![]),
                _ => return Err(fail(None)),
            }
        };
        if data.is_str() {
            return Err(fail(None));
        }
        let mut items: Vec<(String, &Node)> = Vec::new();
        match &data.v {
            Value::Map(m) => {
                for (k, v) in &m.items {
                    items.push((k.py_str(), v));
                }
            }
            Value::Seq(plays) => {
                for play in plays {
                    if let Some(m) = play.as_map() {
                        for (k, v) in &m.items {
                            items.push((k.py_str(), v));
                        }
                    }
                }
            }
            _ => {}
        }
        let mut results = Vec::new();
        for (k, v) in items {
            for child in self.play_children(lintable, &k, v)? {
                let path_str = pyutil::path_str(&child.path);
                if path_str.contains('$') || path_str.contains("{{") {
                    continue;
                }
                let mut valid = Vec::new();
                for token in split_args(&path_str).unwrap_or_default() {
                    if token.contains('=') {
                        break;
                    }
                    valid.push(token);
                }
                let path = valid.join(" ");
                if path != path_str {
                    let name = Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    results.push(Lintable::with(
                        &path,
                        LintableArgs {
                            kind: Some(child.kind.clone()),
                            parent: child.parent.clone(),
                            display_name: Some(name),
                            ..Default::default()
                        },
                    ));
                } else {
                    results.push(child);
                }
            }
        }
        Ok(results)
    }

    fn play_children(
        &self,
        lintable: &Arc<Lintable>,
        k: &str,
        v: &Node,
    ) -> Result<Vec<Arc<Lintable>>, ChildError> {
        if !v.truthy() {
            return Ok(vec![]);
        }
        let basedir = lintable.path.parent().unwrap_or(Path::new("."));
        let playbook_dir = std::env::var("ANSIBLE_PLAYBOOK_DIR")
            .unwrap_or_else(|_| pyutil::path_str(&pyutil::resolve(basedir)));
        let v = mini_template(v, &playbook_dir);
        let parent_type = lintable.kind.clone();
        match k {
            "tasks" | "pre_tasks" | "post_tasks" | "block" | "handlers" => {
                self.taskshandlers_children(lintable, k, &v, &parent_type)
            }
            "include"
            | "ansible.builtin.include"
            | "include_tasks"
            | "ansible.builtin.include_tasks"
            | "import_tasks"
            | "ansible.builtin.import_tasks" => {
                Ok(self.include_children(lintable, k, &v, &parent_type))
            }
            "import_playbook" | "ansible.builtin.import_playbook" => {
                Ok(self.import_playbook_children(lintable, &v, &parent_type))
            }
            "roles" | "dependencies" => self.roles_children(lintable, k, &v),
            _ => Ok(vec![]),
        }
    }

    fn include_children(
        &self,
        lintable: &Arc<Lintable>,
        k: &str,
        v: &Node,
        parent_type: &str,
    ) -> Vec<Arc<Lintable>> {
        let basedir = pyutil::path_str(lintable.path.parent().unwrap_or(Path::new(".")));
        let mut v = v.clone();
        if INCLUSION_ACTION_NAMES.contains(&k) {
            if let Some(f) = v.get("file") {
                v = f.clone();
            }
        }
        let Some(s) = v.as_str() else { return vec![] };
        if s.is_empty() || s.contains("{{") {
            return vec![];
        }
        let (args, kwargs) = tokenize(s);
        let file = if let Some(a) = args.first() {
            a.clone()
        } else if let Some((_, f)) = kwargs.iter().find(|(k, _)| k == "file") {
            f.clone()
        } else {
            return vec![];
        };
        let result = resolve_include_path(Some(lintable), &basedir, &file);
        vec![Lintable::with(
            &result,
            LintableArgs {
                kind: Some(parent_type.to_string()),
                parent: Some(lintable.clone()),
                ..Default::default()
            },
        )]
    }

    fn taskshandlers_children(
        &self,
        lintable: &Arc<Lintable>,
        k: &str,
        v: &Node,
        parent_type: &str,
    ) -> Result<Vec<Arc<Lintable>>, ChildError> {
        let basedir = pyutil::path_str(lintable.path.parent().unwrap_or(Path::new(".")));
        let mut results = Vec::new();
        let items = match &v.v {
            Value::Null | Value::Int(_) | Value::Str(_) | Value::Bool(_) => {
                return Err(ChildError {
                    message: Some(
                        "A malformed block was encountered while loading a block.".into(),
                    ),
                    lintable: lintable.clone(),
                    tag: "internal-error",
                })
            }
            Value::Seq(s) => s.clone(),
            Value::Map(m) => m.items.iter().map(|(k, _)| k.clone()).collect(),
            _ => vec![],
        };
        for task_handler in &items {
            if !task_handler.truthy() {
                continue;
            }
            if let Some(child) =
                task_handler_child(task_handler, &basedir, k, parent_type, lintable)
            {
                results.push(child);
                continue;
            }
            let Some(m) = task_handler.as_map() else { continue };
            if ROLE_IMPORT_ACTION_NAMES.iter().any(|x| m.contains_key(x)) {
                let task = Task::new(
                    task_handler,
                    &pyutil::path_str(&lintable.path),
                    String::new(),
                    "tasks",
                    self.env.options.skip_action_validation,
                    None,
                );
                if task.error.is_some() {
                    let e = task.error.unwrap();
                    return Err(ChildError {
                        message: Some(e.message),
                        lintable: lintable.clone(),
                        tag: "parser-error",
                    });
                }
                let module = task.module().to_string();
                let first = self
                    .env
                    .options
                    .lintables
                    .first()
                    .cloned()
                    .unwrap_or_else(|| ".".to_string());
                let name = task.arg("name");
                let name = match name {
                    None => {
                        return Err(ChildError {
                            message: Some(format!(
                                "Failed to find required 'name' key in {module}"
                            )),
                            lintable: Lintable::new(&first),
                            tag: "internal-error",
                        })
                    }
                    Some(n) => match n.as_str() {
                        Some(s) => s.to_string(),
                        None => {
                            return Err(ChildError {
                                message: Some(format!(
                                    "Value assigned to 'name' key on '{module}' is not a string."
                                )),
                                lintable: Lintable::new(&first),
                                tag: "parser-error",
                            })
                        }
                    },
                };
                if has_jinja(&name) {
                    continue;
                }
                results.extend(self.look_for_role_files(&basedir, &name));
                continue;
            }
            if !m.contains_key("block") {
                continue;
            }
            for elem in ["block", "rescue", "always"] {
                if let Some(sub) = m.get(elem) {
                    results.extend(self.taskshandlers_children(lintable, k, sub, parent_type)?);
                }
            }
        }
        Ok(results)
    }

    fn roles_children(
        &self,
        lintable: &Arc<Lintable>,
        k: &str,
        v: &Node,
    ) -> Result<Vec<Arc<Lintable>>, ChildError> {
        let basedir = pyutil::path_str(lintable.path.parent().unwrap_or(Path::new(".")));
        let mut results = Vec::new();
        let Some(items) = v.as_seq() else {
            return Ok(results);
        };
        for role in items {
            if let Some(m) = role.as_map() {
                if m.contains_key("role") || m.contains_key("name") {
                    let skip = match m.get("tags").map(|t| &t.v) {
                        Some(Value::Str(s)) => s.contains("skip_ansible_lint"),
                        Some(Value::Seq(t)) => {
                            t.iter().any(|n| n.as_str() == Some("skip_ansible_lint"))
                        }
                        _ => false,
                    };
                    if !skip {
                        let name = m.get("role").or_else(|| m.get("name")).unwrap();
                        let Some(name) = name.as_str() else {
                            return Err(ChildError {
                                message: None,
                                lintable: lintable.clone(),
                                tag: "load-failure",
                            });
                        };
                        results.extend(self.look_for_role_files(&basedir, name));
                    }
                } else if k != "dependencies" {
                    eprintln!(
                        "role dict {} does not contain a \"role\" or \"name\" key",
                        role.py_repr()
                    );
                    std::process::exit(1);
                }
            } else {
                results.extend(self.look_for_role_files(&basedir, &role.py_str()));
            }
        }
        Ok(results)
    }

    fn look_for_role_files(&self, basedir: &str, role: &str) -> Vec<Arc<Lintable>> {
        let Some(role_path) = self.rolepath(basedir, role) else {
            return vec![];
        };
        let mut results = Vec::new();
        for kind in ["tasks", "meta", "handlers", "vars", "defaults"] {
            let current = Path::new(&role_path).join(kind);
            walk_yaml_files(&current, &mut results);
        }
        results.iter().map(|p| Lintable::new(p)).collect()
    }

    fn rolepath(&self, basedir: &str, role: &str) -> Option<String> {
        let parts = parse_fqcn(role);
        let (ns, coll) = (parts[0].clone(), parts[1].clone());
        let role_name: Vec<String> = parts[2..].to_vec();
        let last = role_name.last().cloned().unwrap_or_default();
        let mut possible = vec![
            path_dwim(basedir, &format!("roles/{last}")),
            path_dwim(basedir, &last),
            path_dwim(basedir, &format!("../../../roles/{last}")),
            path_dwim(basedir, &format!("../../{last}")),
            path_dwim(basedir, &format!("../{last}")),
        ];
        if role_name.len() > 1 {
            let joined = role_name.join("/");
            possible.push(path_dwim(basedir, &format!("roles/{joined}")));
            possible.push(path_dwim(basedir, &joined));
            possible.push(path_dwim(basedir, &format!("../../{joined}")));
        }
        let cfg = self.env.ansible.config();
        for loc in &cfg.default_roles_path {
            possible.push(path_dwim(&pyutil::expanduser(loc), &last));
        }
        if !ns.is_empty() && !coll.is_empty() {
            for loc in &cfg.collections_paths {
                possible.push(path_dwim(
                    &pyutil::expanduser(loc),
                    &format!("ansible_collections/{ns}/{coll}/roles/{last}"),
                ));
            }
        }
        possible.push(path_dwim(basedir, ""));
        let found = possible.into_iter().find(|p| Path::new(p).is_dir());
        if let Some(role_path) = &found {
            self.env.ansible.add_plugin_dirs(&[role_path.clone()]);
        }
        found
    }

    fn import_playbook_children(
        &self,
        lintable: &Arc<Lintable>,
        v: &Node,
        parent_type: &str,
    ) -> Vec<Arc<Lintable>> {
        let Some(v) = v.as_str() else { return vec![] };
        let parts = parse_fqcn(v);
        let (ns, coll) = (parts[0].clone(), parts[1].clone());
        let mut playbook_path: Vec<String> = parts[2..].to_vec();
        let is_collection = !ns.is_empty() && !coll.is_empty();
        let possible: Vec<PathBuf> = if !is_collection {
            vec![lintable.path.parent().unwrap_or(Path::new(".")).join(v)]
        } else {
            let mut exts: Vec<String> = vec![".yml".into(), ".yaml".into()];
            if (v.ends_with(".yml") || v.ends_with(".yaml")) && playbook_path.len() > 1 {
                playbook_path.pop();
                let suffix = Path::new(v)
                    .extension()
                    .map(|e| format!(".{}", e.to_string_lossy()))
                    .unwrap_or_default();
                exts = vec![suffix];
            }
            let mut out = Vec::new();
            for loc in &self.env.ansible.config().collections_paths {
                for ext in &exts {
                    let mut rel = format!("ansible_collections/{ns}/{coll}/playbooks");
                    for p in &playbook_path[..playbook_path.len().saturating_sub(1)] {
                        rel.push('/');
                        rel.push_str(p);
                    }
                    rel.push('/');
                    rel.push_str(playbook_path.last().map(|s| s.as_str()).unwrap_or(""));
                    rel.push_str(ext);
                    out.push(PathBuf::from(path_dwim(&pyutil::expanduser(loc), &rel)));
                }
            }
            out
        };
        for p in possible {
            if !p.exists() {
                continue;
            }
            let ok = {
                let ps = pyutil::path_str(&p);
                self.env.ansible.has_playbook(&ps)
            };
            if !ok {
                let recheck = !is_collection
                    && self
                        .env
                        .options
                        .extra_vars
                        .as_ref()
                        .filter(|e| e.truthy())
                        .map(|e| {
                            let ev = crate::formatters::py_json_dumps(&e.to_json());
                            self.env.ansible.syntax_check(&p, Some(&ev)).rc == 0
                        })
                        .unwrap_or(false);
                if recheck {
                    return vec![Lintable::with_kind(&pyutil::path_str(&p), parent_type)];
                }
                crate::log_error!("Failed to load {v} playbook due to failing syntax check.");
                return vec![];
            }
            if is_collection {
                return vec![];
            }
            return vec![Lintable::with_kind(&pyutil::path_str(&p), parent_type)];
        }
        crate::log_error!("Failed to find {v} playbook.");
        vec![]
    }

    /// YAML examples inside a plugin (`EXAMPLES = ...`).
    fn plugin_children(&self, lintable: &Arc<Lintable>) -> Vec<Arc<Lintable>> {
        let Ok(content) = lintable.content() else {
            return vec![];
        };
        let Some((offset, examples)) = crate::plugin_docs::find_examples(&content) else {
            return vec![];
        };
        if examples.is_empty() {
            return vec![];
        }
        static FMT: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*# fmt: (\w+)").unwrap());
        let fmt = FMT
            .captures(examples.trim_start())
            .map(|c| c[1].to_string())
            .unwrap_or_else(|| "yaml".to_string());
        if fmt != "yaml" {
            return vec![];
        }
        let text = format!("---{examples}");
        let base = lintable
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Ok(tmp) = crate::file_utils::make_temp_file("tmp", &format!("_{base}.yaml"), &text)
        else {
            return vec![];
        };
        vec![Lintable::with(
            &lintable.name,
            LintableArgs {
                content: Some(text),
                kind: Some("yaml".into()),
                base_kind: Some("text/yaml".into()),
                parent: Some(lintable.clone()),
                line_offset: offset,
                display_name: None,
                path_override: Some(tmp),
            },
        )]
    }
}

fn walk_yaml_files(dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    let mut dirs = Vec::new();
    for p in entries {
        if p.is_dir() {
            dirs.push(p);
        } else {
            let lower = p
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if lower.ends_with(".yml") || lower.ends_with(".yaml") {
                out.push(pyutil::path_str(&p));
            }
        }
    }
    for d in dirs {
        walk_yaml_files(&d, out);
    }
}

/// Replace `{{ playbook_dir }}` in strings. Other templates are left as
/// they are (paths with templates are not followed).
fn mini_template(v: &Node, playbook_dir: &str) -> Node {
    static RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\{\{\s*playbook_dir\s*\}\}").unwrap());
    match &v.v {
        Value::Str(s) if s.contains("{{") => {
            if s.contains("lookup(") || s.contains("query(") || s.contains("q(") {
                return v.clone();
            }
            let mut n = v.clone();
            n.v = Value::Str(RE.replace_all(s, playbook_dir).into_owned());
            n
        }
        Value::Seq(items) => {
            let mut n = v.clone();
            n.v = Value::Seq(items.iter().map(|i| mini_template(i, playbook_dir)).collect());
            n
        }
        Value::Map(m) => {
            let mut nm = m.clone();
            for (_, val) in nm.items.iter_mut() {
                *val = mini_template(val, playbook_dir);
            }
            let mut n = v.clone();
            n.v = Value::Map(nm);
            n
        }
        _ => v.clone(),
    }
}

fn playbook_dir_of(lintable: &Arc<Lintable>) -> String {
    let mut visited: HashSet<String> = HashSet::new();
    let mut current = Some(lintable.clone());
    while let Some(c) = current {
        let key = pyutil::path_str(&c.path);
        if !visited.insert(key) {
            break;
        }
        if c.kind == "playbook" {
            return pyutil::path_str(c.path.parent().unwrap_or(Path::new(".")));
        }
        current = c.parent.clone();
    }
    pyutil::path_str(lintable.path.parent().unwrap_or(Path::new(".")))
}

fn include_search_basedirs(lintable: Option<&Arc<Lintable>>, basedir: &str) -> Vec<String> {
    let mut basedirs = vec![basedir.to_string()];
    let mut visited: HashSet<String> = HashSet::new();
    let mut parent = lintable.and_then(|l| l.parent.clone());
    while let Some(p) = parent {
        let key = pyutil::path_str(&p.path);
        if !visited.insert(key) {
            break;
        }
        if p.path.is_absolute() {
            let pb = pyutil::path_str(p.path.parent().unwrap_or(Path::new("/")));
            if !basedirs.contains(&pb) {
                basedirs.push(pb);
            }
        }
        parent = p.parent.clone();
    }
    if let Some(l) = lintable {
        let pd = playbook_dir_of(l);
        if !basedirs.contains(&pd) {
            basedirs.push(pd);
        }
    }
    basedirs
}

fn resolve_include_path(lintable: Option<&Arc<Lintable>>, basedir: &str, file_name: &str) -> String {
    for b in include_search_basedirs(lintable, basedir) {
        for cand in [
            path_dwim(&b, file_name),
            path_dwim(&format!("{b}/tasks"), file_name),
        ] {
            if Path::new(&cand).exists() {
                return cand;
            }
        }
    }
    let mut result = path_dwim(basedir, file_name);
    let mut search = basedir.to_string();
    loop {
        if Path::new(&result).exists() {
            return result;
        }
        let tasks_result = path_dwim(&format!("{search}/tasks"), file_name);
        if Path::new(&tasks_result).exists() {
            return tasks_result;
        }
        // os.path.dirname
        let new_basedir = match search.rfind('/') {
            Some(0) => "/".to_string(),
            Some(i) => search[..i].to_string(),
            None => String::new(),
        };
        if new_basedir == search {
            return result;
        }
        search = new_basedir;
        result = path_dwim(&search, file_name);
    }
}

fn task_handler_child(
    task_handler: &Node,
    basedir: &str,
    k: &str,
    parent_type: &str,
    lintable: &Arc<Lintable>,
) -> Option<Arc<Lintable>> {
    let child_type = if parent_type == "playbook" { k } else { parent_type };
    let m = task_handler.as_map()?;
    // The original iterates a set of names; a task holds at most one of them.
    for key in INCLUSION_ACTION_NAMES {
        let Some(action_args) = m.get(key) else { continue };
        let mut file_name = String::new();
        if let Some(s) = action_args.as_str() {
            let (args, kwargs) = tokenize(s);
            if args.len() == 1 {
                file_name = args[0].clone();
            } else if let Some((_, f)) = kwargs.iter().find(|(k, v)| k == "file" && !v.is_empty())
            {
                file_name = f.clone();
            } else {
                continue;
            }
        }
        if let Some(f) = action_args.get("file") {
            if f.truthy() {
                file_name = f.py_str();
            }
        }
        if file_name.is_empty() {
            continue;
        }
        let f = resolve_include_path(Some(lintable), basedir, &file_name);
        return Some(Lintable::with(
            &f,
            LintableArgs {
                kind: Some(child_type.to_string()),
                parent: Some(lintable.clone()),
                ..Default::default()
            },
        ));
    }
    None
}

/// Detect roles among the lintables.
pub fn extend_with_roles(lintables: &[Arc<Lintable>]) -> Vec<Arc<Lintable>> {
    let mut out: Vec<Arc<Lintable>> = Vec::new();
    let mut keys: HashSet<(String, String)> = lintables.iter().map(|l| l.key()).collect();
    for lintable in lintables {
        let Some(role_path) = find_role_dir(&lintable.path) else {
            continue;
        };
        let role = Lintable::new(&pyutil::path_str(&role_path));
        if role.kind == "role" && keys.insert(role.key()) {
            crate::log_debug!("Added role: {}", role.repr());
            out.push(role);
        }
    }
    out
}

/// Detect files and directories that are lintable.
pub fn get_lintables(options: &Options) -> Vec<Arc<Lintable>> {
    let mut lintables: Vec<Arc<Lintable>> = Vec::new();
    if !options.lintables.is_empty() {
        for arg in &options.lintables {
            // Python's Path("") is ".", so an empty argument is the current
            // directory (it comes from `--fix=` before the file arguments)
            let arg = if arg.is_empty() { "." } else { arg.as_str() };
            lintables.push(Lintable::new(arg));
        }
    } else {
        let files = discover_lintables(options);
        lintables = files.par_iter().map(|f| Lintable::new(f)).collect();
        let roles = extend_with_roles(&lintables);
        lintables.extend(roles);
    }
    lintables
}

/// Get matches for the given rules and options.
pub fn get_matches(rules: &RulesCollection, env: &LintEnv) -> Result<LintResult, Fatal> {
    let options = env.options;
    let lintables = get_lintables(options);
    for rule in &rules.rules {
        if rule.tags().contains(&"unskippable") {
            for entry in options.skip_list.iter().chain(options.warn_list.iter()) {
                if entry == rule.id() || entry.starts_with(&format!("{}[", rule.id())) {
                    return Err(Fatal::runtime(format!(
                        "Rule '{}' is unskippable, you cannot use it in 'skip_list' or 'warn_list'. Still, you could exclude the file.",
                        rule.id()
                    )));
                }
            }
        }
    }
    let mut runner = Runner::new(lintables.clone(), rules, env);
    let matches = runner.run();
    let mut matches = sorted_unique(matches);
    for m in matches.iter_mut() {
        if let Some(l) = lintables.iter().find(|l| l.filename == m.filename) {
            m.filename = l.name.clone();
        }
    }
    Ok(LintResult {
        matches,
        files: runner.checked_files,
    })
}
