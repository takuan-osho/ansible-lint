//! Rendering of matches, summary and exit code.

use crate::config::{self, Options, PROFILES};
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::formatters::{choose_format, Format, Formatter};
use crate::output::{print_err, print_out};
use crate::pyutil;
use crate::rules::RULE_DOC_URL;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TagStats {
    order: usize,
    tag: String,
    count: usize,
    warning: bool,
    profile: String,
    associated_tags: Vec<String>,
}

#[derive(Default)]
pub struct SummarizedResults {
    pub failures: usize,
    pub warnings: usize,
    pub fixed_failures: usize,
    pub fixed_warnings: usize,
    tag_stats: Vec<TagStats>,
}

/// One entry of the ignore file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IgnoreRule {
    pub rule: String,
    pub skip: bool,
}

/// Load the ignore file: path -> entries (in file order).
pub fn load_ignore_txt(filepath: Option<&str>) -> Result<HashMap<String, Vec<IgnoreRule>>, config::Fatal> {
    let mut result: HashMap<String, Vec<IgnoreRule>> = HashMap::new();
    let ignore_file = match filepath {
        Some(f) => {
            if std::path::Path::new(f).is_file() {
                Some(f.to_string())
            } else {
                // The original logs `None` here instead of the path.
                crate::log_error!("Ignore file not found 'None'");
                None
            }
        }
        None => {
            if std::path::Path::new(".ansible-lint-ignore").is_file() {
                Some(".ansible-lint-ignore".to_string())
            } else if std::path::Path::new(".config/ansible-lint-ignore.txt").is_file() {
                Some(".config/ansible-lint-ignore.txt".to_string())
            } else {
                None
            }
        }
    };
    let Some(ignore_file) = ignore_file else {
        return Ok(result);
    };
    let Ok(text) = std::fs::read_to_string(&ignore_file) else {
        return Ok(result);
    };
    crate::log_debug!("Loading ignores from '{ignore_file}'");
    for line in text.split_inclusive('\n') {
        let entry = line.split('#').next().unwrap_or("").trim_end();
        if entry.is_empty() {
            continue;
        }
        let fields: Vec<&str> = entry.split_whitespace().collect();
        let bad = || {
            config::Fatal::runtime(format!(
                "Unable to parse line '{line}' from {ignore_file} file."
            ))
        };
        if fields.len() < 2 {
            // An IndexError in the original (not converted). See Q-IGNOREFMT.
            return Err(bad());
        }
        let qualifiers = if fields.len() == 3 { fields[2] } else { "" };
        let mut skip = false;
        if !qualifiers.is_empty() {
            for q in qualifiers.split(',') {
                if q == "skip" {
                    skip = true;
                } else {
                    return Err(bad());
                }
            }
        }
        let rule = IgnoreRule {
            rule: fields[1].to_string(),
            skip,
        };
        let list = result.entry(fields[0].to_string()).or_default();
        if !list.contains(&rule) {
            list.push(rule);
        }
    }
    Ok(result)
}

pub struct App<'a> {
    pub options: &'a Options,
    pub format: Format,
    pub formatter: Formatter,
}

impl<'a> App<'a> {
    pub fn new(options: &'a Options) -> App<'a> {
        App {
            options,
            format: choose_format(options.format.as_deref()),
            formatter: Formatter::new(
                &pyutil::path_str(&options.cwd),
                options.display_relative_path,
                &options.warn_list,
                options.quiet != 0,
            ),
        }
    }

    /// Display the given matches (if they are not fixed).
    pub fn render_matches(&self, matches: &[MatchError]) {
        let matches: Vec<MatchError> = matches.iter().filter(|m| !m.fixed).cloned().collect();
        match self.format {
            Format::Codeclimate => {
                print_out(&self.formatter.codeclimate(&matches), "\n");
                return;
            }
            Format::Sarif => {
                print_out(&self.formatter.sarif(&matches), "\n");
                return;
            }
            _ => {}
        }
        let ignored: Vec<&MatchError> = matches.iter().filter(|m| m.ignored).collect();
        let fatal: Vec<&MatchError> = matches.iter().filter(|m| !m.ignored).collect();
        if !ignored.is_empty() {
            crate::log_warning!(
                "Listing {} violation(s) marked as ignored, likely already known",
                ignored.len()
            );
            for m in &ignored {
                print_out(&self.formatter.apply(self.format, m), "\n");
            }
        }
        if !fatal.is_empty() {
            crate::log_warning!("Listing {} violation(s) that are fatal", fatal.len());
            for m in &fatal {
                print_out(&self.formatter.apply(self.format, m), "\n");
            }
        }
        let env = |k: &str| std::env::var(k).ok();
        if env("GITHUB_ACTIONS").as_deref() == Some("true")
            && env("GITHUB_WORKFLOW").map(|v| !v.is_empty()).unwrap_or(false)
            && env("GITHUB_ACTIONS_TEST").unwrap_or_else(|| "false".into()) == "false"
        {
            crate::log_info!("GitHub Actions environment detected, adding annotations output...");
            let f = Formatter::new(
                &pyutil::path_str(&self.options.cwd),
                true,
                &self.options.warn_list,
                self.options.quiet != 0,
            );
            for m in fatal.iter().chain(ignored.iter()) {
                print_err(&f.annotation(m), "\n");
            }
        }
        if let Some(sarif_file) = &self.options.sarif_file {
            let f = Formatter::new(
                &pyutil::path_str(&self.options.cwd),
                true,
                &self.options.warn_list,
                self.options.quiet != 0,
            );
            let _ = std::fs::write(sarif_file, f.sarif(&matches));
        }
    }

    pub fn count_results(&self, matches: &[MatchError]) -> SummarizedResults {
        let mut result = SummarizedResults::default();
        for m in matches {
            if m.ignored {
                result.warnings += 1;
                continue;
            }
            let idx = match result.tag_stats.iter().position(|t| t.tag == m.tag) {
                Some(i) => {
                    result.tag_stats[i].count += 1;
                    i
                }
                None => {
                    result.tag_stats.push(TagStats {
                        order: 0,
                        tag: m.tag.clone(),
                        count: 1,
                        warning: false,
                        profile: String::new(),
                        associated_tags: m.rule.tags().iter().map(|s| s.to_string()).collect(),
                    });
                    result.tag_stats.len() - 1
                }
            };
            if !m.in_warn_list(&self.options.warn_list) {
                if m.fixed {
                    result.fixed_failures += 1;
                } else {
                    result.failures += 1;
                }
            } else {
                result.tag_stats[idx].warning = true;
                if m.fixed {
                    result.fixed_warnings += 1;
                } else {
                    result.warnings += 1;
                }
            }
        }
        result
    }

    /// Display the outcome and return the exit code.
    pub fn report_outcome(
        &self,
        matches: &[MatchError],
        files: &[Arc<Lintable>],
        mut mark_as_success: bool,
    ) -> i32 {
        let mut summary = self.count_results(matches);
        let files_count = files.len();
        let linted_files_count = files.iter().filter(|f| !f.kind.is_empty()).count();
        let changed_files_count = files.iter().filter(|f| f.updated()).count();

        let has_skippable = matches
            .iter()
            .any(|m| !m.ignored && !m.rule.tags().contains(&"unskippable"));
        if has_skippable && self.options.generate_ignore {
            let ignore_file_path = std::env::var("ANSIBLE_LINT_IGNORE_FILE")
                .unwrap_or_else(|_| ".ansible-lint-ignore".to_string());
            print_err(&format!("Writing ignore file to {ignore_file_path}"), "\n");
            let lines: BTreeSet<String> = matches
                .iter()
                .map(|m| format!("{} {}\n", m.filename, m.tag))
                .collect();
            let mut text =
                String::from("# This file contains ignores rule violations for ansible-lint\n");
            for l in lines {
                text.push_str(&l);
            }
            let _ = std::fs::write(&ignore_file_path, text);
        } else if has_skippable && self.options.quiet == 0 {
            print_err(
                "Read [link=https://docs.ansible.com/projects/lint/configuring/#ignoring-rules-for-entire-files]documentation[/link] for instructions on how to ignore specific rule violations.",
                "\n",
            );
        }
        if !self.options.write_list().is_empty()
            && self.options.skip_list.iter().any(|s| s == "yaml")
        {
            crate::log_warning!(
                "You specified '--fix', but no files can be modified because 'yaml' is in 'skip_list'."
            );
        }
        if mark_as_success && summary.failures > 0 {
            mark_as_success = false;
        }
        if self.options.quiet == 0 {
            print_err("", "\n");
            self.report_summary(
                &mut summary,
                changed_files_count,
                linted_files_count,
                files_count,
                mark_as_success,
            );
        }
        if summary.failures == 0 && changed_files_count > 0 {
            return config::RC_FIXED_VIOLATIONS;
        }
        if mark_as_success {
            if files_count == 0 {
                crate::log_critical!(
                    "Linter finished without analyzing any file, check configuration and arguments given."
                );
                return config::RC_NO_FILES_MATCHED;
            }
            return config::RC_SUCCESS;
        }
        config::RC_VIOLATIONS_FOUND
    }

    fn report_summary(
        &self,
        summary: &mut SummarizedResults,
        changed_files_count: usize,
        linted_files_count: usize,
        files_count: usize,
        is_success: bool,
    ) {
        let mut idx = 0usize;
        let mut rule_order: HashMap<String, (usize, String)> = HashMap::new();
        for profile in PROFILES.iter() {
            for rule in &profile.rules {
                rule_order.insert(rule.name.clone(), (idx, profile.name.clone()));
                idx += 1;
            }
        }
        if crate::output::log_enabled(crate::output::DEBUG) {
            // a Python dict keeps the position of the first insertion
            let mut seen: Vec<&str> = Vec::new();
            for profile in PROFILES.iter() {
                for rule in &profile.rules {
                    if !seen.contains(&rule.name.as_str()) {
                        seen.push(rule.name.as_str());
                    }
                }
            }
            let items: Vec<String> = seen
                .iter()
                .map(|name| {
                    let (o, p) = &rule_order[*name];
                    format!(
                        "{}: ({o}, {})",
                        crate::yaml::value::py_str_repr(name),
                        crate::yaml::value::py_str_repr(p)
                    )
                })
                .collect();
            crate::log_debug!("Determined rule-profile order: {{{}}}", items.join(", "));
        }
        let mut failed_profiles: BTreeSet<String> = BTreeSet::new();
        for ts in summary.tag_stats.iter_mut() {
            if let Some((o, p)) = rule_order.get(&ts.tag) {
                ts.order = *o;
                ts.profile = p.clone();
            } else if ts.tag.contains('[') {
                let base = ts.tag.split('[').next().unwrap_or("");
                match rule_order.get(base) {
                    Some((o, p)) => {
                        ts.order = *o;
                        ts.profile = p.clone();
                    }
                    None => {
                        ts.order = idx;
                        ts.profile = String::new();
                    }
                }
            }
            if !ts.profile.is_empty() {
                failed_profiles.insert(ts.profile.clone());
            }
        }
        summary.tag_stats.sort();
        if changed_files_count > 0 {
            let word = if changed_files_count == 1 { "file" } else { "files" };
            print_err(&format!("Modified {changed_files_count} {word}."), "\n");
        }
        let mut passed_profile = String::new();
        let mut passed_profile_count = 0usize;
        // The variable `profile` keeps the last value seen by this loop; the
        // original uses it for every row of the table below.
        let mut last_profile = String::new();
        for profile in PROFILES.iter() {
            last_profile = profile.name.clone();
            if failed_profiles.contains(&profile.name) {
                break;
            }
            if profile.name != passed_profile {
                passed_profile = profile.name.clone();
                passed_profile_count += 1;
            }
        }
        let mut stars = String::new();
        if !summary.tag_stats.is_empty() {
            let mut table = String::from("# Rule Violation Summary\n\n");
            for ts in &summary.tag_stats {
                table.push_str(&format!(
                    "{:3} [link={RULE_DOC_URL}]{}[/link] [dim]profile:{last_profile} tags:{}[/]\n",
                    ts.count,
                    ts.tag.split('[').next().unwrap_or(""),
                    ts.associated_tags.join(",")
                ));
            }
            let rating = 5i64 - (PROFILES.len() as i64 - passed_profile_count as i64);
            if rating > 0 && rating < 6 {
                stars = format!(" Rating: {rating}/5 star");
            }
            print_err(&table, "\n");
        }
        let mut msg = if is_success {
            "[success]Passed[/]".to_string()
        } else {
            "[failed][bold]Failed[/][/]".to_string()
        };
        msg.push_str(&format!(
            ": {} failure(s), {} warning(s)",
            summary.failures, summary.warnings
        ));
        let fixed = summary.fixed_failures + summary.fixed_warnings;
        if fixed > 0 {
            msg.push_str(&format!(", and fixed {fixed} issue(s)"));
        }
        msg.push_str(&format!(
            " in {linted_files_count} files processed of {files_count} encountered."
        ));
        if let Some(profile) = &self.options.profile {
            msg.push_str(&format!(" Profile '{profile}' was required"));
            if !passed_profile.is_empty() {
                if &passed_profile == profile {
                    msg.push_str(", and it passed.");
                } else {
                    msg.push_str(&format!(", but '{passed_profile}' profile passed."));
                }
            } else {
                msg.push('.');
            }
        } else if !passed_profile.is_empty() {
            msg.push_str(&format!(
                " Last profile that met the validation criteria was '{passed_profile}'."
            ));
        }
        msg.push_str(&stars);
        print_err(&msg, "\n");
    }
}

/// Text for `-L`.
pub fn rules_as_str(rules: &crate::rules::RulesCollection) -> String {
    let mut sorted: Vec<&'static dyn crate::rules::Rule> = rules.rules.clone();
    sorted.sort_by(|a, b| a.id().cmp(b.id()));
    let mut result = String::new();
    for rule in sorted {
        let mut tags: Vec<&str> = rule.tags();
        if rule.has_transform() {
            tags.insert(0, "autofix");
        }
        result.push_str(&format!(
            "- [link={RULE_DOC_URL}{}/]{}[/link] {}\n[dim]  tags:{}[/]",
            rule.id(),
            rule.id(),
            rule.shortdesc(),
            tags.join(",")
        ));
        let v = rule.version_changed();
        if !v.is_empty() && v != "historic" {
            result.push_str(&format!("[dim] modified:{v}[/]"));
        }
        result.push_str(" \n");
    }
    result
}

/// Markdown for `-P`.
pub fn profiles_as_md() -> String {
    let mut result = String::new();
    for profile in PROFILES.iter() {
        let extends = match &profile.extends {
            Some(e) => format!(" It extends [{e}](#{e}) profile."),
            None => String::new(),
        };
        result.push_str(&format!(
            "## {}\n\n{}{}\n",
            profile.name, profile.description, extends
        ));
        for rule in &profile.rules {
            let url = match &rule.url {
                Some(u) => u.clone(),
                None => format!("{RULE_DOC_URL}{}/", rule.name.split('[').next().unwrap_or("")),
            };
            result.push_str(&format!("- [{}]({})\n", rule.name, url));
        }
        result.push('\n');
    }
    result
}
