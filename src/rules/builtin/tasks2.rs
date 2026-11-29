//! Task rules (second group).

use super::helpers::{convert_to_boolean, eq_str, rule_meta, truthy};
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::rules::{default_matchtasks, tasks_of, unjinja, Ctx, Rule, TaskMatch};
use crate::runner::has_jinja;
use crate::utils::{get_cmd_args, get_first_cmd_arg, get_second_cmd_arg, nested_items_path, PathKey, Task};
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::sync::Arc;

// ---- deprecated-module ----

pub struct DeprecatedModuleRule;
impl Rule for DeprecatedModuleRule {
    rule_meta!(
        "DeprecatedModuleRule",
        "deprecated-module",
        "Deprecated module.",
        "These are deprecated modules, some modules are kept temporarily for backwards compatibility but usage is discouraged.",
        "HIGH",
        ["deprecations"],
        "4.0.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        const MODULES: &[&str] = &[
            "accelerate", "aos_asn_pool", "aos_blueprint", "aos_blueprint_param",
            "aos_blueprint_virtnet", "aos_device", "aos_external_router", "aos_ip_pool",
            "aos_logical_device", "aos_logical_device_map", "aos_login", "aos_rack_type",
            "aos_template", "azure", "cl_bond", "cl_bridge", "cl_img_install", "cl_interface",
            "cl_interface_policy", "cl_license", "cl_ports", "cs_nic", "docker", "ec2_ami_find",
            "ec2_ami_search", "ec2_remote_facts", "ec2_vpc", "kubernetes", "netscaler",
            "nxos_ip_interface", "nxos_mtu", "nxos_portchannel", "nxos_switchport", "oc",
            "panos_nat_policy", "panos_security_policy", "vsphere_guest", "win_msi", "include",
        ];
        let module = task.module();
        if MODULES.contains(&module) {
            return TaskMatch::Msg(format!("Deprecated module. {module}"));
        }
        TaskMatch::None
    }
}

// ---- no-same-owner ----

pub struct NoSameOwnerRule;
impl Rule for NoSameOwnerRule {
    rule_meta!(
        "NoSameOwnerRule",
        "no-same-owner",
        "Do not preserve the owner and group when transferring files across hosts.",
        "\nOptional rule that highlights dangers of assuming that user/group on the remote\nmachines may not exist on ansible controller or vice versa. Owner and group\nshould not be preserved when transferring files between them.\n",
        "LOW",
        ["opt-in"],
        "6.4.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        static RE_ARCHIVES: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"^.*\.tar(\.(gz|bz2|xz))?$").unwrap());
        let module = task.module();
        let contains = |opts: Option<&Node>, needle: &str| match opts.map(|n| &n.v) {
            Some(Value::Str(s)) => s.contains(needle),
            Some(Value::Seq(items)) => items.iter().any(|i| i.as_str() == Some(needle)),
            _ => false,
        };
        if ["synchronize", "ansible.posix.synchronize"].contains(&module) {
            if !task.delegate_to_missing {
                return TaskMatch::None;
            }
            let archive = task.arg("archive").map(|n| n.truthy()).unwrap_or(true);
            let owner = task.arg("owner").map(|n| n.truthy()).unwrap_or(archive);
            let group = task.arg("group").map(|n| n.truthy()).unwrap_or(archive);
            if owner || group {
                return TaskMatch::True;
            }
            return TaskMatch::None;
        }
        if ["unarchive", "ansible.builtin.unarchive"].contains(&module) {
            let delegate_local = eq_str(task.get("delegate_to"), "localhost");
            if delegate_local || !truthy(task.arg("remote_src")) {
                let Some(src) = task.arg("src").and_then(|s| s.as_str()) else {
                    return TaskMatch::None;
                };
                let extra = task.arg("extra_opts");
                if src.ends_with("zip") && contains(extra, "-X") {
                    return TaskMatch::True;
                }
                if RE_ARCHIVES.is_match(src) && !contains(extra, "--no-same-owner") {
                    return TaskMatch::True;
                }
            }
        }
        TaskMatch::None
    }
}

// ---- no-tabs ----

pub struct NoTabsRule;
impl Rule for NoTabsRule {
    rule_meta!(
        "NoTabsRule",
        "no-tabs",
        "Most files should not contain tabs.",
        "Tabs can cause unexpected display issues, use spaces",
        "LOW",
        ["formatting"],
        "4.0.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        // The allow list of the original pairs modules with keys, but only
        // the key name is checked.
        const ALLOWED_KEYS: &[&str] = &["insertafter", "insertbefore", "regexp", "line"];
        let mut result = Vec::new();
        for (k, v, _, key_pos) in nested_items_path(&task.normalized, &[]) {
            if let PathKey::Key(ks) = &k {
                if ks.contains('\t') && !has_jinja(ks) {
                    let mut b = ctx.m(file).msg(self.shortdesc());
                    match key_pos {
                        Some(p) => b = b.line(p.line).col(Some(p.col)),
                        None => b = b.data_without_pos(),
                    }
                    result.push(b.build());
                }
            }
            if let Some(vs) = v.as_str() {
                if vs.contains('\t') && !has_jinja(vs) {
                    let allowed = matches!(&k, PathKey::Key(ks) if ALLOWED_KEYS.contains(&ks.as_str()));
                    if !allowed {
                        result.push(ctx.m(file).msg(self.shortdesc()).data(v).build());
                    }
                }
            }
        }
        if result.is_empty() {
            TaskMatch::None
        } else {
            TaskMatch::Many(result)
        }
    }
}

// ---- package-latest ----

pub struct PackageIsNotLatestRule;
impl Rule for PackageIsNotLatestRule {
    rule_meta!(
        "PackageIsNotLatestRule",
        "package-latest",
        "Package installs should not use latest.",
        "Package installs should use ``state=present`` with or without a version",
        "VERY_LOW",
        ["idempotency"],
        "6.20.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        const PACKAGE_MANAGERS: &[&str] = &[
            "apk", "apt", "bower", "bundler", "dnf", "easy_install", "gem", "homebrew",
            "jenkins_plugin", "npm", "openbsd_package", "openbsd_pkg", "package", "pacman",
            "pear", "pip", "pkg5", "pkgutil", "portage", "slackpkg", "sorcery", "swdepot",
            "win_chocolatey", "yarn", "yum", "zypper",
        ];
        if PACKAGE_MANAGERS.contains(&task.module())
            && !truthy(task.arg("version"))
            && !truthy(task.arg("update_only"))
            && !truthy(task.arg("only_upgrade"))
            && !truthy(task.arg("download_only"))
            && eq_str(task.arg("state"), "latest")
        {
            TaskMatch::True
        } else {
            TaskMatch::None
        }
    }
}

// ---- command-instead-of-shell ----

pub struct UseCommandInsteadOfShellRule;
impl Rule for UseCommandInsteadOfShellRule {
    rule_meta!(
        "UseCommandInsteadOfShellRule",
        "command-instead-of-shell",
        "Use shell only when shell functionality is required.",
        "Shell should only be used when piping, redirecting or chaining commands (and Ansible would be preferred for some of those!)",
        "HIGH",
        ["command-shell", "idiom"],
        "6.18.0"
    );
    fn has_transform(&self) -> bool {
        true
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        if ["shell", "ansible.builtin.shell"].contains(&task.module()) {
            if task.arg("executable").is_some() {
                return TaskMatch::None;
            }
            let cmd = unjinja(&get_cmd_args(task));
            if !cmd.chars().any(|ch| "&|<>;$\n*[]{}?`!".contains(ch)) {
                return TaskMatch::True;
            }
        }
        TaskMatch::None
    }
}

// ---- no-handler ----

fn changed_in_when(item: &Node) -> bool {
    let Some(s) = item.as_str() else { return false };
    if s.split_whitespace()
        .any(|w| w == "and" || w == "or" || w == "not")
    {
        return false;
    }
    [".changed", "|changed", "[\"changed\"]", "['changed']", "is changed"]
        .iter()
        .any(|c| s.contains(c))
}

pub struct UseHandlerRatherThanWhenChangedRule;
impl Rule for UseHandlerRatherThanWhenChangedRule {
    rule_meta!(
        "UseHandlerRatherThanWhenChangedRule",
        "no-handler",
        "Tasks that run when changed should likely be handlers.",
        "If a task has a ``when: result.changed`` setting, it is effectively acting as a handler. You could use ``notify`` and move that task to ``handlers``.",
        "MEDIUM",
        ["idiom"],
        "24.10.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        if task.is_handler() {
            return TaskMatch::None;
        }
        let Some(when) = task.get("when") else {
            return TaskMatch::None;
        };
        let hit = match &when.v {
            Value::Str(_) => changed_in_when(when),
            Value::Seq(items) if items.len() <= 1 => match items.first() {
                Some(first) => changed_in_when(first),
                None => {
                    ctx.raise("list index out of range");
                    false
                }
            },
            _ => false,
        };
        if hit {
            return TaskMatch::Many(vec![ctx
                .m(file)
                .msg(self.shortdesc())
                .data(when)
                .build()]);
        }
        TaskMatch::None
    }
}

// ---- no-log-password ----

pub struct NoLogPasswordsRule;
impl Rule for NoLogPasswordsRule {
    rule_meta!(
        "NoLogPasswordsRule",
        "no-log-password",
        "Password should not be logged.",
        "When passing password argument you should have no_log configured to a non False value to avoid accidental leaking of secrets.",
        "LOW",
        ["opt-in", "security", "experimental"],
        "5.0.9"
    );
    fn has_transform(&self) -> bool {
        true
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let has_password = if task.action() == "ansible.builtin.user"
            && truthy(task.arg("password_lock"))
            && !truthy(task.arg("password"))
        {
            false
        } else {
            task.action_map()
                .map(|a| a.items.iter().any(|(k, _)| k.py_str().contains("password")))
                .unwrap_or(false)
        };
        let has_loop = task
            .normalized
            .as_map()
            .map(|m| m.keys().any(|k| k.starts_with("with_") || k == "loop"))
            .unwrap_or(false);
        let no_log = task.get("no_log");
        if let Some(s) = no_log.and_then(|n| n.as_str()) {
            if s.starts_with("{{") && s.ends_with("}}") {
                return TaskMatch::None;
            }
        }
        if !has_password {
            return TaskMatch::None;
        }
        match convert_to_boolean(no_log) {
            Ok(b) => {
                if !b && has_loop {
                    TaskMatch::True
                } else {
                    TaskMatch::None
                }
            }
            Err(e) => {
                ctx.raise(e);
                TaskMatch::None
            }
        }
    }
}

// ---- loop-var-prefix ----

fn toidentifier(text: &str) -> Result<String, String> {
    static RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\s-]+").unwrap());
    let result = RE.replace_all(text, "_").into_owned();
    let mut chars = result.chars();
    let valid = match chars.next() {
        Some(c) => (c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_'),
        None => false,
    };
    if !valid {
        return Err(format!("Unable to convert role name '{text}' to valid variable name."));
    }
    Ok(result)
}

pub struct RoleLoopVarPrefix;
impl Rule for RoleLoopVarPrefix {
    rule_meta!(
        "RoleLoopVarPrefix",
        "loop-var-prefix",
        "Role loop_var should use configured prefix.",
        "Looping inside roles has the risk of clashing with loops from user-playbooks.",
        "MEDIUM",
        ["idiom"],
        "6.7.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "loop-var-prefix[wrong]".into(),
                "Loop variable name does not match regex.".into(),
            ),
            (
                "loop-var-prefix[missing]".into(),
                "Replace unsafe implicit `item` loop variable.".into(),
            ),
        ]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let Some(prefix) = ctx.options.loop_var_prefix.as_deref().filter(|p| !p.is_empty())
        else {
            return TaskMatch::None;
        };
        if file.role.is_empty() {
            return TaskMatch::None;
        }
        let role = match toidentifier(&file.role) {
            Ok(r) => r,
            Err(e) => {
                ctx.raise(e);
                return TaskMatch::None;
            }
        };
        let pattern = prefix.replace("{role}", &role);
        let re = match fancy_regex::Regex::new(&format!("^(?:{pattern})")) {
            Ok(r) => r,
            Err(e) => {
                ctx.raise(e.to_string());
                return TaskMatch::None;
            }
        };
        let Some(raw) = task.raw.as_map() else {
            return TaskMatch::None;
        };
        // (has loop, value used for the position)
        let mut data: Option<Node> = None;
        let mut has_loop = false;
        if let Some(l) = raw.get("loop") {
            has_loop = true;
            data = Some(l.clone());
        } else {
            for (k, _) in &raw.items {
                if k.py_str().starts_with("with_") {
                    has_loop = true;
                    data = Some(k.clone());
                    break;
                }
            }
        }
        if !has_loop {
            return TaskMatch::None;
        }
        let loop_var = raw
            .get("loop_control")
            .and_then(|lc| lc.get("loop_var"))
            .cloned();
        match loop_var.filter(|lv| lv.truthy()) {
            Some(lv) => {
                let s = lv.py_str();
                if !re.is_match(&s).unwrap_or(false) {
                    return TaskMatch::Many(vec![ctx
                        .m(file)
                        .msg(format!(
                            "Loop variable name does not match /{prefix}/ regex, where role={role}."
                        ))
                        .data(&lv)
                        .tag("loop-var-prefix[wrong]")
                        .build()]);
                }
                TaskMatch::None
            }
            None => {
                let data = data.unwrap_or_else(Node::null);
                let mut b = ctx
                    .m(file)
                    .msg(format!(
                        "Replace unsafe implicit `item` loop variable by adding a `loop_var` that is matching /{prefix}/ regex."
                    ))
                    .tag("loop-var-prefix[missing]");
                if !data.is_null() {
                    b = b.data(&data);
                }
                let m = b.build();
                TaskMatch::Many(vec![m])
            }
        }
    }
}

// ---- deprecated-bare-vars ----

static RE_IS_FQCN_OR_NAME: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\w+(\.\w+){2,100}$|^\w+$").unwrap());

pub struct UsingBareVariablesIsDeprecatedRule;
impl UsingBareVariablesIsDeprecatedRule {
    fn matchvar(var: &Node, whole: &Node, loop_type: &str) -> TaskMatch {
        if let Some(s) = var.as_str() {
            if !has_jinja(s) && RE_IS_FQCN_OR_NAME.is_match(s) {
                // The exceptions for fileglob and filetree can never apply to
                // a plain name, so the value is always reported.
                return TaskMatch::Msg(format!(
                    "Possible bare variable '{0}' used in a '{1}' loop. You should use the full variable syntax ('{{{{ {0} }}}}') or convert it to a list if that is not really a variable.",
                    whole.py_str(),
                    loop_type
                ));
            }
        }
        TaskMatch::None
    }
}
impl Rule for UsingBareVariablesIsDeprecatedRule {
    rule_meta!(
        "UsingBareVariablesIsDeprecatedRule",
        "deprecated-bare-vars",
        "Using bare variables is deprecated.",
        "Using bare variables is deprecated. Update your playbooks so that the environment value uses the full variable syntax ``{{ your_variable }}``",
        "VERY_HIGH",
        ["deprecations"],
        "6.19.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        let Some(m) = task.normalized.as_map() else {
            return TaskMatch::None;
        };
        let Some((loop_type, value)) = m.iter().find(|(k, _)| k.starts_with("with_")) else {
            return TaskMatch::None;
        };
        match loop_type {
            "with_nested" | "with_together" | "with_flattened" | "with_filetree"
            | "with_community.general.filetree" => match &value.v {
                Value::Seq(items) => match items.first() {
                    Some(first) => Self::matchvar(first, value, loop_type),
                    None => TaskMatch::None,
                },
                _ => Self::matchvar(value, value, loop_type),
            },
            "with_subelements" => match &value.v {
                Value::Seq(items) => match items.first() {
                    Some(first) => Self::matchvar(first, value, loop_type),
                    None => {
                        ctx.raise("list index out of range");
                        TaskMatch::None
                    }
                },
                Value::Str(s) => match s.chars().next() {
                    Some(c) => {
                        Self::matchvar(&Node::str(&c.to_string()), value, loop_type)
                    }
                    None => {
                        ctx.raise("string index out of range");
                        TaskMatch::None
                    }
                },
                _ => {
                    ctx.raise("value is not subscriptable");
                    TaskMatch::None
                }
            },
            "with_sequence" | "with_ini" | "with_inventory_hostnames" => TaskMatch::None,
            _ => Self::matchvar(value, value, loop_type),
        }
    }
}

// ---- risky-octal ----

fn is_invalid_permission(mode: i64) -> bool {
    let o = mode % 8;
    let g = (mode >> 3) % 8;
    let u = (mode >> 6) % 8;
    let other_write_without_read = o != 0 && o < 4 && !(o == 1 && u % 2 == 1);
    let group_write_without_read = g != 0 && g < 4 && !(g == 1 && u % 2 == 1);
    let user_write_without_read = u != 0 && u < 4 && u != 1;
    other_write_without_read
        || group_write_without_read
        || user_write_without_read
        || o > g
        || o > u
        || g > u
}

pub struct OctalPermissionsRule;
impl Rule for OctalPermissionsRule {
    rule_meta!(
        "OctalPermissionsRule",
        "risky-octal",
        "Octal file permissions must contain leading zero or be a string.",
        "Numeric file permissions without leading zero can behave in unexpected ways.",
        "VERY_HIGH",
        ["formatting"],
        "6.9.1"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        const MODULES: &[&str] = &[
            "assemble", "copy", "file", "ini_file", "lineinfile", "replace", "synchronize",
            "template", "unarchive",
        ];
        if !MODULES.contains(&task.module()) {
            return TaskMatch::None;
        }
        let (mode, shown) = match task.arg("mode").map(|n| &n.v) {
            Some(Value::Int(i)) => (*i, i.to_string()),
            Some(Value::Bool(b)) => (*b as i64, if *b { "True".into() } else { "False".into() }),
            _ => return TaskMatch::None,
        };
        if is_invalid_permission(mode) {
            return TaskMatch::Msg(format!(
                "`mode: {shown}` should have a string value with leading zero `mode: \"0{mode:o}\"` or use symbolic mode."
            ));
        }
        TaskMatch::None
    }
}

// ---- complexity ----

pub struct ComplexityRule;
impl Rule for ComplexityRule {
    rule_meta!(
        "ComplexityRule",
        "complexity",
        "Sets maximum complexity to avoid complex plays.",
        "Checks for complex plays and tasks",
        "MEDIUM",
        ["experimental"],
        "26.2.0"
    );
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "playbook" {
            return vec![];
        }
        let len = match data.get("tasks").map(|t| (&t.v, t.py_type_name())) {
            None => 0,
            Some((Value::Seq(s), _)) => s.len(),
            Some((Value::Map(m), _)) => m.len(),
            Some((Value::Str(s), _)) => s.chars().count(),
            Some((_, t)) => {
                ctx.raise(format!("object of type '{t}' has no len()"));
                return vec![];
            }
        };
        let max = ctx.options.max_tasks;
        if len as i64 > max {
            return vec![ctx
                .m(file)
                .msg(format!("Maximum tasks allowed in a play is {max}."))
                .tag("complexity[play]")
                .data(data)
                .build()];
        }
        vec![]
    }
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, file: &Arc<Lintable>, ctx: &Ctx) -> TaskMatch {
        if task.action() == "block/always/rescue" {
            let depth = task.position.matches(".block").count() as i64;
            let max = ctx.options.max_block_depth;
            if depth > max {
                return TaskMatch::Many(vec![ctx
                    .m(file)
                    .msg(format!(
                        "Replace nested block with an include_tasks to make code easier to maintain. Maximum block depth allowed is {max}."
                    ))
                    .line(task.line())
                    .tag("complexity[nesting]")
                    .build()]);
            }
        }
        TaskMatch::None
    }
    fn matchtasks(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        let mut matches = default_matchtasks(self, file, ctx);
        if ["handlers", "tasks"].contains(&file.kind.as_str()) {
            let count = tasks_of(file, ctx.options).tasks.len() as i64;
            let max = ctx.options.max_tasks;
            if count > max {
                matches.push(
                    ctx.m(file)
                        .msg(format!(
                            "File contains {count} tasks, exceeding the maximum of {max}. Consider using `ansible.builtin.include_tasks` to split the tasks into smaller files."
                        ))
                        .tag("complexity[tasks]")
                        .build(),
                );
            }
        }
        matches
    }
}

// ---- command-instead-of-module ----

pub struct CommandsInsteadOfModulesRule;
impl Rule for CommandsInsteadOfModulesRule {
    rule_meta!(
        "CommandsInsteadOfModulesRule",
        "command-instead-of-module",
        "Using command rather than module.",
        "Executing a command when there is an Ansible module is generally a bad idea",
        "HIGH",
        ["command-shell", "idiom"],
        "24.10.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        const MODULES: &[(&str, &str)] = &[
            ("apt-get", "apt-get"),
            ("chkconfig", "service"),
            ("curl", "get_url or uri"),
            ("git", "git"),
            ("hg", "hg"),
            ("letsencrypt", "acme_certificate"),
            ("mktemp", "tempfile"),
            ("mount", "mount"),
            ("patch", "patch"),
            ("rpm", "yum or rpm_key"),
            ("rsync", "synchronize"),
            ("sed", "template, replace or lineinfile"),
            ("service", "service"),
            ("supervisorctl", "supervisorctl"),
            ("svn", "subversion"),
            ("systemctl", "systemd"),
            ("tar", "unarchive"),
            ("unzip", "unarchive"),
            ("wget", "get_url or uri"),
            ("yum", "yum"),
        ];
        const EXECUTABLE_OPTIONS: &[(&str, &[&str])] = &[
            ("git", &["branch", "log", "lfs", "rev-parse", "clean"]),
            (
                "systemctl",
                &[
                    "--version",
                    "get-default",
                    "kill",
                    "set-default",
                    "set-property",
                    "set-environment",
                    "unset-environment",
                    "show-environment",
                    "status",
                    "reset-failed",
                ],
            ),
            ("yum", &["clean", "history", "info"]),
            ("rpm", &["--nodeps"]),
        ];
        if !["command", "shell"].contains(&task.module()) {
            return TaskMatch::None;
        }
        let Some(first) = get_first_cmd_arg(task) else {
            return TaskMatch::None;
        };
        let second = get_second_cmd_arg(task);
        let executable = first
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        if let Some(second) = &second {
            if let Some((_, opts)) = EXECUTABLE_OPTIONS.iter().find(|(e, _)| *e == executable) {
                if opts.contains(&second.as_str()) {
                    return TaskMatch::None;
                }
            }
        }
        if let Some((_, module)) = MODULES.iter().find(|(e, _)| *e == executable) {
            return TaskMatch::Msg(format!("{executable} used in place of {module} module"));
        }
        TaskMatch::None
    }
}

// ---- risky-file-permissions ----

pub struct MissingFilePermissionsRule;
impl Rule for MissingFilePermissionsRule {
    rule_meta!(
        "MissingFilePermissionsRule",
        "risky-file-permissions",
        "File permissions unset or incorrect.",
        "Missing or unsupported mode parameter can cause unexpected file permissions based on version of Ansible being used. Be explicit, like `mode: 0644` to avoid hitting this rule. Special `preserve` value is accepted only by `copy`, `template` modules.",
        "VERY_HIGH",
        ["unpredictability"],
        "4.3.0"
    );
    fn has_matchtask(&self) -> bool {
        true
    }
    fn matchtask(&self, task: &Arc<Task>, _file: &Arc<Lintable>, _ctx: &Ctx) -> TaskMatch {
        const MODULES: &[&str] = &[
            "archive",
            "community.general.archive",
            "assemble",
            "ansible.builtin.assemble",
            "copy",
            "ansible.builtin.copy",
            "file",
            "ansible.builtin.file",
            "get_url",
            "ansible.builtin.get_url",
            "replace",
            "ansible.builtin.replace",
            "template",
            "ansible.builtin.template",
        ];
        const MODULES_WITH_CREATE: &[(&str, bool)] = &[
            ("blockinfile", false),
            ("ansible.builtin.blockinfile", false),
            ("htpasswd", true),
            ("community.general.htpasswd", true),
            ("ini_file", true),
            ("community.general.ini_file", true),
            ("lineinfile", false),
            ("ansible.builtin.lineinfile", false),
        ];
        let module = task.module();
        let mode = task.arg("mode");
        let mode_is_none = mode.map(|m| m.is_null()).unwrap_or(true);
        if !task.args().is_map() {
            return TaskMatch::None;
        }
        let with_create = MODULES_WITH_CREATE.iter().find(|(m, _)| *m == module);
        if !MODULES.contains(&module) && with_create.is_none() {
            return TaskMatch::None;
        }
        let yes = |b: bool| if b { TaskMatch::True } else { TaskMatch::None };
        if eq_str(mode, "preserve") && !["copy", "template"].contains(&module) {
            return TaskMatch::True;
        }
        if let Some((_, default)) = with_create {
            let create = task.arg("create").map(|c| c.truthy()).unwrap_or(*default);
            return yes(create && mode_is_none);
        }
        if eq_str(task.arg("state"), "absent") || eq_str(task.arg("state"), "link") {
            return TaskMatch::None;
        }
        if truthy(task.arg("recurse")) {
            return TaskMatch::None;
        }
        if module == "file"
            && (task.arg("state").is_none() || eq_str(task.arg("state"), "file"))
        {
            return TaskMatch::None;
        }
        if module == "replace" && mode_is_none {
            return TaskMatch::None;
        }
        yes(mode_is_none)
    }
}
