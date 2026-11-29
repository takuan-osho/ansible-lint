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
use std::cell::RefCell;
use std::collections::HashSet;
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

fn log_debug_now(level: i32) {
    if log_enabled(DEBUG) {
        log(DEBUG, &format!("Logging initialized to level {level}"));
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
    // the records collected before the setup come after this one
    log_debug_now(level);
    let pending: Vec<(i32, String)> = std::mem::take(&mut *PENDING.lock().unwrap());
    for (lvl, msg) in pending {
        log(lvl, &msg);
    }
}

pub fn log_enabled(level: i32) -> bool {
    level >= LOG_LEVEL.load(Ordering::SeqCst)
}

/// A message to stderr that was produced while the thread was capturing.
pub enum Rec {
    Log(i32, String),
    /// A deprecation block of ansible-core (`key` is used to de-duplicate).
    Deprecation(String),
    /// A Python warning: the original logs these at the end of the run.
    Deferred(String),
}

thread_local! {
    static CAPTURE: RefCell<Option<Vec<Rec>>> = const { RefCell::new(None) };
}

/// Run `f` and keep the log lines and deprecation blocks it produces on
/// this thread, so that the caller can print them later in a fixed order
/// (the original runs files one after the other; we run them in parallel).
pub fn capture<R>(f: impl FnOnce() -> R) -> (R, Vec<Rec>) {
    let prev = CAPTURE.with(|c| c.replace(Some(Vec::new())));
    let r = f();
    let recs = CAPTURE.with(|c| c.replace(prev)).unwrap_or_default();
    (r, recs)
}

/// Print captured records (in order).
pub fn replay(recs: Vec<Rec>) {
    for r in recs {
        match r {
            Rec::Log(level, msg) => log_now(level, &msg),
            Rec::Deprecation(text) => emit_deprecation(&text),
            Rec::Deferred(msg) => DEFERRED.lock().unwrap().push(msg),
        }
    }
}

static DEFERRED: Lazy<Mutex<Vec<String>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// Log the Python warnings collected during the run (`Runner.run` of the
/// original does this after all the files).
pub fn flush_deferred() {
    let msgs = std::mem::take(&mut *DEFERRED.lock().unwrap());
    for m in msgs {
        log(WARNING, &m);
    }
}

/// A Python warning of the helper process: kept until the end of the run.
pub fn defer_warning(msg: &str) {
    let captured = CAPTURE.with(|c| {
        if let Some(v) = c.borrow_mut().as_mut() {
            v.push(Rec::Deferred(msg.to_string()));
            true
        } else {
            false
        }
    });
    if !captured {
        DEFERRED.lock().unwrap().push(msg.to_string());
    }
}

/// A deprecation block that ansible-core prints (already formatted).
pub fn deprecation_block(text: &str) {
    let captured = CAPTURE.with(|c| {
        if let Some(v) = c.borrow_mut().as_mut() {
            v.push(Rec::Deprecation(text.to_string()));
            true
        } else {
            false
        }
    });
    if !captured {
        emit_deprecation(text);
    }
}

static DEPRECATIONS: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));
static DEPRECATION_NOTICE: AtomicBool = AtomicBool::new(false);

fn write_raw_err(text: &str) {
    let stderr = std::io::stderr();
    let mut lock = stderr.lock();
    let _ = lock.write_all(text.as_bytes());
}

fn emit_deprecation(text: &str) {
    if !DEPRECATION_NOTICE.swap(true, Ordering::SeqCst) {
        write_raw_err(
            "[WARNING]: Deprecation warnings can be disabled by setting `deprecation_warnings=False` in ansible.cfg.\n",
        );
    }
    if !DEPRECATIONS.lock().unwrap().insert(text.to_string()) {
        return;
    }
    write_raw_err(text);
}

/// `Display().deprecated(...)` of ansible-core 2.22 for a value (`content`)
/// with an origin (line, column) but no file.
pub fn deprecated(msg: &str, help: Option<&str>, origin: Option<(usize, usize)>, content: &str) {
    let mut text = format!("[DEPRECATION WARNING]: {msg} This feature will be removed from ansible-core version 2.23.\nOrigin: <unknown>");
    if let Some((line, col)) = origin {
        text.push_str(&format!(":{line}:{col}"));
    }
    text.push_str("\n\n");
    text.push_str(&py_shorten(content, 120));
    text.push_str("\n");
    if let Some(h) = help {
        text.push_str("\n");
        text.push_str(h);
        text.push('\n');
    }
    text.push('\n');
    let captured = CAPTURE.with(|c| {
        if let Some(v) = c.borrow_mut().as_mut() {
            v.push(Rec::Deprecation(text.clone()));
            true
        } else {
            false
        }
    });
    if !captured {
        emit_deprecation(&text);
    }
}

/// Python `textwrap.shorten(text, width)`.
pub fn py_shorten(text: &str, width: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let joined = words.join(" ");
    if joined.chars().count() <= width {
        return joined;
    }
    let placeholder = " [...]";
    let mut n = words.len();
    while n > 0 {
        let cand = words[..n].join(" ");
        if cand.chars().count() + placeholder.len() <= width {
            return format!("{cand}{placeholder}");
        }
        n -= 1;
    }
    placeholder.trim().to_string()
}

pub fn log(level: i32, msg: &str) {
    if !LOG_READY.load(Ordering::SeqCst) {
        PENDING.lock().unwrap().push((level, msg.to_string()));
        return;
    }
    if !log_enabled(level) {
        return;
    }
    let captured = CAPTURE.with(|c| {
        if let Some(v) = c.borrow_mut().as_mut() {
            v.push(Rec::Log(level, msg.to_string()));
            true
        } else {
            false
        }
    });
    if !captured {
        log_now(level, msg);
    }
}

fn log_now(level: i32, msg: &str) {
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
