//! Command-line entry point of the Rust port of ansible-lint.

use ansible_lint::ansible::{AnsibleBackend, CliBackend};
use ansible_lint::app::{self, App};
use ansible_lint::config::{self, Fatal, Options};
use ansible_lint::output::{self, print_out};
use ansible_lint::runner::{get_matches, LintEnv};
use ansible_lint::{cli, file_utils, pyutil, rules};
use std::path::{Path, PathBuf};

/// Make sure the `ansible` command can be found.
fn path_inject() -> Result<(), Fatal> {
    let mut paths: Vec<String> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let mut expanded = false;
    for p in paths.iter_mut() {
        if p.starts_with('~') {
            *p = pyutil::expanduser(p);
            expanded = true;
        }
    }
    if expanded {
        eprintln!(
            "WARNING: PATH altered to expand ~ in it. Read https://stackoverflow.com/a/44704799/99834 and correct your system configuration."
        );
    }
    let mut inject: Vec<String> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let d = pyutil::path_str(dir);
            if dir.join("ansible").exists() && !paths.contains(&d) {
                inject.push(d);
            }
        }
    }
    if !inject.is_empty() {
        eprintln!(
            "WARNING: PATH altered to include {} :: This is usually a sign of broken local setup, which can cause unexpected behaviors.",
            inject.join(", ")
        );
    }
    if !inject.is_empty() || expanded {
        inject.extend(paths);
        std::env::set_var("PATH", inject.join(":"));
    }
    if pyutil::which("ansible").is_none() {
        return Err(Fatal::runtime(
            "Failed to find runtime dependency 'ansible' in PATH",
        ));
    }
    Ok(())
}

struct CacheLock {
    path: PathBuf,
    file: std::fs::File,
}

fn acquire_lock(cache_dir: &Path) -> Result<Option<CacheLock>, Fatal> {
    use std::os::unix::io::AsRawFd;
    let _ = std::fs::create_dir_all(cache_dir);
    let path = cache_dir.join(".lock");
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
    else {
        return Ok(None);
    };
    let start = std::time::Instant::now();
    loop {
        // SAFETY: the descriptor is valid while `file` is alive.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(Some(CacheLock { path, file }));
        }
        if start.elapsed().as_secs() >= 180 {
            ansible_lint::log_error!(
                "Timeout waiting for another instance of ansible-lint to release the lock."
            );
            return Err(Fatal::exit(config::RC_LOCK_TIMEOUT));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn release_lock(lock: Option<CacheLock>) {
    if let Some(l) = lock {
        drop(l.file);
        let _ = std::fs::remove_file(l.path);
    }
}

fn sanitize_list_options(list: &[String]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for tag in list {
        for t in tag.split(',') {
            set.insert(t.to_string());
        }
    }
    set.into_iter().collect()
}

/// `>=2.16.19, !=2.17.*`
fn ansible_version_supported(version: &str) -> bool {
    let nums: Vec<u64> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.parse().ok())
        .collect();
    let (major, minor, patch) = (
        nums.first().copied().unwrap_or(0),
        nums.get(1).copied().unwrap_or(0),
        nums.get(2).copied().unwrap_or(0),
    );
    if (major, minor) == (2, 17) {
        return false;
    }
    (major, minor, patch) >= (2, 16, 19)
}

fn display_markdown(md: &str) {
    const RENDERERS: [(&str, &[&str]); 4] = [
        ("mdcat", &[]),
        ("rich-cli", &["--markdown"]),
        ("glow", &[]),
        ("mdless", &["--autolink", "--no-pager"]),
    ];
    let found = RENDERERS.iter().find(|(tool, _)| pyutil::which(tool).is_some());
    let Some((tool, args)) = found else {
        let names: Vec<&str> = RENDERERS.iter().map(|(t, _)| *t).collect();
        ansible_lint::log_warning!(
            "No know markdown renderer found ({}), output as plain text.",
            names.join(", ")
        );
        println!("{md}");
        return;
    };
    ansible_lint::log_info!("Using markdown renderer: {tool}");
    use std::io::Write;
    if let Ok(mut child) = std::process::Command::new(tool)
        .args(*args)
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(md.as_bytes());
        }
        let _ = child.wait();
    }
}

fn run(argv: Vec<String>) -> Result<i32, Fatal> {
    path_inject()?;
    let mut options: Options = cli::get_config(&argv)?;
    options.cwd = pyutil::cwd();
    if options.colored.is_none() {
        options.colored = Some(output::should_do_markup(true));
        options.colored_stderr = Some(output::should_do_markup(false));
    }
    options.tags = options.tags.iter().map(|t| config::normalize_tag(t)).collect();
    options.skip_list = options
        .skip_list
        .iter()
        .map(|t| config::normalize_tag(t))
        .collect();
    options.warn_list = options
        .warn_list
        .iter()
        .map(|t| config::normalize_tag(t))
        .collect();
    file_utils::set_kinds(options.kinds.clone());

    let isolated = !options.offline && !config::has_custom_ansible_env();
    let listing =
        options.version || options.list_profiles || options.list_rules || options.list_tags;
    if !listing {
        options.cache_dir = Some(ansible_lint::ansible::get_cache_dir(
            Path::new(options.project_dir()),
            isolated,
        ));
    }
    options.project_dir = Some(pyutil::path_str(&pyutil::resolve(Path::new(
        options.project_dir(),
    ))));
    let mut lock = None;
    if let Some(cache_dir) = &options.cache_dir {
        if !options.offline {
            lock = acquire_lock(cache_dir)?;
        }
    }
    if std::env::var_os("ANSIBLE_DEVEL_WARNING").is_none() {
        std::env::set_var("ANSIBLE_DEVEL_WARNING", "false");
    }
    output::reconfigure(options.colored, options.colored_stderr);

    let mut backend = CliBackend::new(
        Path::new(options.project_dir()),
        options.cache_dir.clone(),
        isolated,
    );

    if options.version {
        let core = backend.quick_version().unwrap_or_else(|_| "unknown".into());
        print_out(
            &format!(
                "ansible-lint [repr.number]{}[/] using[dim] ansible-core:[repr.number]{core}[/][/]",
                config::VERSION
            ),
            "\n",
        );
        output::initialize_logger(options.verbosity as i32);
        ansible_lint::log_debug!("Options: {}", options.py_repr());
        ansible_lint::log_debug!("CWD: {}", pyutil::cwd().display());
        release_lock(lock);
        return Ok(0);
    }
    output::initialize_logger(options.verbosity as i32);
    ansible_lint::log_debug!("Options: {}", options.py_repr());
    ansible_lint::log_debug!("CWD: {}", pyutil::cwd().display());

    // application setup
    if let Some(profile) = &options.profile {
        if let Some(p) = config::get_profile(profile) {
            options.skip_list.extend(p.skip_list.clone());
        }
    }
    options.skip_list = sanitize_list_options(&options.skip_list);
    options.warn_list = sanitize_list_options(&options.warn_list);

    // the original lists the profiles before it creates the application
    if options.list_profiles {
        display_markdown(&app::profiles_as_md());
        return Ok(0);
    }

    // `Runtime.__init__` of ansible-compat sets up the logging a second time
    ansible_lint::log_debug!("Logging initialized to level {}", output::DEBUG);
    match backend.version() {
        Ok(v) => {
            if !ansible_version_supported(&v) {
                ansible_lint::log_error!(
                    "ansible-lint requires ansible-core>=2.16.19,!=2.17.* and current version is {v}"
                );
                return Err(Fatal::exit(config::RC_INVALID_CONFIG));
            }
            // The original loads the callback plugins of ansible-core when
            // it creates the runtime, and ansible-core 2.22 reports two of
            // them as deprecated.
            if v.starts_with("2.22") {
                for name in ["oneline", "tree"] {
                    ansible_lint::output::deprecated(
                        &format!("{name} has been deprecated. Use another callback plugin, or vendor and/or move the {name} callback to a collection."),
                        None,
                        None,
                        name,
                    );
                }
            }
        }
        Err(e) => {
            ansible_lint::log_error!("{e}");
            return Err(Fatal::exit(config::RC_INVALID_CONFIG));
        }
    }
    if !listing {
        backend.load_paths_from_ansible();
        ansible_lint::mockings::perform_mockings(&options)?;
        if let Some(mock_root) = options.mock_root() {
            if ansible_lint::mockings::has_collection_mocks(&options) {
                let p = pyutil::path_str(&mock_root.join("collections"));
                if !backend.config().collections_paths.contains(&p) {
                    backend.config_mut().collections_paths.push(p);
                }
            }
            // Like the original: the configuration of the runtime is not
            // changed, only the environment of the child processes.
            if ansible_lint::mockings::has_plain_module_mocks(&options) {
                let p = pyutil::path_str(&mock_root.join("modules"));
                let mut paths = backend.config().default_module_path.clone();
                if !paths.contains(&p) {
                    paths.push(p);
                    backend.prepend_env_paths("ANSIBLE_LIBRARY", &paths);
                }
            }
            if ansible_lint::mockings::has_plain_role_mocks(&options) {
                let p = pyutil::path_str(&mock_root.join("roles"));
                let mut paths = backend.config().default_roles_path.clone();
                if !paths.contains(&p) {
                    paths.insert(0, p);
                    backend.prepend_env_paths("ANSIBLE_ROLES_PATH", &paths);
                }
            }
        }
        if let Some(cache_dir) = &options.cache_dir {
            let target = pyutil::path_str(&cache_dir.join("collections"));
            let cfg = backend.config_mut();
            cfg.collections_paths.retain(|p| *p != target);
            cfg.collections_paths.insert(0, target);
        }
        if let Err(e) = backend.prepare_environment(options.offline, options.verbosity) {
            return Err(Fatal::runtime(e));
        }
        backend.finalize_env();
    }

    if listing {
        // the original prepares the environment before it lists anything
        if let Err(e) = backend.prepare_environment(options.offline, options.verbosity) {
            return Err(Fatal::runtime(e));
        }
    }
    for dir in &options.rulesdirs {
        if dir != "<builtin>" && Path::new(dir).is_dir() {
            ansible_lint::log_warning!(
                "Custom rules in {dir} are not loaded: this implementation cannot run rules written in Python."
            );
        }
    }
    let collection = rules::RulesCollection::new(&options, rules::builtin::all_rules());
    if options.list_rules {
        print_out(&app::rules_as_str(&collection), "\n");
        return Ok(0);
    }
    if options.list_tags {
        match collection.list_tags() {
            Ok(text) => print_out(&text, "\n"),
            Err(e) => return Err(Fatal::runtime(e)),
        }
        return Ok(0);
    }

    let yamllint_config =
        ansible_lint::yamllint::YamlLintConfig::load(options.yamllint_file.as_deref());
    let env = LintEnv {
        options: &options,
        ansible: &backend,
        yamllint: &yamllint_config,
    };
    let mut result = get_matches(&collection, &env)?;
    let mut mark_as_success = true;
    result
        .matches
        .retain(|m| !options.skip_list.contains(&m.tag));
    let ignore_map = app::load_ignore_txt(options.ignore_file.as_deref())?;
    result.matches.retain(|m| {
        match ignore_map
            .get(&m.filename)
            .and_then(|rules| rules.iter().find(|r| r.rule == m.tag))
        {
            Some(r) => !r.skip,
            None => true,
        }
    });
    if options.strict && !result.matches.is_empty() {
        mark_as_success = false;
    }
    for m in result.matches.iter_mut() {
        if ignore_map
            .get(&m.filename)
            .map(|rules| rules.iter().any(|r| r.rule == m.tag))
            .unwrap_or(false)
        {
            m.ignored = true;
            ansible_lint::log_debug!("Ignored: {}", m.repr());
        }
    }

    if std::env::var_os("ANSIBLE_LINT_RS_DEBUG_FILES").is_some() {
        let mut names: Vec<String> = result.files.iter().map(|f| f.repr()).collect();
        names.sort();
        for n in names {
            eprintln!("FILE {n}");
        }
    }
    if !yamllint_config.incompatible.is_empty() {
        if options.write_list().is_empty() {
            ansible_lint::log_warning!("{}", yamllint_config.incompatible);
        } else {
            ansible_lint::log_error!("{}", yamllint_config.incompatible);
            return Err(Fatal::exit(config::RC_INVALID_CONFIG));
        }
    }
    if !options.write_list().is_empty() {
        ansible_lint::transformer::fix(&options, &mut result, &collection, &env)?;
    }
    let application = App::new(&options);
    application.render_matches(&result.matches);
    ansible_lint::mockings::perform_mockings_cleanup(&options);
    file_utils::cleanup_temp_files();
    release_lock(lock);
    {
        let mocked = ansible_lint::rules::builtin::jinja::MOCKED_FILTERS
            .lock()
            .unwrap()
            .clone();
        if !mocked.is_empty() {
            ansible_lint::log_warning!(
                "The following filters were mocked during the run: {}",
                mocked.join(",")
            );
        }
    }
    Ok(application.report_outcome(&result.matches, &result.files, mark_as_success))
}

fn main() {
    // A panic inside a rule is reported as a warning by the rule engine.
    std::panic::set_hook(Box::new(|_| {}));
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = match run(argv) {
        Ok(code) => code,
        Err(f) => {
            if !f.printed && !f.message.is_empty() {
                eprintln!("{}", f.message);
            }
            file_utils::cleanup_temp_files();
            f.code
        }
    };
    std::process::exit(code);
}
