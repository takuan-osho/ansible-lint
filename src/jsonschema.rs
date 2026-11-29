//! A small JSON Schema (Draft 2020-12) validator.
//!
//! It implements the keywords used by the bundled schemas and produces the
//! same messages and the same error tree as the Python `jsonschema` library
//! (4.26), because the `schema[...]` messages of the original are built from
//! them. Keywords are evaluated in the order they appear in the schema.

use fancy_regex::Regex;
use once_cell::sync::Lazy;
use serde_json::Value as J;
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone)]
pub enum PathElem {
    Key(String),
    Index(usize),
}

#[derive(Debug, Clone)]
pub struct ValidationError<'s> {
    pub message: String,
    /// Path relative to the parent error (or to the root).
    pub path: Vec<PathElem>,
    pub validator: &'static str,
    /// The schema that holds the failing keyword.
    pub schema: &'s J,
    pub context: Vec<ValidationError<'s>>,
}

static REGEX_CACHE: Lazy<Mutex<HashMap<String, Option<Regex>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Python `re.search(pattern, text)`.
pub fn re_search(pattern: &str, text: &str) -> bool {
    let mut cache = REGEX_CACHE.lock().unwrap();
    let re = cache
        .entry(pattern.to_string())
        .or_insert_with(|| Regex::new(pattern).ok());
    match re {
        Some(r) => r.is_match(text).unwrap_or(false),
        None => false,
    }
}

/// Python `repr()` of a JSON value.
pub fn py_repr(v: &J) -> String {
    match v {
        J::Null => "None".into(),
        J::Bool(true) => "True".into(),
        J::Bool(false) => "False".into(),
        J::Number(n) => {
            if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
                crate::yaml::value::py_float_repr(f)
            } else {
                n.to_string()
            }
        }
        J::String(s) => crate::yaml::value::py_str_repr(s),
        J::Array(a) => format!(
            "[{}]",
            a.iter().map(py_repr).collect::<Vec<_>>().join(", ")
        ),
        J::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", crate::yaml::value::py_str_repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn is_type(instance: &J, t: &str) -> bool {
    match t {
        "object" => instance.is_object(),
        "array" => instance.is_array(),
        "string" => instance.is_string(),
        "boolean" => instance.is_boolean(),
        "null" => instance.is_null(),
        "number" => instance.is_number(),
        "integer" => match instance {
            J::Number(n) => {
                n.is_i64() || n.is_u64() || n.as_f64().map(|f| f.fract() == 0.0).unwrap_or(false)
            }
            _ => false,
        },
        _ => false,
    }
}

/// JSON equality where `1` and `1.0` are equal but `true` and `1` are not.
fn json_equal(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(x), J::Number(y)) => x.as_f64() == y.as_f64(),
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_equal(p, q))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).map(|w| json_equal(v, w)).unwrap_or(false))
        }
        _ => a == b,
    }
}

pub struct Validator<'s> {
    root: &'s J,
}

impl<'s> Validator<'s> {
    pub fn new(root: &'s J) -> Self {
        Validator { root }
    }

    /// Resolve a `$ref`. Returns the target and the document it belongs to
    /// (references to other bundled schema files are supported).
    fn resolve_ref(&self, reference: &str) -> Option<(&'s J, &'s J)> {
        let (file, pointer) = match reference.split_once('#') {
            Some((f, p)) => (f, p),
            None => (reference, ""),
        };
        let root: &'s J = if file.is_empty() {
            self.root
        } else {
            let kind = file.rsplit('/').next().unwrap_or(file).trim_end_matches(".json");
            let other: &'static J = get_schema_any(kind)?;
            other
        };
        if pointer.is_empty() {
            return Some((root, root));
        }
        root.pointer(pointer).map(|t| (t, root))
    }

    pub fn is_valid(&self, schema: &'s J, instance: &J) -> bool {
        let mut out = Vec::new();
        self.validate(schema, instance, &mut out, true);
        out.is_empty()
    }

    /// All errors of `instance` against the root schema, in library order.
    pub fn iter_errors(&self, instance: &J, first_only: bool) -> Vec<ValidationError<'s>> {
        let mut out = Vec::new();
        self.validate(self.root, instance, &mut out, first_only);
        out
    }

    fn descend(
        &self,
        schema: &'s J,
        instance: &J,
        path: Option<PathElem>,
        out: &mut Vec<ValidationError<'s>>,
        first_only: bool,
    ) {
        let start = out.len();
        self.validate(schema, instance, out, first_only);
        if let Some(p) = path {
            for e in &mut out[start..] {
                e.path.insert(0, p.clone());
            }
        }
    }

    fn validate(
        &self,
        schema: &'s J,
        instance: &J,
        out: &mut Vec<ValidationError<'s>>,
        first_only: bool,
    ) {
        let obj = match schema {
            J::Bool(true) => return,
            J::Bool(false) => {
                out.push(ValidationError {
                    message: format!("False schema does not allow {}", py_repr(instance)),
                    path: vec![],
                    validator: "",
                    schema,
                    context: vec![],
                });
                return;
            }
            J::Object(o) => o,
            _ => return,
        };
        macro_rules! err {
            ($validator:expr, $($arg:tt)*) => {
                out.push(ValidationError {
                    message: format!($($arg)*),
                    path: vec![],
                    validator: $validator,
                    schema,
                    context: vec![],
                })
            };
        }
        for (k, v) in obj {
            if first_only && !out.is_empty() {
                return;
            }
            match k.as_str() {
                "$ref" => {
                    if let Some((target, root)) = v.as_str().and_then(|r| self.resolve_ref(r)) {
                        if std::ptr::eq(root, self.root) {
                            self.validate(target, instance, out, first_only);
                        } else {
                            Validator::new(root).validate(target, instance, out, first_only);
                        }
                    }
                }
                "type" => {
                    let types: Vec<&str> = match v {
                        J::String(s) => vec![s.as_str()],
                        J::Array(a) => a.iter().filter_map(|x| x.as_str()).collect(),
                        _ => vec![],
                    };
                    if !types.iter().any(|t| is_type(instance, t)) {
                        let reason = types
                            .iter()
                            .map(|t| crate::yaml::value::py_str_repr(t))
                            .collect::<Vec<_>>()
                            .join(", ");
                        err!("type", "{} is not of type {}", py_repr(instance), reason);
                    }
                }
                "enum" => {
                    if let J::Array(enums) = v {
                        if !enums.iter().any(|e| json_equal(e, instance)) {
                            err!("enum", "{} is not one of {}", py_repr(instance), py_repr(v));
                        }
                    }
                }
                "const" => {
                    if !json_equal(v, instance) {
                        err!("const", "{} was expected", py_repr(v));
                    }
                }
                "required" => {
                    if let (J::Array(req), J::Object(inst)) = (v, instance) {
                        for r in req {
                            if let Some(name) = r.as_str() {
                                if !inst.contains_key(name) {
                                    err!(
                                        "required",
                                        "{} is a required property",
                                        crate::yaml::value::py_str_repr(name)
                                    );
                                }
                            }
                        }
                    }
                }
                "properties" => {
                    if let (J::Object(props), J::Object(inst)) = (v, instance) {
                        for (name, sub) in props {
                            if let Some(val) = inst.get(name) {
                                self.descend(
                                    sub,
                                    val,
                                    Some(PathElem::Key(name.clone())),
                                    out,
                                    first_only,
                                );
                            }
                        }
                    }
                }
                "patternProperties" => {
                    if let (J::Object(props), J::Object(inst)) = (v, instance) {
                        for (pattern, sub) in props {
                            for (name, val) in inst {
                                if re_search(pattern, name) {
                                    self.descend(
                                        sub,
                                        val,
                                        Some(PathElem::Key(name.clone())),
                                        out,
                                        first_only,
                                    );
                                }
                            }
                        }
                    }
                }
                "additionalProperties" => {
                    if let J::Object(inst) = instance {
                        let props = obj.get("properties").and_then(|p| p.as_object());
                        let patterns = obj.get("patternProperties").and_then(|p| p.as_object());
                        let extras: Vec<&String> = inst
                            .keys()
                            .filter(|name| {
                                if props.map(|p| p.contains_key(*name)).unwrap_or(false) {
                                    return false;
                                }
                                if let Some(pats) = patterns {
                                    if pats.keys().any(|p| re_search(p, name)) {
                                        return false;
                                    }
                                }
                                true
                            })
                            .collect();
                        if v.is_object() {
                            for extra in extras {
                                self.descend(
                                    v,
                                    &inst[extra],
                                    Some(PathElem::Key(extra.clone())),
                                    out,
                                    first_only,
                                );
                            }
                        } else if v == &J::Bool(false) && !extras.is_empty() {
                            let mut sorted: Vec<&String> = extras.clone();
                            sorted.sort();
                            let joined = sorted
                                .iter()
                                .map(|e| crate::yaml::value::py_str_repr(e))
                                .collect::<Vec<_>>()
                                .join(", ");
                            if let Some(pats) = patterns {
                                let verb = if extras.len() == 1 { "does" } else { "do" };
                                let mut ps: Vec<&String> = pats.keys().collect();
                                ps.sort();
                                let pj = ps
                                    .iter()
                                    .map(|e| crate::yaml::value::py_str_repr(e))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                err!(
                                    "additionalProperties",
                                    "{joined} {verb} not match any of the regexes: {pj}"
                                );
                            } else {
                                let verb = if extras.len() == 1 { "was" } else { "were" };
                                err!(
                                    "additionalProperties",
                                    "Additional properties are not allowed ({joined} {verb} unexpected)"
                                );
                            }
                        }
                    }
                }
                "propertyNames" => {
                    if let J::Object(inst) = instance {
                        for name in inst.keys() {
                            self.descend(v, &J::String(name.clone()), None, out, first_only);
                        }
                    }
                }
                "items" => {
                    if let J::Array(items) = instance {
                        let prefix = obj
                            .get("prefixItems")
                            .and_then(|p| p.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        if items.len() > prefix {
                            if v == &J::Bool(false) {
                                let extra = items.len() - prefix;
                                let verb = if prefix == 1 { "item" } else { "items" };
                                err!(
                                    "items",
                                    "Expected at most {prefix} {verb} but found {extra} extra: {}",
                                    if extra == 1 {
                                        py_repr(&items[items.len() - 1])
                                    } else {
                                        py_repr(&J::Array(items[prefix..].to_vec()))
                                    }
                                );
                            } else {
                                for (i, item) in items.iter().enumerate().skip(prefix) {
                                    self.descend(
                                        v,
                                        item,
                                        Some(PathElem::Index(i)),
                                        out,
                                        first_only,
                                    );
                                }
                            }
                        }
                    }
                }
                "prefixItems" => {
                    if let (J::Array(subs), J::Array(items)) = (v, instance) {
                        for (i, (item, sub)) in items.iter().zip(subs).enumerate() {
                            self.descend(sub, item, Some(PathElem::Index(i)), out, first_only);
                        }
                    }
                }
                "anyOf" => {
                    if let J::Array(subs) = v {
                        let mut all = Vec::new();
                        let mut matched = false;
                        for sub in subs {
                            let mut errs = Vec::new();
                            self.validate(sub, instance, &mut errs, false);
                            if errs.is_empty() {
                                matched = true;
                                break;
                            }
                            all.extend(errs);
                        }
                        if !matched {
                            out.push(ValidationError {
                                message: format!(
                                    "{} is not valid under any of the given schemas",
                                    py_repr(instance)
                                ),
                                path: vec![],
                                validator: "anyOf",
                                schema,
                                context: all,
                            });
                        }
                    }
                }
                "oneOf" => {
                    if let J::Array(subs) = v {
                        let mut all = Vec::new();
                        let mut first_valid = None;
                        for (i, sub) in subs.iter().enumerate() {
                            let mut errs = Vec::new();
                            self.validate(sub, instance, &mut errs, false);
                            if errs.is_empty() {
                                first_valid = Some(i);
                                break;
                            }
                            all.extend(errs);
                        }
                        match first_valid {
                            None => out.push(ValidationError {
                                message: format!(
                                    "{} is not valid under any of the given schemas",
                                    py_repr(instance)
                                ),
                                path: vec![],
                                validator: "oneOf",
                                schema,
                                context: all,
                            }),
                            Some(i) => {
                                let mut more: Vec<&J> = subs[i + 1..]
                                    .iter()
                                    .filter(|s| self.is_valid(s, instance))
                                    .collect();
                                if !more.is_empty() {
                                    more.push(&subs[i]);
                                    let reprs = more
                                        .iter()
                                        .map(|s| py_repr(s))
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    err!(
                                        "oneOf",
                                        "{} is valid under each of {}",
                                        py_repr(instance),
                                        reprs
                                    );
                                }
                            }
                        }
                    }
                }
                "allOf" => {
                    if let J::Array(subs) = v {
                        for sub in subs {
                            self.validate(sub, instance, out, first_only);
                        }
                    }
                }
                "not" => {
                    if self.is_valid(v, instance) {
                        err!(
                            "not",
                            "{} should not be valid under {}",
                            py_repr(instance),
                            py_repr(v)
                        );
                    }
                }
                "if" => {
                    if self.is_valid(v, instance) {
                        if let Some(then) = obj.get("then") {
                            self.validate(then, instance, out, first_only);
                        }
                    } else if let Some(els) = obj.get("else") {
                        self.validate(els, instance, out, first_only);
                    }
                }
                "pattern" => {
                    if let (Some(p), J::String(s)) = (v.as_str(), instance) {
                        if !re_search(p, s) {
                            err!(
                                "pattern",
                                "{} does not match {}",
                                py_repr(instance),
                                crate::yaml::value::py_str_repr(p)
                            );
                        }
                    }
                }
                "minLength" => {
                    if let (Some(n), J::String(s)) = (v.as_u64(), instance) {
                        if (s.chars().count() as u64) < n {
                            let m = if n == 1 { "should be non-empty" } else { "is too short" };
                            err!("minLength", "{} {m}", py_repr(instance));
                        }
                    }
                }
                "maxLength" => {
                    if let (Some(n), J::String(s)) = (v.as_u64(), instance) {
                        if (s.chars().count() as u64) > n {
                            let m = if n == 0 { "is expected to be empty" } else { "is too long" };
                            err!("maxLength", "{} {m}", py_repr(instance));
                        }
                    }
                }
                "minItems" => {
                    if let (Some(n), J::Array(a)) = (v.as_u64(), instance) {
                        if (a.len() as u64) < n {
                            let m = if n == 1 { "should be non-empty" } else { "is too short" };
                            err!("minItems", "{} {m}", py_repr(instance));
                        }
                    }
                }
                "maxItems" => {
                    if let (Some(n), J::Array(a)) = (v.as_u64(), instance) {
                        if (a.len() as u64) > n {
                            let m = if n == 0 { "is expected to be empty" } else { "is too long" };
                            err!("maxItems", "{} {m}", py_repr(instance));
                        }
                    }
                }
                "minProperties" => {
                    if let (Some(n), J::Object(o)) = (v.as_u64(), instance) {
                        if (o.len() as u64) < n {
                            let m = if n == 1 {
                                "should be non-empty"
                            } else {
                                "does not have enough properties"
                            };
                            err!("minProperties", "{} {m}", py_repr(instance));
                        }
                    }
                }
                "minimum" => {
                    if let (Some(min), Some(val)) = (v.as_f64(), instance.as_f64()) {
                        if instance.is_number() && val < min {
                            err!(
                                "minimum",
                                "{} is less than the minimum of {}",
                                py_repr(instance),
                                py_repr(v)
                            );
                        }
                    }
                }
                "maximum" => {
                    if let (Some(max), Some(val)) = (v.as_f64(), instance.as_f64()) {
                        if instance.is_number() && val > max {
                            err!(
                                "maximum",
                                "{} is greater than the maximum of {}",
                                py_repr(instance),
                                py_repr(v)
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn json_path(abs: &[PathElem]) -> String {
    static COMPAT: Lazy<regex::Regex> =
        Lazy::new(|| regex::Regex::new("^[a-zA-Z][a-zA-Z0-9_]*$").unwrap());
    let mut path = String::from("$");
    for elem in abs {
        match elem {
            PathElem::Index(i) => path.push_str(&format!("[{i}]")),
            PathElem::Key(k) if COMPAT.is_match(k) => {
                path.push('.');
                path.push_str(k);
            }
            PathElem::Key(k) => {
                let escaped = k.replace('\\', "\\\\").replace('\'', "\\'");
                path.push_str(&format!("['{escaped}']"));
            }
        }
    }
    path
}

static RE_MD_URLS: Lazy<regex::Regex> = Lazy::new(|| {
    regex::Regex::new(r"\[.{0,256}?\]\((?P<url>https?://[^\s]+)\)|(?P<url2>https?://[^\s]+)")
        .unwrap()
});

fn find_documentation_url(schemas: &[&J]) -> String {
    for s in schemas {
        for k in ["description", "markdownDescription"] {
            if let Some(text) = s.get(k).and_then(|v| v.as_str()) {
                if let Some(c) = RE_MD_URLS.captures(text) {
                    if let Some(m) = c.name("url").or_else(|| c.name("url2")) {
                        return m.as_str().to_string();
                    }
                }
            }
        }
    }
    String::new()
}

/// Validate `data` against `schema`. Returns the message of the original
/// (`_validate_json_data`), or `None` if the data is valid.
pub fn validate_json_data(data: &J, schema: &J) -> Option<String> {
    let v = Validator::new(schema);
    let errors = v.iter_errors(data, true);
    let first = errors.into_iter().next()?;

    // find_best_deep_match: the deepest error in the context tree.
    struct Best<'a, 's> {
        key: (bool, usize, isize),
        err: &'a ValidationError<'s>,
        abs: Vec<PathElem>,
    }
    fn walk<'a, 's>(
        err: &'a ValidationError<'s>,
        abs: &[PathElem],
        best: &mut Option<Best<'a, 's>>,
    ) {
        for e in &err.context {
            let mut eabs = abs.to_vec();
            eabs.extend(e.path.iter().cloned());
            let key = (
                e.validator != "anyOf" && e.validator != "oneOf",
                eabs.len(),
                -(e.path.len() as isize),
            );
            if best.as_ref().map(|b| key > b.key).unwrap_or(true) {
                *best = Some(Best {
                    key,
                    err: e,
                    abs: eabs.clone(),
                });
            }
            walk(e, &eabs, best);
        }
    }
    let (error, abs): (&ValidationError, Vec<PathElem>) = if first.context.is_empty() {
        (&first, first.path.clone())
    } else {
        let mut best = None;
        walk(&first, &first.path, &mut best);
        let b = best.unwrap();
        (b.err, b.abs)
    };

    let mut root_for_doc = schema;
    let mut message = match error.schema.get("not") {
        Some(J::Object(o)) if o.is_empty() => {
            root_for_doc = error.schema;
            error
                .schema
                .get("title")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string()
        }
        _ => format!("{} {}", json_path(&abs), error.message),
    };
    let url = find_documentation_url(&[error.schema, root_for_doc]);
    if !url.is_empty() {
        if !message.ends_with('.') {
            message.push('.');
        }
        message.push_str(&format!(" See {url}"));
    }
    Some(message)
}

macro_rules! schemas {
    ($($name:literal),* $(,)?) => {
        /// Bundled schema text by kind.
        pub fn schema_text(kind: &str) -> Option<&'static str> {
            match kind {
                $($name => Some(include_str!(concat!("../data/schemas/", $name, ".json"))),)*
                _ => None,
            }
        }
        pub const SCHEMA_KINDS: &[&str] = &[$($name),*];
    };
}

schemas!(
    "ansible-lint-config",
    "ansible-navigator-config",
    "changelog",
    "execution-environment",
    "galaxy",
    "inventory",
    "meta",
    "meta-runtime",
    "molecule",
    "play-argspec",
    "playbook",
    "requirements",
    "role-arg-spec",
    "rulebook",
    "tasks",
    "vars",
);

/// A bundled schema by file name (also the ones that are only referenced).
fn get_schema_any(name: &str) -> Option<&'static J> {
    get_schema(name)
}

static SCHEMA_CACHE: Lazy<Mutex<HashMap<String, &'static J>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Parsed bundled schema for a kind (cached for the process lifetime).
pub fn get_schema(kind: &str) -> Option<&'static J> {
    let mut cache = SCHEMA_CACHE.lock().unwrap();
    if let Some(s) = cache.get(kind) {
        return Some(s);
    }
    let text = schema_text(kind)?;
    let parsed: J = serde_json::from_str(text).ok()?;
    let leaked: &'static J = Box::leak(Box::new(parsed));
    cache.insert(kind.to_string(), leaked);
    Some(leaked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_errors_match_original() {
        let schema = get_schema("ansible-lint-config").unwrap();
        assert_eq!(
            validate_json_data(&J::Null, schema).unwrap(),
            "$ None is not of type 'object'. See https://docs.ansible.com/projects/lint/configuring/"
        );
        assert!(validate_json_data(&json!({"skip_list": []}), schema).is_none());
    }
}
