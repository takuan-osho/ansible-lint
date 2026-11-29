//! Format YAML files like `FormattedYAML` of ansible-lint (debug tool,
//! compared with the original).
//! usage: rtfmt FILELIST 1.1|1.2 [width indent_sequences explicit_start fix_comments]
use ansible_lint::yaml::rt_data::{FmtConfig, FormattedYaml};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let v11 = args.get(2).map(|s| s == "1.1").unwrap_or(true);
    let mut config = FmtConfig::default();
    if let Some(w) = args.get(3) {
        config.width = w.parse().unwrap();
    }
    if let Some(v) = args.get(4) {
        config.indent_sequences = v == "true";
    }
    if let Some(v) = args.get(5) {
        config.explicit_start = v == "true";
    }
    let fix = args.get(6).map(|v| v == "true").unwrap_or(true);
    let list = std::fs::read_to_string(&args[1]).unwrap();
    for path in list.lines() {
        println!("== {path}");
        let Ok(text) = std::fs::read_to_string(path) else {
            println!("UNREADABLE");
            continue;
        };
        let y = FormattedYaml::new(config.clone(), v11, fix);
        match y.load(&text) {
            Ok(Some(mut doc)) => print!("{}", y.dumps(&mut doc, None)),
            Ok(None) => println!("NONE"),
            Err(ansible_lint::yaml::rt_parse::RtError::Parser(_))
            | Err(ansible_lint::yaml::rt_parse::RtError::Composer(_)) => println!("NONE"),
            Err(_) => println!("ERROR"),
        }
    }
}
