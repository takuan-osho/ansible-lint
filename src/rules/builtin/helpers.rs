//! Helpers shared by the built-in rules.

use crate::yaml::{Node, Value};

/// Generates the metadata methods of a rule.
macro_rules! rule_meta {
    ($class:literal, $id:literal, $short:expr, $desc:expr, $sev:literal, [$($tag:literal),*], $ver:literal) => {
        fn id(&self) -> &'static str {
            $id
        }
        fn class_name(&self) -> &'static str {
            $class
        }
        fn shortdesc(&self) -> String {
            $short.to_string()
        }
        fn description(&self) -> String {
            $desc.to_string()
        }
        fn severity(&self) -> &'static str {
            $sev
        }
        fn tags(&self) -> Vec<&'static str> {
            vec![$($tag),*]
        }
        fn version_changed(&self) -> &'static str {
            $ver
        }
    };
}
pub(crate) use rule_meta;

/// Python truthiness of an optional value.
pub fn truthy(n: Option<&Node>) -> bool {
    n.map(|n| n.truthy()).unwrap_or(false)
}

/// `value == "text"`.
pub fn eq_str(n: Option<&Node>, s: &str) -> bool {
    matches!(n.map(|n| &n.v), Some(Value::Str(v)) if v == s)
}

/// Ansible `boolean()` (strict). `Err` when the value is not a boolean.
pub fn convert_to_boolean(n: Option<&Node>) -> Result<bool, String> {
    let Some(n) = n else { return Ok(false) };
    match &n.v {
        Value::Bool(b) => Ok(*b),
        Value::Int(1) => Ok(true),
        Value::Int(0) => Ok(false),
        Value::Float(f) if *f == 1.0 => Ok(true),
        Value::Float(f) if *f == 0.0 => Ok(false),
        Value::Str(s) => match s.to_lowercase().trim() {
            "y" | "yes" | "on" | "1" | "true" | "t" => Ok(true),
            "n" | "no" | "off" | "0" | "false" | "f" => Ok(false),
            _ => Err(format!(
                "The value '{s}' is not a valid boolean.  Valid booleans include: 0, 'off', 'f', 'false', 'n', 'no', 1, 'on', 't', 'true', 'y', 'yes'"
            )),
        },
        _ => Err(format!(
            "The value '{}' is not a valid boolean.",
            n.py_str()
        )),
    }
}

/// Module names that the original treats as builtin (its own fixed list).
pub const BUILTINS: &[&str] = &[
    "add_host", "apt", "apt_repository", "assemble", "assert", "async_status",
    "blockinfile", "command", "copy", "cron", "debconf", "debug", "dnf",
    "dpkg_selections", "expect", "fail", "fetch", "file", "find", "gather_facts",
    "get_url", "getent", "git", "group", "group_by", "hostname", "import_playbook",
    "import_role", "import_tasks", "include", "include_role", "include_tasks", "include_vars",
    "iptables", "known_hosts", "lineinfile", "meta", "package", "package_facts",
    "pause", "ping", "pip", "raw", "reboot", "replace", "rpm_key", "script", "service",
    "service_facts", "set_fact", "set_stats", "setup", "shell", "slurp", "stat", "subversion",
    "systemd", "sysvinit", "tempfile", "template", "unarchive", "uri",
    "user", "wait_for", "wait_for_connection", "yum",
    "yum_repository",
];
