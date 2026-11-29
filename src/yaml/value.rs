//! Data model for loaded YAML and the YAML 1.1 constructor.
//!
//! The constructor follows what ansible-core 2.19+ produces when it loads a
//! file: YAML 1.1 scalar resolution (PyYAML resolver), merge keys, last
//! duplicate key wins, and an "origin" position (line, column) attached to
//! every value except booleans and nulls.

use super::parser::{CKind, CNode, Document};
use super::scanner::{Mark, YamlError};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashMap;
use std::sync::Arc;

/// 1-based line and column of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// A YAML timestamp. The original text is kept.
    Date(String),
    /// `!vault` encrypted text.
    Vault(String),
    Seq(Vec<Node>),
    Map(Map),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub v: Value,
    /// Origin position. `None` for booleans, nulls and synthesized values.
    pub pos: Option<Pos>,
    /// True if the scalar had the `!unsafe` tag.
    pub unsafe_tag: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Map {
    pub items: Vec<(Node, Node)>,
    /// Rule ids and tags to skip (from `# noqa` comments).
    pub skipped_rules: Vec<String>,
    /// Kept for parity with the original `__file__` key.
    pub file: Option<Arc<str>>,
    /// Character offsets (start, end) of the mapping in the source text.
    pub span: Option<(usize, usize)>,
}

impl Map {
    pub fn new() -> Map {
        Map::default()
    }

    pub fn get(&self, key: &str) -> Option<&Node> {
        self.items
            .iter()
            .find(|(k, _)| matches!(&k.v, Value::Str(s) if s == key))
            .map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Node> {
        self.items
            .iter_mut()
            .find(|(k, _)| matches!(&k.v, Value::Str(s) if s == key))
            .map(|(_, v)| v)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Insert or replace (keeps the position of an existing key).
    pub fn insert(&mut self, key: &str, value: Node) {
        if let Some(v) = self.get_mut(key) {
            *v = value;
        } else {
            self.items.push((Node::str(key), value));
        }
    }

    /// Insert or replace; a new key gets the given position.
    pub fn insert_at(&mut self, key: &str, key_pos: Option<Pos>, value: Node) {
        if let Some(v) = self.get_mut(key) {
            *v = value;
        } else {
            self.items
                .push((Node::at(Value::Str(key.to_string()), key_pos), value));
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<Node> {
        let idx = self
            .items
            .iter()
            .position(|(k, _)| matches!(&k.v, Value::Str(s) if s == key))?;
        Some(self.items.remove(idx).1)
    }

    /// Iterate over string keys and values.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Node)> {
        self.items.iter().filter_map(|(k, v)| match &k.v {
            Value::Str(s) => Some((s.as_str(), v)),
            _ => None,
        })
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.iter().map(|(k, _)| k)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl Node {
    pub fn new(v: Value) -> Node {
        Node {
            v,
            pos: None,
            unsafe_tag: false,
        }
    }
    pub fn at(v: Value, pos: Option<Pos>) -> Node {
        Node {
            v,
            pos,
            unsafe_tag: false,
        }
    }
    pub fn str(s: &str) -> Node {
        Node::new(Value::Str(s.to_string()))
    }
    pub fn null() -> Node {
        Node::new(Value::Null)
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.v {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_map(&self) -> Option<&Map> {
        match &self.v {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_map_mut(&mut self) -> Option<&mut Map> {
        match &mut self.v {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_seq(&self) -> Option<&Vec<Node>> {
        match &self.v {
            Value::Seq(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_seq_mut(&mut self) -> Option<&mut Vec<Node>> {
        match &mut self.v {
            Value::Seq(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match &self.v {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_int(&self) -> Option<i64> {
        match &self.v {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
    pub fn is_null(&self) -> bool {
        matches!(self.v, Value::Null)
    }
    pub fn is_str(&self) -> bool {
        matches!(self.v, Value::Str(_))
    }
    pub fn is_map(&self) -> bool {
        matches!(self.v, Value::Map(_))
    }
    pub fn is_seq(&self) -> bool {
        matches!(self.v, Value::Seq(_))
    }

    /// Get a key of a mapping node.
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.as_map().and_then(|m| m.get(key))
    }

    /// Python truthiness. A loaded mapping is always true in the original,
    /// because it always holds the internal `__file__` key.
    pub fn truthy(&self) -> bool {
        match &self.v {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Date(_) => true,
            Value::Vault(_) => true,
            Value::Seq(s) => !s.is_empty(),
            Value::Map(_) => true,
        }
    }

    /// Name of the Python type of the value (for error messages).
    pub fn py_type_name(&self) -> &'static str {
        match &self.v {
            Value::Null => "NoneType",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "str",
            Value::Date(_) => "date",
            Value::Vault(_) => "EncryptedString",
            Value::Seq(_) => "list",
            Value::Map(_) => "dict",
        }
    }

    /// Python `str(value)`.
    pub fn py_str(&self) -> String {
        match &self.v {
            Value::Str(s) => s.clone(),
            _ => self.py_repr(),
        }
    }

    /// Python `repr(value)`.
    pub fn py_repr(&self) -> String {
        match &self.v {
            Value::Null => "None".to_string(),
            Value::Bool(true) => "True".to_string(),
            Value::Bool(false) => "False".to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => py_float_repr(*f),
            Value::Str(s) => py_str_repr(s),
            Value::Date(s) => s.clone(),
            Value::Vault(s) => format!("EncryptedString(ciphertext={})", py_str_repr(s)),
            Value::Seq(items) => {
                let parts: Vec<String> = items.iter().map(|n| n.py_repr()).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Map(m) => {
                let parts: Vec<String> = m
                    .items
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k.py_repr(), v.py_repr()))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
    }

    /// Python `repr()` including the internal `__file__` key that every
    /// loaded mapping has in the original.
    pub fn py_repr_internal(&self) -> String {
        match &self.v {
            Value::Seq(items) => {
                let parts: Vec<String> = items.iter().map(|n| n.py_repr_internal()).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Map(m) => {
                let mut parts: Vec<String> = m
                    .items
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k.py_repr(), v.py_repr_internal()))
                    .collect();
                if let Some(f) = &m.file {
                    parts.push(format!("'__file__': PosixPath({})", py_str_repr(f)));
                }
                format!("{{{}}}", parts.join(", "))
            }
            _ => self.py_repr(),
        }
    }

    /// Like `to_json`, but a string with the `!unsafe` tag becomes
    /// `{"__ansible_unsafe": text}` (the convention of Ansible).
    pub fn to_json_with_unsafe(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match &self.v {
            Value::Str(s) if self.unsafe_tag => {
                let mut o = serde_json::Map::new();
                o.insert("__ansible_unsafe".into(), J::String(s.clone()));
                J::Object(o)
            }
            Value::Seq(items) => J::Array(items.iter().map(|n| n.to_json_with_unsafe()).collect()),
            Value::Map(m) => {
                let mut o = serde_json::Map::new();
                for (k, v) in &m.items {
                    let key = match &k.v {
                        Value::Bool(true) => "true".to_string(),
                        Value::Bool(false) => "false".to_string(),
                        Value::Null => "null".to_string(),
                        _ => k.py_str(),
                    };
                    o.insert(key, v.to_json_with_unsafe());
                }
                J::Object(o)
            }
            _ => self.to_json(),
        }
    }

    /// Convert to JSON (for schema validation and `--extra-vars`).
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match &self.v {
            Value::Null => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Int(i) => J::from(*i),
            Value::Float(f) => serde_json::Number::from_f64(*f)
                .map(J::Number)
                .unwrap_or(J::Null),
            Value::Str(s) | Value::Date(s) | Value::Vault(s) => J::String(s.clone()),
            Value::Seq(items) => J::Array(items.iter().map(|n| n.to_json()).collect()),
            Value::Map(m) => {
                let mut o = serde_json::Map::new();
                for (k, v) in &m.items {
                    let key = match &k.v {
                        Value::Bool(true) => "true".to_string(),
                        Value::Bool(false) => "false".to_string(),
                        Value::Null => "null".to_string(),
                        _ => k.py_str(),
                    };
                    o.insert(key, v.to_json());
                }
                J::Object(o)
            }
        }
    }
}

pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    if f == f.trunc() && f.abs() < 1e16 {
        format!("{f:.1}")
    } else {
        format!("{f}")
    }
}

/// Python `repr()` of a string.
pub fn py_str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

// ---- YAML 1.1 resolver (PyYAML) ----

static RE_BOOL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(?:yes|Yes|YES|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF)$")
        .unwrap()
});
static RE_FLOAT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?|\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$",
    )
    .unwrap()
});
static RE_INT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^(?:[-+]?0b[0-1_]+|[-+]?0[0-7_]+|[-+]?(?:0|[1-9][0-9_]*)|[-+]?0x[0-9a-fA-F_]+|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+)$",
    )
    .unwrap()
});
static RE_NULL: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:~|null|Null|NULL|)$").unwrap());
static RE_TIMESTAMP: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^(?:[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]|[0-9][0-9][0-9][0-9]-[0-9][0-9]?-[0-9][0-9]?(?:[Tt]|[ \t]+)[0-9][0-9]?:[0-9][0-9]:[0-9][0-9](?:\.[0-9]*)?(?:[ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?)$",
    )
    .unwrap()
});

/// The implicit tag of a plain scalar (YAML 1.1).
pub fn resolve_plain(value: &str) -> &'static str {
    let first = value.chars().next();
    match first {
        None => return "null",
        Some(c) => {
            if "yYnNtTfFoO".contains(c) && RE_BOOL.is_match(value) {
                return "bool";
            }
            if "-+0123456789.".contains(c) {
                if RE_FLOAT.is_match(value) {
                    return "float";
                }
                if RE_INT.is_match(value) {
                    return "int";
                }
            }
            if value == "<<" {
                return "merge";
            }
            if "~nN".contains(c) && RE_NULL.is_match(value) {
                return "null";
            }
            if c.is_ascii_digit() && RE_TIMESTAMP.is_match(value) {
                return "timestamp";
            }
            if value == "=" {
                return "value";
            }
        }
    }
    "str"
}

fn construct_bool(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "yes" | "true" | "on"
    )
}

fn construct_int(value: &str) -> Option<i64> {
    let v: String = value.replace('_', "");
    let (sign, v) = match v.strip_prefix('-') {
        Some(r) => (-1i64, r.to_string()),
        None => (1, v.strip_prefix('+').unwrap_or(&v).to_string()),
    };
    let n = if v == "0" {
        0
    } else if let Some(b) = v.strip_prefix("0b") {
        i64::from_str_radix(b, 2).ok()?
    } else if let Some(h) = v.strip_prefix("0x") {
        i64::from_str_radix(h, 16).ok()?
    } else if v.starts_with('0') {
        i64::from_str_radix(&v, 8).ok()?
    } else if v.contains(':') {
        let mut digits: Vec<i64> = Vec::new();
        for part in v.split(':') {
            digits.push(part.parse().ok()?);
        }
        digits.reverse();
        let mut base = 1i64;
        let mut value = 0i64;
        for d in digits {
            value = value.checked_add(d.checked_mul(base)?)?;
            base = base.checked_mul(60)?;
        }
        value
    } else {
        v.parse().ok()?
    };
    Some(sign * n)
}

fn construct_float(value: &str) -> f64 {
    let v = value.replace('_', "").to_lowercase();
    let (sign, v) = match v.strip_prefix('-') {
        Some(r) => (-1.0, r.to_string()),
        None => (1.0, v.strip_prefix('+').unwrap_or(&v).to_string()),
    };
    if v == ".inf" {
        sign * f64::INFINITY
    } else if v == ".nan" {
        f64::NAN
    } else if v.contains(':') {
        let mut digits: Vec<f64> = v.split(':').map(|p| p.parse().unwrap_or(0.0)).collect();
        digits.reverse();
        let mut base = 1.0;
        let mut value = 0.0;
        for d in digits {
            value += d * base;
            base *= 60.0;
        }
        sign * value
    } else {
        sign * v.parse::<f64>().unwrap_or(0.0)
    }
}

fn pos_of(m: Mark) -> Option<Pos> {
    Some(Pos {
        line: m.line + 1,
        col: m.column + 1,
    })
}

fn cerr(problem: &str, mark: Mark) -> YamlError {
    YamlError {
        context: None,
        context_mark: None,
        problem: problem.to_string(),
        problem_mark: mark,
        kind: "constructor",
        py_problem: None,
    }
}

const YAML_TAG: &str = "tag:yaml.org,2002:";

pub struct Constructor<'a> {
    anchors: &'a HashMap<String, CNode>,
    file: Option<Arc<str>>,
    depth: usize,
    /// PyYAML `SafeLoader` behavior: `!vault` and `!unsafe` are unknown tags.
    pub safe: bool,
}

impl<'a> Constructor<'a> {
    pub fn new(doc: &'a Document, file: Option<Arc<str>>) -> Self {
        Constructor {
            anchors: &doc.anchors,
            file,
            depth: 0,
            safe: false,
        }
    }

    fn resolve_alias<'b>(&'b self, node: &'b CNode) -> Result<&'b CNode, YamlError> {
        let mut n = node;
        let mut guard = 0;
        while let CKind::Alias(name) = &n.kind {
            n = self
                .anchors
                .get(name)
                .ok_or_else(|| cerr("found undefined alias", node.start))?;
            guard += 1;
            if guard > 100 {
                return Err(cerr("found recursive alias", node.start));
            }
        }
        Ok(n)
    }

    pub fn construct(&mut self, node: &CNode) -> Result<Node, YamlError> {
        self.depth += 1;
        if self.depth > 500 {
            return Err(cerr("found too deeply nested data", node.start));
        }
        let r = self.construct_inner(node);
        self.depth -= 1;
        r
    }

    fn construct_inner(&mut self, node: &CNode) -> Result<Node, YamlError> {
        let node = self.resolve_alias(node)?.clone();
        let pos = pos_of(node.start);
        let tag = node.tag.as_deref();
        match &node.kind {
            CKind::Alias(_) => unreachable!(),
            CKind::Scalar { value, style } => {
                let kind: &str = match tag {
                    None | Some("!") if style.is_none() && tag.is_none() => resolve_plain(value),
                    None | Some("!") => "str",
                    Some(t) => {
                        if let Some(s) = t.strip_prefix(YAML_TAG) {
                            match s {
                                "str" | "int" | "float" | "bool" | "null" | "timestamp"
                                | "binary" | "merge" | "value" => s,
                                "seq" | "map" | "set" | "omap" | "pairs" => {
                                    return Err(cerr(
                                        &format!(
                                            "expected a {} node, but found scalar",
                                            if s == "seq" { "sequence" } else { "mapping" }
                                        ),
                                        node.start,
                                    ))
                                }
                                _ => {
                                    return Err(cerr(
                                        &format!(
                                            "could not determine a constructor for the tag '{t}'"
                                        ),
                                        node.start,
                                    ))
                                }
                            }
                        } else if self.safe {
                            return Err(cerr(
                                &format!("could not determine a constructor for the tag '{t}'"),
                                node.start,
                            ));
                        } else if t == "!vault" || t == "!vault-encrypted" {
                            return Ok(Node::at(Value::Vault(value.clone()), pos));
                        } else if t == "!unsafe" {
                            return Ok(Node {
                                v: Value::Str(value.clone()),
                                pos,
                                unsafe_tag: true,
                            });
                        } else {
                            return Err(cerr(
                                &format!("could not determine a constructor for the tag '{t}'"),
                                node.start,
                            ));
                        }
                    }
                };
                Ok(match kind {
                    "null" => Node::new(Value::Null),
                    "bool" => Node::new(Value::Bool(construct_bool(value))),
                    "int" => match construct_int(value) {
                        Some(i) => Node::at(Value::Int(i), pos),
                        None => Node::at(Value::Float(construct_float(value)), pos),
                    },
                    "float" => Node::at(Value::Float(construct_float(value)), pos),
                    "timestamp" => Node::at(Value::Date(value.clone()), pos),
                    _ => Node::at(Value::Str(value.clone()), pos),
                })
            }
            CKind::Seq { items, .. } => {
                if let Some(t) = tag {
                    if t != "!" && !t.starts_with(YAML_TAG) && (t != "!unsafe" || self.safe) {
                        return Err(cerr(
                            &format!("could not determine a constructor for the tag '{t}'"),
                            node.start,
                        ));
                    }
                }
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.construct(it)?);
                }
                Ok(Node::at(Value::Seq(out), pos))
            }
            CKind::Map { pairs, .. } => {
                if let Some(t) = tag {
                    if t != "!" && !t.starts_with(YAML_TAG) && (t != "!unsafe" || self.safe) {
                        return Err(cerr(
                            &format!("could not determine a constructor for the tag '{t}'"),
                            node.start,
                        ));
                    }
                }
                let flat = self.flatten_mapping(pairs, node.start)?;
                let mut map = Map {
                    items: Vec::with_capacity(flat.len()),
                    skipped_rules: Vec::new(),
                    file: self.file.clone(),
                    span: Some((node.start.index, node.end.index)),
                };
                for (k, v) in &flat {
                    let key = self.construct(k)?;
                    if matches!(key.v, Value::Map(_) | Value::Seq(_)) {
                        return Err(cerr("found unhashable key", k.start));
                    }
                    let value = self.construct(v)?;
                    if let Some(existing) = map.items.iter_mut().find(|(ek, _)| ek.v == key.v) {
                        existing.1 = value;
                    } else {
                        map.items.push((key, value));
                    }
                }
                Ok(Node::at(Value::Map(map), pos))
            }
        }
    }

    fn is_merge_key(&self, k: &CNode) -> bool {
        match &k.kind {
            CKind::Scalar { value, style } => {
                value == "<<"
                    && ((style.is_none() && k.tag.is_none())
                        || k.tag.as_deref() == Some("tag:yaml.org,2002:merge"))
            }
            _ => false,
        }
    }

    fn flatten_mapping(
        &self,
        pairs: &[(CNode, CNode)],
        start: Mark,
    ) -> Result<Vec<(CNode, CNode)>, YamlError> {
        let mut merge: Vec<(CNode, CNode)> = Vec::new();
        let mut own: Vec<(CNode, CNode)> = Vec::new();
        for (k, v) in pairs {
            if self.is_merge_key(k) {
                let target = self.resolve_alias(v)?;
                match &target.kind {
                    CKind::Map { pairs: p, .. } => {
                        merge.extend(self.flatten_mapping(p, target.start)?);
                    }
                    CKind::Seq { items, .. } => {
                        let mut submerge = Vec::new();
                        for sub in items {
                            let sub = self.resolve_alias(sub)?;
                            match &sub.kind {
                                CKind::Map { pairs: p, .. } => {
                                    submerge.push(self.flatten_mapping(p, sub.start)?);
                                }
                                _ => {
                                    return Err(YamlError {
                                        context: Some("while constructing a mapping".into()),
                                        context_mark: Some(start),
                                        problem: "expected a mapping for merging, but found scalar"
                                            .into(),
                                        problem_mark: sub.start,
                                        kind: "constructor",
                                        py_problem: None,
                                    })
                                }
                            }
                        }
                        submerge.reverse();
                        for s in submerge {
                            merge.extend(s);
                        }
                    }
                    _ => {
                        return Err(YamlError {
                            context: Some("while constructing a mapping".into()),
                            context_mark: Some(start),
                            problem:
                                "expected a mapping or list of mappings for merging, but found scalar"
                                    .into(),
                            problem_mark: v.start,
                            kind: "constructor",
                            py_problem: None,
                        })
                    }
                }
            } else {
                own.push((k.clone(), v.clone()));
            }
        }
        merge.extend(own);
        Ok(merge)
    }
}

/// Load all documents of a YAML text.
///
/// Returns `None` for no documents, the document itself for one document,
/// and a sequence of documents for several (same as the original).
pub fn load(text: &str, file: Option<Arc<str>>) -> Result<Option<Node>, YamlError> {
    let docs = super::parser::compose_all(text)?;
    let mut result = Vec::new();
    for doc in &docs {
        let Some(root) = &doc.root else {
            // An empty document is `None`, which ends loading in the original.
            break;
        };
        let mut c = Constructor::new(doc, file.clone());
        let data = c.construct(root)?;
        if data.is_null() {
            break;
        }
        result.push(data);
    }
    Ok(match result.len() {
        0 => None,
        1 => result.pop(),
        _ => Some(Node::new(Value::Seq(result))),
    })
}

/// Load one document like PyYAML `yaml.load(text, Loader=SafeLoader)`.
pub fn load_safe(text: &str) -> Result<Option<Node>, YamlError> {
    let docs = super::parser::compose_all_rt(text)?;
    if docs.len() > 1 {
        return Err(YamlError {
            context: Some("expected a single document in the stream".into()),
            context_mark: Some(docs[0].start),
            problem: "but found another document".into(),
            problem_mark: docs[1].start,
            kind: "composer",
            py_problem: None,
        });
    }
    let Some(doc) = docs.first() else {
        return Ok(None);
    };
    let Some(root) = &doc.root else {
        return Ok(None);
    };
    let mut c = Constructor::new(doc, None);
    c.safe = true;
    Ok(Some(c.construct(root)?))
}
