//! Dump the round-trip node tree of a YAML file (debug tool, compared
//! with ruamel.yaml).
use ansible_lint::yaml::rt_parse::{Composer, RKind, RNode};
use ansible_lint::yaml::scanner::{CSlot, Comment, CommentTok};

fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn ctok(c: &CommentTok) -> String {
    format!("C({},{})", js(&c.value), c.column)
}

fn comment(c: &Option<Comment>) -> String {
    match c {
        None => "None".into(),
        Some(v) => {
            let parts: Vec<String> = v
                .iter()
                .map(|s| match s {
                    CSlot::Empty => "-".to_string(),
                    CSlot::One(c) => ctok(c),
                    CSlot::Many(l) => {
                        format!("L[{}]", l.iter().map(ctok).collect::<Vec<_>>().join(","))
                    }
                })
                .collect();
            format!("[{}]", parts.join(","))
        }
    }
}

fn dump(n: &RNode, depth: usize, out: &mut String) {
    let ind = "  ".repeat(depth);
    let anchor = n.anchor.clone().unwrap_or_else(|| "None".into());
    match &n.kind {
        RKind::Alias(a) => out.push_str(&format!("{ind}ALIAS {a}\n")),
        RKind::Scalar { value, style } => out.push_str(&format!(
            "{ind}SCALAR tag={} anchor={anchor} style={} value={} pos={}:{} comment={}\n",
            n.tag,
            style.map(|c| c.to_string()).unwrap_or_else(|| "None".into()),
            js(value),
            n.start.line,
            n.start.column,
            comment(&n.comment)
        )),
        RKind::Seq { items, flow } => {
            out.push_str(&format!(
                "{ind}SEQ tag={} anchor={anchor} flow={flow} pos={}:{} comment={}\n",
                n.tag,
                n.start.line,
                n.start.column,
                comment(&n.comment)
            ));
            for i in items {
                dump(i, depth + 1, out);
            }
        }
        RKind::Map { items, flow } => {
            out.push_str(&format!(
                "{ind}MAP tag={} anchor={anchor} flow={flow} pos={}:{} comment={}\n",
                n.tag,
                n.start.line,
                n.start.column,
                comment(&n.comment)
            ));
            for (k, v) in items {
                dump(k, depth + 1, out);
                dump(v, depth + 1, out);
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let v11 = args.get(2).map(|s| s == "1.1").unwrap_or(true);
    let list = std::fs::read_to_string(&args[1]).unwrap();
    for path in list.lines() {
        let Ok(text) = std::fs::read_to_string(path) else {
            println!("== {path}\nUNREADABLE");
            continue;
        };
        let re = regex::Regex::new(r"(?m)^ +$").unwrap();
        let text = re.replace_all(&text, "").into_owned();
        println!("== {path}");
        let mut out = String::new();
        match Composer::new(&text, v11).single_node() {
            Ok(Some(n)) => dump(&n, 0, &mut out),
            Ok(None) => out.push_str("NONE\n"),
            Err(_) => out.push_str("ERROR\n"),
        }
        print!("{out}");
    }
}
