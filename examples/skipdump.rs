//! Debug tool: print kind, line skips and skipped rules of files.
use ansible_lint::file_utils::{DataState, Lintable};
use ansible_lint::yaml::{Node, Value};
use std::io::Read;

fn walk(n: &Node, out: &mut Vec<String>) {
    match &n.v {
        Value::Map(m) => {
            if !m.skipped_rules.is_empty() {
                out.push(format!(
                    "{}:{:?}",
                    n.pos.map(|p| p.line).unwrap_or(0),
                    m.skipped_rules
                ));
            }
            for (_, v) in &m.items {
                walk(v, out);
            }
        }
        Value::Seq(s) => {
            for v in s {
                walk(v, out);
            }
        }
        _ => {}
    }
}

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    for path in input.lines().filter(|l| !l.is_empty()) {
        let l = Lintable::new(path);
        let state = l.data_state();
        let mut skips: Vec<(usize, Vec<String>)> = l
            .line_skips
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                let mut v: Vec<String> = v.iter().cloned().collect();
                v.sort();
                (*k, v)
            })
            .collect();
        skips.sort();
        let mut out = Vec::new();
        if let DataState::Loaded(Some(d)) = &state {
            walk(d, &mut out);
        }
        let st = match state {
            DataState::Loaded(_) => "ok",
            DataState::LoadFailed => "failed",
            DataState::UnknownData => "unknown",
            DataState::NotLoaded => "notloaded",
        };
        println!("{path} kind={} base={} {st} {:?} {}", l.kind, l.base_kind, skips, out.join(" "));
    }
}
