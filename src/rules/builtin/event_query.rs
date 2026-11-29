//! `event-query` rule: static checks of `extensions/audit/event_query.yml`.

use super::helpers::rule_meta;
use crate::errors::MatchError;
use crate::file_utils::Lintable;
use crate::rules::{Ctx, Rule};
use once_cell::sync::Lazy;
use regex::Regex;
use std::sync::Arc;

const VALID_DEVICE_TYPES: &[&str] = &[
    "virtual_machine", "bare_metal", "container", "switch", "router", "firewall",
    "load_balancer", "access_point", "cloud_instance", "cloud_service", "serverless_function",
    "storage_array", "storage_node", "controller", "appliance", "management_server",
    "esxi_host", "vcenter_appliance", "cluster", "resource_pool", "datastore", "folder",
    "organizational_unit", "resource", "endpoint", "sensor",
];

static FQCN_PATTERN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^[a-z_][a-z0-9_]*\.[a-z_][a-z0-9_]*\.[a-z_][a-z0-9_]*\n?$").unwrap()
});
static JQ_TOKENS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#""(?:\\.|[^"\\])*"|\#[^\n]*|[{}\[\](),:]|[^\s{}\[\](),:]+"#).unwrap()
});
const REQUIRED_OUTPUT_KEYS: &[&str] = &["name", "canonical_facts", "facts"];

fn required_field_present(field: &str, query: &str) -> bool {
    Regex::new(&format!(r"\b{field}\s*:"))
        .map(|re| re.is_match(query))
        .unwrap_or(false)
}

fn jq_tokens(text: &str) -> Vec<String> {
    JQ_TOKENS
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .filter(|t| !t.starts_with('#'))
        .collect()
}

fn extract_braced_block(text: &str, keyword: &str) -> Option<String> {
    let tokens = jq_tokens(text);
    if tokens.len() < 3 {
        return None;
    }
    for index in 0..tokens.len() - 2 {
        if tokens[index] != keyword || tokens[index + 1] != ":" || tokens[index + 2] != "{" {
            continue;
        }
        let mut depth = 1;
        let start = index + 3;
        for end in start..tokens.len() {
            if tokens[end] == "{" {
                depth += 1;
            } else if tokens[end] == "}" {
                depth -= 1;
                if depth == 0 {
                    return Some(tokens[start..end].join(" "));
                }
            }
        }
    }
    None
}

fn object_fields(content: &str) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut entry: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut tokens = jq_tokens(content);
    tokens.push(",".to_string());
    for token in tokens {
        if token == "," && depth == 0 {
            if entry.len() >= 3 && entry[1] == ":" {
                let key = entry[0].trim_matches('"').to_string();
                let value = entry[2..].join(" ");
                if let Some(e) = fields.iter_mut().find(|(k, _)| *k == key) {
                    e.1 = value;
                } else {
                    fields.push((key, value));
                }
            }
            entry.clear();
            continue;
        }
        if ["{", "[", "("].contains(&token.as_str()) {
            depth += 1;
        } else if ["}", "]", ")"].contains(&token.as_str()) {
            depth -= 1;
        }
        entry.push(token);
    }
    fields
}

pub struct EventQueryRule;
impl Rule for EventQueryRule {
    rule_meta!(
        "EventQueryRule",
        "event-query",
        "Validate indirect node counting event_query.yml files.",
        "Performs static pattern checks on extensions/audit/event_query.yml for AAP indirect node counting. Checks module key format (FQCN), required output fields (name, canonical_facts, facts), and normalized device_type taxonomy.",
        "HIGH",
        ["metadata", "aap"],
        "26.9.0"
    );
    fn ids(&self) -> Vec<(String, String)> {
        [
            ("event-query[module-key-format]", "Module key must be a fully qualified collection name (namespace.collection.module)."),
            ("event-query[invalid-entry]", "Each module entry must be a mapping."),
            ("event-query[invalid-query-type]", "The query field must be a string."),
            ("event-query[missing-query]", "Each module entry must have a 'query' field."),
            ("event-query[query-missing-field]", "Query output must produce 'name', 'canonical_facts', and 'facts' fields."),
            ("event-query[device-type]", "facts.device_type should use a value from the normalized taxonomy."),
            ("event-query[device-type-missing]", "facts section in query output should include a 'device_type' field."),
            ("event-query[canonical-facts-empty]", "canonical_facts must define at least one unique identifier field."),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
    }
    fn matchyaml(&self, file: &Arc<Lintable>, ctx: &Ctx) -> Vec<MatchError> {
        let is_event_query = file
            .path
            .file_name()
            .map(|n| n == "event_query.yml")
            .unwrap_or(false)
            && {
                let parts: Vec<String> = file
                    .path
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                match parts.iter().position(|p| p == "extensions") {
                    Some(i) => parts.get(i + 1).map(|p| p == "audit").unwrap_or(false),
                    None => false,
                }
            };
        if !is_event_query {
            return vec![];
        }
        let mut results = Vec::new();
        let Some(data) = file.data() else { return results };
        let Some(map) = data.as_map() else { return results };
        let key_format = |key: &str| {
            ctx.m(file)
                .msg(format!(
                    "Module key '{key}' is not a valid FQCN. Expected format: namespace.collection.module_name"
                ))
                .tag("event-query[module-key-format]")
                .build()
        };
        for (key_node, entry) in &map.items {
            let Some(module_key) = key_node.as_str() else {
                results.push(key_format(&key_node.py_str()));
                continue;
            };
            if module_key.starts_with("__") {
                continue;
            }
            if !FQCN_PATTERN.is_match(module_key) {
                results.push(key_format(module_key));
            }
            let Some(em) = entry.as_map() else {
                results.push(
                    ctx.m(file)
                        .msg(format!("Module '{module_key}' entry must be a mapping."))
                        .tag("event-query[invalid-entry]")
                        .build(),
                );
                continue;
            };
            let query = em.get("query");
            let query_str = query.and_then(|q| q.as_str());
            if query.is_none() || query_str.map(|s| s.is_empty()).unwrap_or(false) {
                results.push(
                    ctx.m(file)
                        .msg(format!(
                            "Module '{module_key}' is missing required 'query' field."
                        ))
                        .tag("event-query[missing-query]")
                        .build(),
                );
                continue;
            }
            let Some(query) = query_str else {
                results.push(
                    ctx.m(file)
                        .msg(format!("Module '{module_key}' query must be a string."))
                        .tag("event-query[invalid-query-type]")
                        .build(),
                );
                continue;
            };
            for field in REQUIRED_OUTPUT_KEYS {
                if !required_field_present(field, query) {
                    results.push(
                        ctx.m(file)
                            .msg(format!(
                                "Module '{module_key}' query output is missing required field '{field}'."
                            ))
                            .tag("event-query[query-missing-field]")
                            .build(),
                    );
                }
            }
            // canonical_facts
            match extract_braced_block(query, "canonical_facts") {
                Some(cf) => {
                    if !object_fields(&cf).iter().any(|(_, v)| v != "null") {
                        results.push(
                            ctx.m(file)
                                .msg(format!(
                                    "Module '{module_key}' canonical_facts must define at least one non-null unique identifier."
                                ))
                                .tag("event-query[canonical-facts-empty]")
                                .build(),
                        );
                    }
                }
                None => {
                    if required_field_present("canonical_facts", query) {
                        results.push(
                            ctx.m(file)
                                .msg(format!(
                                    "Module '{module_key}' canonical_facts must be an object with at least one unique identifier field."
                                ))
                                .tag("event-query[canonical-facts-empty]")
                                .build(),
                        );
                    }
                }
            }
            // device_type
            let fields = extract_braced_block(query, "facts")
                .map(|c| object_fields(&c))
                .unwrap_or_default();
            match fields.iter().find(|(k, _)| k == "device_type") {
                None => results.push(
                    ctx.m(file)
                        .msg(format!(
                            "Module '{module_key}' query output should include 'device_type' in the facts section."
                        ))
                        .tag("event-query[device-type-missing]")
                        .build(),
                ),
                Some((_, device_type)) => {
                    let valid = VALID_DEVICE_TYPES
                        .iter()
                        .any(|v| format!("\"{v}\"") == *device_type);
                    if !valid {
                        results.push(
                            ctx.m(file)
                                .msg(format!(
                                    "Module '{module_key}' uses device_type '{device_type}' which must be a quoted literal from the normalized taxonomy. Valid types include: virtual_machine, bare_metal, container, switch, router, firewall, cloud_instance, esxi_host, vcenter_appliance, cluster, resource, endpoint. See event_query.md for the full list."
                                ))
                                .tag("event-query[device-type]")
                                .build(),
                        );
                    }
                }
            }
        }
        results
    }
}
