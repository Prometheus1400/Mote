//! Incremental stable-block streaming for Markdown.
//!
//! The scanner consumes only newly completed source lines. Finished
//! top-level blocks are rendered once at their commit width; the open
//! block (or conservative container holdback) stays live. Complete lines
//! of an uninformative top-level fenced code block may commit as they
//! arrive while the highlighter carries its parser state. A possible
//! closing fence is never printed as code.
//!
//! The conservative container holdback and closing-fence check adapt
//! Codex's `table_holdback.rs`, `table_detect.rs` and `code_fence.rs`
//! (commit `16dc7ef1e1e334790a685683969d64c4190d66e7`, Apache-2.0), with
//! Mote layout and semantic spans.

use std::cell::Cell;

use super::highlight::CodeHighlighter;
use super::render::{layout_code_line, render_tracked};
use super::{MarkdownStyle, WorkStats};
use crate::terminal::frontend::styled::StyledLine;

/// Bounded source fingerprints checked on each update. They catch changed
/// or truncated cumulative prefixes without comparing the whole reply.
const ANCHOR_BYTES: usize = 256;

/// Result of one streamed update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamUpdate {
    /// Newly stable lines to append to scrollback once.
    pub committed: Vec<StyledLine>,
    /// Current unfinished preview (never committed).
    pub live: Vec<StyledLine>,
}

/// Stateful Markdown stream for one attempt.
pub struct MarkdownStream {
    style: MarkdownStyle,
    state: StreamState,
    stats: Cell<WorkStats>,
}

#[derive(Clone)]
struct StreamState {
    scanned: usize,
    committed_offset: usize,
    /// Source bytes through `committed_offset`, captured as blocks were
    /// committed. Acceptance compares the final source's committed prefix
    /// against this once instead of re-reading the whole prefix per update.
    committed_source: String,
    block: BlockState,
    emitted_any_block: bool,
    finished: bool,
    diverged: bool,
}

impl StreamState {
    fn new() -> StreamState {
        StreamState {
            scanned: 0,
            committed_offset: 0,
            committed_source: String::new(),
            block: BlockState::None,
            emitted_any_block: false,
            finished: false,
            diverged: false,
        }
    }
}

#[derive(Clone)]
enum BlockState {
    None,
    Paragraph { start: usize },
    Quote { start: usize, blank_seen: bool },
    List { start: usize, blank_seen: bool },
    Indented { start: usize, blank_seen: bool },
    HtmlComment { start: usize },
    HtmlElement { start: usize, close_tag: String },
    Fence(FenceState),
}

impl BlockState {
    fn start(&self) -> Option<usize> {
        match self {
            BlockState::None => None,
            BlockState::Paragraph { start }
            | BlockState::Quote { start, .. }
            | BlockState::List { start, .. }
            | BlockState::Indented { start, .. }
            | BlockState::HtmlComment { start }
            | BlockState::HtmlElement { start, .. }
            | BlockState::Fence(FenceState { start, .. }) => Some(*start),
        }
    }
}

#[derive(Clone)]
struct FenceState {
    start: usize,
    marker: char,
    marker_len: usize,
    language: Option<String>,
    fast: bool,
    highlighter: Option<CodeHighlighter>,
    emitted_offset: usize,
    code_started: bool,
}

impl MarkdownStream {
    pub fn new(style: MarkdownStyle) -> MarkdownStream {
        MarkdownStream {
            style,
            state: StreamState::new(),
            stats: Cell::new(WorkStats::default()),
        }
    }

    pub fn style(&self) -> &MarkdownStyle {
        &self.style
    }

    /// Change semantic styling for future live/commit work. Already
    /// committed lines are not revisited.
    pub fn set_style(&mut self, style: MarkdownStyle) {
        self.style = style;
    }

    pub fn stats(&self) -> WorkStats {
        self.stats.get()
    }

    /// Byte offset into the current cumulative source through which blocks
    /// have been committed or flushed. It stays at the last valid offset if
    /// the source later diverges.
    pub fn committed_offset(&self) -> usize {
        self.state.committed_offset
    }

    /// Source bytes through [`Self::committed_offset`], captured when
    /// blocks were committed.
    pub fn committed_source(&self) -> &str {
        &self.state.committed_source
    }

    /// Whether the cumulative source stopped matching the attempt after
    /// output had already been committed. A diverged stream is frozen until
    /// [`MarkdownStream::reset`].
    pub fn diverged(&self) -> bool {
        self.state.diverged
    }

    /// Discard the unfinished attempt. Printed lines are owned by the
    /// caller and remain untouched; a retry starts with a fresh stream.
    pub fn reset(&mut self) {
        self.state = StreamState::new();
        self.stats.set(WorkStats::default());
    }

    /// Feed the cumulative source of this attempt. Complete lines are
    /// scanned incrementally; `committed` contains only newly stable
    /// lines and `live` is the current unfinished preview.
    pub fn update(&mut self, source: &str, width: usize) -> StreamUpdate {
        if self.state.finished || self.state.diverged {
            return StreamUpdate::default();
        }
        if !self.accept_source(source) {
            return StreamUpdate::default();
        }
        let mut stats = self.stats.get();
        let mut committed = Vec::new();
        let complete_end = source.rfind('\n').map_or(0, |index| index + 1);
        if complete_end > self.state.scanned {
            self.process_complete_lines(source, complete_end, width, &mut committed, &mut stats);
        }
        let live = self.live_internal(source, width, &mut stats);
        if !self.remember_committed(source) {
            self.state.diverged = true;
            self.state.block = BlockState::None;
            self.stats.set(stats);
            return StreamUpdate::default();
        }
        self.stats.set(stats);
        StreamUpdate { committed, live }
    }

    /// Render only the unfinished preview at `width` (for resize). Does
    /// not consume or commit any source.
    pub fn live(&self, source: &str, width: usize) -> Vec<StyledLine> {
        if self.state.finished || self.state.diverged || !self.source_compatible(source) {
            return Vec::new();
        }
        let mut stats = self.stats.get();
        let live = self.live_internal(source, width, &mut stats);
        self.stats.set(stats);
        live
    }

    /// Flush the remaining uncommitted source once on success. The
    /// returned lines are only the suffix not previously committed.
    pub fn finish(&mut self, source: &str, width: usize) -> Vec<StyledLine> {
        if self.state.finished {
            return Vec::new();
        }
        if self.state.diverged {
            self.state.finished = true;
            return Vec::new();
        }
        if self.state.emitted_any_block {
            // Bounded anchors detect most changes during streaming; at
            // acceptance check the committed prefix exactly. The
            // retained bytes are captured as blocks commit, so a later
            // commit cannot overwrite an earlier mismatched middle.
            let prefix_matches = self.state.committed_source.len() == self.state.committed_offset
                && source.get(..self.state.committed_offset)
                    == Some(self.state.committed_source.as_str());
            if !prefix_matches {
                self.state.diverged = true;
                self.state.block = BlockState::None;
                return Vec::new();
            }
            // Uncommitted complete lines may have been corrected without
            // changing the committed prefix. Restart only that suffix from
            // the committed boundary; fast-fence highlighting state spans
            // the committed lines and is kept.
            let keep_fast_fence = matches!(
                &self.state.block,
                BlockState::Fence(fence) if fence.fast && fence.emitted_offset > fence.start
            );
            if !keep_fast_fence {
                self.state.scanned = self.state.committed_offset;
                self.state.block = BlockState::None;
            }
        } else if !self.source_compatible(source) {
            // Nothing reached scrollback yet: a fresh stream may adopt the
            // accepted source. Keep the work counters for the attempt.
            let stats = self.stats.get();
            self.state = StreamState::new();
            self.stats.set(stats);
        }
        let mut stats = self.stats.get();
        let mut out = Vec::new();
        let complete_end = source.rfind('\n').map_or(0, |index| index + 1);
        if complete_end > self.state.scanned {
            self.process_complete_lines(source, complete_end, width, &mut out, &mut stats);
        }
        let state = std::mem::replace(&mut self.state.block, BlockState::None);
        match state {
            BlockState::Fence(mut fence) if fence.fast => {
                let start = self.state.scanned;
                let tail = &source[start..];
                if !tail.is_empty() && !fence_closes(tail, fence.marker, fence.marker_len) {
                    self.emit_fast_code_line(&mut fence, tail, width, &mut out);
                    self.state.committed_offset = self.state.committed_offset.max(source.len());
                } else if !tail.is_empty() {
                    self.state.committed_offset = self.state.committed_offset.max(source.len());
                }
            }
            BlockState::Fence(fence) => {
                let lines = render_tracked(
                    &source[fence.start..],
                    width,
                    &self.style,
                    false,
                    &mut stats,
                );
                append_block_lines(&mut self.state.emitted_any_block, lines, &mut out);
            }
            BlockState::None => {
                let start = self.state.scanned;
                let tail = &source[start..];
                if !tail.trim().is_empty() {
                    let lines = render_tracked(tail, width, &self.style, false, &mut stats);
                    append_block_lines(&mut self.state.emitted_any_block, lines, &mut out);
                }
            }
            other => {
                let start = other.start().unwrap_or(self.state.scanned);
                let tail = &source[start..];
                if !tail.trim().is_empty() {
                    let lines = render_tracked(tail, width, &self.style, false, &mut stats);
                    append_block_lines(&mut self.state.emitted_any_block, lines, &mut out);
                }
            }
        }
        self.state.block = BlockState::None;
        self.state.committed_offset = source.len();
        if !self.remember_committed(source) {
            self.state.diverged = true;
        }
        self.state.finished = true;
        self.stats.set(stats);
        out
    }

    /// Capture newly committed source bytes. Existing bytes stay as first
    /// committed so an acceptance comparison can catch a later middle edit.
    fn remember_committed(&mut self, source: &str) -> bool {
        let captured = self.state.committed_source.len();
        let end = self.state.committed_offset;
        if captured > end {
            return false;
        }
        if captured == end {
            return true;
        }
        let Some(chunk) = source.get(captured..end) else {
            return false;
        };
        self.state.committed_source.push_str(chunk);
        true
    }

    fn committed_prefix_compatible(&self, source: &str) -> bool {
        let state = &self.state;
        let committed = state.committed_source.as_bytes();
        if committed.len() != state.committed_offset || source.len() < committed.len() {
            return false;
        }
        let bytes = source.as_bytes();
        let prefix_len = committed.len().min(ANCHOR_BYTES);
        if bytes.get(..prefix_len) != Some(&committed[..prefix_len]) {
            return false;
        }
        if committed.len() > prefix_len {
            let tail_start = committed.len() - ANCHOR_BYTES.min(committed.len());
            if bytes.get(tail_start..committed.len()) != Some(&committed[tail_start..]) {
                return false;
            }
        }
        true
    }

    fn structural_compatible(&self, source: &str) -> bool {
        let state = &self.state;
        if source.len() < state.scanned
            || source.len() < state.committed_offset
            || !source.is_char_boundary(state.scanned)
            || !source.is_char_boundary(state.committed_offset)
        {
            return false;
        }
        let boundary = |offset: usize| source.is_char_boundary(offset);
        match &state.block {
            BlockState::None => true,
            BlockState::Paragraph { start }
            | BlockState::Quote { start, .. }
            | BlockState::List { start, .. }
            | BlockState::Indented { start, .. }
            | BlockState::HtmlComment { start }
            | BlockState::HtmlElement { start, .. } => *start <= source.len() && boundary(*start),
            BlockState::Fence(fence) => {
                fence.start <= source.len()
                    && fence.emitted_offset <= source.len()
                    && boundary(fence.start)
                    && boundary(fence.emitted_offset)
            }
        }
    }

    fn source_compatible(&self, source: &str) -> bool {
        self.committed_prefix_compatible(source) && self.structural_compatible(source)
    }

    fn rewind_uncommitted_tail(&mut self, source: &str) {
        let committed = self.state.committed_offset;
        let keep_fast_fence = matches!(
            &self.state.block,
            BlockState::Fence(fence)
                if fence.fast
                    && fence.emitted_offset == committed
                    && fence.start <= committed
                    && source.is_char_boundary(fence.start)
        );
        self.state.scanned = committed;
        if !keep_fast_fence {
            self.state.block = BlockState::None;
        }
    }

    /// Validate that a cumulative source still extends this attempt. A
    /// mismatch before any rows were emitted starts fresh; after output it
    /// freezes the stream instead of resetting and reprinting scrollback.
    fn accept_source(&mut self, source: &str) -> bool {
        if !self.committed_prefix_compatible(source) {
            if self.state.emitted_any_block {
                self.state.diverged = true;
                self.state.block = BlockState::None;
                return false;
            }
            self.reset();
            return true;
        }
        if !self.structural_compatible(source) {
            self.rewind_uncommitted_tail(source);
        }
        true
    }

    fn record_commit(&mut self, source_end: usize) {
        self.state.committed_offset = self.state.committed_offset.max(source_end);
    }

    fn process_complete_lines(
        &mut self,
        source: &str,
        complete_end: usize,
        width: usize,
        out: &mut Vec<StyledLine>,
        stats: &mut WorkStats,
    ) {
        while self.state.scanned < complete_end {
            let line_start = self.state.scanned;
            let relative_end = source[line_start..complete_end]
                .find('\n')
                .map_or(complete_end, |index| line_start + index + 1);
            let line_end = relative_end.min(source.len());
            let line = &source[line_start..line_end];
            self.process_line(source, line_start, line_end, line, width, out, stats);
            self.state.scanned = line_end;
        }
    }

    fn process_line(
        &mut self,
        source: &str,
        line_start: usize,
        line_end: usize,
        line: &str,
        width: usize,
        out: &mut Vec<StyledLine>,
        stats: &mut WorkStats,
    ) {
        let blank = line.trim().is_empty();
        let state = std::mem::replace(&mut self.state.block, BlockState::None);
        match state {
            BlockState::None => {
                if !blank {
                    self.state.block = start_block(line_start, line_end, line);
                }
            }
            BlockState::Paragraph { start } => {
                if blank {
                    self.commit_range(&source[start..line_start], width, out, stats);
                    self.record_commit(line_start);
                    self.state.block = BlockState::None;
                } else {
                    self.state.block = BlockState::Paragraph { start };
                }
            }
            BlockState::Quote { start, blank_seen } => {
                if blank {
                    self.state.block = BlockState::Quote {
                        start,
                        blank_seen: true,
                    };
                } else if blank_seen && !is_quote_line(line) {
                    self.commit_range(&source[start..line_start], width, out, stats);
                    self.record_commit(line_start);
                    self.state.block = start_block(line_start, line_end, line);
                } else {
                    self.state.block = BlockState::Quote {
                        start,
                        blank_seen: false,
                    };
                }
            }
            BlockState::List { start, blank_seen } => {
                if blank {
                    self.state.block = BlockState::List {
                        start,
                        blank_seen: true,
                    };
                } else if blank_seen && !continues_list(line) {
                    self.commit_range(&source[start..line_start], width, out, stats);
                    self.record_commit(line_start);
                    self.state.block = start_block(line_start, line_end, line);
                } else {
                    self.state.block = BlockState::List {
                        start,
                        blank_seen: false,
                    };
                }
            }
            BlockState::Indented { start, blank_seen } => {
                if blank {
                    self.state.block = BlockState::Indented {
                        start,
                        blank_seen: true,
                    };
                } else if blank_seen && !is_indented(line) {
                    self.commit_range(&source[start..line_start], width, out, stats);
                    self.record_commit(line_start);
                    self.state.block = start_block(line_start, line_end, line);
                } else {
                    self.state.block = BlockState::Indented {
                        start,
                        blank_seen: false,
                    };
                }
            }
            BlockState::HtmlComment { start } => {
                if line.contains("-->") {
                    self.state.block = BlockState::Paragraph { start };
                } else {
                    self.state.block = BlockState::HtmlComment { start };
                }
            }
            BlockState::HtmlElement { start, close_tag } => {
                if line.to_ascii_lowercase().contains(&close_tag) {
                    self.state.block = BlockState::Paragraph { start };
                } else {
                    self.state.block = BlockState::HtmlElement { start, close_tag };
                }
            }
            BlockState::Fence(mut fence) => {
                if fence_closes(line, fence.marker, fence.marker_len) {
                    if fence.fast {
                        // All complete code lines were already committed;
                        // the closing fence itself is not displayed.
                    } else {
                        self.commit_range(&source[fence.start..line_end], width, out, stats);
                    }
                    self.record_commit(line_end);
                    self.state.block = BlockState::None;
                } else {
                    if fence.fast {
                        self.emit_fast_code_line(&mut fence, line, width, out);
                        fence.emitted_offset = line_end;
                        self.record_commit(line_end);
                    }
                    self.state.block = BlockState::Fence(fence);
                }
            }
        }
    }

    fn commit_range(
        &mut self,
        source: &str,
        width: usize,
        out: &mut Vec<StyledLine>,
        stats: &mut WorkStats,
    ) {
        if source.trim().is_empty() {
            return;
        }
        let lines = render_tracked(source, width, &self.style, false, stats);
        append_block_lines(&mut self.state.emitted_any_block, lines, out);
    }

    fn emit_fast_code_line(
        &mut self,
        fence: &mut FenceState,
        line: &str,
        width: usize,
        out: &mut Vec<StyledLine>,
    ) {
        if fence.highlighter.is_none() {
            fence.highlighter = Some(CodeHighlighter::new(fence.language.as_deref()));
        }
        let spans = fence
            .highlighter
            .as_mut()
            .expect("highlighter created")
            .highlight_line(line, &self.style);
        let lines = layout_code_line(spans, width, &self.style);
        let separator = !fence.code_started && self.state.emitted_any_block;
        if separator {
            out.push(StyledLine::new(Vec::new()));
        }
        fence.code_started = true;
        if !lines.is_empty() {
            self.state.emitted_any_block = true;
        }
        out.extend(lines);
    }

    fn live_internal(&self, source: &str, width: usize, stats: &mut WorkStats) -> Vec<StyledLine> {
        match &self.state.block {
            BlockState::Fence(fence) if fence.fast => {
                let start = fence.emitted_offset.min(source.len());
                let remaining = &source[start..];
                if remaining.is_empty() {
                    return Vec::new();
                }
                let mut highlighter = fence
                    .highlighter
                    .clone()
                    .unwrap_or_else(|| CodeHighlighter::new(fence.language.as_deref()));
                let mut out = Vec::new();
                for line in remaining.split_inclusive('\n') {
                    if !line.ends_with('\n')
                        && could_be_fence_closer(line, fence.marker, fence.marker_len)
                    {
                        break;
                    }
                    let spans = highlighter.highlight_line(line, &self.style);
                    out.extend(layout_code_line(spans, width, &self.style));
                }
                self.with_live_separator(out, !fence.code_started)
            }
            BlockState::Fence(fence) => {
                let start = fence.start.min(source.len());
                let lines = render_tracked(&source[start..], width, &self.style, true, stats);
                self.with_live_separator(lines, true)
            }
            state => {
                if let Some(start) = state.start() {
                    let start = start.min(source.len());
                    let lines = render_tracked(&source[start..], width, &self.style, true, stats);
                    return self.with_live_separator(lines, true);
                }
                let start = self.state.scanned.min(source.len());
                let tail = &source[start..];
                if tail.trim().is_empty() {
                    Vec::new()
                } else {
                    let lines = render_tracked(tail, width, &self.style, true, stats);
                    self.with_live_separator(lines, true)
                }
            }
        }
    }

    fn with_live_separator(
        &self,
        lines: Vec<StyledLine>,
        allow_separator: bool,
    ) -> Vec<StyledLine> {
        if lines.is_empty() || !allow_separator || !self.state.emitted_any_block {
            return lines;
        }
        let mut out = Vec::with_capacity(lines.len() + 1);
        out.push(StyledLine::new(Vec::new()));
        out.extend(lines);
        out
    }
}

fn start_block(line_start: usize, line_end: usize, line: &str) -> BlockState {
    if let Some(open) = fence_open(line) {
        return BlockState::Fence(FenceState {
            start: line_start,
            marker: open.marker,
            marker_len: open.len,
            language: open.language,
            fast: open.indent == 0,
            highlighter: None,
            emitted_offset: line_end,
            code_started: false,
        });
    }
    if is_quote_line(line) {
        return BlockState::Quote {
            start: line_start,
            blank_seen: false,
        };
    }
    if is_list_marker(line) {
        return BlockState::List {
            start: line_start,
            blank_seen: false,
        };
    }
    if is_indented(line) {
        return BlockState::Indented {
            start: line_start,
            blank_seen: false,
        };
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with("<!--") {
        return if trimmed.contains("-->") {
            BlockState::Paragraph { start: line_start }
        } else {
            BlockState::HtmlComment { start: line_start }
        };
    }
    if let Some(close_tag) = html_raw_hold_start(trimmed) {
        return BlockState::HtmlElement {
            start: line_start,
            close_tag,
        };
    }
    BlockState::Paragraph { start: line_start }
}

fn html_raw_hold_start(trimmed: &str) -> Option<String> {
    if !trimmed.starts_with('<') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for tag in ["script", "pre", "style", "textarea"] {
        let prefix = format!("<{tag}");
        if lower.starts_with(&prefix)
            && lower
                .as_bytes()
                .get(prefix.len())
                .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>' || *byte == b'/')
        {
            let close = format!("</{tag}");
            return if lower.contains(&close) {
                None
            } else {
                Some(close)
            };
        }
    }
    None
}

fn append_block_lines(emitted_any: &mut bool, lines: Vec<StyledLine>, out: &mut Vec<StyledLine>) {
    if lines.is_empty() {
        return;
    }
    if *emitted_any {
        out.push(StyledLine::new(Vec::new()));
    }
    *emitted_any = true;
    out.extend(lines);
}

struct FenceOpen {
    marker: char,
    len: usize,
    language: Option<String>,
    indent: usize,
}

fn strip_line_ending(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn fence_open(line: &str) -> Option<FenceOpen> {
    let line = strip_line_ending(line);
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let marker = rest.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let len = rest.chars().take_while(|ch| *ch == marker).count();
    if len < 3 {
        return None;
    }
    let info = &rest[len..];
    if marker == '`' && info.contains('`') {
        return None;
    }
    let language = info
        .trim()
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .next()
        .filter(|token| !token.is_empty())
        .map(str::to_string);
    Some(FenceOpen {
        marker,
        len,
        language,
        indent,
    })
}

fn fence_closes(line: &str, marker: char, marker_len: usize) -> bool {
    let line = strip_line_ending(line);
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let run = rest.chars().take_while(|ch| *ch == marker).count();
    if run < marker_len {
        return false;
    }
    rest[run..].trim_matches([' ', '\t']).is_empty()
}

fn could_be_fence_closer(line: &str, marker: char, marker_len: usize) -> bool {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    if rest.trim_matches([' ', '\t']).is_empty() {
        return true;
    }
    let run = rest.chars().take_while(|ch| *ch == marker).count();
    if run == 0 {
        return false;
    }
    if run < marker_len {
        rest.chars().all(|ch| ch == marker)
    } else {
        rest[run..].trim_matches([' ', '\t']).is_empty()
    }
}

fn is_quote_line(line: &str) -> bool {
    let line = strip_line_ending(line);
    let trimmed = line.trim_start_matches(' ');
    line.len() - trimmed.len() <= 3 && trimmed.starts_with('>')
}

fn is_indented(line: &str) -> bool {
    let line = strip_line_ending(line);
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    spaces >= 4 || line.starts_with('\t')
}

fn is_list_marker(line: &str) -> bool {
    let line = strip_line_ending(line);
    let spaces = line.bytes().take_while(|byte| *byte == b' ').count();
    if spaces > 3 {
        return false;
    }
    let rest = &line[spaces..];
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if matches!(bytes[0], b'-' | b'+' | b'*') {
        return bytes
            .get(1)
            .is_some_and(|byte| *byte == b' ' || *byte == b'\t');
    }
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 || digits > 9 || digits >= bytes.len() {
        return false;
    }
    if !matches!(bytes[digits], b'.' | b')') {
        return false;
    }
    bytes
        .get(digits + 1)
        .is_some_and(|byte| *byte == b' ' || *byte == b'\t')
}

fn continues_list(line: &str) -> bool {
    if is_list_marker(line) {
        return true;
    }
    let line = strip_line_ending(line);
    if line.starts_with('\t') {
        return true;
    }
    line.bytes().take_while(|byte| *byte == b' ').count() >= 2
}
