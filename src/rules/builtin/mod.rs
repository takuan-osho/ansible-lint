//! Built-in rules.

use super::Rule;
use once_cell::sync::Lazy;

mod event_query;
mod fqcn;
pub mod helpers;
pub mod jinja;
mod meta;
pub mod name;
mod simple;
mod tasks2;
pub mod tasks3;
mod var_naming;
mod yaml_rule;
mod syntax_check;

macro_rules! leak {
    ($e:expr) => {{
        let r: &'static dyn Rule = Box::leak(Box::new($e));
        r
    }};
}

static RULES: Lazy<Vec<&'static dyn Rule>> = Lazy::new(|| {
    vec![
        leak!(syntax_check::AnsibleSyntaxCheckRule),
        leak!(simple::PlaybookExtensionRule::new()),
        leak!(simple::IgnoreErrorsRule),
        leak!(simple::AvoidImplicitRule),
        leak!(simple::LatestRule),
        leak!(simple::RoleRelativePath),
        leak!(simple::JinjaTemplateExtensionRule),
        leak!(simple::OnlyBuiltinsRule),
        leak!(simple::ComparisonToEmptyStringRule),
        leak!(simple::ComparisonToLiteralBoolRule),
        leak!(simple::MetaChangeFromDefaultRule),
        leak!(simple::ShellWithoutPipefail),
        leak!(simple::NoPromptingRule),
        leak!(simple::RunOnce),
        leak!(simple::EnvVarsInCommandRule),
        leak!(simple::CommandHasChangesCheckRule),
        leak!(tasks2::DeprecatedModuleRule),
        leak!(tasks2::NoSameOwnerRule),
        leak!(tasks2::NoTabsRule),
        leak!(tasks2::PackageIsNotLatestRule),
        leak!(tasks2::UseCommandInsteadOfShellRule),
        leak!(tasks2::UseHandlerRatherThanWhenChangedRule),
        leak!(tasks2::NoLogPasswordsRule),
        leak!(tasks2::RoleLoopVarPrefix),
        leak!(tasks2::UsingBareVariablesIsDeprecatedRule),
        leak!(tasks2::OctalPermissionsRule),
        leak!(tasks2::ComplexityRule),
        leak!(tasks2::CommandsInsteadOfModulesRule),
        leak!(tasks2::MissingFilePermissionsRule),
        leak!(tasks3::KeyOrderRule),
        leak!(tasks3::NoFormattingInWhenRule),
        leak!(tasks3::TaskNoLocalActionRule),
        leak!(tasks3::RoleNames),
        leak!(tasks3::GalaxyRule),
        leak!(tasks3::NoFreeFormRule),
        leak!(name::NameRule),
        leak!(name::BecomeUserWithoutBecomeRule),
        leak!(name::ValidateSchemaRule),
        leak!(var_naming::VariableNamingRule),
        leak!(event_query::EventQueryRule),
        leak!(fqcn::FQCNBuiltinsRule::new()),
        leak!(fqcn::ArgsRule),
        leak!(yaml_rule::YamllintRule),
        leak!(jinja::JinjaRule),
        leak!(meta::GalaxyVersionIncorrectRule),
        leak!(meta::CheckRequiresAnsibleVersion),
        leak!(meta::RoleArgumentSpec),
        leak!(meta::MetaVideoLinksRule),
        leak!(meta::MetaTagValidRule),
        leak!(meta::CheckSanityIgnoreFiles),
    ]
});

/// All built-in rules (the collection decides which ones are used).
pub fn all_rules() -> Vec<&'static dyn Rule> {
    RULES.clone()
}
