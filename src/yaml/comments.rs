//! Comment extraction. Comments are found in the gaps between tokens.
//!
//! The grouping follows what the round-trip loader of the original
//! (ruamel.yaml) does: a comment that follows a scalar (or follows a value
//! indicator or a flow collection end on the same line) is merged with the
//! comment lines after it into one block that belongs to the preceding token.
//! Every other comment stands alone and belongs to the following token.

use super::scanner::{Token, TokenKind};

#[derive(Debug, Clone)]
pub struct Comment {
    /// 1-based line.
    pub line: usize,
    /// 0-based column.
    pub col: usize,
    /// Text from `#` to the end of the line (no line break).
    pub text: String,
    /// Offset in characters.
    pub index: usize,
}

#[derive(Debug, Clone)]
pub struct CommentBlock {
    pub comments: Vec<Comment>,
    /// Character offset of the start of the preceding token, when the block
    /// is attached to it ("post comment"). `None` for stand-alone comments.
    pub owner_index: Option<usize>,
    /// Character offset of the start of the preceding token (always set
    /// when there is one).
    pub prev_index: Option<usize>,
}

/// All comments of a text, grouped into blocks.
pub fn comment_blocks(text: &str, tokens: &[Token]) -> Vec<CommentBlock> {
    let chars: Vec<char> = text.chars().collect();
    let mut blocks = Vec::new();
    // line starts for fast line/col lookup
    let mut i = 0;
    while i + 1 < tokens.len() + 1 {
        let prev = if i == 0 { None } else { tokens.get(i - 1) };
        let Some(next) = tokens.get(i) else { break };
        let gap_start = prev.map(|t| t.end.index).unwrap_or(0);
        let gap_end = next.start.index.min(chars.len());
        i += 1;
        if gap_start >= gap_end {
            continue;
        }
        let (mut line, mut col) = match prev {
            Some(t) => (t.end.line, t.end.column),
            None => (0, 0),
        };
        let mut comments = Vec::new();
        let mut k = gap_start;
        while k < gap_end {
            let c = chars[k];
            if c == '#' {
                let start = k;
                let start_col = col;
                while k < gap_end && chars[k] != '\n' && chars[k] != '\r' {
                    k += 1;
                    col += 1;
                }
                comments.push(Comment {
                    line: line + 1,
                    col: start_col,
                    text: chars[start..k].iter().collect(),
                    index: start,
                });
                continue;
            }
            if c == '\n' {
                line += 1;
                col = 0;
            } else if c == '\r' {
                if k + 1 < gap_end && chars[k + 1] == '\n' {
                    k += 1;
                }
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
            k += 1;
        }
        if comments.is_empty() {
            continue;
        }
        let prev_index = prev
            .filter(|t| !matches!(t.kind, TokenKind::StreamStart))
            .map(|t| t.start.index);
        let merged = match prev {
            Some(t) => {
                let same_line = t.end.line + 1 == comments[0].line;
                match t.kind {
                    TokenKind::Scalar { .. } => true,
                    TokenKind::Value
                    | TokenKind::FlowSequenceEnd
                    | TokenKind::FlowMappingEnd => same_line,
                    _ => false,
                }
            }
            None => false,
        };
        if merged {
            blocks.push(CommentBlock {
                comments,
                owner_index: prev_index,
                prev_index,
            });
        } else {
            // A stand-alone comment after `key:` (before a nested value) is
            // stored with that key by the original loader.
            let owner_index = match prev.map(|t| &t.kind) {
                Some(TokenKind::Value) | Some(TokenKind::BlockEntry) => prev_index,
                _ => None,
            };
            for c in comments {
                blocks.push(CommentBlock {
                    comments: vec![c],
                    owner_index,
                    prev_index,
                });
            }
        }
    }
    blocks
}
