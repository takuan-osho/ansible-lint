//! Console output with the bracket markup of the original (`[dim]..[/]`),
//! color detection, and logging.
//!
//! The markup is replaced at the very end, like the original does. Because
//! of this, text such as `name[play]` leaves a literal `[/]` in the output
//! (see docs/porting-notes.md, D-13). This is kept for compatibility.

use once_cell::sync::Lazy;
use regex::Regex;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;

static COLORED_STDOUT: AtomicBool = AtomicBool::new(true);
static COLORED_STDERR: AtomicBool = AtomicBool::new(true);
/// Log level threshold (Python logging numbers).
static LOG_LEVEL: AtomicI32 = AtomicI32::new(30);
static LOG_READY: AtomicBool = AtomicBool::new(false);
static PENDING: Lazy<Mutex<Vec<(i32, String)>>> = Lazy::new(|| Mutex::new(Vec::new()));

pub const CRITICAL: i32 = 50;
pub const ERROR: i32 = 40;
pub const WARNING: i32 = 30;
pub const INFO: i32 = 20;
pub const DEBUG: i32 = 10;

const END: &str = "\x1b[0m";

fn style(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "bold" => "\x1b[1m",
        "dim" => "\x1b[2m",
        "warning" => "\x1b[33m",
        "error" => "\x1b[31m",
        "info" | "debug" | "notset" | "repr.link" => "\x1b[34m",
        "repr.path" => "\x1b[35m",
        "repr.number" => "\x1b[1;36m",
        "failed" => "\x1b[31m",
        "success" => "\x1b[32m",
        _ => return None,
    })
}

static TAG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\[([\w\.]+)(?:=(.*?))?\]|\[/\]").unwrap());

fn to_bool(value: &str) -> bool {
    matches!(value.to_lowercase().as_str(), "yes" | "on" | "1" | "true")
}

/// Decide about the use of ANSI colors for a stream.
pub fn should_do_markup(is_stdout: bool) -> bool {
    let mut py_colors = None;
    for var in ["PY_COLORS", "CLICOLOR", "FORCE_COLOR", "ANSIBLE_FORCE_COLOR"] {
        if let Ok(v) = std::env::var(var) {
            py_colors = Some(to_bool(&v));
            break;
        }
    }
    if std::env::var("NO_COLOR").map(|v| !v.is_empty()).unwrap_or(false) {
        return false;
    }
    if let Some(c) = py_colors {
        return c;
    }
    let term = std::env::var("TERM").unwrap_or_default();
    let isatty = if is_stdout {
        std::io::stdout().is_terminal()
    } else {
        std::io::stderr().is_terminal()
    };
    if term.contains("xterm") && (is_stdout || isatty) {
        return true;
    }
    if term == "dumb" {
        return false;
    }
    isatty
}

pub fn reconfigure(colored: Option<bool>, stderr_colored: Option<bool>) {
    if let Some(c) = colored {
        COLORED_STDOUT.store(c, Ordering::SeqCst);
        COLORED_STDERR.store(c, Ordering::SeqCst);
    }
    if let Some(c) = stderr_colored {
        COLORED_STDERR.store(c, Ordering::SeqCst);
    }
}

fn replace_tags(text: &str, colored: bool) -> String {
    let mut stack: Vec<Option<&'static str>> = Vec::new();
    let mut result = String::with_capacity(text.len());
    let mut pos = 0;
    for caps in TAG_RE.captures_iter(text) {
        let m = caps.get(0).unwrap();
        result.push_str(&text[pos..m.start()]);
        pos = m.end();
        if let Some(tag) = caps.get(1) {
            let tag = tag.as_str();
            match style(tag) {
                Some(open) => {
                    stack.push(Some(open));
                    if colored {
                        result.push_str(open);
                    }
                }
                None => {
                    result.push_str(m.as_str());
                    if tag != "link" {
                        stack.push(None);
                    }
                }
            }
        } else {
            match stack.pop() {
                None => result.push_str("[/]"),
                Some(Some(_)) => {
                    if colored {
                        result.push_str(END);
                    }
                }
                Some(None) => result.push_str("[/]"),
            }
        }
    }
    result.push_str(&text[pos..]);
    while let Some(open) = stack.pop() {
        if open.is_some() && colored {
            result.push_str(END);
        }
    }
    result
}

fn replace_links(text: &str, colored: bool) -> String {
    // \[link=([^\]]+)\]((?:[^\[]|\[(?!\/link\]))+)\[/link\]
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("[link=") {
        let after = &rest[start + 6..];
        let Some(close) = after.find(']') else { break };
        let url = &after[..close];
        if url.is_empty() {
            out.push_str(&rest[..start + 6]);
            rest = after;
            continue;
        }
        let body = &after[close + 1..];
        let Some(end) = body.find("[/link]") else { break };
        let label = &body[..end];
        if label.is_empty() {
            out.push_str(&rest[..start + 6]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..start]);
        if colored {
            out.push_str("\x1b[34m");
            out.push_str(&format!("\x1b]8;;{url}\x1b\\{label}\x1b]8;;\x1b\\"));
            out.push_str(END);
        } else {
            out.push_str(label);
        }
        rest = &body[end + 7..];
    }
    out.push_str(rest);
    out
}

/// Replace the bracket markup by ANSI sequences (or nothing).
pub fn render(text: &str, colored: bool) -> String {
    replace_links(&replace_tags(text, colored), colored)
}

pub fn stdout_colored() -> bool {
    COLORED_STDOUT.load(Ordering::SeqCst)
}
pub fn stderr_colored() -> bool {
    COLORED_STDERR.load(Ordering::SeqCst)
}

/// Print rendered markup to stdout, followed by `end`.
pub fn print_out(text: &str, end: &str) {
    let s = render(text, stdout_colored());
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    if lock.write_all(s.as_bytes()).is_err() || lock.write_all(end.as_bytes()).is_err() {
        // A closed pipe is not an error for us (same as the original).
        std::process::exit(0);
    }
}

/// Print rendered markup to stderr, followed by `end`.
pub fn print_err(text: &str, end: &str) {
    let s = render(text, stderr_colored());
    let stderr = std::io::stderr();
    let mut lock = stderr.lock();
    let _ = lock.write_all(s.as_bytes());
    let _ = lock.write_all(end.as_bytes());
}

fn level_name(level: i32) -> &'static str {
    match level {
        l if l >= CRITICAL => "CRITICAL",
        l if l >= ERROR => "ERROR",
        l if l >= WARNING => "WARNING",
        l if l >= INFO => "INFO",
        _ => "DEBUG",
    }
}

/// Set the log level from the verbosity number and flush pending records.
pub fn initialize_logger(verbosity: i32) {
    let level = match verbosity {
        -2 => CRITICAL,
        -1 => ERROR,
        0 => WARNING,
        1 => INFO,
        _ => DEBUG,
    };
    LOG_LEVEL.store(level, Ordering::SeqCst);
    LOG_READY.store(true, Ordering::SeqCst);
    let pending: Vec<(i32, String)> = std::mem::take(&mut *PENDING.lock().unwrap());
    for (lvl, msg) in pending {
        log(lvl, &msg);
    }
}

pub fn log_enabled(level: i32) -> bool {
    level >= LOG_LEVEL.load(Ordering::SeqCst)
}

pub fn log(level: i32, msg: &str) {
    if !LOG_READY.load(Ordering::SeqCst) {
        PENDING.lock().unwrap().push((level, msg.to_string()));
        return;
    }
    if !log_enabled(level) {
        return;
    }
    print_err(&format!("[dim]{:<8} {}[/]", level_name(level), msg), "\n");
}

#[macro_export]
macro_rules! log_warning { ($($a:tt)*) => { $crate::output::log($crate::output::WARNING, &format!($($a)*)) } }
#[macro_export]
macro_rules! log_error { ($($a:tt)*) => { $crate::output::log($crate::output::ERROR, &format!($($a)*)) } }
#[macro_export]
macro_rules! log_info { ($($a:tt)*) => { $crate::output::log($crate::output::INFO, &format!($($a)*)) } }
#[macro_export]
macro_rules! log_debug { ($($a:tt)*) => { if $crate::output::log_enabled($crate::output::DEBUG) { $crate::output::log($crate::output::DEBUG, &format!($($a)*)) } } }
#[macro_export]
macro_rules! log_critical { ($($a:tt)*) => { $crate::output::log($crate::output::CRITICAL, &format!($($a)*)) } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_tag_leaves_closing_marker() {
        // pep8 format of the original: the tag `name[play]` leaves `[/]`.
        let s = "[repr.path]a.yml[/][dim]:2:3:[/] [error][bold]name[play][/]: msg[/]";
        assert_eq!(render(s, false), "a.yml:2:3: name[play][/]: msg");
    }

    #[test]
    fn link_is_label_without_color() {
        assert_eq!(render("[link=https://x/]name[/link][dim]:[/]", false), "name:");
        assert_eq!(
            render("[error][link=https://x/]name[play][/link][dim]:[/] [error]m[/]", false),
            "name[play]: m"
        );
    }
}
