//! `syntax-check`: the matches are produced by the runner, which calls
//! `ansible-playbook --syntax-check`.

use crate::rules::Rule;

pub struct AnsibleSyntaxCheckRule;

impl Rule for AnsibleSyntaxCheckRule {
    fn id(&self) -> &'static str {
        "syntax-check"
    }
    fn class_name(&self) -> &'static str {
        "AnsibleSyntaxCheckRule"
    }
    fn shortdesc(&self) -> String {
        "Ansible syntax check failed.".into()
    }
    fn severity(&self) -> &'static str {
        "VERY_HIGH"
    }
    fn tags(&self) -> Vec<&'static str> {
        vec!["core", "unskippable"]
    }
    fn version_changed(&self) -> &'static str {
        "5.0.0"
    }
    fn order(&self) -> i32 {
        0
    }
}
