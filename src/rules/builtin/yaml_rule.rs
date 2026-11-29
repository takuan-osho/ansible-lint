//! `yaml` rule: style problems found by the yamllint port.

use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::rules::{Ctx, Rule};
use std::sync::Arc;

pub struct YamllintRule;

impl Rule for YamllintRule {
    fn id(&self) -> &'static str {
        "yaml"
    }
    fn class_name(&self) -> &'static str {
        "YamllintRule"
    }
    fn shortdesc(&self) -> String {
        "Violations reported by yamllint.".into()
    }
    fn severity(&self) -> &'static str {
        "VERY_LOW"
    }
    fn tags(&self) -> Vec<&'static str> {
        vec!["formatting", "yaml"]
    }
    fn version_changed(&self) -> &'static str {
        "5.0.0"
    }
    fn has_dynamic_tags(&self) -> bool {
        true
    }
    fn order(&self) -> i32 {
        1
    }
    fn has_transform(&self) -> bool {
        true
    }
    fn ids(&self) -> Vec<(String, String)> {
        crate::yamllint::RULE_IDS
            .iter()
            .map(|id| (format!("yaml[{id}]"), String::new()))
            .collect()
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        let mut matches = Vec::new();
        if file.base_kind != "text/yaml" {
            return matches;
        }
        let content = match file.content() {
            Ok(c) => c,
            Err(e) => {
                ctx.raise(e.message);
                return matches;
            }
        };
        let path = file.path.to_string_lossy().into_owned();
        let in_workflows = {
            let parent: Vec<String> = file
                .path
                .parent()
                .map(|p| {
                    p.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            parent.len() >= 2
                && parent[parent.len() - 2] == ".github"
                && parent[parent.len() - 1] == "workflows"
        };
        for problem in crate::yamllint::run(&content, ctx.yamllint, Some(&path)) {
            if problem.rule == Some("truthy") && in_workflows {
                continue;
            }
            // `str.capitalize()`: first character upper, the rest lower.
            let mut chars = problem.desc.chars();
            let message = match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
                None => String::new(),
            };
            let mut m = ctx
                .m(file)
                .msg(message)
                .line(problem.line)
                .tag(format!("yaml[{}]", problem.rule.unwrap_or("None")))
                .build();
            m.severity = Some(if problem.level == "error" {
                "MEDIUM"
            } else {
                "VERY_LOW"
            });
            matches.push(m);
        }
        matches
    }
}
