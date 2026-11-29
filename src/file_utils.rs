//! Lintables (files and folders that can be linted), kind detection and
//! file discovery.

use crate::config::{self, Options};
use crate::glob;
use crate::pyutil;
use crate::yaml::{Node, YamlError};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

static KINDS: Lazy<RwLock<Arc<Vec<(String, String)>>>> = Lazy::new(|| {
    RwLock::new(Arc::new(
        config::DEFAULT_KINDS
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    ))
});

/// Set the kind rules (user rules followed by the default rules). Called
/// once, after the configuration is merged.
pub fn set_kinds(kinds: Vec<(String, String)>) {
    *KINDS.write().unwrap() = Arc::new(kinds);
}

/// `file_utils.normpath`: a path for display.
pub fn normpath(path: &str) -> String {
    let path = if path.is_empty() { "." } else { path };
    let cwd = pyutil::path_str(&pyutil::cwd());
    let relpath = pyutil::relpath(path, &cwd);
    let path_absolute = pyutil::abspath(path);
    if path_absolute.starts_with(&cwd) {
        return relpath;
    }
    let home = pyutil::expanduser("~");
    if path_absolute.starts_with(&home) {
        return path_absolute.replace(&home, "~");
    }
    if relpath.contains(&path_absolute) {
        return path_absolute;
    }
    if relpath.starts_with("../") {
        return path_absolute;
    }
    relpath
}

/// `file_utils.normpath_path`: resolve symlinks; relative to the current
/// directory if below it, `~/...` if below home, absolute otherwise.
pub fn normpath_path(path: &Path) -> PathBuf {
    let cwd = pyutil::resolve(&pyutil::cwd());
    let resolved = pyutil::resolve(path);
    if let Ok(rel) = resolved.strip_prefix(&cwd) {
        if rel.as_os_str().is_empty() {
            return PathBuf::from(".");
        }
        return rel.to_path_buf();
    }
    if let Some(home) = pyutil::home_dir() {
        let home = pyutil::resolve(&home);
        if let Ok(rel) = resolved.strip_prefix(&home) {
            return Path::new("~").join(rel);
        }
    }
    resolved
}

pub fn has_role_subdirs(path: &Path) -> bool {
    config::ROLE_SUBDIRS.iter().any(|d| path.join(d).is_dir())
}

/// Find the role directory of a path. The outermost candidate wins (this is
/// what the original does, although its documentation says "innermost").
pub fn find_role_dir(path: &Path) -> Option<PathBuf> {
    let mut current = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    let mut found = None;
    while let Some(name) = current.file_name().map(|n| n.to_os_string()) {
        let has_roles_part = current
            .components()
            .any(|c| c.as_os_str() == std::ffi::OsStr::new("roles"));
        if has_roles_part && name != *"roles" && has_role_subdirs(&current) {
            found = Some(current.clone());
        }
        match current.parent() {
            Some(p) => current = p.to_path_buf(),
            None => break,
        }
    }
    found
}

static PROJECT_ROOT_CACHE: Lazy<Mutex<HashMap<String, PathBuf>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn project_root_for_dir(dir: &str) -> PathBuf {
    if let Some(p) = PROJECT_ROOT_CACHE.lock().unwrap().get(dir) {
        return p.clone();
    }
    let (root, _) = config::find_project_root(&[dir.to_string()], None);
    PROJECT_ROOT_CACHE
        .lock()
        .unwrap()
        .insert(dir.to_string(), root.clone());
    root
}

fn resolve_kind_glob_path(path: &Path) -> String {
    let resolved = pyutil::resolve(path);
    let lookup = if path.is_dir() {
        resolved.clone()
    } else {
        pyutil::resolve(path.parent().unwrap_or(Path::new(".")))
    };
    let root = pyutil::resolve(&project_root_for_dir(&pyutil::path_str(&lookup)));
    match resolved.strip_prefix(&root) {
        Ok(rel) if !rel.as_os_str().is_empty() => pyutil::path_str(rel),
        Ok(_) => ".".to_string(),
        Err(_) => pyutil::path_str(&resolved),
    }
}

/// Determine the file kind based on its name.
pub fn kind_from_path(path: &Path, base: bool) -> String {
    let pathex = resolve_kind_glob_path(path);
    let user_kinds;
    let base_kinds: Vec<(String, String)>;
    let kinds: &[(String, String)] = if base {
        base_kinds = config::BASE_KINDS
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        &base_kinds
    } else {
        user_kinds = KINDS.read().unwrap().clone();
        &user_kinds
    };
    for (kind, pattern) in kinds {
        if !glob::globmatch(&pathex, pattern) {
            continue;
        }
        if kind == "role" && path.is_dir() && !has_role_subdirs(path) {
            continue;
        }
        return kind.clone();
    }
    if base {
        return String::new();
    }
    if path.is_dir() && has_role_subdirs(path) {
        return "role".into();
    }
    if path.is_dir() {
        crate::log_debug!(
            "Folder `{}` does not look like a role due to missing any of the common subfolders such: {}.",
            path.display(),
            config::ROLE_SUBDIRS.join(", ")
        );
    }
    if path.to_string_lossy() == "/dev/stdin" {
        return "playbook".into();
    }
    if path.file_name().map(|n| n == "pattern.json").unwrap_or(false) {
        return "pattern".into();
    }
    String::new()
}

/// Why loading a file failed.
#[derive(Debug, Clone)]
pub struct LoadError {
    /// Lower-cased Python exception type name (used as the sub-tag).
    pub type_name: String,
    /// `str(exc)` of the original.
    pub message: String,
    /// The first argument of the exception (for YAML errors).
    pub arg0: String,
    pub yaml: Option<YamlError>,
    /// False when the YAML error is the exception itself (not its cause).
    pub yaml_is_cause: bool,
}

#[derive(Debug, Clone)]
pub enum DataState {
    NotLoaded,
    LoadFailed,
    UnknownData,
    /// Loaded data. `None` is an empty file or a directory.
    Loaded(Option<Arc<Node>>),
}

#[derive(Debug)]
pub struct Lintable {
    /// The path that is read (a temporary file for stdin).
    pub path: PathBuf,
    /// Display name.
    pub name: String,
    pub filename: String,
    pub abspath: PathBuf,
    pub dir: String,
    pub kind: String,
    pub base_kind: String,
    pub role: String,
    pub parent: Option<Arc<Lintable>>,
    pub line_offset: usize,
    pub explicit: AtomicBool,
    pub stop_processing: AtomicBool,
    /// True once a syntax-check, load-failure or internal-error match was
    /// created for this file.
    failed: AtomicBool,
    updated: AtomicBool,
    content: Mutex<Option<Arc<str>>>,
    original_content: Mutex<Option<Arc<str>>>,
    state: Mutex<DataState>,
    pub exc: Mutex<Option<LoadError>>,
    pub line_skips: Mutex<HashMap<usize, HashSet<String>>>,
    /// Normalized tasks (cached; the original recomputes them per rule).
    pub tasks_cache: Mutex<Option<Arc<crate::utils::TaskList>>>,
}

/// Python-like message for a failed UTF-8 decode.
fn unicode_decode_message(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(_) => String::new(),
        Err(e) => {
            let pos = e.valid_up_to();
            let b = bytes[pos];
            let reason = match e.error_len() {
                None => "unexpected end of data",
                Some(_) => {
                    let is_start = matches!(b, 0xC2..=0xF4);
                    if is_start {
                        "invalid continuation byte"
                    } else {
                        "invalid start byte"
                    }
                }
            };
            format!("'utf-8' codec can't decode byte 0x{b:02x} in position {pos}: {reason}")
        }
    }
}

fn io_error(e: &std::io::Error, path: &Path) -> LoadError {
    use std::io::ErrorKind;
    let p = path.to_string_lossy();
    let (type_name, errno, text) = match e.kind() {
        ErrorKind::NotFound => ("filenotfounderror", 2, "No such file or directory"),
        ErrorKind::PermissionDenied => ("permissionerror", 13, "Permission denied"),
        _ => match e.raw_os_error() {
            Some(21) => ("isadirectoryerror", 21, "Is a directory"),
            Some(n) => ("oserror", n, "Input/output error"),
            None => ("oserror", 5, "Input/output error"),
        },
    };
    let message = format!("[Errno {errno}] {text}: '{p}'");
    LoadError {
        type_name: type_name.into(),
        arg0: message.clone(),
        message,
        yaml: None,
        yaml_is_cause: false,
    }
}

static TEMP_FILES: Lazy<Mutex<Vec<PathBuf>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// Remove temporary files created for stdin and plugin examples.
pub fn cleanup_temp_files() {
    for p in TEMP_FILES.lock().unwrap().drain(..) {
        let _ = std::fs::remove_file(p);
    }
}

pub fn make_temp_file(prefix: &str, suffix: &str, content: &str) -> std::io::Result<PathBuf> {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let name = format!("{prefix}{:x}{:x}{:x}{suffix}", std::process::id(), nanos, n);
    // Python's `tempfile` does not resolve symbolic links of the directory.
    let tmp = std::env::var("TMPDIR")
        .map(|t| PathBuf::from(t.trim_end_matches('/')))
        .unwrap_or_else(|_| std::env::temp_dir());
    let path = tmp.join(name);
    std::fs::write(&path, content)?;
    TEMP_FILES.lock().unwrap().push(path.clone());
    Ok(path)
}

#[derive(Default)]
pub struct LintableArgs {
    pub content: Option<String>,
    pub kind: Option<String>,
    pub base_kind: Option<String>,
    pub parent: Option<Arc<Lintable>>,
    pub line_offset: usize,
    /// Override of `name` (used for include paths with arguments).
    pub display_name: Option<String>,
    /// Read from this path instead (a temporary file holding examples of a
    /// plugin). `name` and `abspath` stay those of the given name.
    pub path_override: Option<PathBuf>,
}

impl Lintable {
    pub fn new(name: &str) -> Arc<Lintable> {
        Self::with(name, LintableArgs::default())
    }

    pub fn with_kind(name: &str, kind: &str) -> Arc<Lintable> {
        Self::with(
            name,
            LintableArgs {
                kind: Some(kind.to_string()),
                ..Default::default()
            },
        )
    }

    pub fn with(name: &str, args: LintableArgs) -> Arc<Lintable> {
        let normalized = normpath_path(Path::new(name));
        let mut path = PathBuf::from(pyutil::expanduser(&pyutil::path_str(&normalized)));
        let mut display = pyutil::path_str(&normalized);
        let mut filename = display.clone();
        let mut content = args.content.map(|c| Arc::<str>::from(c.as_str()));
        let mut dir = String::new();
        let role = find_role_dir(&path)
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let kind;
        let ps = pyutil::path_str(&path);
        if ps == "/dev/stdin" || ps == "-" {
            use std::io::Read;
            let mut text = String::new();
            let _ = std::io::stdin().read_to_string(&mut text);
            let tmp = make_temp_file("tmp", "playbook.yml", &text)
                .unwrap_or_else(|_| PathBuf::from("/dev/null"));
            filename = pyutil::path_str(&tmp);
            path = tmp;
            content = Some(Arc::from(text.as_str()));
            display = "stdin".into();
            kind = "playbook".to_string();
            dir = "/".into();
        } else {
            kind = match args.kind {
                Some(k) if !k.is_empty() => k,
                _ => kind_from_path(&path, false),
            };
        }
        if dir.is_empty() {
            dir = if kind == "role" {
                pyutil::path_str(&pyutil::resolve(&path))
            } else {
                pyutil::path_str(&pyutil::resolve(path.parent().unwrap_or(Path::new("."))))
            };
        }
        let base_kind = match args.base_kind {
            Some(b) if !b.is_empty() => b,
            _ => kind_from_path(&path, true),
        };
        let abspath = PathBuf::from(pyutil::abspath(&pyutil::path_str(&path)));
        let mut parent = args.parent;
        if kind == "tasks" && parent.is_none() {
            if let Some(role_path) = find_role_dir(&path) {
                parent = Some(Lintable::with_kind(&pyutil::path_str(&role_path), "role"));
            }
        }
        if let Some(n) = args.display_name {
            display = n;
        }
        if let Some(p) = args.path_override {
            filename = pyutil::path_str(&p);
            path = p;
        }
        let mut lintable = Lintable {
            path,
            name: display,
            filename,
            abspath,
            dir,
            kind,
            base_kind,
            role,
            parent,
            line_offset: args.line_offset,
            explicit: AtomicBool::new(false),
            stop_processing: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            updated: AtomicBool::new(false),
            original_content: Mutex::new(content.clone()),
            content: Mutex::new(content),
            state: Mutex::new(DataState::NotLoaded),
            exc: Mutex::new(None),
            line_skips: Mutex::new(HashMap::new()),
            tasks_cache: Mutex::new(None),
        };
        if lintable.kind == "yaml" {
            // Guess a more specific kind from the content.
            if let DataState::Loaded(Some(data)) = lintable.data_state() {
                if let Some(first) = data.as_seq().and_then(|s| s.first()) {
                    let has = |k: &str| first.get(k).is_some();
                    if has("hosts")
                        || has("import_playbook")
                        || has("ansible.builtin.import_playbook")
                    {
                        lintable.kind = if has("rules") { "rulebook" } else { "playbook" }.into();
                        // Skips depend on the kind: load again with the new kind.
                        *lintable.state.lock().unwrap() = DataState::NotLoaded;
                        lintable.line_skips.lock().unwrap().clear();
                    }
                }
            }
            if lintable.kind == "yaml" {
                crate::log_debug!(
                    "Passed '{}' positional argument was identified as generic '{}' file kind.",
                    lintable.name,
                    lintable.kind
                );
            }
        }
        Arc::new(lintable)
    }

    pub fn is_dir(&self) -> bool {
        self.path.is_dir()
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// File content (read once and cached).
    pub fn content(&self) -> Result<Arc<str>, LoadError> {
        let mut guard = self.content.lock().unwrap();
        if let Some(c) = guard.as_ref() {
            return Ok(c.clone());
        }
        let real = pyutil::resolve(&self.path);
        let bytes = std::fs::read(&real).map_err(|e| io_error(&e, &real))?;
        let text = match String::from_utf8(bytes) {
            Ok(t) => t,
            Err(e) => {
                let message = unicode_decode_message(e.as_bytes());
                return Err(LoadError {
                    type_name: "unicodedecodeerror".into(),
                    arg0: message.clone(),
                    message,
                    yaml: None,
                    yaml_is_cause: false,
                });
            }
        };
        // Python reads text with universal newlines.
        let text = if text.contains('\r') {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text
        };
        let arc: Arc<str> = Arc::from(text.as_str());
        *guard = Some(arc.clone());
        let mut orig = self.original_content.lock().unwrap();
        if orig.is_none() {
            *orig = Some(arc.clone());
        }
        Ok(arc)
    }

    /// Replace the content (used by `--fix`).
    pub fn set_content(&self, value: &str) {
        // make sure the original content is known
        let _ = self.content();
        let orig = self.original_content.lock().unwrap().clone();
        let changed_from_orig = orig.as_deref() != Some(value);
        self.updated.store(changed_from_orig, Ordering::SeqCst);
        let mut guard = self.content.lock().unwrap();
        let changed = guard.as_deref() != Some(value);
        *guard = Some(Arc::from(value));
        drop(guard);
        if changed {
            *self.state.lock().unwrap() = DataState::NotLoaded;
            *self.tasks_cache.lock().unwrap() = None;
            self.line_skips.lock().unwrap().clear();
        }
    }

    pub fn updated(&self) -> bool {
        self.updated.load(Ordering::SeqCst)
    }

    /// Write the content back to disk.
    pub fn write(&self, force: bool) -> std::io::Result<()> {
        let mut dump = pyutil::resolve(&self.path);
        if std::env::var("ANSIBLE_LINT_WRITE_TMP").as_deref() == Ok("1") {
            let ext = dump
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            dump.set_extension("");
            let stem = pyutil::path_str(&dump);
            dump = PathBuf::from(format!("{stem}.tmp{ext}"));
        } else if !force && !self.updated() {
            return Ok(());
        }
        let content = self.content.lock().unwrap().clone();
        match content {
            Some(c) => std::fs::write(dump, c.as_bytes()),
            None => Ok(()),
        }
    }

    pub fn is_owned_by_ansible(&self) -> bool {
        config::ANSIBLE_OWNED_KINDS.contains(&self.kind.as_str())
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }

    pub fn mark_failed(&self) {
        self.failed.store(true, Ordering::SeqCst);
    }

    pub fn clear_failed(&self) {
        self.failed.store(false, Ordering::SeqCst);
    }

    /// `repr()` of the original: `name (kind)`.
    pub fn repr(&self) -> String {
        format!("{} ({})", self.name, self.kind)
    }

    /// Identity used for sets: name and kind.
    pub fn key(&self) -> (String, String) {
        (self.name.clone(), self.kind.clone())
    }

    /// Load the data if needed and return the state.
    pub fn data_state(&self) -> DataState {
        let mut guard = self.state.lock().unwrap();
        if !matches!(*guard, DataState::NotLoaded) {
            return guard.clone();
        }
        if self.path.is_dir() {
            *guard = DataState::Loaded(None);
            return guard.clone();
        }
        if self.base_kind != "text/yaml" {
            crate::log_debug!(
                "data set to None for {} due to being '{}' ({}) kind.",
                self.path.display(),
                self.kind,
                if self.base_kind.is_empty() { "unknown" } else { &self.base_kind }
            );
            *guard = DataState::UnknownData;
            return guard.clone();
        }
        let result = (|| -> Result<Option<Node>, LoadError> {
            let content = self.content()?;
            let file: Arc<str> = Arc::from(pyutil::path_str(&self.abspath).as_str());
            match crate::yaml::load(&content, Some(file)) {
                Ok(d) => Ok(d),
                Err(e) => {
                    let abspath = pyutil::path_str(&self.abspath);
                    if e.kind == "composer" {
                        // Not wrapped by the original: the exception itself
                        // is reported.
                        Err(LoadError {
                            type_name: "composererror".into(),
                            message: crate::yaml::scanner::marked_error_str(&e),
                            arg0: String::new(),
                            yaml: Some(e),
                            yaml_is_cause: false,
                        })
                    } else {
                        Err(LoadError {
                            type_name: "runtimeerror".into(),
                            message: format!(
                                "('Failed to load YAML file', PosixPath('{abspath}'))"
                            ),
                            arg0: "Failed to load YAML file".into(),
                            yaml: Some(e),
                            yaml_is_cause: true,
                        })
                    }
                }
            }
        })();
        match result {
            Ok(None) => *guard = DataState::Loaded(None),
            Ok(Some(mut data)) => {
                if data.truthy() {
                    if let Ok(content) = self.content() {
                        let skips =
                            crate::skip_utils::append_skipped_rules(&mut data, &content, &self.kind);
                        *self.line_skips.lock().unwrap() = skips;
                    }
                }
                *guard = DataState::Loaded(Some(Arc::new(data)));
            }
            Err(e) => {
                *self.exc.lock().unwrap() = Some(e);
                *guard = DataState::LoadFailed;
            }
        }
        guard.clone()
    }

    /// Loaded data, or `None` for every other state (a "falsy" state).
    pub fn data(&self) -> Option<Arc<Node>> {
        match self.data_state() {
            DataState::Loaded(d) => d,
            _ => None,
        }
    }
}

// ---- gitignore-style matching (pathspec GitIgnoreSpec) ----

pub struct GitIgnoreSpec {
    patterns: Vec<(Regex, bool)>,
}

fn gitignore_segment(seg: &str, out: &mut String) {
    let chars: Vec<char> = seg.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' if i + 1 < chars.len() => {
                i += 1;
                out.push_str(&regex::escape(&chars[i].to_string()));
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            '[' => {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '!' || chars[j] == '^') {
                    j += 1;
                }
                if j < chars.len() && chars[j] == ']' {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                if j < chars.len() {
                    let mut inner: String = chars[i + 1..j].iter().collect();
                    let neg = inner.starts_with('!') || inner.starts_with('^');
                    if neg {
                        inner = inner[1..].to_string();
                    }
                    out.push('[');
                    if neg {
                        out.push('^');
                    }
                    out.push_str(&inner.replace('\\', "\\\\").replace('[', "\\["));
                    out.push(']');
                    i = j;
                } else {
                    out.push_str("\\[");
                }
            }
            c => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
}

fn gitignore_to_regex(line: &str) -> Option<(Regex, bool)> {
    let mut pattern = line.trim_end_matches(|c| c == ' ' || c == '\t').to_string();
    if pattern.is_empty() || pattern.starts_with('#') || pattern == "/" {
        return None;
    }
    let mut include = true;
    if let Some(rest) = pattern.strip_prefix('!') {
        include = false;
        pattern = rest.to_string();
    }
    if let Some(rest) = pattern.strip_prefix("\\#") {
        pattern = format!("#{rest}");
    } else if let Some(rest) = pattern.strip_prefix("\\!") {
        pattern = format!("!{rest}");
    }
    let mut segs: Vec<String> = pattern.split('/').map(String::from).collect();
    if segs[0].is_empty() {
        segs.remove(0);
    } else if segs.len() == 1 || (segs.len() == 2 && segs[1].is_empty()) {
        if segs[0] != "**" {
            segs.insert(0, "**".into());
        }
    }
    if segs.is_empty() {
        return None;
    }
    if segs.len() > 1 && segs.last().map(|s| s.is_empty()).unwrap_or(false) {
        let n = segs.len();
        segs[n - 1] = "**".into();
    }
    let mut re = String::from("^");
    let mut need_slash = false;
    let end = segs.len() - 1;
    for (i, seg) in segs.iter().enumerate() {
        if seg == "**" {
            if i == 0 && i == end {
                re.push_str(".+");
            } else if i == 0 {
                re.push_str("(?:.+/)?");
                need_slash = false;
            } else if i == end {
                re.push_str("/.*");
            } else {
                re.push_str("(?:/.+)?");
                need_slash = true;
            }
        } else if seg == "*" {
            if need_slash {
                re.push('/');
            }
            re.push_str("[^/]+");
            if i == end {
                re.push_str("(?:/.*)?");
            }
            need_slash = true;
        } else {
            if need_slash {
                re.push('/');
            }
            gitignore_segment(seg, &mut re);
            if i == end {
                re.push_str("(?:/.*)?");
            }
            need_slash = true;
        }
    }
    re.push('$');
    Regex::new(&re).ok().map(|r| (r, include))
}

impl GitIgnoreSpec {
    pub fn from_lines<I: IntoIterator<Item = S>, S: AsRef<str>>(lines: I) -> GitIgnoreSpec {
        GitIgnoreSpec {
            patterns: lines
                .into_iter()
                .filter_map(|l| gitignore_to_regex(l.as_ref()))
                .collect(),
        }
    }

    pub fn match_file(&self, path: &str) -> bool {
        let mut p = path;
        while let Some(rest) = p.strip_prefix("./") {
            p = rest;
        }
        let p = p.trim_start_matches('/');
        let mut result = false;
        for (re, include) in &self.patterns {
            if re.is_match(p) {
                result = *include;
            }
        }
        result
    }
}

const DISCOVERY_EXCLUDES: &[&str] = &[
    ".ansible",
    ".git",
    ".tox",
    ".mypy_cache",
    "__pycache__",
    ".DS_Store",
    ".coverage",
    ".pytest_cache",
    ".ruff_cache",
];

/// Recursively retrieve all files from the given paths.
pub fn get_all_files(paths: &[PathBuf], exclude_paths: &[String]) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for path in paths {
        let mut specs = vec![GitIgnoreSpec::from_lines(
            DISCOVERY_EXCLUDES
                .iter()
                .map(|s| s.to_string())
                .chain(exclude_paths.iter().cloned()),
        )];
        let gitignore = path.join(".gitignore");
        if gitignore.exists() {
            if let Ok(text) = std::fs::read_to_string(&gitignore) {
                crate::log_info!("Loading ignores from {}", gitignore.display());
                specs.push(GitIgnoreSpec::from_lines(text.lines()));
            }
        }
        if path.is_file() {
            all.push(path.clone());
            continue;
        }
        let Ok(rd) = std::fs::read_dir(path) else { continue };
        let is_dot = path.as_os_str() == ".";
        let mut items: Vec<PathBuf> = rd
            .flatten()
            .map(|e| {
                if is_dot {
                    PathBuf::from(e.file_name())
                } else {
                    path.join(e.file_name())
                }
            })
            .collect();
        items.sort();
        for item in items {
            let is_dir = item.is_dir();
            let mut s = pyutil::path_str(&item);
            if is_dir {
                s.push('/');
            }
            if specs.iter().any(|spec| spec.match_file(&s)) {
                crate::log_debug!("Excluded: {}", item.display());
                continue;
            }
            if item.is_file() {
                all.push(item);
            } else if is_dir {
                all.extend(get_all_files(&[item], exclude_paths));
            }
        }
    }
    all
}

/// Find all files that can be linted (auto-detection mode).
pub fn discover_lintables(options: &Options) -> Vec<String> {
    let lintables: Vec<String> = if options.lintables.is_empty() {
        vec![".".to_string()]
    } else {
        options.lintables.clone()
    };
    // Python's Path("") is "."
    let paths: Vec<PathBuf> = lintables
        .iter()
        .map(|l| PathBuf::from(if l.is_empty() { "." } else { l.as_str() }))
        .collect();
    get_all_files(&paths, &options.exclude_paths)
        .iter()
        .map(|p| pyutil::path_str(p))
        .collect()
}

pub fn path_is_inside(child: &Path, parent: &Path) -> bool {
    pyutil::resolve(child).starts_with(pyutil::resolve(parent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitignore_matches_pathspec() {
        // (pattern, matching paths) verified with pathspec 1.1.1
        let all = [
            "x.yml", ".git/", ".git", "sub/.git/", "sub/.git/config", "examples/", "examples",
            "sub/examples/", "examples/a.yml", "/abs/dir/", "/abs/dir/x", "abs/dir/",
            "/abs/dirx", "a.pyc", "s/a.pyc", "a/b", "a/b/", "c/a/b", "foo/bar", "foo/1/2/bar",
            "x", "s/x", "dir/a", "dir/a/b", "dir/", "top", "s/top", "/top", "./x.yml",
            "./examples/", "test/", "tt/", "a1.yml", "qa", "q/a",
        ];
        let cases: &[(&str, &[&str])] = &[
            (".git", &[".git/", ".git", "sub/.git/", "sub/.git/config"]),
            ("examples/", &["examples/", "sub/examples/", "examples/a.yml", "./examples/"]),
            ("/abs/dir", &["/abs/dir/", "/abs/dir/x", "abs/dir/"]),
            ("*.pyc", &["a.pyc", "s/a.pyc"]),
            ("a/b", &["a/b", "a/b/"]),
            ("foo/**/bar", &["foo/bar", "foo/1/2/bar"]),
            ("**/x", &["/abs/dir/x", "x", "s/x"]),
            ("dir/*", &["dir/a", "dir/a/b"]),
            ("/top", &["top", "/top"]),
            ("t*t/", &["test/", "tt/"]),
            ("a[0-9].yml", &["a1.yml"]),
            ("q?", &["qa"]),
        ];
        for (pat, want) in cases {
            let spec = GitIgnoreSpec::from_lines([*pat]);
            let got: Vec<&str> = all.iter().copied().filter(|p| spec.match_file(p)).collect();
            assert_eq!(&got, want, "pattern {pat}");
        }
        let spec = GitIgnoreSpec::from_lines(["*.yml", "!keep.yml", "d/", "!d/x"]);
        let got: Vec<&str> = ["a.yml", "keep.yml", "d/", "d/x", "s/keep.yml"]
            .into_iter()
            .filter(|p| spec.match_file(p))
            .collect();
        assert_eq!(got, vec!["a.yml", "d/"]);
    }
}
