//! Debug tool: dump a loaded YAML file in the same shape as the oracle
//! script used during the port (see docs/porting-notes.md).
use ansible_lint::yaml::{load, Node, Value};
use serde_json::{json, Value as J};

fn lc(n: &Node) -> J {
    let o = match n.pos {
        Some(p) => json!([p.line, p.col]),
        None => J::Null,
    };
    if n.is_map() {
        json!([J::Null, o])
    } else {
        o
    }
}

fn conv(n: &Node) -> J {
    match &n.v {
        Value::Map(m) => {
            let v: Vec<J> = m
                .items
                .iter()
                .map(|(k, v)| {
                    let kk = match &k.v {
                        Value::Str(s) => J::String(s.clone()),
                        _ => conv(k),
                    };
                    json!([kk, conv(v)])
                })
                .collect();
            json!({"T": "map", "lc": lc(n), "v": v})
        }
        Value::Seq(s) => {
            json!({"T": "seq", "lc": lc(n), "v": s.iter().map(conv).collect::<Vec<_>>()})
        }
        other => {
            let t = match other {
                Value::Null => "NoneType",
                Value::Bool(_) => "bool",
                Value::Int(_) => "_AnsibleTaggedInt",
                Value::Float(_) => "_AnsibleTaggedFloat",
                Value::Str(_) => "_AnsibleTaggedStr",
                Value::Date(_) => return json!({"T": "_AnsibleTaggedDate", "lc": lc(n), "v": "DATE"}),
                Value::Vault(_) => return json!({"T": "EncryptedString", "lc": lc(n), "v": "VAULT"}),
                _ => unreachable!(),
            };
            json!({"T": t, "lc": lc(n), "v": n.py_repr()})
        }
    }
}

fn main() {
    use std::io::Read;
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    for path in input.lines().filter(|l| !l.is_empty()) {
        let text = match std::fs::read(path) {
            Ok(b) => match String::from_utf8(b) {
                Ok(s) => s,
                Err(_) => {
                    println!("{path} ERR None None UnicodeDecodeError NoneType");
                    continue;
                }
            },
            Err(_) => {
                println!("{path} ERR None None IsADirectoryError NoneType");
                continue;
            }
        };
        match load(&text, None) {
            Ok(Some(n)) => println!("{path} {}", py_json(&conv(&n))),
            Ok(None) => println!("{path} null"),
            Err(e) => println!(
                "{path} ERR {} ({}, {}) RuntimeError {}",
                e.problem,
                e.problem_mark.line,
                e.problem_mark.column,
                match e.kind {
                    "scanner" => "ScannerError",
                    "parser" => "ParserError",
                    "constructor" => "ConstructorError",
                    _ => "ComposerError",
                }
            ),
        }
    }
}

/// JSON text in the same format as Python's `json.dumps`.
fn py_json(v: &J) -> String {
    match v {
        J::Array(a) => format!("[{}]", a.iter().map(py_json).collect::<Vec<_>>().join(", ")),
        J::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", py_json(&J::String(k.clone())), py_json(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        J::String(s) => {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c if (c as u32) > 0x7e => {
                        let mut b = [0u16; 2];
                        for u in c.encode_utf16(&mut b) {
                            out.push_str(&format!("\\u{:04x}", u));
                        }
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        other => other.to_string(),
    }
}
