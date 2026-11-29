//! The yamllint port must report the same problems as yamllint 1.38 with the
//! configuration of ansible-lint.
//!
//! `tests/fixtures/yamllint/expected_*.txt` was produced once with the
//! original (`yamllint.linter.run` and `ansiblelint.yaml_utils.load_yamllint_config`)
//! over the files in that directory. No Ansible installation is needed.

use ansible_lint::yamllint::{run, YamlLintConfig};
use std::path::Path;

fn files() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/yamllint");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".yml"))
        .collect();
    names.sort();
    // Same relative paths as when the expected output was made: the
    // package root is the working directory of the tests.
    names
        .into_iter()
        .map(|n| format!("tests/fixtures/yamllint/{n}"))
        .collect()
}

fn report(conf: &YamlLintConfig) -> String {
    let mut out = String::new();
    for path in files() {
        let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(&path)).unwrap();
        for p in run(&text, conf, Some(&path)) {
            out.push_str(&format!(
                "{path}:{}:{}: [{}] {} ({})\n",
                p.line,
                p.column,
                p.level,
                p.desc,
                p.rule.unwrap_or("syntax")
            ));
        }
    }
    out
}

fn expected(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/yamllint").join(name))
        .unwrap()
}

// One test: it changes process-wide environment variables, so the two
// configurations must not run in parallel with each other.
#[test]
fn matches_yamllint() {
    // Do not pick up a configuration of the user.
    let nocfg = std::env::temp_dir().join("ansible-lint-rs-test-no-config");
    std::env::remove_var("YAMLLINT_CONFIG_FILE");
    std::env::set_var("XDG_CONFIG_HOME", &nocfg);
    std::env::set_var("HOME", &nocfg);

    let default = YamlLintConfig::load(None);
    assert_eq!(report(&default), expected("expected_default.txt"), "bundled configuration");

    let strict = YamlLintConfig::load(Some("tests/fixtures/yamllint/strict.yamllint"));
    assert_eq!(report(&strict), expected("expected_strict.txt"), "strict configuration");
}
