//! Round-trip emitter.
//!
//! A port of the ruamel.yaml `RoundTripEmitter` together with the
//! `FormattedEmitter` customizations of ansible-lint. The state machine,
//! the column bookkeeping and the comment handling follow the original
//! closely, because the output has to be identical byte for byte.

use super::scanner::{CSlot, Comment, CommentTok};
use once_cell::sync::Lazy;
use std::collections::{HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq)]
pub struct ETag {
    /// `!` or `!!` when the tag was written with a handle.
    pub handle: Option<String>,
    pub suffix: String,
    /// The full tag.
    pub full: String,
}

impl ETag {
    pub fn std(full: &str) -> ETag {
        ETag {
            handle: None,
            suffix: full.to_string(),
            full: full.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum EK {
    StreamStart,
    StreamEnd,
    DocStart {
        explicit: bool,
        version: Option<(u32, u32)>,
    },
    DocEnd {
        explicit: bool,
    },
    Alias {
        anchor: String,
    },
    Scalar {
        anchor: Option<String>,
        tag: ETag,
        implicit: (bool, bool, bool),
        value: String,
        style: Option<char>,
    },
    SeqStart {
        anchor: Option<String>,
        tag: ETag,
        implicit: bool,
        flow: bool,
    },
    SeqEnd,
    MapStart {
        anchor: Option<String>,
        tag: ETag,
        implicit: bool,
        flow: bool,
        nr_items: usize,
    },
    MapEnd,
}

#[derive(Debug, Clone)]
pub struct EEv {
    pub kind: EK,
    pub comment: Option<Comment>,
}

#[derive(Debug, Clone)]
pub struct EmitOpts {
    pub width: i64,
    pub map_indent: i64,
    pub sequence_indent: i64,
    pub sequence_dash_offset: i64,
    pub preferred_quote: char,
    pub min_spaces_inside: i64,
    pub max_spaces_inside: i64,
    pub fix_comment_spaces: bool,
    pub v11: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum St {
    StreamStart,
    FirstDocStart,
    DocStart,
    DocRoot,
    DocEnd,
    Nothing,
    FirstFlowSeqItem,
    FlowSeqItem,
    FirstFlowMapKey,
    FlowMapKey,
    FlowMapSimpleValue,
    FlowMapValue,
    FirstBlockSeqItem,
    BlockSeqItem,
    FirstBlockMapKey,
    BlockMapKey,
    BlockMapSimpleValue,
    BlockMapValue,
}

#[derive(Debug, Clone)]
struct Analysis {
    scalar: Vec<char>,
    empty: bool,
    multiline: bool,
    allow_flow_plain: bool,
    allow_block_plain: bool,
    allow_single_quoted: bool,
    allow_double_quoted: bool,
    allow_block: bool,
}

/// The chosen scalar style. `Plain` is the empty string of the original
/// and `Unset` is its `None` result.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Style {
    Unset,
    Plain,
    Ch(char),
}

const BREAK_CHARS: &str = "\n\u{85}\u{2028}\u{2029}";
const WS_Z: &str = "\0 \t\r\n\u{85}\u{2028}\u{2029}";

static RE_REPEAT_BLANK: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"\n{3,}").unwrap());

pub struct Emitter {
    pub out: String,
    o: EmitOpts,
    states: Vec<St>,
    state: St,
    events: VecDeque<EEv>,
    event: Option<EEv>,
    indents: Vec<(Option<i64>, Option<bool>)>,
    indent: Option<i64>,
    flow_context: Vec<&'static str>,
    root_context: bool,
    sequence_context: bool,
    mapping_context: bool,
    simple_key_context: bool,
    column: i64,
    whitespace: bool,
    indention: bool,
    no_newline: bool,
    open_ended: bool,
    best_width: i64,
    analysis: Option<Analysis>,
    style: Option<Style>,
    // FormattedEmitter
    root_is_sequence: bool,
    in_empty_flow_map: bool,
    flow_collection_styles: Vec<bool>,
    previous_event_ended_flow_collection: bool,
    pending_flow_collection_separator: bool,
    pre_done: HashSet<u64>,
}

fn sp(n: i64) -> String {
    if n > 0 {
        " ".repeat(n as usize)
    } else {
        String::new()
    }
}

fn slot_truthy(c: &Option<Comment>, idx: usize) -> bool {
    c.as_ref()
        .and_then(|c| c.get(idx))
        .map(|s| s.is_set())
        .unwrap_or(false)
}

impl Emitter {
    pub fn new(o: EmitOpts) -> Emitter {
        // `best_sequence_indent` is 2 when the width is checked
        let best_width = if o.width > 4 { o.width } else { 80 };
        Emitter {
            out: String::new(),
            o,
            states: Vec::new(),
            state: St::StreamStart,
            events: VecDeque::new(),
            event: None,
            indents: Vec::new(),
            indent: None,
            flow_context: Vec::new(),
            root_context: false,
            sequence_context: false,
            mapping_context: false,
            simple_key_context: false,
            column: 0,
            whitespace: true,
            indention: true,
            no_newline: false,
            open_ended: false,
            best_width,
            analysis: None,
            style: None,
            root_is_sequence: false,
            in_empty_flow_map: false,
            flow_collection_styles: Vec::new(),
            previous_event_ended_flow_collection: false,
            pending_flow_collection_separator: false,
            pre_done: HashSet::new(),
        }
    }

    // ---- properties of FormattedEmitter

    fn is_root_level_sequence(&self) -> bool {
        self.column < 2 && self.root_is_sequence
    }

    fn best_sequence_indent(&self) -> i64 {
        if self.is_root_level_sequence() {
            2
        } else {
            self.o.sequence_indent
        }
    }

    fn sequence_dash_offset(&self) -> i64 {
        if self.is_root_level_sequence() {
            0
        } else {
            self.o.sequence_dash_offset
        }
    }

    fn flow_level(&self) -> usize {
        self.flow_context.len()
    }

    fn last_seq(&self) -> bool {
        let n = self.indents.len();
        n >= 2 && self.indents[n - 2].1 == Some(true)
    }

    fn seq_seq(&self) -> bool {
        let n = self.indents.len();
        n >= 2 && self.indents[n - 2].1 == Some(true) && self.indents[n - 1].1 == Some(true)
    }

    fn seq_flow_align(&self, seq_indent: i64, column: i64, pre_comment: bool) -> i64 {
        let n = self.indents.len();
        if (n < 2 || self.indents[n - 1].1 != Some(true)) && (n == 0 || !pre_comment) {
            return 0;
        }
        let base = self.indents[n - 1].0.unwrap_or(0);
        if pre_comment {
            base + seq_indent
        } else {
            base + seq_indent - column - 1
        }
    }

    // ---- event queue

    pub fn emit(&mut self, ev: EEv) {
        let mut ended_flow_collection = false;
        match &ev.kind {
            EK::SeqStart { flow, .. } | EK::MapStart { flow, .. } => {
                self.flow_collection_styles.push(*flow);
            }
            EK::SeqEnd | EK::MapEnd => {
                ended_flow_collection = self.flow_collection_styles.pop().unwrap_or(false);
            }
            _ => {}
        }
        if ended_flow_collection {
            self.pending_flow_collection_separator = true;
        }
        if matches!(
            ev.kind,
            EK::Scalar { .. } | EK::SeqStart { .. } | EK::MapStart { .. }
        ) {
            self.previous_event_ended_flow_collection = self.pending_flow_collection_separator;
            self.pending_flow_collection_separator = false;
        }
        self.events.push_back(ev);
        while !self.need_more_events() {
            self.event = self.events.pop_front();
            self.run_state();
            self.event = None;
        }
    }

    fn need_more_events(&self) -> bool {
        let Some(first) = self.events.front() else {
            return true;
        };
        match first.kind {
            EK::DocStart { .. } => self.need_events(1),
            EK::SeqStart { .. } => self.need_events(2),
            EK::MapStart { .. } => self.need_events(3),
            _ => false,
        }
    }

    fn need_events(&self, count: usize) -> bool {
        let mut level: i64 = 0;
        for e in self.events.iter().skip(1) {
            match e.kind {
                EK::DocStart { .. } | EK::SeqStart { .. } | EK::MapStart { .. } => level += 1,
                EK::DocEnd { .. } | EK::SeqEnd | EK::MapEnd => level -= 1,
                EK::StreamEnd => level = -1,
                _ => {}
            }
            if level < 0 {
                return false;
            }
        }
        self.events.len() < count + 1
    }

    fn ev(&self) -> &EEv {
        self.event.as_ref().expect("event")
    }

    fn increase_indent(&mut self, flow: bool, sequence: Option<bool>, indentless: bool) {
        self.indents.push((self.indent, sequence));
        match self.indent {
            None => {
                // `requested_indent` is never set
                self.indent = if flow { None } else { Some(0) };
            }
            Some(i) => {
                if !indentless {
                    let add = if self.last_seq() {
                        self.best_sequence_indent()
                    } else {
                        self.o.map_indent
                    };
                    self.indent = Some(i + add);
                }
            }
        }
        // FormattedEmitter
        if self.last_seq() {
            let has_anchor = match &self.ev().kind {
                EK::Scalar { anchor, .. }
                | EK::SeqStart { anchor, .. }
                | EK::MapStart { anchor, .. } => anchor.is_some(),
                EK::Alias { .. } => true,
                _ => false,
            };
            if has_anchor {
                if self.root_is_sequence && self.indents.len() == 2 {
                    self.indent = Some(self.best_sequence_indent() - self.sequence_dash_offset());
                }
            } else {
                self.indent = Some(self.column + 1);
            }
        }
    }

    fn pop_indent(&mut self) {
        self.indent = self.indents.pop().map(|v| v.0).unwrap_or(None);
    }

    fn pop_state(&mut self) {
        self.state = self.states.pop().unwrap_or(St::Nothing);
    }

    fn run_state(&mut self) {
        match self.state {
            St::StreamStart => self.state = St::FirstDocStart,
            St::FirstDocStart => self.expect_document_start(true),
            St::DocStart => self.expect_document_start(false),
            St::DocEnd => {
                self.write_indent();
                if let EK::DocEnd { explicit: true } = self.ev().kind {
                    self.write_indicator("...", true, false, false);
                    self.write_indent();
                }
                self.state = St::DocStart;
            }
            St::DocRoot => {
                self.root_is_sequence = matches!(self.ev().kind, EK::SeqStart { .. });
                self.states.push(St::DocEnd);
                self.expect_node(true, false, false, false);
            }
            St::Nothing => {}
            St::FirstFlowSeqItem => self.expect_flow_sequence_item(true),
            St::FlowSeqItem => self.expect_flow_sequence_item(false),
            St::FirstFlowMapKey => self.expect_flow_mapping_key(true),
            St::FlowMapKey => self.expect_flow_mapping_key(false),
            St::FlowMapSimpleValue => {
                self.write_indicator(":", false, false, false);
                self.states.push(St::FlowMapKey);
                self.expect_node(false, false, true, false);
            }
            St::FlowMapValue => {
                if self.column > self.best_width {
                    self.write_indent();
                }
                self.write_indicator(":", true, false, false);
                self.states.push(St::FlowMapKey);
                self.expect_node(false, false, true, false);
            }
            St::FirstBlockSeqItem => self.expect_block_sequence_item(true),
            St::BlockSeqItem => self.expect_block_sequence_item(false),
            St::FirstBlockMapKey => self.expect_block_mapping_key(true),
            St::BlockMapKey => self.expect_block_mapping_key(false),
            St::BlockMapSimpleValue => {
                self.write_indicator(":", false, false, false);
                self.states.push(St::BlockMapKey);
                self.expect_node(false, false, true, false);
            }
            St::BlockMapValue => {
                self.write_indent();
                self.write_indicator(":", true, false, true);
                self.states.push(St::BlockMapKey);
                self.expect_node(false, false, true, false);
            }
        }
    }

    fn expect_document_start(&mut self, first: bool) {
        match self.ev().kind.clone() {
            EK::DocStart { explicit, version } => {
                if version.is_some() && self.open_ended {
                    self.write_indicator("...", true, false, false);
                    self.write_indent();
                }
                if let Some((major, minor)) = version {
                    // FormattedEmitter does not write '%YAML 1.1'
                    if (major, minor) != (1, 1) {
                        self.out.push_str(&format!("%YAML {major}.{minor}"));
                        self.write_line_break(None);
                    }
                }
                let implicit =
                    first && !explicit && version.is_none() && !self.check_empty_document();
                if !implicit {
                    self.write_indent();
                    self.write_indicator("---", true, false, false);
                }
                self.state = St::DocRoot;
            }
            EK::StreamEnd => {
                if self.open_ended {
                    self.write_indicator("...", true, false, false);
                    self.write_indent();
                }
                self.state = St::Nothing;
            }
            _ => {}
        }
    }

    fn expect_node(&mut self, root: bool, sequence: bool, mapping: bool, simple_key: bool) {
        self.root_context = root;
        self.sequence_context = sequence;
        let mut force_flow_indent = false;
        self.mapping_context = mapping;
        self.simple_key_context = simple_key;
        let kind = self.ev().kind.clone();
        match kind {
            EK::Alias { anchor } => {
                self.write_indicator(&format!("*{anchor}"), true, false, false);
                self.no_newline = false;
                self.pop_state();
            }
            EK::Scalar { .. } => {
                if self.process_anchor() && self.sequence_context {
                    self.sequence_context = false;
                }
                self.process_tag();
                self.increase_indent(true, None, false);
                self.process_scalar();
                self.pop_indent();
                self.pop_state();
            }
            EK::SeqStart { flow, .. } => {
                self.process_anchor();
                self.process_tag();
                let i2 = self.indention;
                if self.ev().comment.is_some() {
                    if !flow && self.write_post_comment() {
                        self.indention = false;
                        self.no_newline = true;
                    }
                    let column = self.column;
                    if self.write_pre_comment() {
                        if flow {
                            force_flow_indent =
                                self.indents.last().map(|v| v.1 != Some(true)).unwrap_or(true);
                        }
                        self.indention = i2;
                        self.no_newline = !self.indention;
                    }
                    if flow {
                        self.column = column;
                    }
                }
                if self.flow_level() > 0 || flow || self.check_empty_sequence() {
                    self.expect_flow_sequence(force_flow_indent);
                } else {
                    self.expect_block_sequence();
                }
                if self.seq_seq() {
                    self.indention = true;
                    self.no_newline = false;
                }
            }
            EK::MapStart { flow, nr_items, .. } => {
                self.process_anchor();
                self.process_tag();
                if !flow && self.ev().comment.is_some() {
                    self.write_post_comment();
                }
                if slot_truthy(&self.ev().comment, 1) {
                    self.write_pre_comment();
                    if flow && !self.indents.is_empty() {
                        force_flow_indent =
                            self.indents.last().map(|v| v.1 != Some(true)).unwrap_or(true);
                    }
                }
                if self.flow_level() > 0 || flow || self.check_empty_mapping() {
                    self.expect_flow_mapping(nr_items == 1, force_flow_indent);
                } else {
                    self.expect_block_mapping();
                }
            }
            _ => {}
        }
    }

    fn expect_flow_sequence(&mut self, force_flow_indent: bool) {
        if force_flow_indent {
            self.increase_indent(true, Some(true), false);
        }
        let ind = self.seq_flow_align(self.best_sequence_indent(), self.column, force_flow_indent);
        self.write_indicator(&format!("{}[", sp(ind)), true, true, false);
        if !force_flow_indent {
            self.increase_indent(true, Some(true), false);
        }
        self.flow_context.push("[");
        self.state = St::FirstFlowSeqItem;
    }

    fn expect_flow_sequence_item(&mut self, first: bool) {
        if matches!(self.ev().kind, EK::SeqEnd) {
            self.pop_indent();
            self.flow_context.pop();
            self.write_indicator("]", false, false, false);
            if slot_truthy(&self.ev().comment, 0) {
                self.write_post_comment();
            } else if first {
                if self.flow_level() == 0 {
                    self.write_line_break(None);
                }
            } else {
                self.no_newline = false;
            }
            self.pop_state();
        } else {
            if !first {
                self.write_indicator(",", false, false, false);
            }
            if self.column > self.best_width {
                self.write_indent();
            }
            self.states.push(St::FlowSeqItem);
            self.expect_node(false, true, false, false);
        }
    }

    fn expect_flow_mapping(&mut self, single: bool, force_flow_indent: bool) {
        if force_flow_indent {
            self.increase_indent(true, Some(false), false);
        }
        let ind = self.seq_flow_align(self.best_sequence_indent(), self.column, force_flow_indent);
        let mut map_init = "{";
        if single && self.flow_level() > 0 && self.flow_context.last() == Some(&"[") {
            map_init = "";
        }
        self.write_indicator(&format!("{}{}", sp(ind), map_init), true, true, false);
        self.flow_context.push(map_init);
        if !force_flow_indent {
            self.increase_indent(true, Some(false), false);
        }
        self.state = St::FirstFlowMapKey;
    }

    fn expect_flow_mapping_key(&mut self, first: bool) {
        if matches!(self.ev().kind, EK::MapEnd) {
            self.pop_indent();
            let popped = self.flow_context.pop().unwrap_or("{");
            if first || !popped.is_empty() {
                self.write_indicator("}", false, false, false);
            }
            if slot_truthy(&self.ev().comment, 0) {
                self.write_post_comment();
            } else if first {
                if self.flow_level() == 0 {
                    self.write_line_break(None);
                }
            } else {
                self.no_newline = false;
            }
            self.pop_state();
        } else {
            if !first {
                self.write_indicator(",", false, false, false);
            }
            if self.column > self.best_width {
                self.write_indent();
            }
            if self.check_simple_key() {
                self.states.push(St::FlowMapSimpleValue);
                self.expect_node(false, false, true, true);
            } else {
                self.write_indicator("?", true, false, false);
                self.states.push(St::FlowMapValue);
                self.expect_node(false, false, true, false);
            }
        }
    }

    fn expect_block_sequence(&mut self) {
        let indentless = if self.mapping_context {
            !self.indention
        } else {
            false
        };
        self.increase_indent(false, Some(true), indentless);
        self.state = St::FirstBlockSeqItem;
    }

    fn expect_block_sequence_item(&mut self, first: bool) {
        if !first && matches!(self.ev().kind, EK::SeqEnd) {
            if slot_truthy(&self.ev().comment, 1) {
                self.write_pre_comment();
            }
            self.pop_indent();
            self.pop_state();
            self.no_newline = false;
        } else {
            if slot_truthy(&self.ev().comment, 1) {
                self.write_pre_comment();
            }
            let nonl = if self.column == 0 { self.no_newline } else { false };
            self.write_indent();
            let ind = self.sequence_dash_offset();
            self.write_indicator(&format!("{}-", sp(ind)), true, false, true);
            if nonl || self.sequence_dash_offset() + 2 > self.best_sequence_indent() {
                self.no_newline = true;
            }
            self.states.push(St::BlockSeqItem);
            self.expect_node(false, true, false, false);
        }
    }

    fn expect_block_mapping(&mut self) {
        // compact_seq_map is set, so no line break here
        self.increase_indent(false, Some(false), false);
        self.state = St::FirstBlockMapKey;
    }

    fn expect_block_mapping_key(&mut self, first: bool) {
        if !first && matches!(self.ev().kind, EK::MapEnd) {
            if slot_truthy(&self.ev().comment, 1) {
                self.write_pre_comment();
            }
            self.pop_indent();
            self.pop_state();
        } else {
            if slot_truthy(&self.ev().comment, 1) {
                self.write_pre_comment();
            }
            self.write_indent();
            if self.check_simple_key() {
                self.states.push(St::BlockMapSimpleValue);
                let is_alias = matches!(self.ev().kind, EK::Alias { .. });
                self.expect_node(false, false, true, true);
                if is_alias {
                    self.out.push(' ');
                }
            } else {
                self.write_indicator("?", true, false, true);
                self.states.push(St::BlockMapValue);
                self.expect_node(false, false, true, false);
            }
        }
    }

    fn check_empty_sequence(&self) -> bool {
        matches!(self.ev().kind, EK::SeqStart { .. })
            && matches!(self.events.front().map(|e| &e.kind), Some(EK::SeqEnd))
    }

    fn check_empty_mapping(&self) -> bool {
        matches!(self.event.as_ref().map(|e| &e.kind), Some(EK::MapStart { .. }))
            && matches!(self.events.front().map(|e| &e.kind), Some(EK::MapEnd))
    }

    fn check_empty_document(&self) -> bool {
        // never true: scalars always carry a tag here
        false
    }

    fn check_simple_key(&mut self) -> bool {
        let mut length = 0usize;
        let kind = self.ev().kind.clone();
        match &kind {
            EK::Scalar { anchor, .. } | EK::SeqStart { anchor, .. } | EK::MapStart { anchor, .. } => {
                if let Some(a) = anchor {
                    length += a.chars().count();
                }
            }
            EK::Alias { anchor } => length += anchor.chars().count(),
            _ => {}
        }
        match &kind {
            EK::Scalar { tag, .. } | EK::SeqStart { tag, .. } | EK::MapStart { tag, .. } => {
                length += prepare_tag(tag).chars().count();
            }
            _ => {}
        }
        if let EK::Scalar { value, .. } = &kind {
            if self.analysis.is_none() {
                self.analysis = Some(self.analyze_scalar(value));
            }
            length += self.analysis.as_ref().unwrap().scalar.len();
        }
        length < 128
            && match &kind {
                EK::Alias { .. } => true,
                EK::SeqStart { flow, .. } => *flow || self.check_empty_sequence(),
                EK::MapStart { flow, .. } => *flow || self.check_empty_mapping(),
                EK::Scalar { .. } => {
                    let a = self.analysis.as_ref().unwrap();
                    let style_block = matches!(self.style, Some(Style::Ch(c)) if c != '\'' && c != '"');
                    !(a.empty && style_block) && !a.multiline
                }
                _ => false,
            }
    }

    fn process_anchor(&mut self) -> bool {
        let anchor = match &self.ev().kind {
            EK::Scalar { anchor, .. } | EK::SeqStart { anchor, .. } | EK::MapStart { anchor, .. } => {
                anchor.clone()
            }
            _ => None,
        };
        match anchor {
            None => false,
            Some(a) => {
                if !a.is_empty() {
                    self.write_indicator(&format!("&{a}"), true, false, false);
                    self.no_newline = false;
                }
                true
            }
        }
    }

    fn process_tag(&mut self) {
        let kind = self.ev().kind.clone();
        match kind {
            EK::Scalar { tag, implicit, .. } => {
                if self.style.is_none() {
                    self.style = Some(self.choose_scalar_style());
                    let (value_empty, is_null) = match &self.ev().kind {
                        EK::Scalar { value, tag, .. } => {
                            (value.is_empty(), tag.full == "tag:yaml.org,2002:null")
                        }
                        _ => (false, false),
                    };
                    if value_empty && self.style == Some(Style::Ch('\'')) && is_null {
                        if let Some(EEv {
                            kind: EK::Scalar { value, .. },
                            ..
                        }) = self.event.as_mut()
                        {
                            *value = "null".to_string();
                        }
                        self.analysis = None;
                        self.style = Some(self.choose_scalar_style());
                    }
                }
                // the override of `choose_scalar_style` may change the tag
                let implicit = match &self.ev().kind {
                    EK::Scalar { implicit, .. } => *implicit,
                    _ => implicit,
                };
                let plain = self.style == Some(Style::Plain);
                if (plain && implicit.0) || (!plain && implicit.1) {
                    return;
                }
                let tag = match &self.ev().kind {
                    EK::Scalar { tag, .. } => tag.clone(),
                    _ => tag,
                };
                let prepared = prepare_tag(&tag);
                if !prepared.is_empty() {
                    self.write_indicator(&prepared, true, false, false);
                    if self.sequence_context && self.flow_level() == 0 {
                        self.no_newline = true;
                    }
                }
            }
            EK::SeqStart { tag, implicit, .. } | EK::MapStart { tag, implicit, .. } => {
                if implicit {
                    return;
                }
                let prepared = prepare_tag(&tag);
                if !prepared.is_empty() {
                    self.write_indicator(&prepared, true, false, false);
                }
            }
            _ => {}
        }
    }

    /// `Emitter.choose_scalar_style`
    fn base_choose_scalar_style(&mut self) -> Style {
        let EK::Scalar {
            value,
            tag,
            implicit,
            style,
            ..
        } = self.ev().kind.clone()
        else {
            return Style::Plain;
        };
        if value.is_empty() && tag.handle.as_deref() == Some("!!") {
            return Style::Unset;
        }
        if self.analysis.is_none() {
            self.analysis = Some(self.analyze_scalar(&value));
        }
        if style == Some('"') {
            return Style::Ch('"');
        }
        let (empty, multiline, allow_flow_plain, allow_block_plain) = {
            let a = self.analysis.as_ref().unwrap();
            (a.empty, a.multiline, a.allow_flow_plain, a.allow_block_plain)
        };
        if style.is_none()
            && (implicit.0 || !implicit.2)
            && !(self.simple_key_context && (empty || multiline))
            && ((self.flow_level() > 0 && allow_flow_plain)
                || (self.flow_level() == 0 && allow_block_plain))
        {
            return Style::Plain;
        }
        self.analysis.as_mut().unwrap().allow_block = true;
        if let Some(c) = style {
            if (c == '|' || c == '>') && self.flow_level() == 0 && !self.simple_key_context {
                return Style::Ch(c);
            }
        }
        let a = self.analysis.as_ref().unwrap();
        if style.is_none() && a.allow_double_quoted && (value.contains('\'') || value.contains('\n'))
        {
            return Style::Ch('"');
        }
        if (style.is_none() || style == Some('\''))
            && a.allow_single_quoted
            && !(self.simple_key_context && a.multiline)
        {
            return Style::Ch('\'');
        }
        Style::Ch('"')
    }

    /// `FormattedEmitter.choose_scalar_style`
    fn choose_scalar_style(&mut self) -> Style {
        let style = self.base_choose_scalar_style();
        let (value, is_int_tag, implicit0) = match &self.ev().kind {
            EK::Scalar {
                value,
                tag,
                implicit,
                ..
            } => (
                value.clone(),
                tag.full == "tag:yaml.org,2002:int",
                implicit.0,
            ),
            _ => return style,
        };
        if style == Style::Plain && value.starts_with('0') && value.chars().count() > 1 {
            if value.starts_with("0x") && is_int_tag && implicit0 {
                if let Some(EEv {
                    kind: EK::Scalar { tag, .. },
                    ..
                }) = self.event.as_mut()
                {
                    *tag = ETag::std("tag:yaml.org,2002:str");
                }
                return Style::Plain;
            }
            if py_int_base8(&value) {
                if let Some(EEv {
                    kind: EK::Scalar { tag, implicit, .. },
                    ..
                }) = self.event.as_mut()
                {
                    *tag = ETag::std("tag:yaml.org,2002:str");
                    *implicit = (true, true, true);
                }
                return Style::Ch('"');
            }
        }
        if style != Style::Ch('\'') {
            return style;
        }
        if value.contains('"') {
            return Style::Ch('\'');
        }
        Style::Ch(self.o.preferred_quote)
    }

    fn process_scalar(&mut self) {
        let EK::Scalar { value, .. } = self.ev().kind.clone() else {
            return;
        };
        if self.analysis.is_none() {
            self.analysis = Some(self.analyze_scalar(&value));
        }
        if self.style.is_none() {
            self.style = Some(self.choose_scalar_style());
        }
        let split = !self.simple_key_context;
        if self.sequence_context && self.flow_level() == 0 {
            self.write_indent();
        }
        let text = self.analysis.as_ref().unwrap().scalar.clone();
        match self.style {
            Some(Style::Ch('"')) => self.write_double_quoted(&text, split),
            Some(Style::Ch('\'')) => self.write_single_quoted(&text, split),
            Some(Style::Ch(c)) if c == '>' || c == '|' => {
                // a header comment is kept as a raw string (id 0)
                let cmx = match self.ev().comment.as_ref().and_then(|c| c.get(1)) {
                    Some(CSlot::Many(v)) => match v.first() {
                        Some(t) if t.id == 0 => t.value.clone(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                if c == '>' {
                    self.write_folded(&text, &cmx);
                } else {
                    self.write_literal(&text, &cmx);
                }
                if let Some(indent) = self.indent {
                    if let Some(EEv {
                        comment: Some(cm), ..
                    }) = self.event.as_mut()
                    {
                        if let Some(CSlot::One(t)) = cm.get_mut(0) {
                            if t.column as i64 >= indent {
                                t.column = (indent - 1).max(0) as usize;
                            }
                        }
                    }
                }
            }
            _ => self.write_plain(&text, split),
        }
        self.analysis = None;
        self.style = None;
        if self.ev().comment.is_some() {
            self.write_post_comment();
        }
    }

    // ---- analysis

    fn analyze_scalar(&self, scalar: &str) -> Analysis {
        let s: Vec<char> = scalar.chars().collect();
        if s.is_empty() {
            return Analysis {
                scalar: s,
                empty: true,
                multiline: false,
                allow_flow_plain: false,
                allow_block_plain: true,
                allow_single_quoted: true,
                allow_double_quoted: true,
                allow_block: false,
            };
        }
        let mut block_indicators = false;
        let mut flow_indicators = false;
        let mut line_breaks = false;
        let mut special_characters = false;
        let mut leading_space = false;
        let mut leading_break = false;
        let mut trailing_space = false;
        let mut trailing_break = false;
        let mut break_space = false;
        let mut space_break = false;
        if scalar.starts_with("---") || scalar.starts_with("...") {
            block_indicators = true;
            flow_indicators = true;
        }
        let mut preceeded_by_whitespace = true;
        let mut followed_by_whitespace = s.len() == 1 || WS_Z.contains(s[1]);
        let mut previous_space = false;
        let mut previous_break = false;
        let n = s.len();
        let mut index = 0;
        while index < n {
            let ch = s[index];
            if index == 0 {
                if "#,[]{}&*!|>'\"%@`".contains(ch) {
                    flow_indicators = true;
                    block_indicators = true;
                }
                if ch == '?' || ch == ':' {
                    if self.o.v11 || n == 1 {
                        flow_indicators = true;
                    }
                    if followed_by_whitespace {
                        block_indicators = true;
                    }
                }
                if ch == '-' && followed_by_whitespace {
                    flow_indicators = true;
                    block_indicators = true;
                }
            } else {
                if ",[]{}".contains(ch) {
                    flow_indicators = true;
                }
                if ch == '?' && self.o.v11 {
                    flow_indicators = true;
                }
                if ch == ':' && followed_by_whitespace {
                    flow_indicators = true;
                    block_indicators = true;
                }
                if ch == '#' && preceeded_by_whitespace {
                    flow_indicators = true;
                    block_indicators = true;
                }
            }
            if BREAK_CHARS.contains(ch) {
                line_breaks = true;
            }
            if !(ch == '\n' || (' '..='~').contains(&ch)) {
                let printable = (ch == '\u{85}'
                    || ('\u{A0}'..='\u{D7FF}').contains(&ch)
                    || ('\u{E000}'..='\u{FFFD}').contains(&ch)
                    || ch >= '\u{10000}')
                    && ch != '\u{FEFF}';
                if !printable {
                    special_characters = true;
                }
            }
            if ch == ' ' {
                if index == 0 {
                    leading_space = true;
                }
                if index == n - 1 {
                    trailing_space = true;
                }
                if previous_break {
                    break_space = true;
                }
                previous_space = true;
                previous_break = false;
            } else if BREAK_CHARS.contains(ch) {
                if index == 0 {
                    leading_break = true;
                }
                if index == n - 1 {
                    trailing_break = true;
                }
                if previous_space {
                    space_break = true;
                }
                previous_space = false;
                previous_break = true;
            } else {
                previous_space = false;
                previous_break = false;
            }
            index += 1;
            preceeded_by_whitespace = WS_Z.contains(ch);
            followed_by_whitespace = index + 1 >= n || WS_Z.contains(s[index + 1]);
        }
        let mut allow_flow_plain = true;
        let mut allow_block_plain = true;
        let mut allow_single_quoted = true;
        let allow_double_quoted = true;
        let mut allow_block = true;
        if leading_space || leading_break || trailing_space || trailing_break {
            allow_flow_plain = false;
            allow_block_plain = false;
        }
        if trailing_space {
            allow_block = false;
        }
        if break_space {
            allow_flow_plain = false;
            allow_block_plain = false;
            allow_single_quoted = false;
        }
        if special_characters {
            allow_flow_plain = false;
            allow_block_plain = false;
            allow_single_quoted = false;
            allow_block = false;
        } else if space_break {
            allow_flow_plain = false;
            allow_block_plain = false;
            allow_single_quoted = false;
            allow_block = false;
        }
        if line_breaks {
            allow_flow_plain = false;
            allow_block_plain = false;
        }
        if flow_indicators {
            allow_flow_plain = false;
        }
        if block_indicators {
            allow_block_plain = false;
        }
        // FormattedEmitter: protect "#" from the full-line-comment pass
        let mut protected = Vec::with_capacity(s.len());
        for c in &s {
            if *c == '#' {
                protected.push('\u{ff03}');
                protected.push('#');
                protected.push('\u{fe5f}');
            } else {
                protected.push(*c);
            }
        }
        Analysis {
            scalar: protected,
            empty: false,
            multiline: line_breaks,
            allow_flow_plain,
            allow_block_plain,
            allow_single_quoted,
            allow_double_quoted,
            allow_block,
        }
    }

    // ---- writers

    fn write_raw(&mut self, data: &[char]) {
        self.column += data.len() as i64;
        self.out.extend(data.iter());
    }

    fn write_indicator(
        &mut self,
        indicator: &str,
        need_whitespace: bool,
        whitespace: bool,
        indention: bool,
    ) {
        // FormattedEmitter
        let spaces_inside = self.o.min_spaces_inside.max(1).min(
            if self.o.max_spaces_inside != -1 {
                self.o.max_spaces_inside
            } else {
                1
            },
        );
        let mut indicator = indicator.to_string();
        if indicator == "}" && self.column > self.indent.unwrap_or(0) && !self.in_empty_flow_map {
            indicator = format!("{}}}", sp(spaces_inside));
        }
        if indicator == "  -" && self.last_seq() {
            indicator = "-".to_string();
        }
        let data = if self.whitespace || !need_whitespace {
            indicator.clone()
        } else {
            format!(" {indicator}")
        };
        self.whitespace = whitespace;
        self.indention = self.indention && indention;
        self.column += data.chars().count() as i64;
        self.open_ended = false;
        self.out.push_str(&data);
        if indicator == "{" && self.column < self.best_width {
            if self.check_empty_mapping() {
                self.in_empty_flow_map = true;
            } else {
                self.column += 1;
                self.out.push_str(&sp(spaces_inside));
                self.in_empty_flow_map = false;
            }
        }
    }

    fn write_indent(&mut self) {
        let indent = self.indent.unwrap_or(0);
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace)
        {
            if self.no_newline {
                self.no_newline = false;
            } else {
                self.write_line_break(None);
            }
        }
        if self.column < indent {
            self.whitespace = true;
            self.out.push_str(&sp(indent - self.column));
            self.column = indent;
        }
    }

    fn write_line_break(&mut self, data: Option<char>) {
        self.whitespace = true;
        self.indention = true;
        self.column = 0;
        self.out.push(data.unwrap_or('\n'));
    }

    fn write_breaks(&mut self, brs: &[char]) {
        for br in brs {
            if *br == '\n' {
                self.write_line_break(None);
            } else {
                self.write_line_break(Some(*br));
            }
        }
    }

    fn write_single_quoted(&mut self, text: &[char], split: bool) {
        self.write_indicator("'", true, false, false);
        let mut spaces = false;
        let mut breaks = false;
        let (mut start, mut end) = (0usize, 0usize);
        let n = text.len();
        while end <= n {
            let ch = if end < n { Some(text[end]) } else { None };
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end
                        && self.column > self.best_width
                        && split
                        && start != 0
                        && end != n
                    {
                        self.write_indent();
                    } else {
                        self.write_raw(&text[start..end]);
                    }
                    start = end;
                }
            } else if breaks {
                if ch.map(|c| !BREAK_CHARS.contains(c)).unwrap_or(true) {
                    if text[start] == '\n' {
                        self.write_line_break(None);
                    }
                    self.write_breaks(&text[start..end]);
                    self.write_indent();
                    start = end;
                }
            } else if ch.map(|c| " \n\u{85}\u{2028}\u{2029}'".contains(c)).unwrap_or(true)
                && start < end
            {
                self.write_raw(&text[start..end]);
                start = end;
            }
            if ch == Some('\'') {
                self.column += 2;
                self.out.push_str("''");
                start = end + 1;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = BREAK_CHARS.contains(c);
            }
            end += 1;
        }
        self.write_indicator("'", false, false, false);
    }

    fn write_double_quoted(&mut self, text: &[char], split: bool) {
        self.write_indicator("\"", true, false, false);
        let (mut start, mut end) = (0usize, 0usize);
        let n = text.len();
        while end <= n {
            let ch = if end < n { Some(text[end]) } else { None };
            let special = match ch {
                None => true,
                Some(c) => {
                    "\"\\\u{85}\u{2028}\u{2029}\u{FEFF}".contains(c)
                        || !((' '..='~').contains(&c)
                            || ('\u{A0}'..='\u{D7FF}').contains(&c)
                            || ('\u{E000}'..='\u{FFFD}').contains(&c)
                            || c >= '\u{10000}')
                }
            };
            if special {
                if start < end {
                    self.write_raw(&text[start..end]);
                    start = end;
                }
                if let Some(c) = ch {
                    let data = match c {
                        '\0' => "\\0".to_string(),
                        '\u{7}' => "\\a".to_string(),
                        '\u{8}' => "\\b".to_string(),
                        '\t' => "\\t".to_string(),
                        '\n' => "\\n".to_string(),
                        '\u{b}' => "\\v".to_string(),
                        '\u{c}' => "\\f".to_string(),
                        '\r' => "\\r".to_string(),
                        '\u{1b}' => "\\e".to_string(),
                        '"' => "\\\"".to_string(),
                        '\\' => "\\\\".to_string(),
                        '\u{85}' => "\\N".to_string(),
                        '\u{a0}' => "\\_".to_string(),
                        '\u{2028}' => "\\L".to_string(),
                        '\u{2029}' => "\\P".to_string(),
                        c if (c as u32) <= 0xFF => format!("\\x{:02X}", c as u32),
                        c if (c as u32) <= 0xFFFF => format!("\\u{:04X}", c as u32),
                        c => format!("\\U{:08X}", c as u32),
                    };
                    self.column += data.chars().count() as i64;
                    self.out.push_str(&data);
                    start = end + 1;
                }
            }
            if 0 < end
                && end + 1 < n
                && (ch == Some(' ') || start >= end)
                && self.column + (end as i64 - start as i64) > self.best_width
                && split
            {
                let mut need_backslash = true;
                if n > end {
                    // the first space at or after `end`; a line break before
                    // it takes its place
                    if let Some(mut space_pos) = (end..n).find(|&i| text[i] == ' ') {
                        if let Some(nl) = (end..space_pos).find(|&i| text[i] == '\n') {
                            space_pos = nl;
                        }
                        if let Some(&after) = text.get(space_pos + 1) {
                            if text[space_pos] == '\n' && after != ' ' {
                                // keep the backslash
                            } else if !text[end..space_pos].contains(&'"')
                                && !text[end..space_pos].contains(&'\'')
                                && after != ' '
                                && after != '\n'
                                && !(text[end - 1] == ' ' && text[end] == ' ')
                                && start != end
                            {
                                need_backslash = false;
                            }
                        }
                    }
                }
                let mut data: Vec<char> = if start < end {
                    text[start..end].to_vec()
                } else {
                    Vec::new()
                };
                if need_backslash {
                    data.push('\\');
                }
                if start < end {
                    start = end;
                }
                self.write_raw(&data);
                self.write_indent();
                self.whitespace = false;
                self.indention = false;
                if text[start] == ' ' {
                    if !need_backslash {
                        start += 1;
                    } else {
                        self.column += 1;
                        self.out.push('\\');
                    }
                }
            }
            end += 1;
        }
        self.write_indicator("\"", false, false, false);
    }

    fn determine_block_hints(&self, text: &[char]) -> (String, i64, &'static str) {
        let mut indent = 0;
        let mut indicator = "";
        let mut hints = String::new();
        if !text.is_empty() {
            if " \n\u{85}\u{2028}\u{2029}".contains(text[0]) {
                indent = 2;
                hints.push('2');
            } else if self.root_context {
                let s: String = text.iter().collect();
                let mut found = false;
                for end in ["---", "..."] {
                    let mut pos = 0usize;
                    while let Some(rel) = s.get(pos..).and_then(|t| t.find(end)) {
                        let p = pos + rel;
                        if p != 0 && s.as_bytes()[p - 1] != b'\n' {
                            pos = p + 1;
                            continue;
                        }
                        match s.as_bytes().get(p + 3) {
                            Some(b' ') | Some(b'\r') | Some(b'\n') => {
                                found = true;
                                break;
                            }
                            _ => {}
                        }
                        pos = p + 1;
                    }
                    if found {
                        break;
                    }
                }
                if found {
                    indent = 2;
                }
            }
            let last = text[text.len() - 1];
            if !BREAK_CHARS.contains(last) {
                indicator = "-";
            } else if text.len() == 1 || BREAK_CHARS.contains(text[text.len() - 2]) {
                indicator = "+";
            }
        }
        hints.push_str(indicator);
        (hints, indent, indicator)
    }

    fn write_folded(&mut self, text: &[char], comment: &str) {
        let (hints, _indent, indicator) = self.determine_block_hints(text);
        self.write_indicator(&format!(">{hints}{comment}"), true, false, false);
        if indicator == "+" {
            self.open_ended = true;
        }
        self.write_line_break(None);
        let mut leading_space = true;
        let mut spaces = false;
        let mut breaks = true;
        let (mut start, mut end) = (0usize, 0usize);
        let n = text.len();
        while end <= n {
            let ch = if end < n { Some(text[end]) } else { None };
            if breaks {
                if ch.map(|c| !"\n\u{85}\u{2028}\u{2029}\u{7}".contains(c)).unwrap_or(true) {
                    if !leading_space
                        && ch.is_some()
                        && ch != Some(' ')
                        && text.get(start) == Some(&'\n')
                    {
                        self.write_line_break(None);
                    }
                    leading_space = ch == Some(' ');
                    self.write_breaks(&text[start..end.min(n)]);
                    if ch.is_some() {
                        self.write_indent();
                    }
                    start = end;
                }
            } else if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > self.best_width {
                        self.write_indent();
                    } else {
                        self.write_raw(&text[start..end]);
                    }
                    start = end;
                }
            } else if ch.map(|c| " \n\u{85}\u{2028}\u{2029}\u{7}".contains(c)).unwrap_or(true) {
                self.write_raw(&text[start..end.min(n)]);
                if ch == Some('\u{7}') {
                    if end + 1 < n
                        && text.get(end + 2).map(|c| !c.is_whitespace()).unwrap_or(false)
                    {
                        self.write_line_break(None);
                        self.write_indent();
                        end += 2;
                    }
                }
                if ch.is_none() {
                    self.write_line_break(None);
                }
                start = end;
            }
            if let Some(c) = ch {
                breaks = BREAK_CHARS.contains(c);
                spaces = c == ' ';
            }
            end += 1;
        }
    }

    fn write_literal(&mut self, text: &[char], comment: &str) {
        let (hints, indent_hint, indicator) = self.determine_block_hints(text);
        self.write_indicator(&format!("|{hints}{comment}"), true, false, false);
        if indicator == "+" {
            self.open_ended = true;
        }
        self.write_line_break(None);
        let mut breaks = true;
        let (mut start, mut end) = (0usize, 0usize);
        let n = text.len();
        while end <= n {
            let ch = if end < n { Some(text[end]) } else { None };
            if breaks {
                if ch.map(|c| !BREAK_CHARS.contains(c)).unwrap_or(true) {
                    self.write_breaks(&text[start..end.min(n)]);
                    if ch.is_some() {
                        if self.root_context {
                            let idnx = self.indent.unwrap_or(0);
                            self.out.push_str(&sp(indent_hint + idnx));
                        } else {
                            self.write_indent();
                        }
                    }
                    start = end;
                }
            } else if ch.map(|c| BREAK_CHARS.contains(c)).unwrap_or(true) {
                // the column is not updated here (as in the original)
                self.out.extend(text[start..end.min(n)].iter());
                if ch.is_none() {
                    self.write_line_break(None);
                }
                start = end;
            }
            if let Some(c) = ch {
                breaks = BREAK_CHARS.contains(c);
            }
            end += 1;
        }
    }

    fn write_plain(&mut self, text: &[char], split: bool) {
        if self.root_context {
            self.open_ended = true;
        }
        if text.is_empty() {
            return;
        }
        if !self.whitespace {
            self.column += 1;
            self.out.push(' ');
        }
        self.whitespace = false;
        self.indention = false;
        let mut spaces = false;
        let mut breaks = false;
        let (mut start, mut end) = (0usize, 0usize);
        let n = text.len();
        while end <= n {
            let ch = if end < n { Some(text[end]) } else { None };
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column >= self.best_width && split {
                        self.write_indent();
                        self.whitespace = false;
                        self.indention = false;
                    } else {
                        self.write_raw(&text[start..end]);
                    }
                    start = end;
                }
            } else if breaks {
                if ch.map(|c| !BREAK_CHARS.contains(c)).unwrap_or(true) {
                    if text[start] == '\n' {
                        self.write_line_break(None);
                    }
                    self.write_breaks(&text[start..end.min(n)]);
                    self.write_indent();
                    self.whitespace = false;
                    self.indention = false;
                    start = end;
                }
            } else if ch.map(|c| " \n\u{85}\u{2028}\u{2029}".contains(c)).unwrap_or(true) {
                let len = (end - start) as i64;
                if len + self.column > self.best_width
                    && self.indent.map(|i| self.column > i).unwrap_or(false)
                {
                    self.write_indent();
                }
                self.write_raw(&text[start..end]);
                start = end;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = BREAK_CHARS.contains(c);
            }
            end += 1;
        }
    }

    // ---- comments

    /// `FormattedEmitter.write_comment` followed by `Emitter.write_comment`
    fn write_comment(&mut self, c: &mut CommentTok, pre: bool) {
        let mut value = c.value.clone();
        let blank = value.trim().is_empty();
        let kind = &self.ev().kind;
        let is_map_start = matches!(kind, EK::MapStart { .. });
        if pre
            && blank
            && !matches!(
                kind,
                EK::SeqEnd | EK::MapEnd | EK::DocEnd { .. } | EK::StreamEnd | EK::MapStart { .. }
            )
        {
            value = if self.previous_event_ended_flow_collection
                || matches!(kind, EK::SeqStart { .. })
            {
                "\n".to_string()
            } else {
                String::new()
            };
        } else if self.o.fix_comment_spaces && pre && blank && is_map_start {
            value = RE_REPEAT_BLANK.replace_all(&value, "").into_owned();
        } else if self.o.fix_comment_spaces {
            value = RE_REPEAT_BLANK.replace_all(&value, "\n\n").into_owned();
        }
        if self.o.fix_comment_spaces {
            // `^(#+)(?=[^#\s])` at the start of the value only
            let hashes = value.chars().take_while(|ch| *ch == '#').count();
            if hashes > 0 {
                if let Some(next) = value.chars().nth(hashes) {
                    if !next.is_whitespace() {
                        value.insert(hashes, ' ');
                    }
                }
            }
            if c.column as i64 > self.column + 1 && !pre {
                c.column = (self.column + 1) as usize;
            }
        }
        c.value = value;
        // Emitter.write_comment
        let mut value = c.value.clone();
        if !pre && value.ends_with('\n') {
            value.pop();
        }
        let mut col = c.column as i64;
        if c.value.starts_with('\n') {
            col = self.column;
        }
        let mut nr_spaces = col - self.column;
        if self.column != 0 && !value.trim().is_empty() && nr_spaces < 1 && !value.starts_with('\n')
        {
            nr_spaces = 1;
        }
        self.out.push_str(&sp(nr_spaces));
        self.out.push_str(&value);
        if !pre {
            self.write_line_break(None);
        }
    }

    fn write_pre_comment(&mut self) -> bool {
        let is_start = matches!(self.ev().kind, EK::SeqStart { .. } | EK::MapStart { .. });
        let comments = match self.ev().comment.as_ref().and_then(|c| c.get(1)) {
            Some(CSlot::Many(v)) => v.clone(),
            _ => return false,
        };
        for mut comment in comments {
            if comment.id == 0 {
                // the header comment of a block scalar
                continue;
            }
            if is_start && self.pre_done.contains(&comment.id) {
                continue;
            }
            if self.column != 0 {
                self.write_line_break(None);
            }
            self.write_comment(&mut comment, true);
            if is_start {
                self.pre_done.insert(comment.id);
            }
        }
        true
    }

    fn write_post_comment(&mut self) -> bool {
        let mut comment = match self.ev().comment.as_ref().and_then(|c| c.first()) {
            Some(CSlot::One(c)) => c.clone(),
            _ => return false,
        };
        self.write_comment(&mut comment, false);
        true
    }
}

/// `int(value, 8)` succeeds in Python.
fn py_int_base8(value: &str) -> bool {
    let v = value.trim();
    let v = v.strip_prefix('+').or_else(|| v.strip_prefix('-')).unwrap_or(v);
    let v = v
        .strip_prefix("0o")
        .or_else(|| v.strip_prefix("0O"))
        .unwrap_or(v);
    if v.is_empty() || v.starts_with('_') || v.ends_with('_') || v.contains("__") {
        return false;
    }
    v.chars().all(|c| ('0'..='7').contains(&c) || c == '_')
}

/// `RoundTripEmitter.prepare_tag`
fn prepare_tag(tag: &ETag) -> String {
    if tag.full == "!" || tag.full == "!!" {
        return tag.full.clone();
    }
    let mut handle = tag.handle.clone();
    let mut suffix = tag.suffix.clone();
    if handle.is_none() {
        // prefixes in sorted order: "!", "!!", "tag:yaml.org,2002:"
        for (prefix, h) in [("!", "!"), ("!!", "!!"), ("tag:yaml.org,2002:", "!!")] {
            if tag.full.starts_with(prefix) && (prefix == "!" || prefix.len() < tag.full.len()) {
                handle = Some(h.to_string());
                suffix = tag.suffix[prefix.len()..].to_string();
            }
        }
    }
    match handle {
        Some(h) if !h.is_empty() => format!("{h}{suffix}"),
        _ => format!("!<{suffix}>"),
    }
}
