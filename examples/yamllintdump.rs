//! Debug tool: run the yamllint port on files and print the problems.
use ansible_lint::yamllint::{run, YamlLintConfig};
use std::io::Read;

fn main() {
    let conf = YamlLintConfig::load(std::env::args().nth(1).as_deref());
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    for path in input.lines().filter(|l| !l.is_empty()) {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let Ok(text) = String::from_utf8(bytes) else { continue };
        for p in run(&text, &conf, Some(path)) {
            println!(
                "{path}:{}:{}: [{}] {} ({})",
                p.line,
                p.column,
                p.level,
                p.desc,
                p.rule.unwrap_or("syntax")
            );
        }
    }
}
