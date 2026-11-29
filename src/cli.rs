//! Command-line parsing. It follows the behavior of Python's argparse for
//! the options of the original (prefix matching of long options, `-qq`,
//! `--opt=value`, optional value of `--fix`, `--exclude` taking many values).

use crate::config::{self, Fatal, Options, WRITE_DEFAULT};
use crate::pyutil;
use std::path::Path;

pub const HELP: &str = include_str!("../data/help.txt");

/// The default rules directory that the original prints in `--help`: the
/// `ansiblelint/rules` directory next to the ansible-core of the Python
/// that runs Ansible.
pub fn default_rules_dir() -> String {
    let environ: std::collections::HashMap<String, String> = std::env::vars().collect();
    let python = crate::pyhelper::find_python(&environ);
    let out = std::process::Command::new(python)
        .args(["-c", "import sysconfig; print(sysconfig.get_paths()['purelib'])"])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let purelib = String::from_utf8_lossy(&o.stdout).trim().to_string();
            format!("{purelib}/ansiblelint/rules")
        }
        _ => "ansiblelint/rules".to_string(),
    }
}

/// The text of `--help`.
pub fn help_text() -> String {
    HELP.replace("@RULES_DIR@", &default_rules_dir())
}

const FORMATS: &[&str] = &[
    "brief",
    "full",
    "md",
    "json",
    "codeclimate",
    "quiet",
    "pep8",
    "sarif",
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Arity {
    /// No value.
    Flag,
    /// Exactly one value.
    One,
    /// Zero or one value (`--fix`).
    Optional,
    /// One or more values (`--exclude`).
    Many,
}

struct Opt {
    short: Option<&'static str>,
    long: Option<&'static str>,
    arity: Arity,
    /// Name used in argparse error messages.
    display: &'static str,
}

const OPTS: &[Opt] = &[
    Opt { short: Some("-h"), long: Some("--help"), arity: Arity::Flag, display: "-h/--help" },
    Opt { short: Some("-P"), long: Some("--list-profiles"), arity: Arity::Flag, display: "-P/--list-profiles" },
    Opt { short: Some("-L"), long: Some("--list-rules"), arity: Arity::Flag, display: "-L/--list-rules" },
    Opt { short: Some("-T"), long: Some("--list-tags"), arity: Arity::Flag, display: "-T/--list-tags" },
    Opt { short: Some("-f"), long: Some("--format"), arity: Arity::One, display: "-f/--format" },
    Opt { short: None, long: Some("--sarif-file"), arity: Arity::One, display: "--sarif-file" },
    Opt { short: Some("-q"), long: None, arity: Arity::Flag, display: "-q" },
    Opt { short: None, long: Some("--profile"), arity: Arity::One, display: "--profile" },
    Opt { short: None, long: Some("--project-dir"), arity: Arity::One, display: "--project-dir" },
    Opt { short: Some("-r"), long: Some("--rules-dir"), arity: Arity::One, display: "-r/--rules-dir" },
    Opt { short: Some("-R"), long: None, arity: Arity::Flag, display: "-R" },
    Opt { short: Some("-s"), long: Some("--strict"), arity: Arity::Flag, display: "-s/--strict" },
    Opt { short: None, long: Some("--fix"), arity: Arity::Optional, display: "--fix" },
    Opt { short: None, long: Some("--show-relpath"), arity: Arity::Flag, display: "--show-relpath" },
    Opt { short: Some("-t"), long: Some("--tags"), arity: Arity::One, display: "-t/--tags" },
    Opt { short: Some("-v"), long: None, arity: Arity::Flag, display: "-v" },
    Opt { short: Some("-x"), long: Some("--skip-list"), arity: Arity::One, display: "-x/--skip-list" },
    Opt { short: None, long: Some("--generate-ignore"), arity: Arity::Flag, display: "--generate-ignore" },
    Opt { short: Some("-w"), long: Some("--warn-list"), arity: Arity::One, display: "-w/--warn-list" },
    Opt { short: None, long: Some("--enable-list"), arity: Arity::One, display: "--enable-list" },
    Opt { short: None, long: Some("--nocolor"), arity: Arity::Flag, display: "--nocolor" },
    Opt { short: None, long: Some("--force-color"), arity: Arity::Flag, display: "--force-color" },
    Opt { short: None, long: Some("--exclude"), arity: Arity::Many, display: "--exclude" },
    Opt { short: Some("-c"), long: Some("--config-file"), arity: Arity::One, display: "-c/--config-file" },
    Opt { short: Some("-i"), long: Some("--ignore-file"), arity: Arity::One, display: "-i/--ignore-file" },
    Opt { short: None, long: Some("--yamllint-file"), arity: Arity::One, display: "--yamllint-file" },
    Opt { short: None, long: Some("--offline"), arity: Arity::Flag, display: "--offline/--no-offline" },
    Opt { short: None, long: Some("--no-offline"), arity: Arity::Flag, display: "--offline/--no-offline" },
    Opt { short: None, long: Some("--version"), arity: Arity::Flag, display: "--version" },
];

fn usage() -> &'static str {
    let end = HELP.find("\n\n").unwrap_or(HELP.len());
    &HELP[..end]
}

/// Print a usage error like argparse and return exit code 2.
pub fn usage_error(msg: &str) -> Fatal {
    eprintln!("{}", usage());
    eprintln!("ansible-lint: error: {msg}");
    Fatal::exit(2)
}

fn find_long(name: &str) -> Result<&'static Opt, Fatal> {
    if let Some(o) = OPTS.iter().find(|o| o.long == Some(name)) {
        return Ok(o);
    }
    let cands: Vec<&Opt> = OPTS
        .iter()
        .filter(|o| o.long.map(|l| l.starts_with(name)).unwrap_or(false))
        .collect();
    match cands.len() {
        1 => Ok(cands[0]),
        0 => Err(Fatal {
            code: -1,
            message: name.to_string(),
            printed: true,
        }),
        _ => {
            let names: Vec<&str> = cands.iter().filter_map(|o| o.long).collect();
            Err(usage_error(&format!(
                "ambiguous option: {name} could match {}",
                names.join(", ")
            )))
        }
    }
}

fn looks_like_option(arg: &str) -> bool {
    arg.starts_with('-') && arg != "-" && arg.len() > 1
}

struct State {
    opts: Options,
    list_group: Option<&'static str>,
    offline_seen: Option<&'static str>,
}

fn apply(state: &mut State, opt: &Opt, values: Vec<String>, explicit_none: bool) -> Result<(), Fatal> {
    let o = &mut state.opts;
    let name = opt.long.or(opt.short).unwrap();
    let first = values.first().cloned();
    match name {
        "--help" => {
            print!("{}", help_text());
            return Err(Fatal::exit(0));
        }
        "--list-profiles" | "--list-rules" | "--list-tags" => {
            if let Some(prev) = state.list_group {
                if prev != opt.display {
                    return Err(usage_error(&format!(
                        "argument {}: not allowed with argument {prev}",
                        opt.display
                    )));
                }
            }
            state.list_group = Some(opt.display);
            match name {
                "--list-profiles" => o.list_profiles = true,
                "--list-rules" => o.list_rules = true,
                _ => o.list_tags = true,
            }
        }
        "--format" => {
            let v = first.unwrap();
            if !FORMATS.contains(&v.as_str()) {
                return Err(usage_error(&format!(
                    "argument -f/--format: invalid choice: '{v}' (choose from {})",
                    FORMATS
                        .iter()
                        .map(|f| format!("'{f}'"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            o.format = Some(v);
        }
        "--sarif-file" => o.sarif_file = first,
        "-q" => o.quiet += 1,
        "--profile" => {
            let v = first.unwrap();
            let names = config::profile_names();
            if !names.contains(&v) {
                return Err(usage_error(&format!(
                    "argument --profile: invalid choice: '{v}' (choose from {})",
                    names
                        .iter()
                        .map(|f| format!("'{f}'"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            o.profile = Some(v);
        }
        "--project-dir" => o.project_dir = first,
        "--rules-dir" => {
            let p = pyutil::expandvars(&pyutil::expanduser(first.unwrap().trim()));
            o.rulesdir
                .push(pyutil::path_str(&pyutil::resolve(Path::new(&p))));
        }
        "-R" => o.use_default_rules = true,
        "--strict" => o.strict = true,
        "--fix" => {
            // WriteArgAction
            let mut values: Option<Vec<String>> = None;
            if !explicit_none {
                if let Some(v) = first {
                    // Python's Path("") is the current directory
                    let exists = v.is_empty() || Path::new(&v).exists();
                    if o.lintables.is_empty() && exists {
                        o.lintables = vec![v];
                        values = Some(vec![]);
                    } else {
                        values = Some(v.split(',').map(String::from).collect());
                    }
                }
            } else {
                values = Some(vec![WRITE_DEFAULT.to_string()]);
            }
            let default = vec![WRITE_DEFAULT.to_string()];
            let previous = match &o.write_list {
                Some(p) if !p.is_empty() => p.clone(),
                _ => default.clone(),
            };
            let values = match values {
                Some(v) if !v.is_empty() => {
                    if previous != default {
                        let mut n = previous;
                        n.extend(v);
                        n
                    } else {
                        v
                    }
                }
                _ => previous,
            };
            o.write_list = Some(values);
        }
        "--show-relpath" => o.display_relative_path = false,
        "--tags" => o.tags.push(first.unwrap()),
        "-v" => o.verbosity += 1,
        "--skip-list" => o.skip_list.push(first.unwrap()),
        "--generate-ignore" => o.generate_ignore = true,
        "--warn-list" => o.warn_list.push(first.unwrap()),
        "--enable-list" => o.enable_list.push(first.unwrap()),
        "--nocolor" => o.colored = Some(false),
        "--force-color" => o.colored = Some(true),
        "--exclude" => o.exclude_paths.extend(values),
        "--config-file" => o.config_file = first,
        "--ignore-file" => o.ignore_file = first,
        "--yamllint-file" => o.yamllint_file = first,
        "--offline" | "--no-offline" => {
            if let Some(prev) = state.offline_seen {
                let _ = prev;
            }
            state.offline_seen = Some(name);
            o.offline = name == "--offline";
        }
        "--version" => o.version = true,
        _ => {}
    }
    Ok(())
}

/// Parse the arguments (without the program name).
pub fn parse_args(arguments: &[String]) -> Result<Options, Fatal> {
    let mut state = State {
        opts: Options::default(),
        list_group: None,
        offline_seen: None,
    };
    state.opts.argv = arguments.to_vec();
    // `offline` from ANSIBLE_LINT_NODEPS is applied later (after merging).
    state.opts.offline = false;
    let mut positionals: Vec<String> = Vec::new();
    let mut unrecognized: Vec<String> = Vec::new();
    let mut i = 0;
    let mut only_positional = false;
    while i < arguments.len() {
        let arg = &arguments[i];
        i += 1;
        if only_positional || !looks_like_option(arg) {
            positionals.push(arg.clone());
            // argparse stores positionals as soon as they are consumed; the
            // action is "extend", so a value that `--fix` took as a lintable
            // stays in front
            state.opts.lintables.push(arg.clone());
            continue;
        }
        if arg == "--" {
            only_positional = true;
            continue;
        }
        // (option, inline value)
        let mut pending: Vec<(&Opt, Option<String>)> = Vec::new();
        if let Some(rest) = arg.strip_prefix("--") {
            let (name, value) = match rest.split_once('=') {
                Some((n, v)) => (format!("--{n}"), Some(v.to_string())),
                None => (arg.clone(), None),
            };
            match find_long(&name) {
                Ok(o) => pending.push((o, value)),
                Err(e) if e.code == -1 => {
                    unrecognized.push(arg.clone());
                    continue;
                }
                Err(e) => return Err(e),
            }
        } else {
            // short options, possibly combined: -qq, -vv, -fVALUE, -Lf md
            let chars: Vec<char> = arg.chars().skip(1).collect();
            let mut j = 0;
            let mut ok = true;
            while j < chars.len() {
                let name = format!("-{}", chars[j]);
                match OPTS.iter().find(|o| o.short == Some(name.as_str())) {
                    Some(o) => {
                        if o.arity == Arity::Flag {
                            pending.push((o, None));
                            j += 1;
                        } else {
                            let rest: String = chars[j + 1..].iter().collect();
                            let rest = rest.strip_prefix('=').map(String::from).unwrap_or(rest);
                            pending.push((o, if rest.is_empty() { None } else { Some(rest) }));
                            j = chars.len();
                        }
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                unrecognized.push(arg.clone());
                continue;
            }
        }
        for (opt, inline) in pending {
            let mut values = Vec::new();
            let mut explicit_none = false;
            match opt.arity {
                Arity::Flag => {
                    if inline.is_some() {
                        return Err(usage_error(&format!(
                            "argument {}: ignored explicit argument '{}'",
                            opt.display,
                            inline.unwrap()
                        )));
                    }
                }
                Arity::One => {
                    if let Some(v) = inline {
                        values.push(v);
                    } else if i < arguments.len() && !looks_like_option(&arguments[i]) {
                        values.push(arguments[i].clone());
                        i += 1;
                    } else {
                        return Err(usage_error(&format!(
                            "argument {}: expected one argument",
                            opt.display
                        )));
                    }
                }
                Arity::Optional => {
                    if let Some(v) = inline {
                        values.push(v);
                    } else if i < arguments.len() && !looks_like_option(&arguments[i]) {
                        values.push(arguments[i].clone());
                        i += 1;
                    } else {
                        explicit_none = true;
                    }
                }
                Arity::Many => {
                    if let Some(v) = inline {
                        values.push(v);
                    } else {
                        while i < arguments.len() && !looks_like_option(&arguments[i]) {
                            values.push(arguments[i].clone());
                            i += 1;
                        }
                        if values.is_empty() {
                            return Err(usage_error(&format!(
                                "argument {}: expected at least one argument",
                                opt.display
                            )));
                        }
                    }
                }
            }
            apply(&mut state, opt, values, explicit_none)?;
        }
    }
    if !unrecognized.is_empty() {
        return Err(usage_error(&format!(
            "unrecognized arguments: {}",
            unrecognized.join(" ")
        )));
    }
    Ok(state.opts)
}

/// Directories that hold rules. Custom Python rules cannot be loaded by this
/// port; the list is still computed so that `-r` without `-R` disables the
/// built-in rules, like the original does.
pub fn get_rules_dirs(rulesdir: &[String], use_default: bool) -> Vec<String> {
    let default = "<builtin>".to_string();
    let mut custom: Vec<String> = Vec::new();
    if let Ok(dir) = std::env::var("ANSIBLE_LINT_CUSTOM_RULESDIR") {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && p.join("__init__.py").exists() {
                    custom.push(pyutil::path_str(&pyutil::resolve(&p)));
                }
            }
        }
        custom.sort();
    }
    if use_default {
        let mut r = rulesdir.to_vec();
        r.extend(custom);
        r.push(default);
        r
    } else if !rulesdir.is_empty() {
        rulesdir.to_vec()
    } else {
        custom.push(default);
        custom
    }
}

/// Parse arguments, load the config file and merge both.
pub fn get_config(arguments: &[String]) -> Result<Options, Fatal> {
    let mut arguments: Vec<String> = arguments.to_vec();
    for arg in arguments.iter_mut() {
        if arg.starts_with("--write") {
            *arg = arg.replace("--write", "--fix");
            // logging is not configured yet: the original prints the bare text
            eprintln!("Replaced deprecated '--write' option with '--fix', change you call to avoid future regressions when we remove old option.");
        }
        if arg == "-p" || arg == "--parseable" {
            let old = arg.clone();
            *arg = "--format=pep8".to_string();
            eprintln!("Deprecated `{old}` cli option replaced with current `{arg}` option. This alias will be removed in a future release.");
        }
    }
    let mut options = parse_args(&arguments)?;

    if options.list_rules {
        if let Some(f) = &options.format {
            if !["brief", "full", "md"].contains(&f.as_str()) {
                return Err(usage_error(&format!(
                    "argument -f: invalid choice: '{f}'. In combination with argument -L only 'brief', 'rich' or 'md' are supported with -f."
                )));
            }
        }
    }

    let (file_config, config_file) =
        config::load_config(options.config_file.as_deref(), options.project_dir.as_deref())?;
    options.config_file = config_file;
    config::merge_config(file_config, &mut options)?;
    if config::nodeps() {
        options.offline = true;
    }

    options.rulesdirs = get_rules_dirs(&options.rulesdir, options.use_default_rules);

    if options.project_dir.as_deref().map(|p| p.is_empty()).unwrap_or(true) {
        let (project_dir, method) =
            config::find_project_root(&options.lintables, options.config_file.as_deref());
        let pd = pyutil::path_str(&project_dir);
        // os.path.expanduser(normpath(project_dir))
        let normalized = crate::file_utils::normpath(&pd);
        options.project_dir = Some(pyutil::expanduser(&normalized));
        crate::log_info!("Identified [repr.path]{pd}[/] as project root due [bold]{method}[/].");
    }
    let pd = options.project_dir.clone().unwrap_or_default();
    if pd.is_empty() || !Path::new(&pd).exists() {
        return Err(Fatal::runtime(format!(
            "Failed to determine a valid project_dir: {pd}"
        )));
    }
    options.exclude_paths = options
        .exclude_paths
        .iter()
        .map(|p| pyutil::expandvars(&pyutil::expanduser(p)))
        .collect();
    options.verbosity -= options.quiet;
    Ok(options)
}
