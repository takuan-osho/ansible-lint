//! Access to Ansible.
//!
//! Everything that needs Ansible goes through the [`AnsibleBackend`] trait,
//! one method per capability. The first implementation, [`CliBackend`],
//! calls the Ansible command-line tools. Capabilities can be replaced one by
//! one with native Rust implementations without touching the callers.
//!
//! What is already native (no Ansible process): configuration lookup
//! (`ansible.cfg`, environment), search path preparation, task argument
//! parsing (see `utils.rs`).

use crate::pyutil;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Result of running a command.
#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub rc: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Result of resolving a module or action name.
#[derive(Debug, Clone, Default)]
pub struct PluginInfo {
    pub resolved: bool,
    pub resolved_fqcn: Option<String>,
    /// `str(resolved_fqcn)` (for a log message).
    pub resolved_fqcn_repr: String,
    pub plugin_resolved_path: Option<String>,
    pub plugin_resolved_name: Option<String>,
}

/// Result of validating module arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum ArgsOutcome {
    /// The arguments were accepted.
    Passed,
    /// The module could not be loaded for validation.
    NoSpec,
    /// The module has no `main` function.
    NoMain,
    /// The module ended; the text is what it printed (may be empty).
    Done(String),
}

/// Capabilities that depend on Ansible.
pub trait AnsibleBackend: Send + Sync {
    /// Version of ansible-core, for example `2.22.0`.
    fn version(&self) -> Result<String, String>;

    /// Run `ansible-playbook --syntax-check` on a playbook.
    fn syntax_check(&self, playbook: &Path, extra_vars_json: Option<&str>) -> CommandOutput;

    /// True if Ansible can load the playbook (`ansible-playbook
    /// --syntax-check` succeeds).
    fn has_playbook(&self, playbook: &str) -> bool;

    /// Hint that `count` syntax checks are about to run (a backend may
    /// prepare to run them faster).
    fn prepare_syntax_checks(&self, _count: usize) {}

    /// Names of the available become plugins, sorted
    /// (`ansible-doc --json -l -t become`).
    fn become_plugins(&self) -> Result<Vec<String>, String>;

    /// Resolve a module or action name (`load_plugin` of the original).
    fn load_plugin(&self, name: &str) -> Result<PluginInfo, String>;

    /// Run the argument validation of a module.
    fn validate_module_args(
        &self,
        plugin: &PluginInfo,
        args: &serde_json::Value,
        inject_async_dir: bool,
    ) -> Result<ArgsOutcome, String>;

    /// Directories whose adjacent plugin directories are searched (the
    /// directories of the examined files).
    fn add_plugin_dirs(&self, dirs: &[String]);

    /// Low-level request to the Python helper (used by the `jinja` rule).
    fn helper_request(&self, req: &serde_json::Value) -> Result<serde_json::Value, String>;

    /// Environment variables used for Ansible commands.
    fn environ(&self) -> &HashMap<String, String>;

    fn config(&self) -> &AnsibleConfig;
}

/// Values of the Ansible configuration that the linter needs. Read natively
/// from the environment and `ansible.cfg`.
#[derive(Debug, Clone, Default)]
pub struct AnsibleConfig {
    pub default_roles_path: Vec<String>,
    pub collections_paths: Vec<String>,
    pub default_module_path: Vec<String>,
}

fn split_paths(value: &str) -> Vec<String> {
    value
        .split(':')
        .filter(|s| !s.is_empty())
        .map(|s| pyutil::expandvars(&pyutil::expanduser(s.trim())))
        .collect()
}

pub(crate) fn find_ansible_cfg(environ: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(p) = environ.get("ANSIBLE_CONFIG") {
        let p = PathBuf::from(pyutil::expanduser(p));
        if p.is_dir() {
            let f = p.join("ansible.cfg");
            if f.is_file() {
                return Some(f);
            }
        } else if p.is_file() {
            return Some(p);
        }
    }
    let cwd = pyutil::cwd().join("ansible.cfg");
    if cwd.is_file() {
        return Some(cwd);
    }
    if let Some(h) = pyutil::home_dir() {
        let f = h.join(".ansible.cfg");
        if f.is_file() {
            return Some(f);
        }
    }
    let etc = PathBuf::from("/etc/ansible/ansible.cfg");
    if etc.is_file() {
        return Some(etc);
    }
    None
}

/// Read `[defaults]` keys of an ini file.
pub(crate) fn read_cfg_defaults(path: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let mut section = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_string();
            continue;
        }
        if section == "defaults" {
            if let Some((k, v)) = t.split_once('=').or_else(|| t.split_once(':')) {
                out.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    out
}

impl AnsibleConfig {
    pub fn load(environ: &HashMap<String, String>) -> AnsibleConfig {
        let cfg = find_ansible_cfg(environ)
            .map(|p| read_cfg_defaults(&p))
            .unwrap_or_default();
        let home = environ
            .get("ANSIBLE_HOME")
            .cloned()
            .unwrap_or_else(|| "~/.ansible".to_string());
        let pick = |env: &str, key: &str, default: String| -> Vec<String> {
            let v = environ
                .get(env)
                .cloned()
                .or_else(|| cfg.get(key).cloned())
                .unwrap_or(default);
            split_paths(&v)
        };
        AnsibleConfig {
            default_roles_path: pick(
                "ANSIBLE_ROLES_PATH",
                "roles_path",
                format!("{home}/roles:/usr/share/ansible/roles:/etc/ansible/roles"),
            ),
            collections_paths: pick(
                "ANSIBLE_COLLECTIONS_PATH",
                "collections_path",
                format!("{home}/collections:/usr/share/ansible/collections"),
            ),
            default_module_path: pick(
                "ANSIBLE_LIBRARY",
                "library",
                format!("{home}/plugins/modules:/usr/share/ansible/plugins/modules"),
            ),
        }
    }
}

/// Compute the cache directory (ansible-compat `get_cache_dir`).
pub fn get_cache_dir(project_dir: &Path, isolated: bool) -> PathBuf {
    fn is_writable(path: &Path) -> bool {
        if std::fs::create_dir_all(path).is_err() {
            return false;
        }
        let Ok(c) = std::ffi::CString::new(path.to_string_lossy().as_bytes()) else {
            return false;
        };
        // SAFETY: `c` is a valid NUL-terminated path.
        path.exists() && unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0
    }
    let mut cache_dir: Option<PathBuf> = None;
    if let Ok(venv) = std::env::var("VIRTUAL_ENV") {
        let path = pyutil::resolve(Path::new(&venv)).join(".ansible");
        if is_writable(&path) {
            cache_dir = Some(path);
        }
    }
    if isolated {
        let p = pyutil::resolve(project_dir).join(".ansible");
        if is_writable(&p) {
            cache_dir = Some(p);
        } else {
            crate::log_warning!(
                "Project directory {} cannot be used for caching as it is not writable.",
                p.display()
            );
        }
    } else {
        let home = std::env::var("ANSIBLE_HOME").unwrap_or_else(|_| "~/.ansible".into());
        cache_dir = Some(PathBuf::from(pyutil::expanduser(&home)));
    }
    let cache_dir = cache_dir.unwrap_or_else(|| {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(project_dir.to_string_lossy().as_bytes());
        let hex: String = digest.iter().take(2).map(|b| format!("{b:02x}")).collect();
        let d = std::env::temp_dir().join(format!(".ansible-{hex}"));
        let _ = std::fs::create_dir_all(&d);
        crate::log_warning!("Using unique temporary directory {} for caching.", d.display());
        d
    });
    for name in ["roles", "collections"] {
        let _ = std::fs::create_dir_all(cache_dir.join(name));
    }
    cache_dir
}

/// Backend that calls the Ansible command-line tools.
pub struct CliBackend {
    pub project_dir: PathBuf,
    pub cache_dir: Option<PathBuf>,
    pub isolated: bool,
    environ: HashMap<String, String>,
    /// The environment at start. The original resolves plugins in its own
    /// process, which never sees the variables it sets for child commands.
    base_environ: HashMap<String, String>,
    config: AnsibleConfig,
    version: OnceLock<Result<String, String>>,
    version_output: OnceLock<CommandOutput>,
    become_plugins: OnceLock<Result<Vec<String>, String>>,
    plugin_cache: std::sync::Mutex<HashMap<String, Result<PluginInfo, String>>>,
    helper: crate::pyhelper::Handle,
    playbook_cache: std::sync::Mutex<HashMap<String, bool>>,
    syntax_server: std::sync::Mutex<Option<std::sync::Arc<crate::syntax_server::SyntaxServer>>>,
}

fn update_env(environ: &mut HashMap<String, String>, varname: &str, value: &[String]) {
    if value.is_empty() {
        return;
    }
    let mut merged: Vec<String> = Vec::new();
    let orig = environ.get(varname).cloned().unwrap_or_default();
    for v in value
        .iter()
        .cloned()
        .chain(orig.split(':').filter(|s| !s.is_empty()).map(String::from))
    {
        if !merged.contains(&v) {
            merged.push(v);
        }
    }
    let s = merged.join(":");
    if environ.get(varname).map(|v| v.as_str()) != Some(s.as_str()) {
        crate::log_info!("Set {varname}={s}");
        environ.insert(varname.to_string(), s);
    }
}

impl CliBackend {
    pub fn new(project_dir: &Path, cache_dir: Option<PathBuf>, isolated: bool) -> CliBackend {
        let mut environ: HashMap<String, String> = std::env::vars().collect();
        environ
            .entry("PYTHONWARNINGS".to_string())
            .or_insert_with(|| "ignore:Blowfish has been deprecated".to_string());
        let config = AnsibleConfig::load(&environ);
        let base_environ = environ.clone();
        CliBackend {
            base_environ,
            project_dir: project_dir.to_path_buf(),
            cache_dir,
            isolated,
            environ,
            config,
            version: OnceLock::new(),
            version_output: OnceLock::new(),
            become_plugins: OnceLock::new(),
            plugin_cache: std::sync::Mutex::new(HashMap::new()),
            helper: crate::pyhelper::Handle::default(),
            playbook_cache: std::sync::Mutex::new(HashMap::new()),
            syntax_server: std::sync::Mutex::new(None),
        }
    }

    /// Version of ansible-core read with a minimal Python start-up (only
    /// `ansible.release` is imported). Falls back to `version()`.
    pub fn quick_version(&self) -> Result<String, String> {
        if self.version.get().is_none() {
            let python = crate::pyhelper::find_python(&self.environ);
            let out = self.run(
                &[
                    python.as_str(),
                    "-c",
                    "from ansible import release; print(release.__version__)",
                ],
                &[],
            );
            let v = out.stdout.trim();
            if out.rc == 0 && !v.is_empty() && !v.contains('\n') {
                return Ok(v.to_string());
            }
        }
        self.version()
    }

    fn version_output(&self) -> CommandOutput {
        self.version_output
            .get_or_init(|| self.run(&["ansible", "--version"], &[]))
            .clone()
    }

    /// Take the collection paths from `ansible --version` (they reflect the
    /// whole Ansible configuration) and add the Python site directory of
    /// Ansible, like ansible-compat does.
    pub fn load_paths_from_ansible(&mut self) {
        let out = self.version_output();
        if out.rc != 0 {
            return;
        }
        let mut site: Option<String> = None;
        for line in out.stdout.lines() {
            let line = line.trim();
            if let Some(v) = line.strip_prefix("ansible collection location = ") {
                let paths = split_paths(v);
                if !paths.is_empty() {
                    self.config.collections_paths = paths;
                }
            } else if let Some(v) = line.strip_prefix("ansible python module location = ") {
                if let Some(parent) = Path::new(v.trim()).parent() {
                    site = Some(parent.to_string_lossy().into_owned());
                }
            }
        }
        if let Some(site) = site {
            if !self.config.collections_paths.contains(&site) {
                self.config.collections_paths.push(site);
                crate::log_info!(
                    "Collection paths was patched to include extra directories {}",
                    self.config.collections_paths.join(",")
                );
            }
        }
    }

    /// Final environment tweaks (ansible-compat sets these on every run).
    pub fn finalize_env(&mut self) {
        let mut unique: Vec<String> = Vec::new();
        for p in &self.config.collections_paths {
            if !unique.contains(p) {
                unique.push(p.clone());
            }
        }
        self.environ
            .insert("ANSIBLE_DEBUG".to_string(), "0".to_string());
        self.environ
            .insert("ANSIBLE_VERBOSE_TO_STDERR".to_string(), "True".to_string());
        self.environ
            .insert("ANSIBLE_COLLECTIONS_PATH".to_string(), unique.join(":"));
    }

    /// Make dependencies available (ansible-compat `prepare_environment`).
    ///
    /// Requirements files are installed with `ansible-galaxy` unless
    /// `offline` is set. The local collection or role is then installed
    /// into the cache directory.
    pub fn prepare_environment(&mut self, offline: bool, verbosity: i64) -> Result<(), String> {
        self.prepare_ansible_paths();
        let cache = self
            .cache_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(pyutil::expanduser("~/.ansible")));
        let verbose_flag = if verbosity > 0 {
            Some(format!("-{}", "v".repeat(verbosity as usize)))
        } else {
            None
        };
        for req_file in [
            "requirements.yml",
            "roles/requirements.yml",
            "collections/requirements.yml",
            "tests/requirements.yml",
            "tests/integration/requirements.yml",
            "tests/unit/requirements.yml",
        ] {
            let path = self.project_dir.join(req_file);
            if !path.exists() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let Ok(Some(data)) = crate::yaml::load(&text, None) else { continue };
            let p = path.to_string_lossy().into_owned();
            if data.is_seq() || data.get("roles").is_some() {
                if offline {
                    crate::log_warning!(
                        "Skipped installing old role dependencies due to running in offline mode."
                    );
                } else {
                    let roles = format!("{}/roles", cache.display());
                    let mut cmd = vec!["ansible-galaxy", "role", "install", "-r", p.as_str()];
                    if let Some(v) = &verbose_flag {
                        cmd.push(v);
                    }
                    cmd.push("--roles-path");
                    cmd.push(&roles);
                    crate::log_info!("Running {}", cmd.join(" "));
                    let out = self.run(&cmd, &[]);
                    if out.rc != 0 {
                        crate::log_error!("{}", out.stderr);
                        return Err(format!("Command {} failed", cmd.join(" ")));
                    }
                }
            }
            if let Some(cols) = data.get("collections").filter(|c| !c.is_null()) {
                let mut cmd = vec!["ansible-galaxy", "collection", "install"];
                if let Some(v) = &verbose_flag {
                    cmd.push(v);
                }
                let has_git = cols
                    .as_seq()
                    .map(|s| s.iter().any(|c| c.get("type").and_then(|t| t.as_str()) == Some("git")))
                    .unwrap_or(false);
                if has_git {
                    crate::log_info!("Adding '--pre' to ansible-galaxy collection install because we detected one collection being sourced from git.");
                    cmd.push("--pre");
                }
                if offline {
                    crate::log_warning!(
                        "Skipped installing collection dependencies due to running in offline mode."
                    );
                } else {
                    cmd.push("-r");
                    cmd.push(&p);
                    crate::log_info!("Running {}", cmd.join(" "));
                    let out = self.run(&cmd, &[]);
                    if out.rc != 0 {
                        crate::log_error!("{}", out.stderr);
                        return Err(format!("Command {} failed", cmd.join(" ")));
                    }
                }
            }
        }
        if offline {
            return Ok(());
        }
        let destination = cache.join("collections");
        let dest_s = destination.to_string_lossy().into_owned();
        let install_collection = |this: &Self, spec: &str, force: bool| -> Result<(), String> {
            let mut cmd = vec!["ansible-galaxy", "collection", "install", "-vvv"];
            if force {
                cmd.push("--force");
            }
            cmd.push(spec);
            let mut cpaths = this.config.collections_paths.clone();
            if !cpaths.contains(&dest_s) {
                cpaths.insert(0, dest_s.clone());
            }
            let joined = cpaths.join(":");
            crate::log_info!("Running from {} : {}", pyutil::cwd().display(), cmd.join(" "));
            let out = this.run(&cmd, &[("ANSIBLE_COLLECTIONS_PATH", joined.as_str())]);
            if out.rc != 0 {
                let msg = format!(
                    "Command {}, returned {} code:\n{}\n{}",
                    cmd.join(" "),
                    out.rc,
                    out.stdout,
                    out.stderr
                );
                crate::log_error!("{msg}");
                return Err(msg);
            }
            Ok(())
        };
        let galaxy = self.project_dir.join("galaxy.yml");
        if galaxy.exists() {
            if let Ok(Some(data)) = std::fs::read_to_string(&galaxy)
                .map_err(|e| e.to_string())
                .and_then(|t| crate::yaml::load(&t, None).map_err(|e| e.to_string()))
            {
                if let Some(deps) = data.get("dependencies").and_then(|d| d.as_map()) {
                    for (name, version) in deps.iter() {
                        let sep = if name.contains("://") || name.starts_with("git+") { "," } else { ":" };
                        crate::log_info!(
                            "Provisioning collection {name}:{} from galaxy.yml",
                            version.py_str()
                        );
                        install_collection(self, &format!("{name}{sep}{}", version.py_str()), false)?;
                    }
                }
            }
            let project = self.project_dir.to_string_lossy().into_owned();
            install_collection(self, &project, true)?;
        } else {
            // a standalone role: link it under its full name
            let meta = ["meta/main.yml", "meta/main.yaml"]
                .iter()
                .map(|m| self.project_dir.join(m))
                .find(|p| p.exists());
            if let Some(meta) = meta {
                let info = std::fs::read_to_string(&meta)
                    .ok()
                    .and_then(|t| crate::yaml::load(&t, None).ok().flatten())
                    .and_then(|d| d.get("galaxy_info").cloned());
                let get = |k: &str| {
                    info.as_ref()
                        .and_then(|i| i.get(k))
                        .and_then(|v| v.as_str())
                        .map(String::from)
                };
                let dir_name = pyutil::resolve(&self.project_dir)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let role_name = get("role_name").unwrap_or_else(|| {
                    dir_name
                        .strip_prefix("ansible-role-")
                        .unwrap_or(&dir_name)
                        .to_string()
                });
                let namespace = get("namespace").or_else(|| get("author"));
                let fqrn = match namespace {
                    Some(ns) if !ns.is_empty() && !ns.contains(' ') => format!("{ns}.{role_name}"),
                    _ => role_name,
                };
                let roles = cache.join("roles");
                let _ = std::fs::create_dir_all(&roles);
                let link = roles.join(&fqrn);
                let target = PathBuf::from(pyutil::abspath(&self.project_dir.to_string_lossy()));
                let current = std::fs::read_link(&link).ok();
                if !link.exists() || current.as_ref() != Some(&target) {
                    let _ = std::fs::remove_file(&link);
                    #[cfg(unix)]
                    let _ = std::os::unix::fs::symlink(&target, &link);
                }
                crate::log_info!(
                    "Using {} symlink to current repository in order to enable Ansible to find the role using its expected full name.",
                    link.display()
                );
            }
        }
        Ok(())
    }

    pub fn set_env(&mut self, key: &str, value: &str) {
        self.environ.insert(key.to_string(), value.to_string());
    }

    pub fn config_mut(&mut self) -> &mut AnsibleConfig {
        &mut self.config
    }

    pub fn update_env(&mut self, varname: &str, value: &[String]) {
        update_env(&mut self.environ, varname, value);
    }

    /// `_update_path_env` of ansible-lint: prepend the paths, without log.
    pub fn prepend_env_paths(&mut self, varname: &str, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let current = self.environ.get(varname).cloned().unwrap_or_default();
        let mut merged: Vec<String> = Vec::new();
        for v in paths
            .iter()
            .cloned()
            .chain(current.split(':').filter(|s| !s.is_empty()).map(String::from))
        {
            if !merged.contains(&v) {
                merged.push(v);
            }
        }
        self.environ.insert(varname.to_string(), merged.join(":"));
    }

    /// Configure the Ansible search paths (ansible-compat
    /// `_prepare_ansible_paths`).
    pub fn prepare_ansible_paths(&mut self) {
        // ansible-compat compares with the configuration it loaded when the
        // runtime was created, not with the environment as it is now (the
        // linter has added the mock paths to the environment since then).
        let defaults = self.config.clone();
        let loaded = AnsibleConfig::load(&self.environ);
        let mut library_paths = self.config.default_module_path.clone();
        let mut roles_path = self.config.default_roles_path.clone();
        let mut collections_path = self.config.collections_paths.clone();
        let abs = |p: PathBuf| pyutil::abspath(&p.to_string_lossy());
        // (which list, path, must be present)
        let mut alterations: Vec<(u8, String, bool)> =
            vec![(1, abs(self.project_dir.join("roles")), true)];
        if !self.project_dir.join("galaxy.yml").exists() {
            alterations.insert(0, (0, abs(self.project_dir.join("plugins/modules")), true));
        }
        if self.isolated {
            if let Some(c) = &self.cache_dir {
                let c = c.to_string_lossy();
                alterations.push((1, format!("{c}/roles"), false));
                alterations.push((0, format!("{c}/modules"), false));
                alterations.push((2, format!("{c}/collections"), false));
            }
        }
        for (which, path, must_be_present) in alterations {
            let p = Path::new(&path);
            if !p.exists() {
                if must_be_present {
                    continue;
                }
                let _ = std::fs::create_dir_all(p);
            }
            let list = match which {
                0 => &mut library_paths,
                1 => &mut roles_path,
                _ => &mut collections_path,
            };
            if !list.contains(&path) {
                list.insert(0, path);
            }
        }
        if library_paths != defaults.default_module_path {
            update_env(&mut self.environ, "ANSIBLE_LIBRARY", &library_paths);
        }
        if collections_path != loaded.collections_paths {
            update_env(&mut self.environ, "ANSIBLE_COLLECTIONS_PATH", &collections_path);
        }
        if roles_path != defaults.default_roles_path {
            update_env(&mut self.environ, "ANSIBLE_ROLES_PATH", &roles_path);
        }
        self.config.default_module_path = library_paths;
        self.config.default_roles_path = roles_path;
        self.config.collections_paths = collections_path;
    }

    /// Run a command with the prepared environment.
    pub fn run(&self, args: &[&str], extra_env: &[(&str, &str)]) -> CommandOutput {
        let mut cmd = std::process::Command::new(args[0]);
        cmd.args(&args[1..]);
        cmd.env_clear();
        cmd.envs(&self.environ);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.stdin(std::process::Stdio::piped());
        match cmd.output() {
            Ok(o) => CommandOutput {
                rc: o.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
            },
            Err(e) => CommandOutput {
                rc: 127,
                stdout: String::new(),
                stderr: e.to_string(),
            },
        }
    }
}

/// Variables added to every syntax check.
const SYNTAX_CHECK_ENV: [(&str, &str); 2] = [
    ("PYTHONWARNINGS", "ignore"),
    ("ANSIBLE_INVENTORY_ANY_UNPARSED_IS_FAILED", "False"),
];

impl AnsibleBackend for CliBackend {
    fn version(&self) -> Result<String, String> {
        self.version
            .get_or_init(|| {
                let out = self.version_output();
                if out.rc != 0 {
                    return Err(format!(
                        "Unable to find a working copy of ansible executable. {}",
                        out.stderr.trim()
                    ));
                }
                // `ansible [core 2.22.0]`
                let first = out.stdout.lines().next().unwrap_or("");
                let re = regex::Regex::new(
                    r"ansible(?:-core)? \[(?:core|base) ([^\]]+)\]|ansible ([\d.]+\S*)",
                )
                .unwrap();
                match re.captures(first) {
                    Some(c) => Ok(c
                        .get(1)
                        .or_else(|| c.get(2))
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default()),
                    None => Err(format!("Unable to determine ansible version from: {first}")),
                }
            })
            .clone()
    }

    fn syntax_check(&self, playbook: &Path, extra_vars_json: Option<&str>) -> CommandOutput {
        let pb = playbook.to_string_lossy();
        let mut args = vec!["ansible-playbook", "--syntax-check", "-vv", &pb];
        if let Some(ev) = extra_vars_json {
            args.push("--extra-vars");
            args.push(ev);
        }
        let server = self.syntax_server.lock().unwrap().clone();
        if let Some(server) = server {
            if let Some(out) = server.run(&self.environ, &args[1..]) {
                return out;
            }
        }
        self.run(&args, &SYNTAX_CHECK_ENV)
    }

    fn prepare_syntax_checks(&self, count: usize) {
        // A server pays off when several playbooks are checked. It is
        // started in the background; checks use it once it is ready.
        if count < 6 || std::env::var_os("ANSIBLE_LINT_NO_FORK_SERVER").is_some() {
            return;
        }
        let mut guard = self.syntax_server.lock().unwrap();
        if guard.is_none() {
            *guard = crate::syntax_server::SyntaxServer::start(&self.environ, &SYNTAX_CHECK_ENV)
                .map(std::sync::Arc::new);
        }
    }

    fn has_playbook(&self, playbook: &str) -> bool {
        if let Some(r) = self.playbook_cache.lock().unwrap().get(playbook) {
            return *r;
        }
        let ok = self
            .run(&["ansible-playbook", "--syntax-check", playbook], &[])
            .rc
            == 0;
        self.playbook_cache
            .lock()
            .unwrap()
            .insert(playbook.to_string(), ok);
        ok
    }

    fn become_plugins(&self) -> Result<Vec<String>, String> {
        self.become_plugins
            .get_or_init(|| {
                let out = self.run(&["ansible-doc", "--json", "-l", "-t", "become"], &[]);
                let parsed: serde_json::Value =
                    serde_json::from_str(&out.stdout).map_err(|e| e.to_string())?;
                let obj = parsed
                    .as_object()
                    .ok_or_else(|| "Unexpected output from ansible-doc".to_string())?;
                let mut keys: Vec<String> = obj.keys().cloned().collect();
                keys.sort();
                Ok(keys)
            })
            .clone()
    }

    fn load_plugin(&self, name: &str) -> Result<PluginInfo, String> {
        if let Some(p) = self.plugin_cache.lock().unwrap().get(name) {
            return p.clone();
        }
        let result = self
            .helper_request(&serde_json::json!({"op": "load_plugin", "name": name}))
            .map(|v| PluginInfo {
                resolved: v["resolved"].as_bool().unwrap_or(false),
                resolved_fqcn: v["resolved_fqcn"].as_str().map(String::from),
                resolved_fqcn_repr: v["resolved_fqcn_repr"]
                    .as_str()
                    .unwrap_or("None")
                    .to_string(),
                plugin_resolved_path: v["plugin_resolved_path"].as_str().map(String::from),
                plugin_resolved_name: v["plugin_resolved_name"].as_str().map(String::from),
            });
        self.plugin_cache
            .lock()
            .unwrap()
            .insert(name.to_string(), result.clone());
        result
    }

    fn validate_module_args(
        &self,
        plugin: &PluginInfo,
        args: &serde_json::Value,
        inject_async_dir: bool,
    ) -> Result<ArgsOutcome, String> {
        let v = self.helper_request(&serde_json::json!({
            "op": "validate_args",
            "name": plugin.plugin_resolved_name,
            "path": plugin.plugin_resolved_path,
            "args": args,
            "inject_async_dir": inject_async_dir,
        }))?;
        Ok(match v["result"].as_str() {
            Some("passed") => ArgsOutcome::Passed,
            Some("no_spec") => ArgsOutcome::NoSpec,
            Some("no_main") => ArgsOutcome::NoMain,
            _ => ArgsOutcome::Done(v["failed_msg"].as_str().unwrap_or("").to_string()),
        })
    }

    fn add_plugin_dirs(&self, dirs: &[String]) {
        self.helper.add_plugin_dirs(dirs);
    }

    fn helper_request(&self, req: &serde_json::Value) -> Result<serde_json::Value, String> {
        self.helper
            .request(&self.base_environ, &self.config.collections_paths, req)
    }

    fn environ(&self) -> &HashMap<String, String> {
        &self.environ
    }

    fn config(&self) -> &AnsibleConfig {
        &self.config
    }
}
