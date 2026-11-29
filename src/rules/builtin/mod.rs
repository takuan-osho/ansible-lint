//! Built-in rules.

use super::Rule;

mod syntax_check;

/// All built-in rules (the collection decides which ones are used).
pub fn all_rules() -> Vec<&'static dyn Rule> {
    vec![&syntax_check::AnsibleSyntaxCheckRule]
}
