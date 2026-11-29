//! Extraction of the `EXAMPLES` string from an Ansible plugin (Python file).

/// Find the top-level `EXAMPLES = "..."` assignment.
///
/// Returns the line offset (line of the assignment minus one) and the text.
pub fn find_examples(source: &str) -> Option<(usize, String)> {
    let mut offset = 0usize;
    for (lineno, line) in source.lines().enumerate() {
        let rest = match line.strip_prefix("EXAMPLES") {
            Some(r) => r,
            None => {
                offset += line.len() + 1;
                continue;
            }
        };
        let rest_trim = rest.trim_start();
        let Some(after_eq) = rest_trim.strip_prefix('=') else {
            offset += line.len() + 1;
            continue;
        };
        let value_start = offset + (line.len() - after_eq.len());
        let text = &source[value_start..];
        let t = text.trim_start();
        let lead = text.len() - t.len();
        // optional string prefix (r, u, R, ...)
        let prefix_len = t
            .chars()
            .take_while(|c| "rRuUbB".contains(*c))
            .count();
        let raw = t[..prefix_len].to_lowercase().contains('r');
        let body = &t[prefix_len..];
        for quote in ["\"\"\"", "'''", "\"", "'"] {
            if let Some(inner) = body.strip_prefix(quote) {
                let end = inner.find(quote)?;
                let content = &inner[..end];
                let _ = lead;
                let value = if raw {
                    content.to_string()
                } else {
                    unescape_python(content)
                };
                return Some((lineno, value));
            }
        }
        return None;
    }
    None
}

fn unescape_python(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('\'') => out.push('\''),
            Some('"') => out.push('"'),
            Some('\n') => {}
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
