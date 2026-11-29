//! Glob matching helpers.
//!
//! * `globmatch`: wcmatch `PurePath.globmatch` with `GLOBSTAR | BRACE | DOTGLOB`.
//! * `fnmatch`: Python `fnmatch.fnmatchcase`.
//! * `path_match`: Python `PurePath.match` (matches from the right).

use regex::Regex;

/// Expand `{a,b}` alternatives. Unbalanced braces are kept as literals.
pub fn brace_expand(pattern: &str) -> Vec<String> {
    let chars: Vec<char> = pattern.chars().collect();
    // find the first balanced top-level brace group that contains a comma
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == '{' {
            let mut depth = 0;
            let mut j = i;
            let mut commas = Vec::new();
            let mut close = None;
            while j < chars.len() {
                match chars[j] {
                    '\\' => j += 1,
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    ',' if depth == 1 => commas.push(j),
                    _ => {}
                }
                j += 1;
            }
            if let Some(close) = close {
                if !commas.is_empty() {
                    let prefix: String = chars[..i].iter().collect();
                    let suffix: String = chars[close + 1..].iter().collect();
                    let mut parts = Vec::new();
                    let mut start = i + 1;
                    for c in commas.iter().chain(std::iter::once(&close)) {
                        parts.push(chars[start..*c].iter().collect::<String>());
                        start = c + 1;
                    }
                    let mut out = Vec::new();
                    for p in parts {
                        for expanded in brace_expand(&format!("{prefix}{p}{suffix}")) {
                            out.push(expanded);
                        }
                    }
                    return out;
                }
            }
        }
        i += 1;
    }
    vec![pattern.to_string()]
}

/// Translate one glob segment (no `/`) into a regex fragment.
fn translate_segment(seg: &str, star: &str, any: &str, out: &mut String) {
    let chars: Vec<char> = seg.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' => {
                while i + 1 < chars.len() && chars[i + 1] == '*' {
                    i += 1;
                }
                out.push_str(star);
            }
            '?' => out.push_str(any),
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
                if j >= chars.len() {
                    out.push_str("\\[");
                } else {
                    let mut inner: String = chars[i + 1..j].iter().collect();
                    let negate = inner.starts_with('!') || inner.starts_with('^');
                    if negate {
                        inner = inner[1..].to_string();
                    }
                    let inner = inner.replace('\\', "\\\\").replace('[', "\\[");
                    out.push('[');
                    if negate {
                        out.push('^');
                    }
                    out.push_str(&inner);
                    out.push(']');
                    i = j;
                }
            }
            '\\' if i + 1 < chars.len() => {
                i += 1;
                out.push_str(&regex::escape(&chars[i].to_string()));
            }
            c => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
}

fn glob_to_regex(pattern: &str) -> Option<Regex> {
    let mut re = String::from("^");
    let segments: Vec<&str> = pattern.split('/').collect();
    let n = segments.len();
    for (idx, seg) in segments.iter().enumerate() {
        let last = idx + 1 == n;
        if *seg == "**" {
            if last {
                re.push_str(".*");
            } else {
                if idx == 0 {
                    // an absolute path starts with the root
                    re.push_str("/?");
                }
                re.push_str("(?:[^/]+/)*");
            }
            continue;
        }
        translate_segment(seg, "[^/]*", "[^/]", &mut re);
        if !last {
            re.push('/');
        }
    }
    re.push('$');
    Regex::new(&re).ok()
}

/// wcmatch `PurePath(path).globmatch(pattern, GLOBSTAR | BRACE | DOTGLOB)`.
/// Compiled forms of a pattern (one regex per brace expansion), cached:
/// the kind table is matched against every path of a run.
static GLOB_CACHE: once_cell::sync::Lazy<
    std::sync::RwLock<std::collections::HashMap<String, std::sync::Arc<Vec<Regex>>>>,
> = once_cell::sync::Lazy::new(|| std::sync::RwLock::new(std::collections::HashMap::new()));

fn compiled(pattern: &str) -> std::sync::Arc<Vec<Regex>> {
    if let Some(v) = GLOB_CACHE.read().unwrap().get(pattern) {
        return v.clone();
    }
    let mut out = Vec::new();
    for pat in brace_expand(pattern) {
        // A pattern with a trailing slash only matches directories. A pure
        // path never has one, so it never matches (verified with wcmatch).
        if pat.ends_with('/') {
            continue;
        }
        if let Some(re) = glob_to_regex(&pat) {
            out.push(re);
        }
    }
    let v = std::sync::Arc::new(out);
    GLOB_CACHE
        .write()
        .unwrap()
        .insert(pattern.to_string(), v.clone());
    v
}

pub fn globmatch(path: &str, pattern: &str) -> bool {
    let path = path.trim_end_matches('/');
    compiled(pattern).iter().any(|re| re.is_match(path))
}

/// Python `fnmatch.fnmatchcase`: `*` also matches `/`.
pub fn fnmatch(name: &str, pattern: &str) -> bool {
    let mut re = String::from("(?s)^");
    translate_segment(pattern, ".*", ".", &mut re);
    re.push('$');
    Regex::new(&re).map(|r| r.is_match(name)).unwrap_or(false)
}

/// Python `PurePath(path).match(pattern)`.
pub fn path_match(path: &str, pattern: &str) -> bool {
    let pat_parts: Vec<&str> = pattern.split('/').filter(|p| !p.is_empty()).collect();
    let path_parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if pat_parts.is_empty() {
        return false;
    }
    let absolute = pattern.starts_with('/');
    if absolute {
        if !path.starts_with('/') || pat_parts.len() != path_parts.len() {
            return false;
        }
    } else if pat_parts.len() > path_parts.len() {
        return false;
    }
    pat_parts
        .iter()
        .rev()
        .zip(path_parts.iter().rev())
        .all(|(pat, part)| fnmatch(part, pat))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globmatch_matches_wcmatch() {
        // (path, pattern, expected) verified with wcmatch 12.0.4
        let cases = [
            ("roles/foo", "**/roles/*/", false),
            ("rulebooks/x.yml", "**/rulebooks/*.{yml,yaml", false),
            ("rulebooks/x.{yml,yaml", "**/rulebooks/*.{yml,yaml", true),
            ("inventory/a.yml", "**/inventory/**.{yaml,yml}", true),
            ("inventory/b/a.yml", "**/inventory/**.{yaml,yml}", false),
            ("x/inventory/a.yml", "**/inventory/**.{yaml,yml}", true),
            (".github/workflows/a.yml", ".github/**/*.{yaml,yml}", true),
            (".github/a.yml", ".github/**/*.{yaml,yml}", true),
            ("a.yml", "**/*.{yaml,yml}", true),
            (".a.yml", "**/*.{yaml,yml}", true),
            ("d/.hidden/a.yml", "**/*.{yaml,yml}", true),
            ("templates/a.b", "**/templates/**/*.*", true),
            ("templates/x/a.b", "**/templates/**/*.*", true),
            ("templates/a", "**/templates/**/*.*", false),
            ("/abs/tasks/a.yml", "**/tasks/**/*.{yaml,yml}", true),
            ("playbook.yml", "**/*playbook*.{yml,yaml}", true),
            ("a.j2.txt", "**/*.j2.*", true),
            (".ansible-lint", "**/{.ansible-lint,.yamllint}", true),
            ("a/b[1].yml", "**/*.{yaml,yml}", true),
            ("A.YML", "**/*.{yaml,yml}", false),
        ];
        for (path, pat, want) in cases {
            assert_eq!(globmatch(path, pat), want, "{path} {pat}");
        }
    }

    #[test]
    fn fnmatch_and_path_match() {
        assert!(fnmatch("/a/b/c.yml", "*/b/*"));
        assert!(path_match("a/b/c.yml", "b/*.yml"));
        assert!(path_match("a/b/c.yml", "*.yml"));
        assert!(!path_match("a/b/c.yml", "a/*"));
    }
}
