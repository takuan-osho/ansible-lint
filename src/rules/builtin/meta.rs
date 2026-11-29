//! Metadata rules (galaxy.yml, meta/main.yml, meta/runtime.yml, sanity
//! ignore files, role argument specs).

use super::helpers::rule_meta;
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::rules::{Ctx, Rule};
use crate::yaml::{Node, Value};
use once_cell::sync::Lazy;
use regex::Regex;
use std::sync::Arc;

// ---- galaxy-version-incorrect ----

pub struct GalaxyVersionIncorrectRule;
impl Rule for GalaxyVersionIncorrectRule {
    rule_meta!(
        "GalaxyVersionIncorrectRule",
        "galaxy-version-incorrect",
        "Rule for checking collection version is greater than 1.0.0.",
        "Confirm via galaxy.yml file if collection version is greater than or equal to 1.0.0.",
        "MEDIUM",
        ["opt-in", "metadata"],
        "24.7.0"
    );
    fn matchplay(&self, file: &Arc<Lintable>, data: &Node, ctx: &Ctx) -> Vec<MatchError> {
        if file.kind != "galaxy" {
            return vec![];
        }
        let version = data.get("version");
        let msg = "collection version should be greater than or equal to 1.0.0";
        match version {
            Some(v) if v.truthy() => {
                let Some(s) = v.as_str() else {
                    ctx.raise("object has no attribute 'split'");
                    return vec![];
                };
                // The original compares the dotted components as strings.
                let components: Vec<&str> = s.split('.').collect();
                if components < vec!["1", "0", "0"] {
                    return vec![ctx.m(file).msg(msg).data(v).build()];
                }
                vec![]
            }
            Some(v) if !v.is_null() => vec![ctx.m(file).msg(msg).data(v).build()],
            _ => vec![ctx.m(file).msg(msg).build()],
        }
    }
}

// ---- meta-runtime ----

static SPECIFIER_RE: Lazy<fancy_regex::Regex> = Lazy::new(|| {
    let pre = r"(?:[-_\.]?(?:alpha|a|beta|b|preview|pre|c|rc)[-_\.]?[0-9]*)?";
    let post = r"(?:(?:-[0-9]+)|(?:[-_\.]?(?:post|rev|r)[-_\.]?[0-9]*))?";
    let dev = r"(?:[-_\.]?dev[-_\.]?[0-9]*)?";
    let local = r"(?:\+[a-z0-9]+(?:[-_\.][a-z0-9]+)*)?";
    let release = r"v?(?:[0-9]+!)?[0-9]+(?:\.[0-9]+)*";
    let release2 = r"v?(?:[0-9]+!)?[0-9]+(?:\.[0-9]+)+";
    fancy_regex::Regex::new(&format!(
        r"(?i)^\s*(?:(?:===\s*[^\s;)]*)|(?:(?:==|!=)\s*{release}(?:\.\*|{pre}{post}{dev}{local})?)|(?:~=\s*{release2}{pre}{post}{dev})|(?:(?:<=|>=|<|>)\s*{release}{pre}{post}{dev}))\s*$"
    ))
    .unwrap()
});

/// True if the text is a valid PEP 440 specifier set.
fn valid_specifier_set(spec: &str) -> bool {
    spec.split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .all(|s| SPECIFIER_RE.is_match(s).unwrap_or(false))
}

pub struct CheckRequiresAnsibleVersion;
impl Rule for CheckRequiresAnsibleVersion {
    rule_meta!(
        "CheckRequiresAnsibleVersion",
        "meta-runtime",
        "Required ansible version in meta/runtime.yml must be a supported version.",
        "The ``requires_ansible`` key in runtime.yml must specify a supported platform version of ansible-core and be a valid version value in x.y.z format.",
        "VERY_HIGH",
        ["metadata"],
        "6.11.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "meta-runtime[unsupported-version]".into(),
                "'requires_ansible' key must refer to a currently supported version".into(),
            ),
            (
                "meta-runtime[invalid-version]".into(),
                "'requires_ansible' is not a valid requirement specification".into(),
            ),
        ]
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        let mut results = Vec::new();
        if file.kind != "meta-runtime" {
            return results;
        }
        let Some(data) = file.data() else { return results };
        let Some(requires) = data.get("requires_ansible").filter(|r| r.truthy()) else {
            return results;
        };
        let Some(req) = requires.as_str() else {
            ctx.raise(format!("argument of type '{}' is not iterable", requires.py_type_name()));
            return results;
        };
        let supported = ctx.options.supported_ansible();
        if !supported.iter().any(|v| req.contains(v.as_str())) {
            let list: Vec<String> = supported.iter().map(|x| format!(">={x}0")).collect();
            results.push(
                ctx.m(file)
                    .msg(format!(
                        "'requires_ansible' key must refer to a currently supported version such as: {}",
                        list.join(", ")
                    ))
                    .tag("meta-runtime[unsupported-version]")
                    .build(),
            );
        }
        if !valid_specifier_set(req) {
            results.push(
                ctx.m(file)
                    .msg("'requires_ansible' is not a valid requirement specification")
                    .tag("meta-runtime[invalid-version]")
                    .build(),
            );
        }
        results
    }
}

// ---- role-argument-spec ----

pub struct RoleArgumentSpec;
impl Rule for RoleArgumentSpec {
    rule_meta!(
        "RoleArgumentSpec",
        "role-argument-spec",
        "Role should have an argument specification file.",
        "Roles should define an argument specification in ``meta/argument_specs.yml`` to document and validate expected variables. This improves usability, enables validation at runtime, and generates documentation.",
        "HIGH",
        ["metadata", "opt-in"],
        "25.1.0"
    );
    fn matchdir(&self, lintable: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        if lintable.kind != "role" {
            return vec![];
        }
        let meta = lintable.path.join("meta");
        if meta.join("argument_specs.yml").is_file() || meta.join("argument_specs.yaml").is_file()
        {
            return vec![];
        }
        let mut meta_file = None;
        for name in ["main.yml", "main.yaml"] {
            let p = meta.join(name);
            if p.is_file() {
                meta_file = Some(p.clone());
                let text = match std::fs::read_to_string(&p) {
                    Ok(t) => t,
                    Err(e) => {
                        ctx.raise(e.to_string());
                        return vec![];
                    }
                };
                match crate::yaml::load(&text, None) {
                    Ok(Some(d)) => {
                        if d.as_map().map(|m| m.contains_key("argument_specs")).unwrap_or(false) {
                            return vec![];
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        ctx.raise(e.to_string());
                        return vec![];
                    }
                }
            }
        }
        let target = match meta_file {
            Some(p) => Lintable::new(&p.to_string_lossy()),
            None => lintable.clone(),
        };
        vec![ctx
            .m(&target)
            .msg("Role is missing an argument spec — add meta/argument_specs.yml (or .yaml), or embed an argument_specs key in meta/main.yml.")
            .build()]
    }
}

// ---- meta-video-links ----

pub struct MetaVideoLinksRule;
impl Rule for MetaVideoLinksRule {
    rule_meta!(
        "MetaVideoLinksRule",
        "meta-video-links",
        "meta/main.yml video_links should be formatted correctly.",
        "Items in ``video_links`` in meta/main.yml should be dictionaries, and contain only keys ``url`` and ``title``, and have a shared link from a supported provider",
        "LOW",
        ["metadata"],
        "4.0.0"
    );
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        static VIDEO: Lazy<Vec<Regex>> = Lazy::new(|| {
            vec![
                Regex::new(r"^https://drive\.google\.com.*file/d/([0-9A-Za-z-_]+)/.*").unwrap(),
                Regex::new(r"^https://vimeo\.com/([0-9]+)").unwrap(),
                Regex::new(r"^https://youtu\.be/([0-9A-Za-z-_]+)").unwrap(),
            ]
        });
        if file.kind != "meta" {
            return vec![];
        }
        let Some(data) = file.data().filter(|d| d.truthy()) else {
            return vec![];
        };
        if !data.is_map() {
            ctx.raise("object has no attribute 'get'");
            return vec![];
        }
        let Some(galaxy_info) = data.get("galaxy_info").filter(|g| g.truthy()) else {
            return vec![];
        };
        if !galaxy_info.is_map() {
            ctx.raise("object has no attribute 'get'");
            return vec![];
        }
        let Some(video_links) = galaxy_info.get("video_links").filter(|g| g.truthy()) else {
            return vec![];
        };
        let items: Vec<Node> = match &video_links.v {
            Value::Seq(s) => s.clone(),
            Value::Map(m) => m.items.iter().map(|(k, _)| k.clone()).collect(),
            Value::Str(s) => s.chars().map(|c| Node::str(&c.to_string())).collect(),
            _ => {
                ctx.raise(format!("'{}' object is not iterable", video_links.py_type_name()));
                return vec![];
            }
        };
        let mut results = Vec::new();
        for video in &items {
            let Some(m) = video.as_map() else {
                results.push(
                    ctx.m(file)
                        .msg("Expected item in 'video_links' to be a dictionary")
                        .data(video)
                        .build(),
                );
                continue;
            };
            if m.keys().any(|k| k != "url" && k != "title") || m.items.iter().any(|(k, _)| !k.is_str()) {
                results.push(
                    ctx.m(file)
                        .msg("Expected item in 'video_links' to contain only keys 'url' and 'title'")
                        .data(video)
                        .build(),
                );
                continue;
            }
            let Some(url_node) = m.get("url") else {
                ctx.raise("'url'");
                return vec![];
            };
            let Some(url) = url_node.as_str() else {
                ctx.raise(format!("expected string or bytes-like object, got '{}'", url_node.py_type_name()));
                return vec![];
            };
            if !VIDEO.iter().any(|re| re.is_match(url)) {
                results.push(
                    ctx.m(file)
                        .msg(format!(
                            "URL format '{url}' is not recognized. Expected it be a shared link from Vimeo, YouTube, or Google Drive."
                        ))
                        .data(url_node)
                        .build(),
                );
            }
        }
        results
    }
}

// ---- meta-no-tags ----

pub struct MetaTagValidRule;
impl Rule for MetaTagValidRule {
    rule_meta!(
        "MetaTagValidRule",
        "meta-no-tags",
        "Tags must contain lowercase letters and digits only.",
        "Tags must contain lowercase letters and digits only, and ``galaxy_tags`` is expected to be a list",
        "HIGH",
        ["metadata"],
        "4.0.0"
    );
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        static TAG_REGEXP: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[a-z0-9]+$").unwrap());
        if file.kind != "meta" {
            return vec![];
        }
        let Some(data) = file.data().filter(|d| d.truthy()) else {
            return vec![];
        };
        if !data.is_map() {
            ctx.raise("object has no attribute 'get'");
            return vec![];
        }
        let Some(galaxy_info) = data.get("galaxy_info").filter(|g| g.truthy()) else {
            return vec![];
        };
        let mut tags: Vec<Node> = Vec::new();
        let mut results = Vec::new();
        let has_key = |k: &str| match &galaxy_info.v {
            Value::Map(m) => m.contains_key(k),
            Value::Str(s) => s.contains(k),
            Value::Seq(s) => s.iter().any(|n| n.as_str() == Some(k)),
            _ => false,
        };
        if has_key("galaxy_tags") {
            match galaxy_info.get("galaxy_tags").map(|n| &n.v) {
                Some(Value::Seq(s)) => tags.extend(s.iter().cloned()),
                Some(_) => results.push(
                    ctx.m(file)
                        .msg("Expected 'galaxy_tags' to be a list")
                        .build(),
                ),
                None => {
                    ctx.raise("indices must be integers");
                    return vec![];
                }
            }
        }
        if has_key("categories") {
            results.push(
                ctx.m(file)
                    .msg("Use 'galaxy_tags' rather than 'categories'")
                    .build(),
            );
            match galaxy_info.get("categories").map(|n| &n.v) {
                Some(Value::Seq(s)) => tags.extend(s.iter().cloned()),
                Some(_) => results.push(
                    ctx.m(file)
                        .msg("Expected 'categories' to be a list")
                        .build(),
                ),
                None => {
                    ctx.raise("indices must be integers");
                    return vec![];
                }
            }
        }
        for tag in &tags {
            let Some(s) = tag.as_str() else {
                results.push(
                    ctx.m(file)
                        .msg(format!("Tags must be strings: '{}'", tag.py_str()))
                        .build(),
                );
                continue;
            };
            // `re.match` with `$` also accepts a trailing newline.
            if !TAG_REGEXP.is_match(s.strip_suffix('\n').unwrap_or(s)) {
                results.push(
                    ctx.m(file)
                        .msg(format!("{}, invalid: '{s}'", self.shortdesc()))
                        .build(),
                );
            }
        }
        results
    }
}

// ---- sanity ----

pub struct CheckSanityIgnoreFiles;
impl Rule for CheckSanityIgnoreFiles {
    rule_meta!(
        "CheckSanityIgnoreFiles",
        "sanity",
        "Ignore entries in sanity ignore files must match an allow list.",
        "Identifies non-allowed entries in the `tests/sanity/ignore*.txt files.",
        "MEDIUM",
        ["idiom"],
        "6.14.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        vec![
            (
                "sanity[cannot-ignore]".into(),
                "Ignore file contains ... at line ..., which is not a permitted ignore.".into(),
            ),
            (
                "sanity[bad-ignore]".into(),
                "Ignore file entry at ... is formatted incorrectly. Please review.".into(),
            ),
        ]
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        const ALLOWED: &[&str] = &[
            "validate-modules:missing-gplv3-license",
            "action-plugin-docs",
            "import-2.6",
            "import-2.6!skip",
            "import-2.7",
            "import-2.7!skip",
            "import-3.5",
            "import-3.5!skip",
            "compile-2.6",
            "compile-2.6!skip",
            "compile-2.7",
            "compile-2.7!skip",
            "compile-3.5",
            "compile-3.5!skip",
            "shebang",
            "shellcheck",
            "pylint:used-before-assignment",
        ];
        const NO_CHECK: &[&str] = &["ignore-2.9", "ignore-2.10", "ignore-2.11", "ignore-2.12"];
        let mut results = Vec::new();
        if file.kind != "sanity-ignore-file" {
            return results;
        }
        let text = match std::fs::read_to_string(&file.path) {
            Ok(t) => t,
            Err(e) => {
                ctx.raise(e.to_string());
                return results;
            }
        };
        let abspath = file.abspath.to_string_lossy();
        if NO_CHECK.iter().any(|n| abspath.contains(n)) {
            return results;
        }
        for (i, entry) in text.lines().enumerate() {
            let line_num = i + 1;
            if entry.is_empty() {
                continue;
            }
            let base = entry.split('/').next().unwrap_or("");
            if base != "plugins" && base != "roles" {
                continue;
            }
            let entry = entry.split('#').next().unwrap_or("");
            let parts: Vec<&str> = entry.split_whitespace().collect();
            if parts.len() == 2 {
                let test = parts[1];
                if !ALLOWED.contains(&test) {
                    results.push(
                        ctx.m(file)
                            .msg(format!(
                                "Ignore file contains {test} at line {line_num}, which is not a permitted ignore."
                            ))
                            .tag("sanity[cannot-ignore]")
                            .line(line_num)
                            .build(),
                    );
                }
            } else {
                results.push(
                    ctx.m(file)
                        .msg(format!(
                            "Ignore file entry at {line_num} is formatted incorrectly. Please review."
                        ))
                        .tag("sanity[bad-ignore]")
                        .line(line_num)
                        .build(),
                );
            }
        }
        results
    }
}
