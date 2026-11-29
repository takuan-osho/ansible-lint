//! The YAML formatter must turn each `formatting-before` fixture of the
//! original repository into the matching `formatting-after` file.
//!
//! The original test (`test/test_yaml_utils.py`, `test_formatted_yaml_loader_dumper`)
//! uses `FormattedYAML(version=(1, 1))` with the default settings for all six
//! fixtures. No Ansible installation is needed.

use ansible_lint::yaml::rt_data::{FmtConfig, FormattedYaml};
use std::path::Path;

fn format(text: &str) -> String {
    let y = FormattedYaml::new(FmtConfig::default(), true, true);
    let mut doc = y
        .load(text)
        .expect("fixture loads")
        .expect("fixture is not empty");
    y.dumps(&mut doc, None)
}

fn fixture(dir: &str, name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(dir)
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn check(name: &str) {
    let before = fixture("formatting-before", name);
    let after = fixture("formatting-after", name);
    assert_ne!(before, after, "fixture {name} should change");
    assert_eq!(format(&before), after, "before -> after for {name}");
    // Formatting is idempotent.
    assert_eq!(format(&after), after, "after -> after for {name}");
}

#[test]
fn fmt_1() {
    check("fmt-1.yml");
}

#[test]
fn fmt_2() {
    check("fmt-2.yml");
}

#[test]
fn fmt_3() {
    check("fmt-3.yml");
}

#[test]
fn fmt_4() {
    check("fmt-4.yml");
}

#[test]
fn fmt_5() {
    check("fmt-5.yml");
}

#[test]
fn fmt_hex() {
    check("fmt-hex.yml");
}

/// Cases of `test_fmt` in the original (YAML 1.1 and 1.2 handling).
#[test]
fn version_handling() {
    let run = |v11: bool, text: &str| {
        let y = FormattedYaml::new(FmtConfig::default(), v11, true);
        let mut doc = y.load(text).unwrap().unwrap();
        y.dumps(&mut doc, None)
    };
    assert_eq!(run(true, "---\nfoo: on\n"), "---\nfoo: true\n");
    assert_eq!(run(true, "---\nfoo: YES\n"), "---\nfoo: true\n");
    assert_eq!(run(false, "---\nfoo: YES\n"), "---\nfoo: YES\n");
    assert_eq!(run(false, "---\nfoo: on\n"), "---\nfoo: on\n");
    assert_eq!(
        run(true, "---\n###no space\nfoo: bar\n"),
        "---\n### no space\nfoo: bar\n"
    );
    assert_eq!(
        run(true, "---\nk1: [1]\n\n\nk2: 2\n"),
        "---\nk1: [1]\n\nk2: 2\n"
    );
}
