//! Options, constants, configuration file loading and merging.

use crate::pyutil;
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use std::path::{Path, PathBuf};

pub const VERSION: &str = "26.11.1";

pub const RC_SUCCESS: i32 = 0;
pub const RC_VIOLATIONS_FOUND: i32 = 2;
pub const RC_INVALID_CONFIG: i32 = 3;
pub const RC_LOCK_TIMEOUT: i32 = 4;
pub const RC_NO_FILES_MATCHED: i32 = 5;
pub const RC_FIXED_VIOLATIONS: i32 = 8;
pub const RC_EXIT_CONTROL_C: i32 = 130;

pub const CONFIG_FILENAMES: &[&str] = &[
    ".ansible-lint",
    ".ansible-lint.yml",
    ".ansible-lint.yaml",
    ".config/ansible-lint.yml",
    ".config/ansible-lint.yaml",
];

pub const DEFAULT_WARN_LIST: &[&str] = &["experimental", "jinja[spacing]", "fqcn[deep]"];
pub const DEFAULT_EXCLUDE_PATHS: &[&str] = &[".cache", ".git", ".hg", ".svn", ".tox"];

pub const DEFAULT_KINDS: &[(&str, &str)] = &[
    ("jinja2", "**/*.j2"),
    ("jinja2", "**/*.j2.*"),
    ("yaml", ".github/**/*.{yaml,yml}"),
    ("text", "**/templates/**/*.*"),
    ("execution-environment", "**/execution-environment.yml"),
    ("ansible-lint-config", "**/.ansible-lint"),
    ("ansible-lint-config", "**/.ansible-lint.{yaml,yml}"),
    ("ansible-lint-config", "**/.config/ansible-lint.{yaml,yml}"),
    ("ansible-navigator-config", "**/ansible-navigator.{yaml,yml}"),
    ("inventory", "**/inventory/**.{yaml,yml}"),
    ("requirements", "**/meta/requirements.{yaml,yml}"),
    ("galaxy", "**/galaxy.yml"),
    ("reno", "**/releasenotes/*/*.{yaml,yml}"),
    ("vars", "**/{host_vars,group_vars,vars,defaults}/**/*.{yaml,yml}"),
    ("tasks", "**/tasks/**/*.{yaml,yml}"),
    // The missing closing brace is in the original. It only matches a file
    // whose name literally ends with `.{yml,yaml`.
    ("rulebook", "**/rulebooks/*.{yml,yaml"),
    ("pattern", "**/extensions/patterns/*/meta/pattern.json"),
    ("play-argspec", "**/*.meta.{yaml,yml}"),
    ("playbook", "**/playbooks/*.{yml,yaml}"),
    ("playbook", "**/*playbook*.{yml,yaml}"),
    ("playbook", "**/extensions/patterns/*/playbooks/*.{yml,yaml}"),
    ("role", "**/roles/*/"),
    ("handlers", "**/handlers/*.{yaml,yml}"),
    ("test-meta", "**/tests/integration/targets/*/meta/main.{yaml,yml}"),
    ("meta", "**/meta/main.{yaml,yml}"),
    ("meta-runtime", "**/meta/runtime.{yaml,yml}"),
    ("role-arg-spec", "**/meta/argument_specs.{yaml,yml}"),
    ("yaml", ".config/molecule/config.{yaml,yml}"),
    ("requirements", "**/molecule/*/{collections,requirements}.{yaml,yml}"),
    ("yaml", "**/molecule/*/{base,molecule}.{yaml,yml}"),
    ("requirements", "**/requirements.{yaml,yml}"),
    ("playbook", "**/molecule/*/*.{yaml,yml}"),
    ("yaml", "**/{.ansible-lint,.yamllint}"),
    ("changelog", "**/changelogs/changelog.{yaml,yml}"),
    ("yaml", "**/*.{yaml,yml}"),
    ("yaml", "**/.*.{yaml,yml}"),
    ("sanity-ignore-file", "**/tests/sanity/ignore-*.txt"),
    (
        "plugin",
        "**/plugins/{action,become,cache,callback,connection,filter,inventory,lookup,modules,test}/**/*.py",
    ),
    ("python", "**/*.py"),
];

pub const BASE_KINDS: &[(&str, &str)] = &[
    ("text/jinja2", "**/*.j2"),
    ("text/jinja2", "**/*.j2.*"),
    ("text", "**/templates/**/*.*"),
    ("text/json", "**/*.json"),
    ("text/markdown", "**/*.md"),
    ("text/rst", "**/*.rst"),
    ("text/ini", "**/*.ini"),
    ("text/yaml", "**/{.ansible-lint,.yamllint}"),
    ("text/yaml", "**/*.{yaml,yml}"),
    ("text/yaml", "**/.*.{yaml,yml}"),
    ("text/python", "**/*.py"),
];

/// Kinds whose files are owned by Ansible (YAML 1.1 when written back).
pub const ANSIBLE_OWNED_KINDS: &[&str] = &[
    "handlers",
    "galaxy",
    "meta",
    "meta-runtime",
    "playbook",
    "requirements",
    "role-arg-spec",
    "rulebook",
    "tasks",
    "vars",
];

pub const ANSIBLE_ENV_VARS: &[&str] = &[
    "ANSIBLE_HOME",
    "ANSIBLE_LIBRARY",
    "ANSIBLE_ROLES_PATH",
    "ANSIBLE_COLLECTIONS_PATH",
];

pub fn has_custom_ansible_env() -> bool {
    ANSIBLE_ENV_VARS.iter().any(|v| std::env::var_os(v).is_some())
}

pub const RENAMED_TAGS: &[(&str, &str)] = &[
    ("102", "no-jinja-when"),
    ("104", "deprecated-bare-vars"),
    ("105", "deprecated-module"),
    ("106", "role-name"),
    ("202", "risky-octal"),
    ("203", "no-tabs"),
    ("205", "playbook-extension"),
    ("206", "jinja[spacing]"),
    ("207", "jinja[invalid]"),
    ("208", "risky-file-permissions"),
    ("301", "no-changed-when"),
    ("302", "deprecated-command-syntax"),
    ("303", "command-instead-of-module"),
    ("304", "inline-env-var"),
    ("305", "command-instead-of-shell"),
    ("306", "risky-shell-pipe"),
    ("401", "latest[git]"),
    ("402", "latest[hg]"),
    ("403", "package-latest"),
    ("404", "no-relative-paths"),
    ("501", "partial-become"),
    ("502", "name[missing]"),
    ("503", "no-handler"),
    ("504", "deprecated-local-action"),
    ("505", "missing-import"),
    ("601", "literal-compare"),
    ("602", "empty-string-compare"),
    ("702", "meta-no-tags"),
    ("703", "meta-incorrect"),
    ("704", "meta-video-links"),
    ("911", "syntax-check"),
    ("deprecated-command-syntax", "no-free-form"),
    ("fqcn-builtins", "fqcn[action-core]"),
    ("git-latest", "latest[git]"),
    ("hg-latest", "latest[hg]"),
    ("no-jinja-nesting", "jinja[invalid]"),
    ("no-loop-var-prefix", "loop-var-prefix"),
    ("unnamed-task", "name[missing]"),
    ("var-spacing", "jinja[spacing]"),
];

/// Map an outdated tag name to its current name (one step only).
pub fn normalize_tag(tag: &str) -> String {
    for (old, new) in RENAMED_TAGS {
        if *old == tag {
            return new.to_string();
        }
    }
    tag.to_string()
}

pub const PLAYBOOK_TASK_KEYWORDS: &[&str] = &["tasks", "handlers", "pre_tasks", "post_tasks"];
pub const NESTED_TASK_KEYS: &[&str] = &["block", "always", "rescue"];
pub const ROLE_SUBDIRS: &[&str] = &["tasks", "meta", "vars", "defaults", "handlers"];

// ---- profiles ----

#[derive(Debug, Clone)]
pub struct ProfileRule {
    pub name: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    pub description: String,
    pub extends: Option<String>,
    pub rules: Vec<ProfileRule>,
    pub skip_list: Vec<String>,
}

pub static PROFILES: Lazy<Vec<Profile>> = Lazy::new(|| {
    let text = include_str!("../data/profiles.yml");
    let data = crate::yaml::load(text, None)
        .expect("bundled profiles.yml is valid")
        .expect("bundled profiles.yml is not empty");
    let mut out = Vec::new();
    if let Some(map) = data.as_map() {
        for (name, body) in map.iter() {
            let rules = body
                .get("rules")
                .and_then(|r| r.as_map())
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| ProfileRule {
                            name: k.to_string(),
                            url: v.get("url").and_then(|u| u.as_str()).map(String::from),
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.push(Profile {
                name: name.to_string(),
                description: body
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .to_string(),
                extends: body.get("extends").and_then(|d| d.as_str()).map(String::from),
                rules,
                skip_list: body
                    .get("skip_list")
                    .and_then(|s| s.as_seq())
                    .map(|s| s.iter().map(|n| n.py_str()).collect())
                    .unwrap_or_default(),
            });
        }
    }
    out
});

pub fn profile_names() -> Vec<String> {
    PROFILES.iter().map(|p| p.name.clone()).collect()
}

pub fn get_profile(name: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.name == name)
}

// ---- options ----

#[derive(Debug, Clone)]
pub struct Options {
    pub cache_dir: Option<PathBuf>,
    /// `None` means "not decided yet".
    pub colored: Option<bool>,
    pub colored_stderr: Option<bool>,
    pub cwd: PathBuf,
    pub display_relative_path: bool,
    pub exclude_paths: Vec<String>,
    pub format: Option<String>,
    pub lintables: Vec<String>,
    pub list_rules: bool,
    pub list_tags: bool,
    pub list_profiles: bool,
    pub version: bool,
    /// `None`: `--fix` was not given.
    pub write_list: Option<Vec<String>>,
    pub write_exclude_list: Vec<String>,
    /// Count of `-q` (or 1 for `quiet: true` in the config file).
    pub quiet: i64,
    pub rulesdir: Vec<String>,
    pub rulesdirs: Vec<String>,
    pub skip_list: Vec<String>,
    pub tags: Vec<String>,
    pub verbosity: i64,
    pub warn_list: Vec<String>,
    pub kinds: Vec<(String, String)>,
    pub mock_modules: Vec<String>,
    pub mock_roles: Vec<String>,
    pub loop_var_prefix: Option<String>,
    pub only_builtins_allow_collections: Vec<String>,
    pub only_builtins_allow_modules: Vec<String>,
    pub var_naming_pattern: Option<String>,
    pub offline: bool,
    pub project_dir: Option<String>,
    pub extra_vars: Option<Node>,
    pub enable_list: Vec<String>,
    pub skip_action_validation: bool,
    pub strict: bool,
    pub rules: Option<Node>,
    pub profile: Option<String>,
    pub task_name_prefix: String,
    pub sarif_file: Option<String>,
    pub config_file: Option<String>,
    pub generate_ignore: bool,
    pub use_default_rules: bool,
    pub ignore_file: Option<String>,
    pub yamllint_file: Option<String>,
    pub max_tasks: i64,
    pub max_block_depth: i64,
    pub supported_ansible_also: Vec<String>,
    /// Set while re-running rules after `--fix`.
    pub skip_ansible_syntax_check: bool,
    /// The raw command line (used by the boolean merge rule).
    pub argv: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            cache_dir: None,
            colored: None,
            colored_stderr: None,
            cwd: pyutil::cwd(),
            display_relative_path: true,
            exclude_paths: vec![],
            format: None,
            lintables: vec![],
            list_rules: false,
            list_tags: false,
            list_profiles: false,
            version: false,
            write_list: None,
            write_exclude_list: vec![],
            quiet: 0,
            rulesdir: vec![],
            rulesdirs: vec![],
            skip_list: vec![],
            tags: vec![],
            verbosity: 0,
            warn_list: vec![],
            kinds: DEFAULT_KINDS
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            mock_modules: vec![],
            mock_roles: vec![],
            loop_var_prefix: None,
            only_builtins_allow_collections: vec![],
            only_builtins_allow_modules: vec![],
            var_naming_pattern: None,
            offline: nodeps(),
            project_dir: None,
            extra_vars: None,
            enable_list: vec![],
            skip_action_validation: true,
            strict: false,
            rules: None,
            profile: None,
            task_name_prefix: "{stem} | ".to_string(),
            sarif_file: None,
            config_file: None,
            generate_ignore: false,
            use_default_rules: false,
            ignore_file: None,
            yamllint_file: None,
            max_tasks: 100,
            max_block_depth: 20,
            supported_ansible_also: vec![],
            skip_ansible_syntax_check: false,
            argv: vec![],
        }
    }
}

/// `ANSIBLE_LINT_NODEPS` as a boolean.
pub fn nodeps() -> bool {
    std::env::var("ANSIBLE_LINT_NODEPS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|v| v != 0)
        .unwrap_or(false)
}

impl Options {
    /// Python `repr()` of the options dataclass of the original (fields in
    /// the order of the class). The port keeps no difference between a
    /// boolean and an integer `quiet`; without a configuration file the
    /// original keeps the integer of the command line, with one the boolean.
    pub fn py_repr(&self) -> String {
        use crate::yaml::value::py_str_repr as s;
        fn b(v: bool) -> &'static str {
            if v { "True" } else { "False" }
        }
        fn list<T: AsRef<str>>(v: &[T]) -> String {
            format!("[{}]", v.iter().map(|x| s(x.as_ref())).collect::<Vec<_>>().join(", "))
        }
        fn path(p: &str) -> String {
            format!("PosixPath({})", s(p))
        }
        fn paths<T: AsRef<str>>(v: &[T]) -> String {
            format!("[{}]", v.iter().map(|x| path(x.as_ref())).collect::<Vec<_>>().join(", "))
        }
        fn opt(v: &Option<String>, f: fn(&str) -> String) -> String {
            v.as_deref().map(f).unwrap_or_else(|| "None".into())
        }
        fn opt_bool(v: Option<bool>) -> &'static str {
            v.map(b).unwrap_or("None")
        }
        let quiet = if self.quiet > 0 {
            self.quiet.to_string()
        } else if self.config_file.is_some() {
            "False".to_string()
        } else {
            "0".to_string()
        };
        let node = |n: &Option<Node>| n.as_ref().map(|n| n.py_repr());
        let fields: Vec<(&str, String)> = vec![
            ("_skip_ansible_syntax_check", b(self.skip_ansible_syntax_check).into()),
            ("cache_dir", self.cache_dir.as_ref().map(|p| path(&pyutil::path_str(p))).unwrap_or("None".into())),
            ("colored", opt_bool(self.colored).into()),
            ("colored_stderr", opt_bool(self.colored_stderr).into()),
            ("configured", "True".into()),
            ("cwd", path(&pyutil::path_str(&self.cwd))),
            ("display_relative_path", b(self.display_relative_path).into()),
            ("exclude_paths", list(&self.exclude_paths)),
            ("format", opt(&self.format, s)),
            ("lintables", list(&self.lintables)),
            ("list_rules", b(self.list_rules).into()),
            ("list_tags", b(self.list_tags).into()),
            ("write_list", list(self.write_list())),
            ("write_exclude_list", list(&self.write_exclude_list)),
            ("quiet", quiet),
            (
                "rulesdirs",
                // the built-in rules are printed as the rules directory of
                // the original next to ansible-core, as the original does
                paths(
                    &self
                        .rulesdirs
                        .iter()
                        .map(|d| {
                            if d == "<builtin>" {
                                crate::cli::default_rules_dir()
                            } else {
                                d.clone()
                            }
                        })
                        .collect::<Vec<_>>(),
                ),
            ),
            ("skip_list", list(&self.skip_list)),
            ("tags", list(&self.tags)),
            ("verbosity", self.verbosity.to_string()),
            ("warn_list", list(&self.warn_list)),
            ("mock_filters", "[]".into()),
            ("mock_modules", list(&self.mock_modules)),
            ("mock_roles", list(&self.mock_roles)),
            ("loop_var_prefix", opt(&self.loop_var_prefix, s)),
            ("only_builtins_allow_collections", list(&self.only_builtins_allow_collections)),
            ("only_builtins_allow_modules", list(&self.only_builtins_allow_modules)),
            ("var_naming_pattern", opt(&self.var_naming_pattern, s)),
            ("offline", b(self.offline).into()),
            ("project_dir", opt(&self.project_dir, s)),
            ("extra_vars", node(&self.extra_vars).unwrap_or("None".into())),
            ("enable_list", list(&self.enable_list)),
            ("skip_action_validation", b(self.skip_action_validation).into()),
            ("strict", b(self.strict).into()),
            ("rules", node(&self.rules).unwrap_or("{}".into())),
            ("profile", opt(&self.profile, s)),
            ("task_name_prefix", s(&self.task_name_prefix)),
            ("sarif_file", opt(&self.sarif_file, path)),
            ("config_file", opt(&self.config_file, s)),
            ("generate_ignore", b(self.generate_ignore).into()),
            ("rulesdir", paths(&self.rulesdir)),
            ("use_default_rules", b(self.use_default_rules).into()),
            ("version", b(self.version).into()),
            ("list_profiles", b(self.list_profiles).into()),
            ("ignore_file", opt(&self.ignore_file, path)),
            ("yamllint_file", opt(&self.yamllint_file, path)),
            ("max_tasks", self.max_tasks.to_string()),
            ("max_block_depth", self.max_block_depth.to_string()),
            ("supported_ansible_also", list(&self.supported_ansible_also)),
        ];
        format!(
            "Options({})",
            fields.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")
        )
    }

    pub fn write_list(&self) -> &[String] {
        self.write_list.as_deref().unwrap_or(&[])
    }

    pub fn supported_ansible(&self) -> Vec<String> {
        let mut v: Vec<String> = ["2.15.", "2.16.", "2.17.", "2.18.", "2.19."]
            .iter()
            .map(|s| s.to_string())
            .chain(self.supported_ansible_also.iter().cloned())
            .collect();
        v.sort();
        v
    }

    pub fn mock_root(&self) -> Option<PathBuf> {
        self.cache_dir.as_ref().map(|c| c.join("ansible-lint-mocks"))
    }

    pub fn project_dir(&self) -> &str {
        self.project_dir.as_deref().unwrap_or(".")
    }
}

/// An error that ends the program with a given exit code.
#[derive(Debug)]
pub struct Fatal {
    pub code: i32,
    pub message: String,
    /// True if the message was already printed.
    pub printed: bool,
}

impl Fatal {
    pub fn runtime(msg: impl Into<String>) -> Fatal {
        Fatal {
            code: 1,
            message: msg.into(),
            printed: false,
        }
    }
    pub fn exit(code: i32) -> Fatal {
        Fatal {
            code,
            message: String::new(),
            printed: true,
        }
    }
}

/// Print a fatal configuration error (red) and return exit code 3.
pub fn fatal_config_error(msg: &str) -> Fatal {
    crate::output::print_err(&format!("[error]{msg}[/]"), "\n");
    Fatal::exit(RC_INVALID_CONFIG)
}

/// Find a directory containing `.git`, `.hg` or a config file.
pub fn find_project_root(srcs: &[String], config_file: Option<&str>) -> (PathBuf, String) {
    let cwd = pyutil::cwd();
    let srcs: Vec<String> = if srcs.is_empty() {
        vec![pyutil::path_str(&pyutil::resolve(&cwd))]
    } else {
        srcs.to_vec()
    };
    let path_srcs: Vec<PathBuf> = srcs
        .iter()
        .map(|s| pyutil::resolve(&pyutil::join(&cwd, s)))
        .collect();
    // Parents of each source; the source itself counts if it is a directory.
    let parent_sets: Vec<Vec<PathBuf>> = path_srcs
        .iter()
        .map(|p| {
            let mut v: Vec<PathBuf> = p.ancestors().skip(1).map(|a| a.to_path_buf()).collect();
            if p.is_dir() {
                v.push(p.clone());
            }
            v
        })
        .collect();
    let mut common: Option<PathBuf> = None;
    if let Some(first) = parent_sets.first() {
        for cand in first {
            if parent_sets.iter().all(|s| s.contains(cand)) {
                let better = match &common {
                    None => true,
                    Some(c) => cand.components().count() > c.components().count(),
                };
                if better {
                    common = Some(cand.clone());
                }
            }
        }
    }
    let common = common.unwrap_or_else(|| PathBuf::from("/"));
    let cfg_files: Vec<String> = match config_file {
        Some(c) => vec![c.to_string()],
        None => CONFIG_FILENAMES.iter().map(|s| s.to_string()).collect(),
    };
    let mut last = common.clone();
    for directory in common.ancestors() {
        last = directory.to_path_buf();
        if directory.join(".git").exists() {
            return (directory.to_path_buf(), ".git directory".into());
        }
        if directory.join(".hg").is_dir() {
            return (directory.to_path_buf(), ".hg directory".into());
        }
        for cfg in &cfg_files {
            let resolved = pyutil::join(directory, cfg);
            if resolved.is_file() {
                let mut d = directory.to_path_buf();
                if cfg.starts_with('/') {
                    d = Path::new(cfg).parent().unwrap_or(Path::new("/")).to_path_buf();
                    if d.file_name().map(|n| n == ".config").unwrap_or(false) {
                        d = d.parent().unwrap_or(Path::new("/")).to_path_buf();
                    }
                }
                return (d, format!("config file {}", pyutil::path_str(&resolved)));
            }
        }
    }
    (last, "file system root".into())
}

/// Locate the config file by walking up from `project_path`.
pub fn get_config_path(project_path: Option<&str>) -> Option<String> {
    let mut parent = project_path
        .map(String::from)
        .unwrap_or_else(|| pyutil::path_str(&pyutil::cwd()));
    loop {
        for name in CONFIG_FILENAMES {
            let filename = pyutil::abspath(&format!("{parent}/{name}"));
            if Path::new(&filename).exists() {
                return Some(filename);
            }
        }
        if Path::new(&pyutil::abspath(&format!("{parent}/.git"))).exists() {
            return None;
        }
        // os.path.split
        let (head, tail) = match parent.rfind('/') {
            Some(i) => {
                let head = &parent[..=i];
                let tail = &parent[i + 1..];
                let head_stripped = head.trim_end_matches('/');
                (
                    if head_stripped.is_empty() {
                        head.to_string()
                    } else {
                        head_stripped.to_string()
                    },
                    tail.to_string(),
                )
            }
            None => (String::new(), parent.clone()),
        };
        if tail.is_empty() {
            return None;
        }
        parent = head;
    }
}

/// Remove keys that start with `__` (recursively).
pub fn clean_json(node: &mut Node) {
    match &mut node.v {
        Value::Map(m) => {
            m.items
                .retain(|(k, _)| !matches!(&k.v, Value::Str(s) if s.starts_with("__")));
            for (_, v) in m.items.iter_mut() {
                clean_json(v);
            }
        }
        Value::Seq(s) => {
            s.retain(|n| !matches!(&n.v, Value::Str(s) if s.starts_with("__")));
            for n in s.iter_mut() {
                clean_json(n);
            }
        }
        _ => {}
    }
}

/// Load the configuration file. Returns the mapping and the file path.
pub fn load_config(
    config_file: Option<&str>,
    project_path: Option<&str>,
) -> Result<(Option<Node>, Option<String>), Fatal> {
    if config_file == Some("/dev/null") {
        crate::log_debug!("Skipping config file as it was set to /dev/null");
        return Ok((None, Some("/dev/null".into())));
    }
    let mut config_path = None;
    if let Some(cf) = config_file {
        if !cf.is_empty() {
            let p = pyutil::abspath(cf);
            if !Path::new(&p).exists() {
                return Err(fatal_config_error(&format!("Config file not found '{p}'")));
            }
            config_path = Some(p);
        }
    }
    let config_path = match config_path.or_else(|| get_config_path(project_path)) {
        Some(p) if Path::new(&p).exists() => p,
        _ => return Ok((None, None)),
    };
    let config_path = pyutil::path_str(&pyutil::resolve(Path::new(&config_path)));
    let content = match std::fs::read_to_string(&config_path) {
        Ok(c) => c,
        Err(e) => {
            return Err(fatal_config_error(&format!(
                "Invalid configuration file {config_path}. {e}"
            )))
        }
    };
    let data = match crate::yaml::load(&content, None) {
        Ok(d) => d,
        Err(e) => {
            return Err(fatal_config_error(&format!(
                "Invalid configuration file {config_path}. Failed to load YAML file '{config_path}': {}",
                e.problem
            )))
        }
    };
    let json = data
        .as_ref()
        .map(|d| d.to_json())
        .unwrap_or(serde_json::Value::Null);
    let schema = crate::jsonschema::get_schema("ansible-lint-config").expect("bundled schema");
    if let Some(error) = crate::jsonschema::validate_json_data(&json, schema) {
        return Err(fatal_config_error(&format!(
            "Invalid configuration file {config_path}. {error}"
        )));
    }
    let mut config = match data {
        Some(d) if d.is_map() => d,
        _ => {
            return Err(Fatal::runtime(
                "Schema failed to properly validate the config file.",
            ))
        }
    };
    clean_json(&mut config);
    let config_dir = Path::new(&config_path)
        .parent()
        .map(pyutil::path_str)
        .unwrap_or_else(|| "/".into());
    let map = config.as_map_mut().unwrap();
    map.insert("config_file", Node::str(&config_path));
    if let Some(Value::Seq(items)) = map.get_mut("rulesdir").map(|n| &mut n.v) {
        for it in items.iter_mut() {
            let p = pyutil::expandvars(&pyutil::expanduser(it.py_str().trim()));
            let abs = if p.starts_with('/') {
                pyutil::normpath(&p)
            } else {
                pyutil::normpath(&format!("{config_dir}/{p}"))
            };
            *it = Node::str(&abs);
        }
    }
    if let Some(pd) = map.get("project_dir").and_then(|n| n.as_str()) {
        if !pd.is_empty() && !pd.starts_with('/') && !pd.starts_with('~') {
            let resolved = pyutil::resolve(&Path::new(&config_dir).join(pd));
            map.insert("project_dir", Node::str(&pyutil::path_str(&resolved)));
        }
    }
    Ok((Some(config), Some(config_path)))
}

fn node_list(n: &Node) -> Vec<String> {
    match &n.v {
        Value::Seq(s) => s.iter().map(|x| x.py_str()).collect(),
        Value::Null => vec![],
        _ => vec![n.py_str()],
    }
}

pub const WRITE_DEFAULT: &str = "__default__";

fn merge_fix_list_config(from_file: Vec<String>, from_cli: Vec<String>) -> Result<Vec<String>, Fatal> {
    let arguments = if from_file.is_empty() {
        if from_cli == [WRITE_DEFAULT] {
            vec!["all".to_string()]
        } else {
            from_cli
        }
    } else {
        from_file
    };
    for magic in ["none", "all"] {
        if arguments.iter().any(|a| a == magic) && arguments.len() > 1 {
            return Err(Fatal::runtime(format!(
                "When passing '{magic}' to '--fix', you cannot pass other values."
            )));
        }
    }
    if arguments.len() == 1 && arguments[0] == "none" {
        return Ok(vec![]);
    }
    Ok(arguments)
}

/// Combine the file config with the command-line options.
pub fn merge_config(file_config: Option<Node>, cli: &mut Options) -> Result<(), Fatal> {
    macro_rules! list_fields {
        ($m:ident) => {
            $m!(exclude_paths, DEFAULT_EXCLUDE_PATHS);
            $m!(rulesdir, &[]);
            $m!(skip_list, &[]);
            $m!(tags, &[]);
            $m!(warn_list, DEFAULT_WARN_LIST);
            $m!(mock_modules, &[]);
            $m!(mock_roles, &[]);
            $m!(enable_list, &[]);
            $m!(only_builtins_allow_collections, &[]);
            $m!(only_builtins_allow_modules, &[]);
            $m!(supported_ansible_also, &[]);
        };
    }

    // A config file that is an empty mapping counts as "no config".
    let file_config = file_config.filter(|c| c.as_map().map(|m| !m.is_empty()).unwrap_or(false));
    let Some(mut file_config) = file_config else {
        macro_rules! defaults {
            ($field:ident, $default:expr) => {
                if cli.$field.is_empty() {
                    let d: &[&str] = $default;
                    cli.$field = d.iter().map(|s| s.to_string()).collect();
                }
            };
        }
        list_fields!(defaults);
        match &cli.write_list {
            None => cli.write_list = Some(vec![]),
            Some(w) if w.len() == 1 && w[0] == WRITE_DEFAULT => {
                cli.write_list = Some(vec!["all".to_string()])
            }
            _ => {}
        }
        return Ok(());
    };
    let map = file_config.as_map_mut().unwrap();

    // booleans
    let argv = cli.argv.clone();
    let mut bool_merge = |name: &str, current: bool, map: &mut crate::yaml::Map| -> bool {
        let file_value = map.remove(name).map(|n| n.truthy()).unwrap_or(false);
        let no_flag = format!("--no-{}", name.replace('_', "-"));
        if !current && !argv.iter().any(|a| a == name) && !argv.iter().any(|a| *a == no_flag) {
            file_value
        } else {
            current
        }
    };
    cli.display_relative_path = bool_merge("display_relative_path", cli.display_relative_path, map);
    if bool_merge("quiet", cli.quiet != 0, map) && cli.quiet == 0 {
        cli.quiet = 1;
    }
    cli.strict = bool_merge("strict", cli.strict, map);
    cli.use_default_rules = bool_merge("use_default_rules", cli.use_default_rules, map);
    cli.offline = bool_merge("offline", cli.offline, map);

    // scalars
    macro_rules! scalar {
        ($field:ident, $name:literal) => {
            let file_value = map
                .remove($name)
                .filter(|n| !n.is_null())
                .map(|n| n.py_str());
            if cli.$field.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
                cli.$field = file_value;
            }
        };
    }
    scalar!(loop_var_prefix, "loop_var_prefix");
    scalar!(project_dir, "project_dir");
    scalar!(profile, "profile");
    scalar!(sarif_file, "sarif_file");

    // lists
    macro_rules! lists {
        ($field:ident, $default:expr) => {
            let name = stringify!($field);
            if !cli.$field.is_empty() || map.contains_key(name) {
                if let Some(n) = map.remove(name) {
                    cli.$field.extend(node_list(&n));
                }
            } else {
                let d: &[&str] = $default;
                cli.$field = d.iter().map(|s| s.to_string()).collect();
            }
        };
    }
    list_fields!(lists);

    let from_file = map.remove("write_list").map(|n| node_list(&n)).unwrap_or_default();
    let from_cli = cli.write_list.clone().unwrap_or_default();
    cli.write_list = Some(merge_fix_list_config(from_file, from_cli)?);

    if let Some(v) = map.remove("verbosity") {
        cli.verbosity += v.as_int().unwrap_or(0);
    }

    // options that can only be set in the file
    let mut kinds: Vec<(String, String)> = Vec::new();
    for (key, value) in map.iter() {
        match key {
            "config_file" => cli.config_file = Some(value.py_str()),
            "kinds" => {
                if let Some(items) = value.as_seq() {
                    for it in items {
                        if let Some(m) = it.as_map() {
                            for (k, v) in m.iter() {
                                kinds.push((k.to_string(), v.py_str()));
                            }
                        }
                    }
                }
            }
            "extra_vars" => cli.extra_vars = Some(value.clone()),
            "rules" => cli.rules = Some(value.clone()),
            "task_name_prefix" => cli.task_name_prefix = value.py_str(),
            "var_naming_pattern" => cli.var_naming_pattern = Some(value.py_str()),
            "max_tasks" => cli.max_tasks = value.as_int().unwrap_or(cli.max_tasks),
            "max_block_depth" => {
                cli.max_block_depth = value.as_int().unwrap_or(cli.max_block_depth)
            }
            "skip_action_validation" => cli.skip_action_validation = value.truthy(),
            "write_exclude_list" => cli.write_exclude_list = node_list(value),
            _ => {}
        }
    }
    kinds.extend(
        DEFAULT_KINDS
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string())),
    );
    cli.kinds = kinds;
    Ok(())
}
