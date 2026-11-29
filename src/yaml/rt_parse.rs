//! Round-trip parser and composer.
//!
//! A port of the ruamel.yaml `RoundTripParser` and `Composer`. The parser
//! is the same state machine as in ruamel.yaml, because the order of the
//! scanner calls decides to which node a comment belongs.

use super::scanner::{CSlot, Comment, Mark, Scanner, Token, TokenKind, YamlError};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashSet;

type R<T> = Result<T, RtError>;

/// Why a document could not be loaded for round-trip dumping.
#[derive(Debug, Clone)]
pub enum RtError {
    Scanner(YamlError),
    Parser(String),
    /// More than one document, or an undefined alias.
    Composer(String),
    Constructor(String),
}

impl From<YamlError> for RtError {
    fn from(e: YamlError) -> Self {
        RtError::Scanner(e)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RTag {
    pub handle: Option<String>,
    pub suffix: String,
    /// The full tag.
    pub resolved: String,
}

#[derive(Debug, Clone)]
pub enum EvKind {
    StreamStart,
    StreamEnd,
    DocStart { explicit: bool },
    DocEnd { explicit: bool },
    Alias(String),
    Scalar {
        anchor: Option<String>,
        tag: Option<RTag>,
        implicit: (bool, bool),
        value: String,
        style: Option<char>,
    },
    SeqStart {
        anchor: Option<String>,
        tag: Option<RTag>,
        implicit: bool,
        flow: bool,
    },
    SeqEnd,
    MapStart {
        anchor: Option<String>,
        tag: Option<RTag>,
        implicit: bool,
        flow: bool,
    },
    MapEnd,
}

#[derive(Debug, Clone)]
pub struct Ev {
    pub kind: EvKind,
    pub start: Mark,
    pub end: Mark,
    pub comment: Option<Comment>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum St {
    StreamStart,
    ImplicitDocStart,
    DocStart,
    DocEnd,
    DocContent,
    BlockNode,
    BlockSeqFirst,
    BlockSeqEntry,
    IndentlessSeqEntry,
    BlockMapFirstKey,
    BlockMapKey,
    BlockMapValue,
    FlowSeqFirst,
    FlowSeqEntry,
    FlowSeqEntryMapKey,
    FlowSeqEntryMapValue,
    FlowSeqEntryMapEnd,
    FlowMapFirstKey,
    FlowMapKey,
    FlowMapValue,
    FlowMapEmptyValue,
    End,
}

pub struct Parser {
    sc: Scanner,
    v11: bool,
    state: St,
    states: Vec<St>,
    current: Option<Ev>,
    last_end: Mark,
    tag_handles: Vec<(String, String)>,
}

fn ev(kind: EvKind, start: Mark, end: Mark, comment: Option<Comment>) -> Ev {
    Ev {
        kind,
        start,
        end,
        comment,
    }
}

impl Parser {
    pub fn new(text: &str, v11: bool) -> Parser {
        let mut sc = Scanner::new(text);
        sc.rt = true;
        sc.v11 = v11;
        Parser {
            sc,
            v11,
            state: St::StreamStart,
            states: Vec::new(),
            current: None,
            last_end: Mark::default(),
            tag_handles: Vec::new(),
        }
    }

    pub fn peek(&mut self) -> R<&Ev> {
        if self.current.is_none() {
            let e = self.run_state()?;
            self.current = Some(e);
        }
        Ok(self.current.as_ref().unwrap())
    }

    pub fn get(&mut self) -> R<Ev> {
        self.peek()?;
        let e = self.current.take().unwrap();
        self.last_end = e.end;
        Ok(e)
    }

    fn check(&mut self, f: impl Fn(&TokenKind) -> bool) -> R<bool> {
        Ok(f(&self.sc.rt_peek()?.kind))
    }

    fn move_comment(&mut self, token: &mut Token, empty: bool) -> R<()> {
        let target = self.sc.rt_peek()?;
        if token.move_old_comment(target, empty) {
            Ok(())
        } else {
            Err(RtError::Parser("overlap in comment".into()))
        }
    }

    fn pop_state(&mut self) -> St {
        self.states.pop().unwrap_or(St::End)
    }

    fn empty_scalar(&self, mark: Mark, comment: Option<Comment>) -> Ev {
        ev(
            EvKind::Scalar {
                anchor: None,
                tag: None,
                implicit: (true, false),
                value: String::new(),
                style: None,
            },
            mark,
            mark,
            comment,
        )
    }

    fn perr<T>(&self, msg: &str) -> R<T> {
        Err(RtError::Parser(msg.to_string()))
    }

    fn run_state(&mut self) -> R<Ev> {
        use TokenKind as T;
        match self.state {
            St::End => self.perr("no more events"),
            St::StreamStart => {
                let mut token = self.sc.rt_get()?;
                self.move_comment(&mut token, false)?;
                self.state = St::ImplicitDocStart;
                Ok(ev(EvKind::StreamStart, token.start, token.end, None))
            }
            St::ImplicitDocStart => {
                if !self.check(|k| {
                    matches!(k, T::Directive { .. } | T::DocumentStart | T::StreamEnd)
                })? {
                    self.tag_handles = default_tags();
                    let m = self.sc.rt_peek()?.start;
                    self.states.push(St::DocEnd);
                    self.state = St::BlockNode;
                    Ok(ev(EvKind::DocStart { explicit: false }, m, m, None))
                } else {
                    self.doc_start()
                }
            }
            St::DocStart => self.doc_start(),
            St::DocEnd => {
                let m = self.sc.rt_peek()?.start;
                let (start, mut end) = (m, m);
                let mut explicit = false;
                if self.check(|k| matches!(k, T::DocumentEnd))? {
                    let token = self.sc.rt_get()?;
                    let pt = self.sc.rt_peek()?;
                    if !matches!(pt.kind, T::StreamEnd) && token.end.line == pt.start.line {
                        return self
                            .perr("found non-comment content after document end marker");
                    }
                    end = token.end;
                    explicit = true;
                }
                self.state = if self.v11 || !explicit {
                    St::DocStart
                } else {
                    St::ImplicitDocStart
                };
                Ok(ev(EvKind::DocEnd { explicit }, start, end, None))
            }
            St::DocContent => {
                if self.check(|k| {
                    matches!(
                        k,
                        T::Directive { .. } | T::DocumentStart | T::DocumentEnd | T::StreamEnd
                    )
                })? {
                    let m = self.sc.rt_peek()?.start;
                    self.state = self.pop_state();
                    Ok(self.empty_scalar(m, None))
                } else {
                    self.parse_node(true, false)
                }
            }
            St::BlockNode => self.parse_node(true, false),
            St::BlockSeqFirst => {
                self.sc.rt_get()?;
                self.block_seq_entry()
            }
            St::BlockSeqEntry => self.block_seq_entry(),
            St::IndentlessSeqEntry => {
                if self.check(|k| matches!(k, T::BlockEntry))? {
                    let mut token = self.sc.rt_get()?;
                    self.move_comment(&mut token, false)?;
                    if !self.check(|k| {
                        matches!(k, T::BlockEntry | T::Key | T::Value | T::BlockEnd)
                    })? {
                        self.states.push(St::IndentlessSeqEntry);
                        return self.parse_node(true, false);
                    }
                    self.state = St::IndentlessSeqEntry;
                    return Ok(self.empty_scalar(token.end, None));
                }
                let token = self.sc.rt_peek()?;
                let c = token.comment.clone();
                let m = token.start;
                self.state = self.pop_state();
                Ok(ev(EvKind::SeqEnd, m, m, c))
            }
            St::BlockMapFirstKey => {
                self.sc.rt_get()?;
                self.block_map_key()
            }
            St::BlockMapKey => self.block_map_key(),
            St::BlockMapValue => {
                if self.check(|k| matches!(k, T::Value))? {
                    let mut token = self.sc.rt_get()?;
                    if self.check(|k| matches!(k, T::Value))? {
                        self.move_comment(&mut token, false)?;
                    } else if !self.check(|k| matches!(k, T::Key))? {
                        self.move_comment(&mut token, true)?;
                    }
                    if !self.check(|k| matches!(k, T::Key | T::Value | T::BlockEnd))? {
                        self.states.push(St::BlockMapKey);
                        return self.parse_node(true, true);
                    }
                    self.state = St::BlockMapKey;
                    let mut comment = token.comment.clone();
                    let mut end = token.end;
                    if comment.is_none() {
                        let nt = self.sc.rt_peek()?;
                        end = nt.end;
                        if let Some(c) = nt.comment.clone() {
                            nt.comment = Some(vec![CSlot::Empty, c[1].clone()]);
                            comment = Some(vec![c[0].clone(), CSlot::Empty]);
                        }
                    }
                    return Ok(self.empty_scalar(end, comment));
                }
                self.state = St::BlockMapKey;
                let m = self.sc.rt_peek()?.start;
                Ok(self.empty_scalar(m, None))
            }
            St::FlowSeqFirst => {
                self.sc.rt_get()?;
                self.flow_seq_entry(true)
            }
            St::FlowSeqEntry => self.flow_seq_entry(false),
            St::FlowSeqEntryMapKey => {
                let token = self.sc.rt_get()?;
                if !self.check(|k| matches!(k, T::Value | T::FlowEntry | T::FlowSequenceEnd))? {
                    self.states.push(St::FlowSeqEntryMapValue);
                    return self.parse_node(false, false);
                }
                self.state = St::FlowSeqEntryMapValue;
                Ok(self.empty_scalar(token.end, None))
            }
            St::FlowSeqEntryMapValue => {
                if self.check(|k| matches!(k, T::Value))? {
                    let token = self.sc.rt_get()?;
                    if !self.check(|k| matches!(k, T::FlowEntry | T::FlowSequenceEnd))? {
                        self.states.push(St::FlowSeqEntryMapEnd);
                        return self.parse_node(false, false);
                    }
                    self.state = St::FlowSeqEntryMapEnd;
                    return Ok(self.empty_scalar(token.end, None));
                }
                self.state = St::FlowSeqEntryMapEnd;
                let m = self.sc.rt_peek()?.start;
                Ok(self.empty_scalar(m, None))
            }
            St::FlowSeqEntryMapEnd => {
                self.state = St::FlowSeqEntry;
                let m = self.sc.rt_peek()?.start;
                Ok(ev(EvKind::MapEnd, m, m, None))
            }
            St::FlowMapFirstKey => {
                self.sc.rt_get()?;
                self.flow_map_key(true)
            }
            St::FlowMapKey => self.flow_map_key(false),
            St::FlowMapValue => {
                if self.check(|k| matches!(k, T::Value))? {
                    let token = self.sc.rt_get()?;
                    if !self.check(|k| matches!(k, T::FlowEntry | T::FlowMappingEnd))? {
                        self.states.push(St::FlowMapKey);
                        return self.parse_node(false, false);
                    }
                    self.state = St::FlowMapKey;
                    return Ok(self.empty_scalar(token.end, None));
                }
                self.state = St::FlowMapKey;
                let m = self.sc.rt_peek()?.start;
                Ok(self.empty_scalar(m, None))
            }
            St::FlowMapEmptyValue => {
                self.state = St::FlowMapKey;
                let m = self.sc.rt_peek()?.start;
                Ok(self.empty_scalar(m, None))
            }
        }
    }

    fn doc_start(&mut self) -> R<Ev> {
        use TokenKind as T;
        while self.check(|k| matches!(k, T::DocumentEnd))? {
            self.sc.rt_get()?;
        }
        if !self.check(|k| matches!(k, T::StreamEnd))? {
            // directives
            self.tag_handles.clear();
            let mut seen_yaml = false;
            while self.check(|k| matches!(k, T::Directive { .. }))? {
                let token = self.sc.rt_get()?;
                if let T::Directive { name, value } = token.kind {
                    if name == "YAML" {
                        if seen_yaml {
                            return self.perr("found duplicate YAML directive");
                        }
                        seen_yaml = true;
                        if let Some((major, _)) = &value {
                            if major != "1" {
                                return self.perr("found incompatible YAML document");
                            }
                        }
                    } else if name == "TAG" {
                        if let Some((handle, prefix)) = value {
                            if self.tag_handles.iter().any(|(h, _)| *h == handle) {
                                return self.perr("duplicate tag handle");
                            }
                            self.tag_handles.push((handle, prefix));
                        }
                    }
                }
            }
            for (h, p) in default_tags() {
                if !self.tag_handles.iter().any(|(x, _)| *x == h) {
                    self.tag_handles.push((h, p));
                }
            }
            if !self.check(|k| matches!(k, T::DocumentStart))? {
                return self.perr("expected '<document start>'");
            }
            let token = self.sc.rt_get()?;
            self.states.push(St::DocEnd);
            self.state = St::DocContent;
            Ok(ev(
                EvKind::DocStart { explicit: true },
                token.start,
                token.end,
                token.comment,
            ))
        } else {
            let token = self.sc.rt_get()?;
            self.state = St::End;
            Ok(ev(EvKind::StreamEnd, token.start, token.end, token.comment))
        }
    }

    fn make_tag(&self, handle: Option<String>, suffix: String) -> R<RTag> {
        let resolved = match &handle {
            Some(h) => match self.tag_handles.iter().find(|(x, _)| x == h) {
                Some((_, prefix)) => format!("{prefix}{suffix}"),
                None => return self.perr("found undefined tag handle"),
            },
            None => suffix.clone(),
        };
        Ok(RTag {
            handle,
            suffix,
            resolved,
        })
    }

    fn parse_node(&mut self, block: bool, indentless_sequence: bool) -> R<Ev> {
        use TokenKind as T;
        if self.check(|k| matches!(k, T::Alias(_)))? {
            let token = self.sc.rt_get()?;
            self.state = self.pop_state();
            let T::Alias(name) = token.kind else { unreachable!() };
            return Ok(ev(EvKind::Alias(name), token.start, token.end, None));
        }
        let mut anchor = None;
        let mut tag: Option<RTag> = None;
        let mut start: Option<Mark> = None;
        let mut end = Mark::default();
        if self.check(|k| matches!(k, T::Anchor(_)))? {
            let mut token = self.sc.rt_get()?;
            self.move_comment(&mut token, false)?;
            start = Some(token.start);
            end = token.end;
            if let T::Anchor(a) = token.kind {
                anchor = Some(a);
            }
            if self.check(|k| matches!(k, T::Tag(..)))? {
                let token = self.sc.rt_get()?;
                end = token.end;
                if let T::Tag(h, s) = token.kind {
                    tag = Some(self.make_tag(h, s)?);
                }
            }
        } else if self.check(|k| matches!(k, T::Tag(..)))? {
            let mut token = self.sc.rt_get()?;
            // an overlap is ignored here, like in ruamel.yaml
            let _ = self.move_comment(&mut token, false);
            start = Some(token.start);
            end = token.end;
            if let T::Tag(h, s) = token.kind {
                tag = Some(self.make_tag(h, s)?);
            }
            if self.check(|k| matches!(k, T::Anchor(_)))? {
                let token = self.sc.rt_get()?;
                start = Some(token.start);
                end = token.end;
                if let T::Anchor(a) = token.kind {
                    anchor = Some(a);
                }
            }
        }
        let start = match start {
            Some(s) => s,
            None => {
                let m = self.sc.rt_peek()?.start;
                end = m;
                m
            }
        };
        let tag_is_bang = tag.as_ref().map(|t| t.resolved == "!").unwrap_or(false);
        let implicit = tag.is_none() || tag_is_bang;
        if indentless_sequence && self.check(|k| matches!(k, T::BlockEntry))? {
            let pt = self.sc.rt_peek()?;
            let mut comment = None;
            if let Some(c) = pt.comment.as_mut() {
                if c[0].is_set() {
                    comment = Some(vec![c[0].clone(), CSlot::Many(vec![])]);
                    c[0] = CSlot::Empty;
                } else if c[1].is_set() {
                    comment = Some(vec![CSlot::Empty, c[1].clone()]);
                    c[1] = CSlot::Empty;
                }
            }
            let end = pt.end;
            self.state = St::IndentlessSeqEntry;
            return Ok(ev(
                EvKind::SeqStart {
                    anchor,
                    tag,
                    implicit,
                    flow: false,
                },
                start,
                end,
                comment,
            ));
        }
        let kind = self.sc.rt_peek()?.kind.clone();
        match kind {
            T::Scalar { .. } => {
                let token = self.sc.rt_get()?;
                let T::Scalar {
                    value,
                    plain,
                    style,
                } = token.kind
                else {
                    unreachable!()
                };
                let dimplicit = if (plain && tag.is_none()) || tag_is_bang {
                    (true, false)
                } else if tag.is_none() {
                    (false, true)
                } else {
                    (false, false)
                };
                self.state = self.pop_state();
                Ok(ev(
                    EvKind::Scalar {
                        anchor,
                        tag,
                        implicit: dimplicit,
                        value,
                        style,
                    },
                    start,
                    token.end,
                    token.comment,
                ))
            }
            T::FlowSequenceStart => {
                let pt = self.sc.rt_peek()?;
                let (end, comment) = (pt.end, pt.comment.clone());
                self.state = St::FlowSeqFirst;
                Ok(ev(
                    EvKind::SeqStart {
                        anchor,
                        tag,
                        implicit,
                        flow: true,
                    },
                    start,
                    end,
                    comment,
                ))
            }
            T::FlowMappingStart => {
                let pt = self.sc.rt_peek()?;
                let (end, comment) = (pt.end, pt.comment.clone());
                self.state = St::FlowMapFirstKey;
                Ok(ev(
                    EvKind::MapStart {
                        anchor,
                        tag,
                        implicit,
                        flow: true,
                    },
                    start,
                    end,
                    comment,
                ))
            }
            T::BlockSequenceStart if block => {
                let pt = self.sc.rt_peek()?;
                let end = pt.start;
                let mut comment = pt.comment.clone();
                let split = match &comment {
                    None => true,
                    Some(c) => matches!(c[1], CSlot::Empty),
                };
                if split {
                    comment = pt.split_old_comment();
                }
                self.state = St::BlockSeqFirst;
                Ok(ev(
                    EvKind::SeqStart {
                        anchor,
                        tag,
                        implicit,
                        flow: false,
                    },
                    start,
                    end,
                    comment,
                ))
            }
            T::BlockMappingStart if block => {
                let pt = self.sc.rt_peek()?;
                let (end, comment) = (pt.start, pt.comment.clone());
                self.state = St::BlockMapFirstKey;
                Ok(ev(
                    EvKind::MapStart {
                        anchor,
                        tag,
                        implicit,
                        flow: false,
                    },
                    start,
                    end,
                    comment,
                ))
            }
            _ if anchor.is_some() || tag.is_some() => {
                self.state = self.pop_state();
                Ok(ev(
                    EvKind::Scalar {
                        anchor,
                        tag,
                        implicit: (implicit, false),
                        value: String::new(),
                        style: None,
                    },
                    start,
                    end,
                    None,
                ))
            }
            _ => self.perr("expected the node content"),
        }
    }

    fn block_seq_entry(&mut self) -> R<Ev> {
        use TokenKind as T;
        if self.check(|k| matches!(k, T::BlockEntry))? {
            let mut token = self.sc.rt_get()?;
            self.move_comment(&mut token, false)?;
            if !self.check(|k| matches!(k, T::BlockEntry | T::BlockEnd))? {
                self.states.push(St::BlockSeqEntry);
                return self.parse_node(true, false);
            }
            self.state = St::BlockSeqEntry;
            return Ok(self.empty_scalar(token.end, None));
        }
        if !self.check(|k| matches!(k, T::BlockEnd))? {
            return self.perr("expected <block end>");
        }
        let token = self.sc.rt_get()?;
        self.state = self.pop_state();
        Ok(ev(EvKind::SeqEnd, token.start, token.end, token.comment))
    }

    fn block_map_key(&mut self) -> R<Ev> {
        use TokenKind as T;
        if self.check(|k| matches!(k, T::Key))? {
            let mut token = self.sc.rt_get()?;
            self.move_comment(&mut token, false)?;
            if !self.check(|k| matches!(k, T::Key | T::Value | T::BlockEnd))? {
                self.states.push(St::BlockMapValue);
                return self.parse_node(true, true);
            }
            self.state = St::BlockMapValue;
            return Ok(self.empty_scalar(token.end, None));
        }
        if !self.v11 && self.check(|k| matches!(k, T::Value))? {
            self.state = St::BlockMapValue;
            let m = self.sc.rt_peek()?.start;
            return Ok(self.empty_scalar(m, None));
        }
        if !self.check(|k| matches!(k, T::BlockEnd))? {
            return self.perr("expected <block end>");
        }
        let mut token = self.sc.rt_get()?;
        self.move_comment(&mut token, false)?;
        self.state = self.pop_state();
        Ok(ev(EvKind::MapEnd, token.start, token.end, token.comment))
    }

    fn flow_seq_entry(&mut self, first: bool) -> R<Ev> {
        use TokenKind as T;
        if !self.check(|k| matches!(k, T::FlowSequenceEnd))? {
            if !first {
                if self.check(|k| matches!(k, T::FlowEntry))? {
                    self.sc.rt_get()?;
                } else {
                    return self.perr("expected ',' or ']'");
                }
            }
            if self.check(|k| matches!(k, T::Key))? {
                let token = self.sc.rt_peek()?;
                let (s, e) = (token.start, token.end);
                self.state = St::FlowSeqEntryMapKey;
                return Ok(ev(
                    EvKind::MapStart {
                        anchor: None,
                        tag: None,
                        implicit: true,
                        flow: true,
                    },
                    s,
                    e,
                    None,
                ));
            } else if !self.check(|k| matches!(k, T::FlowSequenceEnd))? {
                self.states.push(St::FlowSeqEntry);
                return self.parse_node(false, false);
            }
        }
        let token = self.sc.rt_get()?;
        self.state = self.pop_state();
        Ok(ev(EvKind::SeqEnd, token.start, token.end, token.comment))
    }

    fn flow_map_key(&mut self, first: bool) -> R<Ev> {
        use TokenKind as T;
        if !self.check(|k| matches!(k, T::FlowMappingEnd))? {
            if !first {
                if self.check(|k| matches!(k, T::FlowEntry))? {
                    self.sc.rt_get()?;
                } else {
                    return self.perr("expected ',' or '}'");
                }
            }
            if self.check(|k| matches!(k, T::Key))? {
                let token = self.sc.rt_get()?;
                if !self.check(|k| matches!(k, T::Value | T::FlowEntry | T::FlowMappingEnd))? {
                    self.states.push(St::FlowMapValue);
                    return self.parse_node(false, false);
                }
                self.state = St::FlowMapValue;
                return Ok(self.empty_scalar(token.end, None));
            } else if !self.v11 && self.check(|k| matches!(k, T::Value))? {
                self.state = St::FlowMapValue;
                let m = self.sc.rt_peek()?.end;
                return Ok(self.empty_scalar(m, None));
            } else if !self.check(|k| matches!(k, T::FlowMappingEnd))? {
                self.states.push(St::FlowMapEmptyValue);
                return self.parse_node(false, false);
            }
        }
        let token = self.sc.rt_get()?;
        self.state = self.pop_state();
        Ok(ev(EvKind::MapEnd, token.start, token.end, token.comment))
    }
}

fn default_tags() -> Vec<(String, String)> {
    vec![
        ("!".to_string(), "!".to_string()),
        ("!!".to_string(), "tag:yaml.org,2002:".to_string()),
    ]
}

// ---------------------------------------------------------------- nodes

#[derive(Debug, Clone)]
pub enum RKind {
    Scalar { value: String, style: Option<char> },
    Seq { items: Vec<RNode>, flow: bool },
    Map { items: Vec<(RNode, RNode)>, flow: bool },
    Alias(String),
}

#[derive(Debug, Clone)]
pub struct RNode {
    /// The full tag (resolved for plain scalars).
    pub tag: String,
    /// The tag as written, when there is one.
    pub explicit_tag: Option<RTag>,
    pub kind: RKind,
    pub start: Mark,
    pub end: Mark,
    pub comment: Option<Comment>,
    pub anchor: Option<String>,
}

macro_rules! rx {
    ($s:expr) => {
        Lazy::new(|| Regex::new($s).unwrap())
    };
}

static BOOL_12: Lazy<Regex> = rx!(r"^(?:true|True|TRUE|false|False|FALSE)$");
static BOOL_11: Lazy<Regex> = rx!(
    r"^(?:y|Y|yes|Yes|YES|n|N|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF)$"
);
static FLOAT_12: Lazy<Regex> = rx!(
    r"^(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+]?[0-9]+)?|[-+]?(?:[0-9][0-9_]*)(?:[eE][-+]?[0-9]+)|[-+]?\.[0-9_]+(?:[eE][-+][0-9]+)?|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$"
);
static FLOAT_11: Lazy<Regex> = rx!(
    r"^(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+]?[0-9]+)?|[-+]?(?:[0-9][0-9_]*)(?:[eE][-+]?[0-9]+)|\.[0-9_]+(?:[eE][-+][0-9]+)?|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$"
);
static INT_12: Lazy<Regex> =
    rx!(r"^(?:[-+]?0b[0-1_]+|[-+]?0o?[0-7_]+|[-+]?[0-9_]+|[-+]?0x[0-9a-fA-F_]+)$");
static INT_11: Lazy<Regex> = rx!(
    r"^(?:[-+]?0b[0-1_]+|[-+]?0?[0-7_]+|[-+]?(?:0|[1-9][0-9_]*)|[-+]?0x[0-9a-fA-F_]+|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+)$"
);
static NULL_RE: Lazy<Regex> = rx!(r"^(?:~|null|Null|NULL|)$");
static TIMESTAMP_RE: Lazy<Regex> = rx!(
    r"^(?:[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]|[0-9][0-9][0-9][0-9]-[0-9][0-9]?-[0-9][0-9]?(?:[Tt]|[ \t]+)[0-9][0-9]?:[0-9][0-9]:[0-9][0-9](?:\.[0-9]*)?(?:[ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?)$"
);

pub const TAG_STR: &str = "tag:yaml.org,2002:str";
pub const TAG_SEQ: &str = "tag:yaml.org,2002:seq";
pub const TAG_MAP: &str = "tag:yaml.org,2002:map";
pub const TAG_BOOL: &str = "tag:yaml.org,2002:bool";
pub const TAG_INT: &str = "tag:yaml.org,2002:int";
pub const TAG_FLOAT: &str = "tag:yaml.org,2002:float";
pub const TAG_NULL: &str = "tag:yaml.org,2002:null";
pub const TAG_MERGE: &str = "tag:yaml.org,2002:merge";
pub const TAG_TIMESTAMP: &str = "tag:yaml.org,2002:timestamp";
pub const TAG_VALUE: &str = "tag:yaml.org,2002:value";

/// The tag of a plain scalar (ruamel.yaml `VersionedResolver.resolve`).
pub fn resolve_plain(value: &str, v11: bool) -> &'static str {
    let (b, f, i) = if v11 {
        (&*BOOL_11, &*FLOAT_11, &*INT_11)
    } else {
        (&*BOOL_12, &*FLOAT_12, &*INT_12)
    };
    if b.is_match(value) {
        TAG_BOOL
    } else if f.is_match(value) {
        TAG_FLOAT
    } else if i.is_match(value) {
        TAG_INT
    } else if value == "<<" {
        TAG_MERGE
    } else if NULL_RE.is_match(value) {
        TAG_NULL
    } else if TIMESTAMP_RE.is_match(value) {
        TAG_TIMESTAMP
    } else if value == "=" {
        TAG_VALUE
    } else {
        TAG_STR
    }
}

pub struct Composer {
    p: Parser,
    v11: bool,
    anchors: HashSet<String>,
}

impl Composer {
    pub fn new(text: &str, v11: bool) -> Composer {
        Composer {
            p: Parser::new(text, v11),
            v11,
            anchors: HashSet::new(),
        }
    }

    /// `Composer.get_single_node`
    pub fn single_node(&mut self) -> R<Option<RNode>> {
        self.p.get()?; // stream start
        let mut document = None;
        if !matches!(self.p.peek()?.kind, EvKind::StreamEnd) {
            self.p.get()?; // document start
            document = Some(self.node()?);
            self.p.get()?; // document end
            self.anchors.clear();
        }
        if !matches!(self.p.peek()?.kind, EvKind::StreamEnd) {
            return Err(RtError::Composer(
                "expected a single document in the stream".into(),
            ));
        }
        self.p.get()?;
        Ok(document)
    }

    fn node(&mut self) -> R<RNode> {
        let e = self.p.get()?;
        match e.kind {
            EvKind::Alias(name) => {
                if !self.anchors.contains(&name) {
                    return Err(RtError::Composer(format!("found undefined alias '{name}'")));
                }
                Ok(RNode {
                    tag: String::new(),
                    explicit_tag: None,
                    kind: RKind::Alias(name),
                    start: e.start,
                    end: e.end,
                    comment: None,
                    anchor: None,
                })
            }
            EvKind::Scalar {
                anchor,
                tag,
                implicit,
                value,
                style,
            } => {
                let resolved = match &tag {
                    Some(t) if t.resolved != "!" => t.resolved.clone(),
                    _ => {
                        if implicit.0 {
                            resolve_plain(&value, self.v11).to_string()
                        } else {
                            TAG_STR.to_string()
                        }
                    }
                };
                if let Some(a) = &anchor {
                    self.anchors.insert(a.clone());
                }
                Ok(RNode {
                    tag: resolved,
                    explicit_tag: tag,
                    kind: RKind::Scalar { value, style },
                    start: e.start,
                    end: e.end,
                    comment: e.comment,
                    anchor,
                })
            }
            EvKind::SeqStart {
                anchor, tag, flow, ..
            } => {
                let resolved = match &tag {
                    Some(t) if t.resolved != "!" => t.resolved.clone(),
                    _ => TAG_SEQ.to_string(),
                };
                if let Some(a) = &anchor {
                    self.anchors.insert(a.clone());
                }
                let mut items = Vec::new();
                while !matches!(self.p.peek()?.kind, EvKind::SeqEnd) {
                    items.push(self.node()?);
                }
                let mut end_event = self.p.get()?;
                let mut comment = e.comment;
                if flow && end_event.comment.is_some() {
                    comment = end_event.comment.clone();
                }
                check_end_doc_comment(&mut end_event, &mut comment);
                Ok(RNode {
                    tag: resolved,
                    explicit_tag: tag,
                    kind: RKind::Seq { items, flow },
                    start: e.start,
                    end: end_event.end,
                    comment,
                    anchor,
                })
            }
            EvKind::MapStart {
                anchor, tag, flow, ..
            } => {
                let resolved = match &tag {
                    Some(t) if t.resolved != "!" => t.resolved.clone(),
                    _ => TAG_MAP.to_string(),
                };
                if let Some(a) = &anchor {
                    self.anchors.insert(a.clone());
                }
                let mut items = Vec::new();
                while !matches!(self.p.peek()?.kind, EvKind::MapEnd) {
                    let k = self.node()?;
                    let v = self.node()?;
                    items.push((k, v));
                }
                let mut end_event = self.p.get()?;
                let mut comment = e.comment;
                if flow && end_event.comment.is_some() {
                    comment = end_event.comment.clone();
                }
                check_end_doc_comment(&mut end_event, &mut comment);
                Ok(RNode {
                    tag: resolved,
                    explicit_tag: tag,
                    kind: RKind::Map { items, flow },
                    start: e.start,
                    end: end_event.end,
                    comment,
                    anchor,
                })
            }
            _ => Err(RtError::Composer("unexpected event".into())),
        }
    }
}

/// `Composer.check_end_doc_comment`
fn check_end_doc_comment(end_event: &mut Ev, comment: &mut Option<Comment>) {
    if let Some(ec) = end_event.comment.as_mut() {
        if ec.len() > 1 && ec[1].is_set() {
            let c = comment.get_or_insert_with(|| vec![CSlot::Empty, CSlot::Empty]);
            c.push(ec[1].clone());
            ec[1] = CSlot::Empty;
        }
    }
}
