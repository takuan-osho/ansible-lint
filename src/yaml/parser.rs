//! YAML parser and composer: tokens -> node tree with marks.
//!
//! The grammar follows the PyYAML parser (MIT license). The error wording
//! follows libyaml, which ansible-core uses to load files.

use super::scanner::{Mark, Scanner, Token, TokenKind, YamlError};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum CKind {
    Scalar {
        value: String,
        /// `None` (plain), `'`, `"`, `|`, `>`.
        style: Option<char>,
    },
    Seq {
        items: Vec<CNode>,
        flow: bool,
    },
    Map {
        pairs: Vec<(CNode, CNode)>,
        flow: bool,
    },
    Alias(String),
}

/// A composed node.
#[derive(Debug, Clone, PartialEq)]
pub struct CNode {
    pub kind: CKind,
    /// Resolved explicit tag (for example `tag:yaml.org,2002:str` or `!vault`).
    pub tag: Option<String>,
    pub anchor: Option<String>,
    pub start: Mark,
    pub end: Mark,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub root: Option<CNode>,
    pub explicit_start: bool,
    pub explicit_end: bool,
    pub start: Mark,
    pub end: Mark,
    /// `%YAML` directive version, if present.
    pub version: Option<(String, String)>,
    pub anchors: HashMap<String, CNode>,
}

type R<T> = Result<T, YamlError>;

pub struct Parser {
    scanner: Scanner,
    tag_handles: HashMap<String, String>,
    anchors: HashMap<String, CNode>,
    /// The Ansible loader rejects duplicate anchors. The round-trip loader
    /// accepts them.
    pub allow_duplicate_anchors: bool,
    /// Report aliases that have no anchor (a composer check; a plain parse
    /// does not do it).
    pub check_aliases: bool,
}

fn perr<T>(context: Option<(&str, Mark)>, problem: &str, mark: Mark) -> R<T> {
    Err(YamlError {
        context: context.map(|c| c.0.to_string()),
        context_mark: context.map(|c| c.1),
        problem: problem.to_string(),
        problem_mark: mark,
        kind: "parser",
        py_problem: None,
    })
}

/// The `id` of a token class in PyYAML (used in its error messages).
fn token_id(kind: Option<&TokenKind>) -> &'static str {
    match kind {
        Some(TokenKind::StreamStart) => "<stream start>",
        Some(TokenKind::StreamEnd) | None => "<stream end>",
        Some(TokenKind::Comment(_)) => "<comment>",
        Some(TokenKind::Directive { .. }) => "<directive>",
        Some(TokenKind::DocumentStart) => "<document start>",
        Some(TokenKind::DocumentEnd) => "<document end>",
        Some(TokenKind::BlockSequenceStart) => "<block sequence start>",
        Some(TokenKind::BlockMappingStart) => "<block mapping start>",
        Some(TokenKind::BlockEnd) => "<block end>",
        Some(TokenKind::FlowSequenceStart) => "[",
        Some(TokenKind::FlowMappingStart) => "{",
        Some(TokenKind::FlowSequenceEnd) => "]",
        Some(TokenKind::FlowMappingEnd) => "}",
        Some(TokenKind::Key) => "?",
        Some(TokenKind::Value) => ":",
        Some(TokenKind::BlockEntry) => "-",
        Some(TokenKind::FlowEntry) => ",",
        Some(TokenKind::Alias(_)) => "<alias>",
        Some(TokenKind::Anchor(_)) => "<anchor>",
        Some(TokenKind::Tag(..)) => "<tag>",
        Some(TokenKind::Scalar { .. }) => "<scalar>",
    }
}

macro_rules! is {
    ($tok:expr, $($p:pat_param)|+) => {
        matches!($tok.map(|t| &t.kind), Some($($p)|+))
    };
}

impl Parser {
    pub fn new(text: &str) -> Parser {
        Parser {
            scanner: Scanner::new(text),
            tag_handles: HashMap::new(),
            anchors: HashMap::new(),
            allow_duplicate_anchors: false,
            check_aliases: true,
        }
    }

    /// A parser that behaves like libyaml (used to load data).
    pub fn new_libyaml(text: &str) -> Parser {
        let mut p = Parser::new(text);
        p.scanner.libyaml_tabs = true;
        p
    }

    fn peek(&mut self) -> R<Option<&Token>> {
        self.scanner.peek_token()
    }

    fn next(&mut self) -> R<Token> {
        Ok(self.scanner.get_token()?.expect("token stream ended early"))
    }

    fn peek_start(&mut self) -> R<Mark> {
        Ok(self.peek()?.map(|t| t.start).unwrap_or_default())
    }

    /// Parse all documents of the stream.
    pub fn parse_stream(&mut self) -> R<Vec<Document>> {
        let mut docs = Vec::new();
        // STREAM-START
        self.next()?;
        // implicit document
        let first = self.peek()?;
        if !is!(
            first,
            TokenKind::Directive { .. } | TokenKind::DocumentStart | TokenKind::StreamEnd
        ) {
            self.tag_handles = default_tags();
            let start = self.peek_start()?;
            self.anchors.clear();
            let root = self.parse_node(true, false)?;
            let (explicit_end, end) = self.parse_document_end()?;
            docs.push(Document {
                root: Some(root),
                explicit_start: false,
                explicit_end,
                start,
                end,
                version: None,
                anchors: std::mem::take(&mut self.anchors),
            });
        }
        loop {
            while is!(self.peek()?, TokenKind::DocumentEnd) {
                self.next()?;
            }
            if is!(self.peek()?, TokenKind::StreamEnd) {
                break;
            }
            let start = self.peek_start()?;
            let version = self.process_directives()?;
            if !is!(self.peek()?, TokenKind::DocumentStart) {
                let m = self.peek_start()?;
                let id = token_id(self.peek()?.map(|t| &t.kind));
                return perr::<()>(None, "did not find expected <document start>", m).map_err(|mut e| {
                    e.py_problem = Some(format!("expected '<document start>', but found {}", crate::yaml::value::py_str_repr(id)));
                    e
                }).map(|_| unreachable!());
            }
            self.next()?;
            self.anchors.clear();
            let root = if is!(
                self.peek()?,
                TokenKind::Directive { .. }
                    | TokenKind::DocumentStart
                    | TokenKind::DocumentEnd
                    | TokenKind::StreamEnd
            ) {
                None
            } else {
                Some(self.parse_node(true, false)?)
            };
            let (explicit_end, end) = self.parse_document_end()?;
            docs.push(Document {
                root,
                explicit_start: true,
                explicit_end,
                start,
                end,
                version,
                anchors: std::mem::take(&mut self.anchors),
            });
        }
        Ok(docs)
    }

    fn parse_document_end(&mut self) -> R<(bool, Mark)> {
        let m = self.peek_start()?;
        if is!(self.peek()?, TokenKind::DocumentEnd) {
            let t = self.next()?;
            return Ok((true, t.end));
        }
        Ok((false, m))
    }

    fn process_directives(&mut self) -> R<Option<(String, String)>> {
        let mut version = None;
        self.tag_handles = HashMap::new();
        while is!(self.peek()?, TokenKind::Directive { .. }) {
            let t = self.next()?;
            if let TokenKind::Directive { name, value } = t.kind {
                if name == "YAML" {
                    if version.is_some() {
                        return perr(None, "found duplicate %YAML directive", t.start);
                    }
                    let (major, minor) = value.unwrap_or_default();
                    if major != "1" {
                        return perr(None, "found incompatible YAML document", t.start);
                    }
                    version = Some((major, minor));
                } else if name == "TAG" {
                    let (handle, prefix) = value.unwrap_or_default();
                    if self.tag_handles.contains_key(&handle) {
                        return perr(None, "found duplicate %TAG directive", t.start);
                    }
                    self.tag_handles.insert(handle, prefix);
                }
            }
        }
        for (k, v) in default_tags() {
            self.tag_handles.entry(k).or_insert(v);
        }
        Ok(version)
    }

    fn empty_scalar(mark: Mark) -> CNode {
        CNode {
            kind: CKind::Scalar {
                value: String::new(),
                style: None,
            },
            tag: None,
            anchor: None,
            start: mark,
            end: mark,
        }
    }

    fn register(&mut self, node: CNode) -> R<CNode> {
        if let Some(a) = &node.anchor {
            if !self.allow_duplicate_anchors {
                if let Some(first) = self.anchors.get(a) {
                    return Err(YamlError {
                        context: Some("found duplicate anchor; first occurrence".into()),
                        context_mark: Some(first.start),
                        problem: "second occurrence".into(),
                        problem_mark: node.start,
                        kind: "composer",
                        py_problem: None,
                    });
                }
            }
            self.anchors.insert(a.clone(), node.clone());
        }
        Ok(node)
    }

    fn parse_node(&mut self, block: bool, indentless_sequence: bool) -> R<CNode> {
        if is!(self.peek()?, TokenKind::Alias(_)) {
            let t = self.next()?;
            if let TokenKind::Alias(name) = t.kind {
                if self.check_aliases && !self.anchors.contains_key(&name) {
                    return perr(None, "found undefined alias", t.start);
                }
                return Ok(CNode {
                    kind: CKind::Alias(name),
                    tag: None,
                    anchor: None,
                    start: t.start,
                    end: t.end,
                });
            }
        }
        let mut anchor = None;
        let mut tag: Option<(Option<String>, String)> = None;
        let mut start: Option<Mark> = None;
        let mut end = Mark::default();
        let mut tag_mark = Mark::default();
        if is!(self.peek()?, TokenKind::Anchor(_)) {
            let t = self.next()?;
            start = Some(t.start);
            end = t.end;
            if let TokenKind::Anchor(a) = t.kind {
                anchor = Some(a);
            }
            if is!(self.peek()?, TokenKind::Tag(..)) {
                let t = self.next()?;
                tag_mark = t.start;
                end = t.end;
                if let TokenKind::Tag(h, s) = t.kind {
                    tag = Some((h, s));
                }
            }
        } else if is!(self.peek()?, TokenKind::Tag(..)) {
            let t = self.next()?;
            start = Some(t.start);
            tag_mark = t.start;
            end = t.end;
            if let TokenKind::Tag(h, s) = t.kind {
                tag = Some((h, s));
            }
            if is!(self.peek()?, TokenKind::Anchor(_)) {
                let t = self.next()?;
                end = t.end;
                if let TokenKind::Anchor(a) = t.kind {
                    anchor = Some(a);
                }
            }
        }
        let tag: Option<String> = match tag {
            None => None,
            Some((Some(handle), suffix)) => match self.tag_handles.get(&handle) {
                Some(prefix) => Some(format!("{prefix}{suffix}")),
                None => {
                    return perr(
                        Some(("while parsing a node", start.unwrap_or_default())),
                        "found undefined tag handle",
                        tag_mark,
                    )
                }
            },
            Some((None, suffix)) => Some(suffix),
        };
        let had_props = start.is_some();
        let start = match start {
            Some(s) => s,
            None => {
                let m = self.peek_start()?;
                end = m;
                m
            }
        };

        if indentless_sequence && is!(self.peek()?, TokenKind::BlockEntry) {
            let items = self.parse_indentless_sequence()?;
            let end = items.last().map(|n: &CNode| n.end).unwrap_or(end);
            return self.register(CNode {
                kind: CKind::Seq { items, flow: false },
                tag,
                anchor,
                start,
                end,
            });
        }
        let kind = self.peek()?.map(|t| t.kind.clone());
        match kind {
            Some(TokenKind::Scalar { value, style, .. }) => {
                let t = self.next()?;
                self.register(CNode {
                    kind: CKind::Scalar { value, style },
                    tag,
                    anchor,
                    start,
                    end: t.end,
                })
            }
            Some(TokenKind::FlowSequenceStart) => {
                let (items, end) = self.parse_flow_sequence()?;
                self.register(CNode {
                    kind: CKind::Seq { items, flow: true },
                    tag,
                    anchor,
                    start,
                    end,
                })
            }
            Some(TokenKind::FlowMappingStart) => {
                let (pairs, end) = self.parse_flow_mapping()?;
                self.register(CNode {
                    kind: CKind::Map { pairs, flow: true },
                    tag,
                    anchor,
                    start,
                    end,
                })
            }
            Some(TokenKind::BlockSequenceStart) if block => {
                let (items, end) = self.parse_block_sequence()?;
                self.register(CNode {
                    kind: CKind::Seq { items, flow: false },
                    tag,
                    anchor,
                    start,
                    end,
                })
            }
            Some(TokenKind::BlockMappingStart) if block => {
                let (pairs, end) = self.parse_block_mapping()?;
                self.register(CNode {
                    kind: CKind::Map { pairs, flow: false },
                    tag,
                    anchor,
                    start,
                    end,
                })
            }
            _ if had_props => self.register(CNode {
                kind: CKind::Scalar {
                    value: String::new(),
                    style: None,
                },
                tag,
                anchor,
                start,
                end,
            }),
            _ => {
                let m = self.peek_start()?;
                perr(
                    Some((
                        if block {
                            "while parsing a block node"
                        } else {
                            "while parsing a flow node"
                        },
                        start,
                    )),
                    "did not find expected node content",
                    m,
                )
            }
        }
    }

    fn parse_block_sequence(&mut self) -> R<(Vec<CNode>, Mark)> {
        let first = self.next()?; // BLOCK-SEQUENCE-START
        let mut items = Vec::new();
        loop {
            if is!(self.peek()?, TokenKind::BlockEntry) {
                let t = self.next()?;
                if !is!(self.peek()?, TokenKind::BlockEntry | TokenKind::BlockEnd) {
                    items.push(self.parse_node(true, false)?);
                } else {
                    items.push(Self::empty_scalar(t.end));
                }
                continue;
            }
            if !is!(self.peek()?, TokenKind::BlockEnd) {
                let m = self.peek_start()?;
                let id = token_id(self.peek()?.map(|t| &t.kind));
                return perr::<()>(Some(("while parsing a block collection", first.start)),
                    "did not find expected '-' indicator", m).map_err(|mut e| {
                    e.py_problem = Some(format!("expected <block end>, but found {}", crate::yaml::value::py_str_repr(id)));
                    e
                }).map(|_| unreachable!());
            }
            let t = self.next()?;
            return Ok((items, t.end));
        }
    }

    fn parse_indentless_sequence(&mut self) -> R<Vec<CNode>> {
        let mut items = Vec::new();
        while is!(self.peek()?, TokenKind::BlockEntry) {
            let t = self.next()?;
            if !is!(
                self.peek()?,
                TokenKind::BlockEntry | TokenKind::Key | TokenKind::Value | TokenKind::BlockEnd
            ) {
                items.push(self.parse_node(true, false)?);
            } else {
                items.push(Self::empty_scalar(t.end));
            }
        }
        Ok(items)
    }

    fn parse_block_mapping(&mut self) -> R<(Vec<(CNode, CNode)>, Mark)> {
        let first = self.next()?; // BLOCK-MAPPING-START
        let mut pairs = Vec::new();
        loop {
            if is!(self.peek()?, TokenKind::Key) {
                let t = self.next()?;
                let key = if !is!(
                    self.peek()?,
                    TokenKind::Key | TokenKind::Value | TokenKind::BlockEnd
                ) {
                    self.parse_node(true, true)?
                } else {
                    Self::empty_scalar(t.end)
                };
                let value = self.parse_block_mapping_value()?;
                pairs.push((key, value));
                continue;
            }
            if !is!(self.peek()?, TokenKind::BlockEnd) {
                let m = self.peek_start()?;
                let id = token_id(self.peek()?.map(|t| &t.kind));
                return perr::<()>(Some(("while parsing a block mapping", first.start)),
                    "did not find expected key", m).map_err(|mut e| {
                    e.py_problem = Some(format!("expected <block end>, but found {}", crate::yaml::value::py_str_repr(id)));
                    e
                }).map(|_| unreachable!());
            }
            let t = self.next()?;
            return Ok((pairs, t.end));
        }
    }

    fn parse_block_mapping_value(&mut self) -> R<CNode> {
        if is!(self.peek()?, TokenKind::Value) {
            let t = self.next()?;
            if !is!(
                self.peek()?,
                TokenKind::Key | TokenKind::Value | TokenKind::BlockEnd
            ) {
                self.parse_node(true, true)
            } else {
                Ok(Self::empty_scalar(t.end))
            }
        } else {
            let m = self.peek_start()?;
            Ok(Self::empty_scalar(m))
        }
    }

    fn parse_flow_sequence(&mut self) -> R<(Vec<CNode>, Mark)> {
        let first = self.next()?; // [
        let mut items = Vec::new();
        let mut is_first = true;
        loop {
            if !is!(self.peek()?, TokenKind::FlowSequenceEnd) {
                if !is_first {
                    if is!(self.peek()?, TokenKind::FlowEntry) {
                        self.next()?;
                    } else {
                        let m = self.peek_start()?;
                        let id = token_id(self.peek()?.map(|t| &t.kind));
                        return perr::<()>(Some(("while parsing a flow sequence", first.start)),
                            "did not find expected ',' or ']'", m).map_err(|mut e| {
                            e.py_problem = Some(format!("expected ',' or ']', but got {}", crate::yaml::value::py_str_repr(id)));
                            e
                        }).map(|_| unreachable!());
                    }
                }
                is_first = false;
                if is!(self.peek()?, TokenKind::Key) {
                    // single-pair mapping inside a flow sequence
                    let kt = self.next()?;
                    let key = if !is!(
                        self.peek()?,
                        TokenKind::Value | TokenKind::FlowEntry | TokenKind::FlowSequenceEnd
                    ) {
                        self.parse_node(false, false)?
                    } else {
                        Self::empty_scalar(kt.end)
                    };
                    let value = if is!(self.peek()?, TokenKind::Value) {
                        let vt = self.next()?;
                        if !is!(
                            self.peek()?,
                            TokenKind::FlowEntry | TokenKind::FlowSequenceEnd
                        ) {
                            self.parse_node(false, false)?
                        } else {
                            Self::empty_scalar(vt.end)
                        }
                    } else {
                        let m = self.peek_start()?;
                        Self::empty_scalar(m)
                    };
                    let end = self.peek_start()?;
                    items.push(CNode {
                        kind: CKind::Map {
                            pairs: vec![(key, value)],
                            flow: true,
                        },
                        tag: None,
                        anchor: None,
                        start: kt.start,
                        end,
                    });
                    continue;
                } else if !is!(self.peek()?, TokenKind::FlowSequenceEnd) {
                    items.push(self.parse_node(false, false)?);
                    continue;
                }
            }
            let t = self.next()?;
            return Ok((items, t.end));
        }
    }

    fn parse_flow_mapping(&mut self) -> R<(Vec<(CNode, CNode)>, Mark)> {
        let first = self.next()?; // {
        let mut pairs = Vec::new();
        let mut is_first = true;
        loop {
            if !is!(self.peek()?, TokenKind::FlowMappingEnd) {
                if !is_first {
                    if is!(self.peek()?, TokenKind::FlowEntry) {
                        self.next()?;
                    } else {
                        let m = self.peek_start()?;
                        let id = token_id(self.peek()?.map(|t| &t.kind));
                        return perr::<()>(Some(("while parsing a flow mapping", first.start)),
                            "did not find expected ',' or '}'", m).map_err(|mut e| {
                            e.py_problem = Some(format!("expected ',' or '}}', but got {}", crate::yaml::value::py_str_repr(id)));
                            e
                        }).map(|_| unreachable!());
                    }
                }
                is_first = false;
                if is!(self.peek()?, TokenKind::Key) {
                    let kt = self.next()?;
                    let key = if !is!(
                        self.peek()?,
                        TokenKind::Value | TokenKind::FlowEntry | TokenKind::FlowMappingEnd
                    ) {
                        self.parse_node(false, false)?
                    } else {
                        Self::empty_scalar(kt.end)
                    };
                    let value = if is!(self.peek()?, TokenKind::Value) {
                        let vt = self.next()?;
                        if !is!(self.peek()?, TokenKind::FlowEntry | TokenKind::FlowMappingEnd) {
                            self.parse_node(false, false)?
                        } else {
                            Self::empty_scalar(vt.end)
                        }
                    } else {
                        let m = self.peek_start()?;
                        Self::empty_scalar(m)
                    };
                    pairs.push((key, value));
                    continue;
                } else if !is!(self.peek()?, TokenKind::FlowMappingEnd) {
                    let key = self.parse_node(false, false)?;
                    let m = self.peek_start()?;
                    pairs.push((key, Self::empty_scalar(m)));
                    continue;
                }
            }
            let t = self.next()?;
            return Ok((pairs, t.end));
        }
    }
}

fn default_tags() -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert("!".to_string(), "!".to_string());
    m.insert("!!".to_string(), "tag:yaml.org,2002:".to_string());
    m
}

/// Parse a YAML stream into documents.
pub fn compose_all(text: &str) -> Result<Vec<Document>, YamlError> {
    Parser::new_libyaml(text).parse_stream()
}

/// Parse a YAML stream the way the round-trip loader does (PyYAML scanner
/// rules, duplicate anchors accepted).
pub fn compose_all_rt(text: &str) -> Result<Vec<Document>, YamlError> {
    let mut p = Parser::new(text);
    p.allow_duplicate_anchors = true;
    p.parse_stream()
}
