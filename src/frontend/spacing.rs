//! Transcript separation. This module is the one place that decides the
//! blank rows between transcript blocks and the gutter of Rust-drawn rows.
//! Live commits (core), replay and resume all call [`place_block`] in
//! emission order, so the three paths cannot disagree.

use anyhow::Context as _;
use serde_json::Value as JsonValue;

use crate::terminal::frontend::styled::{Span, StyledLine, Token};

pub const DEFAULT_GAP: usize = 1;
pub const DEFAULT_GUTTER: usize = 1;
pub const MAX_GAP: usize = 3;
pub const MAX_GUTTER: usize = 8;

/// Spacing configured by `mote.ui.register_transcript`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptStyle {
    /// Unpainted blank rows between two blocks.
    pub gap: usize,
    /// Empty columns before Rust-drawn prose, notice rows.
    pub gutter: usize,
}

impl Default for TranscriptStyle {
    fn default() -> TranscriptStyle {
        TranscriptStyle {
            gap: DEFAULT_GAP,
            gutter: DEFAULT_GUTTER,
        }
    }
}

/// Block kinds that the core separates. Adjacent notices form one block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    User,
    Prose,
    Thinking,
    ToolGroup,
    Notice,
    Extension,
    /// A command the user ran with `!`.
    Shell,
    /// What a new session showed before anything else.
    Startup,
}

/// Parse a `mote.ui.register_transcript` value. Both fields are optional
/// integers; gap 0-3 and gutter 0-8.
pub fn parse_transcript_style(value: &JsonValue) -> anyhow::Result<TranscriptStyle> {
    let object = value
        .as_object()
        .context("transcript component must be a table")?;
    let mut style = TranscriptStyle::default();
    if let Some(gap) = object.get("gap") {
        style.gap = bounded_integer("gap", gap, MAX_GAP)?;
    }
    if let Some(gutter) = object.get("gutter") {
        style.gutter = bounded_integer("gutter", gutter, MAX_GUTTER)?;
    }
    Ok(style)
}

fn bounded_integer(name: &str, value: &JsonValue, max: usize) -> anyhow::Result<usize> {
    value
        .as_i64()
        .filter(|number| (0..=max as i64).contains(number))
        .map(|number| number as usize)
        .with_context(|| format!("transcript {name} must be an integer 0-{max}"))
}

/// An unpainted blank row: no text and no background on any span.
pub fn is_unpainted_blank(line: &StyledLine) -> bool {
    line.plain_text().is_empty()
        && line.background.is_none()
        && line.spans.iter().all(|span| span.background.is_none())
}

/// Blank rows before `next` after a block of kind `previous`. Notices and
/// prose stages that continue the same block take no gap. Each prompt and
/// each command the user ran is a block of its own.
pub fn separation(previous: Option<BlockKind>, next: BlockKind, gap: usize) -> usize {
    match previous {
        None => 0,
        Some(prev)
            if prev == next
                && !matches!(
                    next,
                    BlockKind::User | BlockKind::Shell | BlockKind::Thinking
                ) =>
        {
            0
        }
        Some(_) => gap,
    }
}

/// Place one block after `previous`. Returns the rows to print: the gap
/// rows (when required), then the block with unpainted blank rows trimmed
/// from its edges and, for `Prose` and `Notice`, the gutter applied.
/// `previous` advances only when the block prints something. Pass
/// `gutter_rust_drawn = false` when a hook prefix already indents the rows.
///
/// Prose is committed in stages. A stage that continues the previous prose
/// block keeps its rows, since Markdown already spaced them. Pass
/// `ends_block = false` for a stable stage that more prose follows: its
/// trailing blank row is then paragraph spacing, not a block edge.
pub fn place_block(
    previous: &mut Option<BlockKind>,
    kind: BlockKind,
    rows: Vec<StyledLine>,
    style: TranscriptStyle,
    gutter_rust_drawn: bool,
    ends_block: bool,
) -> Vec<StyledLine> {
    let continues = kind == BlockKind::Prose && *previous == Some(BlockKind::Prose);
    let mut rows = match kind {
        BlockKind::Prose => trim_prose_edges(rows, continues, ends_block),
        _ => trim_blank_edges(rows),
    };
    if rows.is_empty() {
        return rows;
    }
    let gutter = match kind {
        BlockKind::Prose | BlockKind::Notice if gutter_rust_drawn => style.gutter,
        _ => 0,
    };
    if gutter > 0 {
        for line in &mut rows {
            if !line.plain_text().is_empty() {
                line.spans
                    .insert(0, Span::new(" ".repeat(gutter), Token::default()));
            }
        }
    }
    let gap = separation(*previous, kind, style.gap);
    *previous = Some(kind);
    let mut out = Vec::with_capacity(gap + rows.len());
    out.extend((0..gap).map(|_| StyledLine::plain(String::new())));
    out.extend(rows);
    out
}

/// Prose edges: a continuing stage keeps everything; a new prose block drops
/// leading blanks; trailing blanks go only at the end of the block.
fn trim_prose_edges(
    mut rows: Vec<StyledLine>,
    continues: bool,
    ends_block: bool,
) -> Vec<StyledLine> {
    if continues {
        return rows;
    }
    let start = rows
        .iter()
        .position(|line| !is_unpainted_blank(line))
        .unwrap_or(rows.len());
    rows.drain(..start);
    if ends_block {
        return trim_blank_edges(rows);
    }
    rows
}

/// Drop unpainted blank rows at the start and end of a block. Tinted rows
/// are content and stay.
pub fn trim_blank_edges(mut rows: Vec<StyledLine>) -> Vec<StyledLine> {
    let start = rows
        .iter()
        .position(|line| !is_unpainted_blank(line))
        .unwrap_or(rows.len());
    let end = rows
        .iter()
        .rposition(|line| !is_unpainted_blank(line))
        .map_or(start, |index| index + 1);
    rows.truncate(end);
    rows.drain(..start);
    rows
}
