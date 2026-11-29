//! Round-trip data model and the formatter built on it.
//!
//! This is the counterpart of the ruamel.yaml `CommentedMap` /
//! `CommentedSeq` objects, the round-trip constructor and representer, and
//! of `FormattedYAML` in ansible-lint. Comments stay attached to the data,
//! so that rules can change values and the file can be written back.

use super::rt_emit::{EEv, ETag, EmitOpts, Emitter, EK};
use super::rt_parse::{
    resolve_plain, Composer, RKind, RNode, RTag, RtError, TAG_BOOL, TAG_FLOAT, TAG_INT, TAG_MAP,
    TAG_MERGE, TAG_NULL, TAG_SEQ, TAG_STR, TAG_TIMESTAMP, TAG_VALUE,
};
use super::scanner::{CSlot, Comment, CommentTok};
use super::value::{py_float_repr, py_str_repr};
use once_cell::sync::Lazy;
use std::collections::{HashMap, HashSet};

/// What a scalar is, for the rules.
#[derive(Debug, Clone, PartialEq)]
pub enum SK {
    Str,
    Null,
    Bool(bool),
    Int(Option<i128>),
    Float(f64),
    Timestamp,
    /// A scalar with an explicit tag (`!vault`, `!unsafe`, ...).
    Tagged,
}

#[derive(Debug, Clone)]
pub struct RScalar {
    pub kind: SK,
    /// The string value, or the text to write for other kinds.
    pub text: String,
    /// `None` (plain), `'`, `"`, `|` or `>`.
    pub style: Option<char>,
    pub tag: Option<RTag>,
    pub anchor: Option<String>,
    pub fold_pos: Vec<usize>,
    /// Comment after the indicator of a block scalar.
    pub comment: Option<String>,
}

pub type Slots = [CSlot; 4];

fn empty_slots() -> Slots {
    [CSlot::Empty, CSlot::Empty, CSlot::Empty, CSlot::Empty]
}

#[derive(Debug, Clone, Default)]
pub struct RSeq {
    pub items: Vec<RV>,
    /// `None` for collections created by a transform.
    pub flow: Option<bool>,
    pub anchor: Option<String>,
    pub tag: Option<RTag>,
    pub ca_comment: Option<Comment>,
    pub ca_items: Vec<(usize, Slots)>,
    pub ca_end: Vec<CommentTok>,
    /// 0-based line and column of the start.
    pub lc: (usize, usize),
    pub item_lc: Vec<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub key: RV,
    pub value: RV,
    /// key line, key column, value line, value column (0-based)
    pub lc: Option<[usize; 4]>,
}

#[derive(Debug, Clone, Default)]
pub struct RMap {
    pub items: Vec<Entry>,
    pub flow: Option<bool>,
    pub anchor: Option<String>,
    pub tag: Option<RTag>,
    pub ca_comment: Option<Comment>,
    /// Comments by key. Like in ruamel.yaml, they stay when a key is
    /// removed and apply again when the key comes back.
    pub ca_items: Vec<(String, Slots)>,
    pub ca_end: Vec<CommentTok>,
    pub lc: (usize, usize),
}

#[derive(Debug, Clone)]
pub enum RV {
    Scalar(RScalar),
    Seq(RSeq),
    Map(RMap),
    Alias(String),
}

impl RScalar {
    pub fn new_str(s: &str) -> RScalar {
        RScalar {
            kind: SK::Str,
            text: s.to_string(),
            style: None,
            tag: None,
            anchor: None,
            fold_pos: Vec::new(),
            comment: None,
        }
    }
}

impl RV {
    pub fn str(s: &str) -> RV {
        RV::Scalar(RScalar::new_str(s))
    }

    pub fn null() -> RV {
        RV::Scalar(RScalar {
            kind: SK::Null,
            text: String::new(),
            ..RScalar::new_str("")
        })
    }

    pub fn bool(b: bool) -> RV {
        RV::Scalar(RScalar {
            kind: SK::Bool(b),
            text: if b { "true" } else { "false" }.to_string(),
            ..RScalar::new_str("")
        })
    }

    pub fn is_collection(&self) -> bool {
        matches!(self, RV::Seq(_) | RV::Map(_))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            RV::Scalar(s) if s.kind == SK::Str => Some(&s.text),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, RV::Scalar(s) if s.kind == SK::Null)
    }

    pub fn as_map(&self) -> Option<&RMap> {
        match self {
            RV::Map(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_map_mut(&mut self) -> Option<&mut RMap> {
        match self {
            RV::Map(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_seq(&self) -> Option<&RSeq> {
        match self {
            RV::Seq(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_seq_mut(&mut self) -> Option<&mut RSeq> {
        match self {
            RV::Seq(s) => Some(s),
            _ => None,
        }
    }

    /// Python truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            RV::Scalar(s) => match &s.kind {
                SK::Str => !s.text.is_empty(),
                SK::Null => false,
                SK::Bool(b) => *b,
                SK::Int(v) => *v != Some(0),
                SK::Float(f) => *f != 0.0,
                _ => true,
            },
            RV::Seq(s) => !s.items.is_empty(),
            RV::Map(m) => !m.items.is_empty(),
            RV::Alias(_) => true,
        }
    }

    /// Start line (0-based), like `lc.line` in ruamel.yaml.
    pub fn line(&self) -> Option<usize> {
        match self {
            RV::Seq(s) => Some(s.lc.0),
            RV::Map(m) => Some(m.lc.0),
            _ => None,
        }
    }

    /// Identity of a mapping key (Python equality of keys).
    pub fn key_id(&self) -> String {
        match self {
            RV::Scalar(s) => match &s.kind {
                SK::Str => format!("s{}", s.text),
                SK::Null => "n".to_string(),
                SK::Bool(b) => format!("i{}", *b as u8),
                SK::Int(Some(v)) => format!("i{v}"),
                SK::Int(None) => format!("i{}", s.text),
                SK::Float(f) => format!("f{f}"),
                _ => format!("x{}", s.text),
            },
            RV::Alias(a) => format!("a{a}"),
            other => format!("c{}", other.py_repr()),
        }
    }

    /// `str(key)` of Python for the usual keys.
    pub fn key_str(&self) -> String {
        match self {
            RV::Scalar(s) => match &s.kind {
                SK::Null => "None".to_string(),
                SK::Bool(true) => "True".to_string(),
                SK::Bool(false) => "False".to_string(),
                _ => s.text.clone(),
            },
            other => other.py_repr(),
        }
    }

    /// `repr()` of the ruamel.yaml object.
    pub fn py_repr(&self) -> String {
        match self {
            RV::Scalar(s) => match &s.kind {
                SK::Str | SK::Timestamp => py_str_repr(&s.text),
                SK::Null => "None".to_string(),
                SK::Bool(true) => "True".to_string(),
                SK::Bool(false) => "False".to_string(),
                SK::Int(Some(v)) => v.to_string(),
                SK::Int(None) => s.text.clone(),
                SK::Float(f) => py_float_repr(*f),
                // `<ruamel.yaml.comments.TaggedScalar object at 0x...>`
                SK::Tagged => "x".repeat(60),
            },
            RV::Seq(s) => format!(
                "[{}]",
                s.items.iter().map(|v| v.py_repr()).collect::<Vec<_>>().join(", ")
            ),
            RV::Map(m) => format!(
                "{{{}}}",
                m.items
                    .iter()
                    .map(|e| format!("{}: {}", e.key.py_repr(), e.value.py_repr()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            RV::Alias(_) => "{}".to_string(),
        }
    }
}

impl RSeq {
    fn slots_mut(&mut self, idx: usize) -> &mut Slots {
        if let Some(p) = self.ca_items.iter().position(|(i, _)| *i == idx) {
            return &mut self.ca_items[p].1;
        }
        self.ca_items.push((idx, empty_slots()));
        &mut self.ca_items.last_mut().unwrap().1
    }

    pub fn slots(&self, idx: usize) -> Option<&Slots> {
        self.ca_items.iter().find(|(i, _)| *i == idx).map(|(_, s)| s)
    }

    /// `CommentedSeq.insert`
    pub fn insert(&mut self, idx: usize, v: RV) {
        self.items.insert(idx, v);
        for (i, _) in self.ca_items.iter_mut() {
            if *i >= idx {
                *i += 1;
            }
        }
    }

    /// `del seq[idx]`
    pub fn remove(&mut self, idx: usize) -> RV {
        let v = self.items.remove(idx);
        self.ca_items.retain(|(i, _)| *i != idx);
        for (i, _) in self.ca_items.iter_mut() {
            if *i > idx {
                *i -= 1;
            }
        }
        v
    }
}

impl RMap {
    pub fn new() -> RMap {
        RMap::default()
    }

    pub fn position(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|e| e.key.as_str() == Some(key))
    }

    pub fn contains(&self, key: &str) -> bool {
        self.position(key).is_some()
    }

    pub fn get(&self, key: &str) -> Option<&RV> {
        self.position(key).map(|i| &self.items[i].value)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut RV> {
        self.position(key).map(|i| &mut self.items[i].value)
    }

    pub fn keys(&self) -> Vec<String> {
        self.items.iter().map(|e| e.key.key_str()).collect()
    }

    /// `map[key] = value`: keeps the place of an existing key. A plain new
    /// string keeps the quoting of the value it replaces.
    pub fn set(&mut self, key: &str, mut value: RV) {
        if let Some(i) = self.position(key) {
            keep_string_style(&self.items[i].value, &mut value);
            self.items[i].value = value;
        } else {
            self.items.push(Entry {
                key: RV::str(key),
                value,
                lc: None,
            });
        }
    }

    /// `map.pop(key)`
    pub fn pop(&mut self, key: &str) -> Option<RV> {
        self.position(key).map(|i| self.items.remove(i).value)
    }

    /// `map.popitem(last=False)`
    pub fn pop_first(&mut self) -> Option<Entry> {
        if self.items.is_empty() {
            None
        } else {
            Some(self.items.remove(0))
        }
    }

    /// `CommentedMap.insert(pos, key, value)`
    pub fn insert(&mut self, pos: usize, key: &str, value: RV) {
        self.pop(key);
        let pos = pos.min(self.items.len());
        self.items.insert(
            pos,
            Entry {
                key: RV::str(key),
                value,
                lc: None,
            },
        );
    }

    pub fn slots(&self, key_id: &str) -> Option<&Slots> {
        self.ca_items.iter().find(|(k, _)| k == key_id).map(|(_, s)| s)
    }

    fn slots_mut(&mut self, key_id: &str) -> &mut Slots {
        if let Some(p) = self.ca_items.iter().position(|(k, _)| k == key_id) {
            return &mut self.ca_items[p].1;
        }
        self.ca_items.push((key_id.to_string(), empty_slots()));
        &mut self.ca_items.last_mut().unwrap().1
    }

    /// `map.ca.items.pop(key)`
    pub fn pop_comment(&mut self, key: &str) -> Option<Slots> {
        let id = format!("s{key}");
        let p = self.ca_items.iter().position(|(k, _)| *k == id)?;
        Some(self.ca_items.remove(p).1)
    }

    /// `map.ca.items[key] = slots`
    pub fn set_comment(&mut self, key: &str, slots: Slots) {
        let id = format!("s{key}");
        *self.slots_mut(&id) = slots;
    }
}

/// `CommentedMap.__setitem__` and `CommentedSeq.__setsingleitem__`: a plain
/// `str` takes the class of the scalar string it replaces.
pub fn keep_string_style(old: &RV, new: &mut RV) {
    if let (RV::Scalar(o), RV::Scalar(n)) = (old, new) {
        let old_is_scalar_string =
            o.kind == SK::Str && (o.style.is_some() || o.anchor.is_some());
        let new_is_plain_str = n.kind == SK::Str && n.style.is_none() && n.anchor.is_none();
        if old_is_scalar_string && new_is_plain_str {
            n.style = o.style;
            // the new object has no anchor, fold positions or comment
        }
    }
}

// ------------------------------------------------------------ constructor

fn slot_set(c: &Comment, i: usize) -> bool {
    c.get(i).map(|s| s.is_set()).unwrap_or(false)
}

fn key_comment_extend(r: &mut Slots, comment: &Comment) {
    if matches!(r[1], CSlot::Empty) {
        r[1] = comment[1].clone();
    } else if let (CSlot::Many(dst), CSlot::Many(src)) = (&mut r[1], &comment[0]) {
        dst.extend(src.iter().cloned());
    }
    r[0] = comment[0].clone();
}

fn value_comment_extend(r: &mut Slots, comment: &Comment) {
    if matches!(r[3], CSlot::Empty) {
        r[3] = comment[1].clone();
    } else if let (CSlot::Many(dst), CSlot::Many(src)) = (&mut r[3], &comment[0]) {
        dst.extend(src.iter().cloned());
    }
    r[2] = comment[0].clone();
}

fn end_list(c: &Comment) -> Vec<CommentTok> {
    match c.get(2) {
        Some(CSlot::Many(v)) => v.clone(),
        Some(CSlot::One(t)) => vec![t.clone()],
        _ => Vec::new(),
    }
}

fn parse_i128(digits: &str, radix: u32) -> Option<i128> {
    if digits.is_empty() {
        return None;
    }
    i128::from_str_radix(digits, radix).ok()
}

fn fmt_radix(mut v: i128, radix: u32, caps: bool) -> String {
    let neg = v < 0;
    if neg {
        v = -v;
    }
    let mut digits = Vec::new();
    if v == 0 {
        digits.push('0');
    }
    while v > 0 {
        let d = (v % radix as i128) as u32;
        let c = std::char::from_digit(d, radix).unwrap();
        digits.push(if caps { c.to_ascii_uppercase() } else { c });
        v /= radix as i128;
    }
    if neg {
        digits.push('-');
    }
    digits.iter().rev().collect()
}

/// `format(value, f'0{width}{type}')`
fn fmt_width(v: i128, radix: u32, caps: bool, width: Option<usize>) -> String {
    let s = fmt_radix(v, radix, caps);
    match width {
        Some(w) if s.len() < w => {
            let (sign, digits) = match s.strip_prefix('-') {
                Some(d) => ("-", d),
                None => ("", s.as_str()),
            };
            format!("{sign}{}{digits}", "0".repeat(w - s.len()))
        }
        _ => s,
    }
}

/// `RoundTripRepresenter.insert_underscore`
fn insert_underscore(prefix: &str, s: &str, underscore: Option<(usize, bool, bool)>) -> String {
    let Some((n, lead, trail)) = underscore else {
        return format!("{prefix}{s}");
    };
    let mut sl: Vec<char> = s.chars().collect();
    if n > 0 {
        let mut pos = sl.len() as i64 - n as i64;
        while pos > 0 {
            sl.insert(pos as usize, '_');
            pos -= n as i64;
        }
    }
    let mut out: String = sl.into_iter().collect();
    if lead {
        out.insert(0, '_');
    }
    if trail {
        out.push('_');
    }
    format!("{prefix}{out}")
}

/// The value and the text that ruamel.yaml (with the ansible-lint
/// constructor) writes back for an integer.
fn int_text(value_su: &str, v11: bool) -> (Option<i128>, String) {
    let fallback = (None, value_su.to_string());
    let sx = value_su.trim_end_matches('_');
    let mut underscore: Option<(usize, bool, bool)> =
        sx.rfind('_').map(|p| (sx.len() - p - 1, false, false));
    let mut value_s: String = value_su.replace('_', "");
    let mut sign: i128 = 1;
    if value_s.starts_with('+') || value_s.starts_with('-') {
        if value_s.starts_with('-') {
            sign = -1;
        }
        value_s.remove(0);
    }
    if value_s.is_empty() {
        return fallback;
    }
    let su: Vec<char> = value_su.chars().collect();
    let lead_trail = |u: &mut Option<(usize, bool, bool)>| {
        if let Some(u) = u.as_mut() {
            u.1 = su.get(2) == Some(&'_');
            u.2 = su.len() > 3 && su.last() == Some(&'_');
        }
    };
    let first0 = value_s.starts_with('0');
    // --- ruamel.yaml construct_yaml_int
    let (value, text): (i128, String);
    if let Some(d) = value_s.strip_prefix("0b") {
        let Some(v) = parse_i128(d, 2) else { return fallback };
        let width = if !v11 && d.starts_with('0') { Some(d.len()) } else { None };
        lead_trail(&mut underscore);
        value = sign * v;
        text = insert_underscore("0b", &fmt_width(value, 2, false, width), underscore);
    } else if let Some(d) = value_s.strip_prefix("0x") {
        let Some(v) = parse_i128(d, 16) else { return fallback };
        let width = if !v11 && d.starts_with('0') { Some(d.len()) } else { None };
        let mut caps = false;
        for ch in d.chars() {
            if "ABCDEF".contains(ch) {
                caps = true;
                break;
            }
            if "abcdef".contains(ch) {
                break;
            }
        }
        lead_trail(&mut underscore);
        value = sign * v;
        text = insert_underscore("0x", &fmt_width(value, 16, caps, width), underscore);
    } else if let Some(d) = value_s.strip_prefix("0o") {
        let Some(v) = parse_i128(d, 8) else { return fallback };
        let width = if !v11 && d.starts_with('0') { Some(d.len()) } else { None };
        lead_trail(&mut underscore);
        value = sign * v;
        let prefix = if v11 { "0" } else { "0o" };
        text = insert_underscore(prefix, &fmt_width(value, 8, false, width), underscore);
    } else if v11 && value_s.len() > 1 && first0 {
        let Some(v) = parse_i128(&value_s, 8) else { return fallback };
        value = sign * v;
        text = insert_underscore("0", &fmt_width(value, 8, false, None), underscore);
    } else if v11 && value_s.contains(':') {
        let mut v: i128 = 0;
        let mut base: i128 = 1;
        for part in value_s.split(':').rev() {
            let Some(d) = parse_i128(part, 10) else { return fallback };
            v += d * base;
            base *= 60;
        }
        value = sign * v;
        text = value.to_string();
    } else if !v11 && first0 {
        let Some(v) = parse_i128(&value_s, 10) else { return fallback };
        if let Some(u) = underscore.as_mut() {
            u.2 = su.len() > 1 && su.last() == Some(&'_');
        }
        value = sign * v;
        text = insert_underscore("", &fmt_width(value, 10, false, Some(value_s.len())), underscore);
    } else if underscore.is_some() {
        let Some(v) = parse_i128(&value_s, 10) else { return fallback };
        if let Some(u) = underscore.as_mut() {
            u.2 = su.len() > 1 && su.last() == Some(&'_');
        }
        value = sign * v;
        text = insert_underscore("", &value.to_string(), underscore);
    } else {
        let Some(v) = parse_i128(&value_s, 10) else { return fallback };
        value = sign * v;
        text = value.to_string();
    }
    // --- CustomConstructor of ansible-lint (YAML 1.1 only)
    if v11 && value != 0 {
        let sx = value_su.trim_end_matches('_');
        let underscore: Option<(usize, bool, bool)> =
            sx.rfind('_').map(|p| (sx.len() - p - 1, false, false));
        if let Some(d) = value_s.strip_prefix("0x") {
            return (
                Some(value),
                format!("0x{}", fmt_width(value, 16, false, Some(d.len()))),
            );
        }
        if first0 {
            return (
                Some(value),
                insert_underscore("0", &fmt_radix(value, 8, false), underscore),
            );
        }
    }
    (Some(value), text)
}

fn py_exp_int(e: i64, plus: bool, width: usize) -> String {
    let sign = if e < 0 {
        "-"
    } else if plus {
        "+"
    } else {
        ""
    };
    let digits = e.abs().to_string();
    let pad = width.saturating_sub(sign.len() + digits.len());
    format!("{sign}{}{digits}", "0".repeat(pad))
}

/// The value and the text that ruamel.yaml writes back for a float.
fn float_text(value_so: &str, v11: bool) -> (f64, String) {
    let lower = value_so.replace('_', "").to_lowercase();
    let mut value_s = lower.as_str();
    let mut sign = 1.0;
    let mut m_sign: Option<char> = None;
    if value_s.starts_with('-') {
        sign = -1.0;
    }
    if value_s.starts_with('+') || value_s.starts_with('-') {
        m_sign = value_s.chars().next();
        value_s = &value_s[1..];
    }
    if value_s == ".inf" {
        return (
            sign * f64::INFINITY,
            if sign < 0.0 { "-.inf" } else { ".inf" }.to_string(),
        );
    }
    if value_s == ".nan" {
        return (f64::NAN, ".nan".to_string());
    }
    if v11 && value_s.contains(':') {
        let mut v = 0.0;
        let mut base = 1.0;
        for part in value_s.split(':').rev() {
            v += part.parse::<f64>().unwrap_or(0.0) * base;
            base *= 60.0;
        }
        let v = sign * v;
        return (v, py_float_repr(v).to_lowercase());
    }
    let leading_zeros = |v: &str| {
        let mut lead0 = 0usize;
        for c in v.chars() {
            if c == '0' {
                lead0 += 1;
            } else if c != '.' {
                break;
            }
        }
        lead0
    };
    let parsed: f64 = value_s.parse().unwrap_or(0.0);
    let data = sign * parsed;
    let ms = m_sign.map(|c| c.to_string()).unwrap_or_default();
    if value_s.contains('e') {
        let (mantissa, exponent, exp) = match value_so.split_once('e') {
            Some((m, e)) if !e.contains('e') => (m, e, 'e'),
            _ => match value_so.split_once('E') {
                Some((m, e)) => (m, e, 'E'),
                None => return (data, value_so.to_string()),
            },
        };
        let lead0 = leading_zeros(mantissa);
        let mut width = mantissa.chars().count();
        let prec: i64 = mantissa.find('.').map(|p| p as i64).unwrap_or(-1);
        if m_sign.is_some() {
            width -= 1;
        }
        let e_width = exponent.chars().count();
        let e_sign = exponent.starts_with('+') || exponent.starts_with('-');
        // f'{data:{width}.{width + (1 if m_sign else 0)}e}'
        let p = width + usize::from(m_sign.is_some());
        let formatted = format!("{:.*e}", p, data);
        let Some((m, es)) = formatted.split_once('e') else {
            return (data, value_so.to_string());
        };
        let mut w = if prec > 0 { width } else { width + 1 };
        if data < 0.0 {
            w += 1;
        }
        let m: String = m.chars().take(w).collect();
        let mut e: i64 = es.parse().unwrap_or(0);
        let Some((m1, m2)) = m.split_once('.') else {
            return (data, value_so.to_string());
        };
        let (mut m1, mut m2) = (m1.to_string(), m2.to_string());
        while m1.len() + m2.len() < width - usize::from(prec >= 0) {
            m2.push('0');
        }
        if m_sign.is_some() && data > 0.0 {
            m1.insert(0, '+');
        }
        let text = if prec < 0 {
            if m2 != "0" {
                e -= m2.len() as i64;
            } else {
                m2.clear();
            }
            while m1.len() + m2.len() - usize::from(m_sign.is_some()) < width {
                m2.push('0');
                e -= 1;
            }
            format!("{m1}{m2}{exp}{}", py_exp_int(e, e_sign, e_width))
        } else if prec == 0 {
            e -= m2.len() as i64;
            format!("{m1}{m2}.{exp}{}", py_exp_int(e, e_sign, e_width))
        } else {
            if lead0 > 0 {
                m2 = format!("{}{m1}{m2}", "0".repeat(lead0 - 1));
                m1 = "0".to_string();
                let cut = m2.len().saturating_sub(lead0);
                m2.truncate(cut);
                e += lead0 as i64;
            }
            while (m1.len() as i64) < prec && !m2.is_empty() {
                m1.push(m2.remove(0));
                e -= 1;
            }
            format!("{m1}.{m2}{exp}{}", py_exp_int(e, e_sign, e_width))
        };
        return (data, text);
    }
    let width = value_so.chars().count();
    let prec: i64 = value_so.find('.').map(|p| p as i64).unwrap_or(-1);
    let mut text;
    if prec > 0 && prec as usize == width - 1 {
        text = format!("{ms}{}.", data.abs().trunc() as i128);
    } else {
        if prec < 0 {
            let digits = (data.abs().trunc() as i128).to_string();
            let w = width.saturating_sub(ms.len());
            text = format!("{ms}{}{digits}", "0".repeat(w.saturating_sub(digits.len())));
        } else {
            let w = width.saturating_sub(ms.len());
            let p = (width as i64 - prec - 1).max(0) as usize;
            text = format!("{ms}{:0w$.p$}", data.abs(), w = w, p = p);
            if prec == 0 || (prec == 1 && !ms.is_empty()) {
                text = text.replace("0.", ".");
            }
        }
        while text.chars().count() < width {
            text.push('0');
        }
    }
    (data, text)
}

struct Ctor {
    v11: bool,
}

impl Ctor {
    fn scalar(&self, node: &RNode, value: &str, style: Option<char>) -> RV {
        let mut s = RScalar {
            kind: SK::Str,
            text: value.to_string(),
            style,
            tag: None,
            anchor: node.anchor.clone(),
            fold_pos: Vec::new(),
            comment: None,
        };
        // an explicit tag keeps the scalar as it is, except the standard
        // tags that ruamel.yaml constructs as normal values (`!!null ""` is
        // `None`, `!!int "7"` is `7`); `!!str` with a handle stays tagged
        if let Some(t) = &node.explicit_tag {
            const STD: &[&str] = &[TAG_NULL, TAG_BOOL, TAG_INT, TAG_FLOAT];
            let std = STD.contains(&t.resolved.as_str())
                || (t.resolved == TAG_STR && t.handle.is_none());
            if t.resolved != "!" && !std {
                s.kind = SK::Tagged;
                s.tag = Some(t.clone());
                s.text = value.replace('\u{7}', "");
                return RV::Scalar(s);
            }
        }
        let header_comment = || match node.comment.as_ref().and_then(|c| c.get(1)) {
            Some(CSlot::Many(v)) => v.first().filter(|t| t.id == 0).map(|t| t.value.clone()),
            _ => None,
        };
        if node.tag != TAG_STR && node.tag != TAG_TIMESTAMP {
            // a constructed value has no quoting (`!!int "7"` is `7`)
            if [TAG_NULL, TAG_BOOL, TAG_INT, TAG_FLOAT].contains(&node.tag.as_str()) {
                s.style = None;
            }
        }
        match node.tag.as_str() {
            TAG_NULL => {
                s.kind = SK::Null;
                s.text = String::new();
                s.anchor = None;
            }
            TAG_BOOL => {
                let b = matches!(
                    value.to_lowercase().as_str(),
                    "yes" | "y" | "true" | "on"
                );
                s.kind = SK::Bool(b);
                s.text = if b { "true" } else { "false" }.to_string();
            }
            TAG_INT => {
                let (v, text) = int_text(value, self.v11);
                s.kind = SK::Int(v);
                s.text = text;
            }
            TAG_FLOAT => {
                let (v, text) = float_text(value, self.v11);
                s.kind = SK::Float(v);
                s.text = text;
            }
            TAG_TIMESTAMP => {
                s.kind = SK::Timestamp;
            }
            _ => match style {
                Some('|') => {
                    s.comment = header_comment();
                }
                Some('>') => {
                    let chars: Vec<char> = value.chars().collect();
                    let mut fold_positions = Vec::new();
                    for (i, c) in chars.iter().enumerate() {
                        if *c == '\u{7}' {
                            fold_positions.push(i - fold_positions.len());
                        }
                    }
                    s.text = value.replace('\u{7}', "");
                    s.fold_pos = fold_positions;
                    s.comment = header_comment();
                }
                _ => {}
            },
        }
        RV::Scalar(s)
    }

    fn construct(&self, node: &mut RNode) -> Result<RV, RtError> {
        match &mut node.kind {
            RKind::Alias(a) => Ok(RV::Alias(a.clone())),
            RKind::Scalar { value, style } => {
                let (value, style) = (value.clone(), *style);
                Ok(self.scalar(node, &value, style))
            }
            RKind::Seq { items, flow } => {
                let mut seq = RSeq {
                    flow: Some(*flow),
                    anchor: node.anchor.clone(),
                    tag: node.explicit_tag.clone().filter(|t| t.resolved != TAG_SEQ),
                    lc: (node.start.line, node.start.column),
                    ..Default::default()
                };
                if let Some(c) = &node.comment {
                    seq.ca_comment = Some(c[..2].to_vec());
                    if c.len() > 2 {
                        seq.ca_end = end_list(c);
                    }
                }
                for (idx, child) in items.iter_mut().enumerate() {
                    if let Some(c) = child.comment.take() {
                        key_comment_extend(seq.slots_mut(idx), &c);
                    }
                    let v = self.construct(child)?;
                    seq.items.push(v);
                    seq.item_lc.push((child.start.line, child.start.column));
                }
                Ok(RV::Seq(seq))
            }
            RKind::Map { items, flow } => {
                let mut map = RMap {
                    flow: Some(*flow),
                    anchor: node.anchor.clone(),
                    tag: node.explicit_tag.clone().filter(|t| t.resolved != TAG_MAP),
                    lc: (node.start.line, node.start.column),
                    ..Default::default()
                };
                if let Some(c) = &node.comment {
                    map.ca_comment = Some(c[..2].to_vec());
                    if c.len() > 2 {
                        map.ca_end = end_list(c);
                    }
                }
                let mut seen: HashSet<String> = HashSet::new();
                let mut seen_merge = false;
                let mut last_key: Option<String> = None;
                // `None` before the first item (the sentinel of the original)
                let mut last_value_is_null: Option<bool> = None;
                for (key_node, value_node) in items.iter_mut() {
                    if key_node.tag == TAG_MERGE {
                        // ruamel.yaml takes the merge key out of the mapping
                        // and puts it back at the same place when dumping;
                        // the comments of the key are lost
                        if seen_merge {
                            return Err(RtError::Constructor(
                                "found duplicate merge key \"<<\"".into(),
                            ));
                        }
                        seen_merge = true;
                        key_node.comment = None;
                        let key = RV::Scalar(RScalar {
                            kind: SK::Tagged,
                            ..RScalar::new_str("<<")
                        });
                        let value = self.construct(value_node)?;
                        map.items.push(Entry {
                            key,
                            value,
                            lc: None,
                        });
                        continue;
                    }
                    if key_node.tag == TAG_VALUE {
                        key_node.tag = TAG_STR.to_string();
                    }
                    let key = self.construct(key_node)?;
                    let value = self.construct(value_node)?;
                    let id = key.key_id();
                    if !seen.insert(id.clone()) {
                        return Err(RtError::Constructor(format!(
                            "found duplicate key {}",
                            key.py_repr()
                        )));
                    }
                    if let Some(kc) = key_node.comment.as_mut() {
                        if kc.len() > 4 && kc[4].is_set() {
                            let c4 = kc.remove(4);
                            if last_value_is_null == Some(true) {
                                kc[0] = c4;
                                if let Some(lk) = &last_key {
                                    value_comment_extend(map.slots_mut(lk), kc);
                                }
                            } else {
                                kc[2] = c4;
                                key_comment_extend(map.slots_mut(&id), kc);
                            }
                            key_node.comment = None;
                        }
                    }
                    if let Some(kc) = &key_node.comment {
                        key_comment_extend(map.slots_mut(&id), kc);
                    }
                    if let Some(vc) = &value_node.comment {
                        value_comment_extend(map.slots_mut(&id), vc);
                    }
                    last_value_is_null = Some(value.is_null());
                    last_key = Some(id);
                    map.items.push(Entry {
                        key,
                        value,
                        lc: Some([
                            key_node.start.line,
                            key_node.start.column,
                            value_node.start.line,
                            value_node.start.column,
                        ]),
                    });
                }
                Ok(RV::Map(map))
            }
        }
    }
}

// ------------------------------------------------------------- serializer

struct Ser<'a> {
    em: &'a mut Emitter,
    v11: bool,
    /// Anchors that an alias refers to.
    used: HashSet<usize>,
    counter: usize,
}

/// Number the anchored nodes in document order and find the ones that an
/// alias refers to. ruamel.yaml only writes those anchors.
fn find_used_anchors(v: &RV, counter: &mut usize, current: &mut HashMap<String, usize>, used: &mut HashSet<usize>) {
    let anchor = match v {
        RV::Scalar(s) => s.anchor.as_ref(),
        RV::Seq(s) => s.anchor.as_ref(),
        RV::Map(m) => m.anchor.as_ref(),
        RV::Alias(a) => {
            if let Some(id) = current.get(a) {
                used.insert(*id);
            }
            return;
        }
    };
    *counter += 1;
    if let Some(a) = anchor {
        current.insert(a.clone(), *counter);
    }
    match v {
        RV::Seq(s) => {
            for i in &s.items {
                find_used_anchors(i, counter, current, used);
            }
        }
        RV::Map(m) => {
            for e in &m.items {
                find_used_anchors(&e.key, counter, current, used);
                find_used_anchors(&e.value, counter, current, used);
            }
        }
        _ => {}
    }
}

fn etag(tag: &Option<RTag>, default: &str) -> ETag {
    match tag {
        Some(t) => ETag {
            handle: t.handle.clone(),
            suffix: t.suffix.clone(),
            full: t.resolved.clone(),
        },
        None => ETag::std(default),
    }
}

/// `RoundTripRepresenter.merge_comments` for an item of a sequence.
fn merge_comments(own: Option<Comment>, item: Option<&Slots>) -> Option<Comment> {
    let Some(item) = item else { return own };
    let mut comments: Comment = item.to_vec();
    if let Some(nc) = own {
        for (idx, c) in comments.iter_mut().enumerate() {
            if idx >= nc.len() {
                continue;
            }
            // an empty list is "not None" in the original
            if !matches!(nc[idx], CSlot::Empty) {
                *c = nc[idx].clone();
            }
        }
    }
    Some(comments)
}

impl<'a> Ser<'a> {
    fn anchor(&mut self, a: &Option<String>) -> Option<String> {
        self.counter += 1;
        if self.used.contains(&self.counter) {
            a.clone()
        } else {
            None
        }
    }

    /// The comment of the node itself, as the representer builds it.
    fn own_comment(v: &RV) -> Option<Comment> {
        match v {
            RV::Scalar(s) => match (&s.style, &s.comment) {
                (Some('|'), Some(c)) | (Some('>'), Some(c)) => Some(vec![
                    CSlot::Empty,
                    CSlot::Many(vec![CommentTok {
                        value: c.clone(),
                        line: 0,
                        column: 0,
                        id: 0,
                    }]),
                ]),
                _ => None,
            },
            RV::Seq(s) => s.ca_comment.as_ref().map(|c| {
                let mut c = c.clone();
                c.push(CSlot::Many(s.ca_end.clone()));
                c
            }),
            RV::Map(m) => m.ca_comment.as_ref().map(|c| {
                let mut c = c.clone();
                c.push(CSlot::Many(m.ca_end.clone()));
                c
            }),
            RV::Alias(_) => None,
        }
    }

    fn node(&mut self, v: &RV, comment: Option<Comment>) {
        match v {
            RV::Alias(a) => self.em.emit(EEv {
                kind: EK::Alias { anchor: a.clone() },
                comment: None,
            }),
            RV::Scalar(s) => {
                let anchor = self.anchor(&s.anchor);
                let (tag, value) = match &s.kind {
                    SK::Str => {
                        let mut value = s.text.clone();
                        if s.style == Some('>') {
                            // RoundTripRepresenter.represent_folded_scalarstring
                            let mut chars: Vec<char> = value.chars().collect();
                            for &fp in s.fold_pos.iter().rev() {
                                if fp < chars.len()
                                    && chars[fp] == ' '
                                    && fp > 0
                                    && !chars[fp - 1].is_whitespace()
                                    && fp + 1 < chars.len()
                                    && !chars[fp + 1].is_whitespace()
                                {
                                    chars.insert(fp, '\u{7}');
                                }
                            }
                            value = chars.into_iter().collect();
                        }
                        (ETag::std(TAG_STR), value)
                    }
                    SK::Null => (ETag::std(TAG_NULL), String::new()),
                    SK::Bool(_) => (ETag::std(TAG_BOOL), s.text.clone()),
                    SK::Int(_) => (ETag::std(TAG_INT), s.text.clone()),
                    SK::Float(_) => (ETag::std(TAG_FLOAT), s.text.clone()),
                    SK::Timestamp => (ETag::std(TAG_TIMESTAMP), s.text.clone()),
                    SK::Tagged => match &s.tag {
                        Some(t) => (etag(&s.tag, &t.resolved), s.text.clone()),
                        None => (ETag::std(TAG_MERGE), s.text.clone()),
                    },
                };
                let detected = resolve_plain(&value, self.v11);
                let implicit = if s.kind == SK::Tagged && s.tag.is_some() {
                    // `represent_tagged_scalar` gives a tag that matches no
                    // resolver, so it is always written
                    (false, false, false)
                } else {
                    (
                        tag.full == detected,
                        tag.full == TAG_STR,
                        tag.full.starts_with("tag:yaml.org,2002:"),
                    )
                };
                self.em.emit(EEv {
                    kind: EK::Scalar {
                        anchor,
                        tag,
                        implicit,
                        value,
                        style: s.style,
                    },
                    comment,
                });
            }
            RV::Seq(s) => {
                let anchor = self.anchor(&s.anchor);
                // `default_flow_style` is False; an empty new list is `[]`
                let flow = s.flow.unwrap_or(s.items.is_empty());
                let seq_comment = match (&comment, flow) {
                    (Some(c), true) => c[0].clone(),
                    _ => CSlot::Empty,
                };
                let end_comment = match &comment {
                    Some(c) if c.len() > 2 => c[2].clone(),
                    _ => CSlot::Empty,
                };
                self.em.emit(EEv {
                    kind: EK::SeqStart {
                        anchor,
                        tag: etag(&s.tag, TAG_SEQ),
                        implicit: s.tag.is_none(),
                        flow,
                    },
                    comment,
                });
                for (idx, item) in s.items.iter().enumerate() {
                    let c = merge_comments(Self::own_comment(item), s.slots(idx));
                    self.node(item, c);
                }
                self.em.emit(EEv {
                    kind: EK::SeqEnd,
                    comment: Some(vec![seq_comment, end_comment]),
                });
            }
            RV::Map(m) => {
                let anchor = self.anchor(&m.anchor);
                let flow = m.flow.unwrap_or(m.items.is_empty());
                let map_comment = match (&comment, flow) {
                    (Some(c), true) => c[0].clone(),
                    _ => CSlot::Empty,
                };
                let end_comment = match &comment {
                    Some(c) if c.len() > 2 => c[2].clone(),
                    _ => CSlot::Empty,
                };
                self.em.emit(EEv {
                    kind: EK::MapStart {
                        anchor,
                        tag: etag(&m.tag, TAG_MAP),
                        implicit: m.tag.is_none(),
                        flow,
                        nr_items: m.items.len(),
                    },
                    comment,
                });
                for e in &m.items {
                    let item_comment = m.slots(&e.key.key_id());
                    let mut key_comment = Self::own_comment(&e.key);
                    let mut value_comment = Self::own_comment(&e.value);
                    if let Some(ic) = item_comment {
                        key_comment = Some(vec![ic[0].clone(), ic[1].clone()]);
                        match value_comment.as_mut() {
                            Some(nvc) => {
                                nvc[0] = ic[2].clone();
                                nvc[1] = ic[3].clone();
                            }
                            None => value_comment = Some(vec![ic[2].clone(), ic[3].clone()]),
                        }
                    }
                    self.node(&e.key, key_comment);
                    self.node(&e.value, value_comment);
                }
                self.em.emit(EEv {
                    kind: EK::MapEnd,
                    comment: Some(vec![map_comment, end_comment]),
                });
            }
        }
    }
}

// -------------------------------------------------------------- formatter

/// Settings of `FormattedYAML` (taken from the yamllint configuration).
#[derive(Debug, Clone)]
pub struct FmtConfig {
    pub explicit_start: bool,
    pub explicit_end: bool,
    pub width: i64,
    pub indent_sequences: bool,
    pub preferred_quote: char,
    pub min_spaces_inside: i64,
    pub max_spaces_inside: i64,
}

impl Default for FmtConfig {
    fn default() -> Self {
        FmtConfig {
            explicit_start: true,
            explicit_end: false,
            width: 160,
            indent_sequences: true,
            preferred_quote: '"',
            min_spaces_inside: 0,
            max_spaces_inside: 1,
        }
    }
}

/// A loaded document with what the formatter needs to write it back.
pub struct Document {
    pub data: RV,
    pub preamble_comment: Option<String>,
}

pub struct FormattedYaml {
    pub config: FmtConfig,
    /// YAML 1.1 (files owned by Ansible) or 1.2.
    pub v11: bool,
    pub fix_comment_spaces: bool,
}

static WS_ONLY_LINES: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"(?m)^ +$").unwrap());

/// `str.splitlines(keepends=True)`
fn splitlines_keepends(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        let is_break = match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    cur.push(chars.next().unwrap());
                }
                true
            }
            '\n' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => true,
            _ => false,
        };
        if is_break {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn py_lstrip(s: &str) -> &str {
    s.trim_start_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn py_rstrip(s: &str) -> &str {
    s.trim_end_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

impl FormattedYaml {
    pub fn new(config: FmtConfig, v11: bool, fix_comment_spaces: bool) -> FormattedYaml {
        FormattedYaml {
            config,
            v11,
            fix_comment_spaces,
        }
    }

    /// `FormattedYAML._pre_process_yaml`
    fn pre_process(text: &str) -> (String, Option<String>) {
        let text = WS_ONLY_LINES.replace_all(text, "").into_owned();
        if !text.contains("\n---\n") && !text.contains("\n--- ") {
            return (text, None);
        }
        let mut preamble = String::new();
        for line in splitlines_keepends(&text) {
            if py_lstrip(&line).starts_with('#') || line == "\n" {
                preamble.push_str(&line);
            } else if line.starts_with("---") {
                break;
            }
        }
        let p = if preamble.is_empty() { None } else { Some(preamble) };
        (text, p)
    }

    /// `FormattedYAML.load`. `Ok(None)` stands for everything that is not a
    /// mapping or a sequence (the caller then leaves the file alone).
    pub fn load(&self, text: &str) -> Result<Option<Document>, RtError> {
        let (text, preamble_comment) = Self::pre_process(text);
        let node = Composer::new(&text, self.v11).single_node()?;
        let Some(mut node) = node else { return Ok(None) };
        let data = Ctor { v11: self.v11 }.construct(&mut node)?;
        if !data.is_collection() {
            return Ok(None);
        }
        Ok(Some(Document {
            data,
            preamble_comment,
        }))
    }

    fn sequence_indent(&self) -> i64 {
        if self.config.indent_sequences {
            4
        } else {
            2
        }
    }

    fn predict_indent_length(&self, parent_path: &[PathSeg], key: &PathSeg) -> i64 {
        let seq_indent = self.sequence_indent();
        let dash_offset = seq_indent - 2;
        let mut indent = 0;
        for p in parent_path {
            match p {
                PathSeg::Idx if indent == 0 => indent += dash_offset,
                PathSeg::Idx => indent += seq_indent,
                PathSeg::Key(_) => indent += 2,
                PathSeg::Other => {}
            }
        }
        match key {
            PathSeg::Idx if indent == 0 => indent += dash_offset,
            PathSeg::Idx => indent += seq_indent,
            PathSeg::Key(k) => indent += k.chars().count() as i64 + 2,
            PathSeg::Other => {}
        }
        indent
    }

    /// `FormattedYAML._prevent_wrapping_flow_style`
    fn prevent_wrapping_flow_style(&self, v: &mut RV, path: &mut Vec<PathSeg>, width: i64) {
        let check = |this: &Self, value: &mut RV, key: &PathSeg, path: &[PathSeg]| {
            let flow = match value {
                RV::Seq(s) => s.flow == Some(true),
                RV::Map(m) => m.flow == Some(true),
                _ => false,
            };
            if flow {
                let predicted_indent = this.predict_indent_length(path, key);
                let predicted_width = value.py_repr().chars().count() as i64;
                if predicted_indent + predicted_width > width {
                    match value {
                        RV::Seq(s) => s.flow = Some(false),
                        RV::Map(m) => m.flow = Some(false),
                        _ => {}
                    }
                }
            }
        };
        match v {
            RV::Map(m) => {
                for e in m.items.iter_mut() {
                    let seg = match &e.key {
                        RV::Scalar(s) if s.kind == SK::Str => PathSeg::Key(s.text.clone()),
                        RV::Scalar(s) if matches!(s.kind, SK::Int(_) | SK::Bool(_)) => PathSeg::Idx,
                        _ => PathSeg::Other,
                    };
                    check(self, &mut e.value, &seg, path);
                    if e.value.is_collection() {
                        path.push(seg);
                        self.prevent_wrapping_flow_style(&mut e.value, path, width);
                        path.pop();
                    }
                }
            }
            RV::Seq(s) => {
                for item in s.items.iter_mut() {
                    check(self, item, &PathSeg::Idx, path);
                    if item.is_collection() {
                        path.push(PathSeg::Idx);
                        self.prevent_wrapping_flow_style(item, path, width);
                        path.pop();
                    }
                }
            }
            _ => {}
        }
    }

    /// `FormattedYAML.dumps`. `width` overrides the configured width.
    pub fn dumps(&self, doc: &mut Document, width: Option<i64>) -> String {
        let width = width.unwrap_or(self.config.width);
        self.prevent_wrapping_flow_style(&mut doc.data, &mut Vec::new(), width);
        let seq_indent = self.sequence_indent();
        let mut em = Emitter::new(EmitOpts {
            width,
            map_indent: 2,
            sequence_indent: seq_indent,
            sequence_dash_offset: seq_indent - 2,
            preferred_quote: self.config.preferred_quote,
            min_spaces_inside: self.config.min_spaces_inside,
            max_spaces_inside: self.config.max_spaces_inside,
            fix_comment_spaces: self.fix_comment_spaces,
            v11: self.v11,
        });
        if let Some(p) = &doc.preamble_comment {
            em.out.push_str(p);
        }
        let mut used = HashSet::new();
        find_used_anchors(&doc.data, &mut 0, &mut HashMap::new(), &mut used);
        em.emit(EEv {
            kind: EK::StreamStart,
            comment: None,
        });
        em.emit(EEv {
            kind: EK::DocStart {
                explicit: self.config.explicit_start,
                version: if self.v11 { Some((1, 1)) } else { None },
            },
            comment: None,
        });
        {
            let mut ser = Ser {
                em: &mut em,
                v11: self.v11,
                used,
                counter: 0,
            };
            let c = Ser::own_comment(&doc.data);
            ser.node(&doc.data, c);
        }
        em.emit(EEv {
            kind: EK::DocEnd {
                explicit: self.config.explicit_end,
            },
            comment: None,
        });
        em.emit(EEv {
            kind: EK::StreamEnd,
            comment: None,
        });
        Self::post_process(&em.out, !self.config.explicit_start)
    }

    /// `FormattedYAML._post_process_yaml`
    fn post_process(text: &str, strip_explicit_start: bool) -> String {
        let mut text = text.to_string();
        if strip_explicit_start && text.starts_with("---") {
            text = match text.split_once('\n') {
                Some((_, rest)) => rest.to_string(),
                None => String::new(),
            };
        }
        let mut text = text.trim_end_matches('\n').to_string();
        text.push('\n');
        let mut lines = splitlines_keepends(&text);
        let mut full_line_comments: Vec<(usize, String)> = Vec::new();
        for i in 0..lines.len() {
            let line = lines[i].clone();
            let stripped = py_lstrip(&line);
            if stripped.is_empty() {
                continue;
            }
            let mut space_length = line.chars().count() - stripped.chars().count();
            if stripped.starts_with('#') {
                if i > 0 && full_line_comments.is_empty() && space_length > 0 {
                    let prev = &lines[i - 1];
                    let prev_space_length = prev.chars().count() - py_lstrip(prev).chars().count();
                    if prev_space_length == space_length {
                        continue;
                    }
                }
                full_line_comments.push((i, stripped.to_string()));
            } else if !full_line_comments.is_empty() {
                if i > 0 && py_lstrip(&lines[i - 1]).is_empty() {
                    // lines[i - 2] wraps around to the last line when i is 1
                    let prev = if i >= 2 {
                        lines[i - 2].clone()
                    } else {
                        lines[lines.len() - 1].clone()
                    };
                    space_length = prev.chars().count() - py_lstrip(&prev).chars().count();
                }
                let spaces = " ".repeat(space_length);
                for (index, comment) in full_line_comments.drain(..) {
                    lines[index] = format!("{spaces}{comment}");
                }
            }
            // `line.rpartition(" ")[2] == "\n"`: the line ends with " \n"
            if line.ends_with(" \n") {
                lines[i] = format!("{}\n", py_rstrip(&line));
            }
            let cleaned = line.trim_matches(|c: char| c.is_whitespace());
            if !cleaned.starts_with('#') && cleaned.ends_with('-') {
                lines[i] = format!("{}\n", py_rstrip(&line));
            }
        }
        lines
            .iter()
            .map(|l| l.replace("\u{ff03}#\u{fe5f}", "#"))
            .collect()
    }
}

#[derive(Debug, Clone)]
enum PathSeg {
    Key(String),
    Idx,
    Other,
}
