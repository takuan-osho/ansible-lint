//! Small helpers that mirror Python standard library behavior.

use std::path::{Component, Path, PathBuf};

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// `os.path.expanduser`.
pub fn expanduser(path: &str) -> String {
    if path == "~" {
        if let Some(h) = home_dir() {
            return h.to_string_lossy().into_owned();
        }
    } else if let Some(rest) = path.strip_prefix("~/") {
        if let Some(h) = home_dir() {
            let h = h.to_string_lossy();
            return format!("{}/{}", h.trim_end_matches('/'), rest);
        }
    }
    path.to_string()
}

/// `os.path.expandvars`: `$NAME` and `${NAME}`. Unknown names are kept.
pub fn expandvars(path: &str) -> String {
    if !path.contains('$') {
        return path.to_string();
    }
    let chars: Vec<char> = path.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                if let Some(end) = chars[i + 2..].iter().position(|c| *c == '}') {
                    let name: String = chars[i + 2..i + 2 + end].iter().collect();
                    match std::env::var(&name) {
                        Ok(v) => out.push_str(&v),
                        Err(_) => out.push_str(&format!("${{{name}}}")),
                    }
                    i += end + 3;
                    continue;
                }
            } else {
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                if j > i + 1 {
                    let name: String = chars[i + 1..j].iter().collect();
                    match std::env::var(&name) {
                        Ok(v) => out.push_str(&v),
                        Err(_) => out.push_str(&format!("${name}")),
                    }
                    i = j;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `os.path.normpath` (lexical).
pub fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let absolute = path.starts_with('/');
    let double = path.starts_with("//") && !path.starts_with("///");
    let mut parts: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() && *parts.last().unwrap() != ".." {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            c => parts.push(c),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("{}{}", if double { "//" } else { "/" }, joined)
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// The current directory. It is read once: the program never changes it,
/// and asking the OS for every path was a hot spot on large trees.
pub fn cwd() -> PathBuf {
    static CWD: once_cell::sync::OnceCell<PathBuf> = once_cell::sync::OnceCell::new();
    CWD.get_or_init(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")))
        .clone()
}

/// `os.path.abspath` (lexical, relative to the current directory).
pub fn abspath(path: &str) -> String {
    if path.starts_with('/') {
        normpath(path)
    } else {
        normpath(&format!("{}/{}", cwd().to_string_lossy(), path))
    }
}

/// `Path.resolve()`: resolve symlinks for the existing prefix, keep the rest.
pub fn resolve(path: &Path) -> PathBuf {
    let abs = PathBuf::from(abspath(&path.to_string_lossy()));
    if let Ok(p) = std::fs::canonicalize(&abs) {
        return p;
    }
    // resolve the longest existing ancestor
    let mut existing = abs.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(p) = std::fs::canonicalize(&existing) {
            let mut out = p;
            for r in rest.iter().rev() {
                out.push(r);
            }
            return out;
        }
        match existing.file_name() {
            Some(name) => {
                rest.push(name.to_os_string());
                existing.pop();
            }
            None => return abs,
        }
    }
}

/// `os.path.relpath(path, start)`.
pub fn relpath(path: &str, start: &str) -> String {
    let p = abspath(path);
    let s = abspath(start);
    let pp: Vec<&str> = p.split('/').filter(|x| !x.is_empty()).collect();
    let sp: Vec<&str> = s.split('/').filter(|x| !x.is_empty()).collect();
    let common = pp.iter().zip(sp.iter()).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<&str> = vec![".."; sp.len() - common];
    parts.extend(&pp[common..]);
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// True if `path` is `base` or below it (component-wise, lexical).
pub fn is_relative_to(path: &Path, base: &Path) -> bool {
    let mut pc = path.components();
    for bc in base.components() {
        match pc.next() {
            Some(c) if c == bc => {}
            _ => return false,
        }
    }
    true
}

pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Lexically join and normalize (like `Path(a) / b` without resolving).
pub fn join(a: &Path, b: &str) -> PathBuf {
    if b.starts_with('/') {
        PathBuf::from(b)
    } else {
        a.join(b)
    }
}

pub fn has_parent_component(p: &Path) -> bool {
    p.components().any(|c| matches!(c, Component::ParentDir))
}

/// Find an executable in `PATH` (`shutil.which`).
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = cand.metadata() {
                    if meta.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                }
            }
            return Some(cand);
        }
    }
    None
}

/// Python `str.split()` (split on runs of whitespace).
pub fn py_split(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}

/// Compare strings by Unicode code point (Python string ordering).
pub fn py_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.chars().cmp(b.chars())
}
