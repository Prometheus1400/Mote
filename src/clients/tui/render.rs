//! Pure text layout: width-aware wrapping and entry rendering. Source
//! positions (byte offsets into a cumulative preview) are tracked by
//! the core independently of terminal width, so a resize only rewraps
//! text that has not entered scrollback yet.

use crate::clients::tui::shell_view;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::clients::tui::styled::{Padding, Span, StyledLine, Token, tokens, wrap_styled_line};
use crate::clients::tui::tool_presentation::ToolPresentation;
use crate::contracts::{CallActivity, Entry, Record, UserText};

pub mod markdown;
pub mod report;

/// Width in terminal columns of `text`.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Wrap one logical line (no `\n`) to `width` columns, breaking on
/// whitespace where possible and hard-breaking long words. The result
/// always has at least one line.
pub fn wrap_line(line: &str, width: usize) -> Vec<String> {
    wrap_line_capped(line, width, usize::MAX)
}

pub(crate) fn wrap_line_capped(line: &str, width: usize, max_rows: usize) -> Vec<String> {
    if max_rows == 0 {
        return Vec::new();
    }
    let width = width.max(1);
    if display_width(line) <= width {
        return vec![line.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;
    for word in line.split_inclusive(' ') {
        let trimmed = word.trim_end_matches(' ');
        if display_width(trimmed) > width {
            // Hard-break an overlong word by grapheme.
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                if lines.len() == max_rows {
                    return lines;
                }
            }
            let mut chunk = String::new();
            let mut chunk_width = 0usize;
            for grapheme in trimmed.graphemes(true) {
                let w = display_width(grapheme);
                if chunk_width + w > width && !chunk.is_empty() {
                    lines.push(std::mem::take(&mut chunk));
                    if lines.len() == max_rows {
                        return lines;
                    }
                    chunk_width = 0;
                }
                chunk.push_str(grapheme);
                chunk_width += w;
            }
            current = chunk;
            current_width = chunk_width;
            continue;
        }
        let separator = if current.is_empty() || current.ends_with(' ') {
            0
        } else {
            1
        };
        if current_width + separator + display_width(trimmed) > width && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            if lines.len() == max_rows {
                return lines;
            }
            current_width = 0;
        }
        if current_width > 0 && !current.ends_with(' ') {
            current.push(' ');
            current_width += 1;
        }
        current.push_str(trimmed);
        current_width += display_width(trimmed);
    }
    if lines.len() < max_rows {
        lines.push(current);
    }
    lines
}

/// Column alignment declared by a table delimiter cell.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Right,
    Center,
}

/// Fence marker opening/closing a code block: the marker character
/// and the run length. Lines inside a fence are literal text: pipes
/// and blank lines there never start a table or a block boundary.
fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    for marker in ['`', '~'] {
        let run = trimmed.chars().take_while(|c| *c == marker).count();
        if run >= 3 {
            return Some((marker, run));
        }
    }
    None
}

/// Split a table row into trimmed cells. An escaped pipe (`\|`)
/// is a literal pipe inside a cell, not a separator.
fn parse_cells(line: &str) -> Vec<String> {
    const PLACEHOLDER: char = '\u{E000}';
    let protected = line.replace("\\|", &PLACEHOLDER.to_string());
    let trimmed = protected.trim();
    let mut cells: Vec<String> = trimmed
        .split('|')
        .map(|cell| cell.trim().replace(PLACEHOLDER, "|"))
        .collect();
    if trimmed.starts_with('|') && !cells.is_empty() {
        cells.remove(0);
    }
    if trimmed.ends_with('|') && !cells.is_empty() {
        cells.pop();
    }
    cells
}

/// If `line` is a delimiter row (`| :--- | ---: |`), return the
/// per-column alignments.
fn delimiter_aligns(line: &str) -> Option<Vec<Align>> {
    if !line.contains('-') {
        return None;
    }
    let cells = parse_cells(line);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in &cells {
        let (left, right) = (cell.starts_with(':'), cell.ends_with(':'));
        let body = cell.trim_matches(':');
        if body.is_empty() || !body.chars().all(|c| c == '-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => Align::Center,
            (false, true) => Align::Right,
            _ => Align::Left,
        });
    }
    Some(aligns)
}

fn rendered_table_width(widths: &[usize]) -> usize {
    1 + widths.iter().sum::<usize>() + 2 * widths.len() + (widths.len() - 1) + 1
}

/// Render a recognized table (header row first, then body rows)
/// with columns widened to the widest cell and cells padded per
/// the delimiter alignment. Columns shrink toward a 3-column
/// minimum before any cell wraps, so a narrower terminal (or a
/// resize) rewraps the still-live table instead of breaking it
/// into prose. Used identically for live tails and accepted text,
/// so both layouts match.
fn render_table(rows: &[Vec<String>], aligns: &[Align], width: usize) -> Vec<String> {
    let columns = aligns.len();
    let mut widths: Vec<usize> = (0..columns)
        .map(|col| {
            rows.iter()
                .map(|row| row.get(col).map(|cell| display_width(cell)).unwrap_or(0))
                .max()
                .unwrap_or(0)
                .max(3)
        })
        .collect();
    while rendered_table_width(&widths) > width {
        let Some(col) = widths
            .iter()
            .enumerate()
            .filter(|(_, w)| **w > 3)
            .max_by_key(|(_, w)| **w)
            .map(|(index, _)| index)
        else {
            break;
        };
        widths[col] -= 1;
    }
    let delimiter: Vec<String> = aligns
        .iter()
        .enumerate()
        .map(|(col, align)| {
            let w = widths[col];
            match align {
                Align::Left => format!(":{}", "-".repeat(w - 1)),
                Align::Right => format!("{}:", "-".repeat(w - 1)),
                Align::Center => format!(":{}:", "-".repeat(w.saturating_sub(2))),
            }
        })
        .collect();
    let mut rendered: Vec<String> = Vec::new();
    let render_row = |cells: &[String]| -> Vec<String> {
        let wrapped: Vec<Vec<String>> = (0..columns)
            .map(|col| {
                let cell = cells.get(col).map(String::as_str).unwrap_or("");
                wrap_line(cell, widths[col])
            })
            .collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
        (0..height)
            .map(|line| {
                let mut row = String::from("|");
                for col in 0..columns {
                    let sub = wrapped[col].get(line).map(String::as_str).unwrap_or("");
                    let pad = widths[col].saturating_sub(display_width(sub));
                    let (left, right) = match aligns[col] {
                        Align::Left => (0, pad),
                        Align::Right => (pad, 0),
                        Align::Center => (pad / 2, pad - pad / 2),
                    };
                    row.push(' ');
                    row.push_str(&" ".repeat(left));
                    row.push_str(sub);
                    row.push_str(&" ".repeat(right));
                    row.push_str(" |");
                }
                row
            })
            .collect()
    };
    // Even at minimum widths the table may exceed the terminal:
    // keep every cell readable by wrapping the rendered rows.
    let fits = rendered_table_width(&widths) <= width;
    let emit = |lines: Vec<String>, out: &mut Vec<String>| {
        if fits {
            out.extend(lines);
        } else {
            out.extend(wrap_line(&lines.join(" "), width));
        }
    };
    emit(render_row(&rows[0]), &mut rendered);
    emit(render_row(&delimiter), &mut rendered);
    for row in &rows[1..] {
        emit(render_row(row), &mut rendered);
    }
    rendered
}

/// Wrap multi-line text, preserving explicit line breaks. A table
/// (header row immediately followed by a delimiter row, then body
/// rows) renders aligned via `render_table`; lines inside a
/// fenced code block are literal, pipes included. This one layout
/// serves the live streaming tail, stable commits, and accepted
/// history, so a block never changes shape when it is printed.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let marker = fence_marker(line);
        if let Some((open_char, open_len)) = fence {
            out.extend(wrap_line(line, width));
            if marker.is_some_and(|(ch, len)| ch == open_char && len >= open_len) {
                fence = None;
            }
            index += 1;
            continue;
        }
        if let Some(open) = marker {
            fence = Some(open);
            out.extend(wrap_line(line, width));
            index += 1;
            continue;
        }
        if line.contains('|')
            && index + 1 < lines.len()
            && let Some(aligns) = delimiter_aligns(lines[index + 1])
        {
            let header = parse_cells(line);
            if !header.is_empty() && header.len() == aligns.len() {
                let mut rows = vec![header];
                let mut next = index + 2;
                while next < lines.len()
                    && !lines[next].trim().is_empty()
                    && lines[next].contains('|')
                    && fence_marker(lines[next]).is_none()
                {
                    rows.push(parse_cells(lines[next]));
                    next += 1;
                }
                out.extend(render_table(&rows, &aligns, width));
                index = next;
                continue;
            }
        }
        out.extend(wrap_line(line, width));
        index += 1;
    }
    out
}

/// Byte length of the stable prefix of a cumulative preview: every
/// block before the last blank-line separator. The trailing (open)
/// block stays live until more text arrives or the response is
/// accepted, so a block whose layout may still change (an opening
/// table, an unclosed fence) is never frozen early. Blank lines
/// inside a fenced code block are not separators, and a table
/// block only becomes stable once a blank line closes it — a
/// header or delimiter split across updates therefore stays live
/// with the prose before it already printed.
pub fn stable_prefix_len(text: &str) -> usize {
    let mut stable = 0;
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    for chunk in text.split_inclusive('\n') {
        let end = offset + chunk.len();
        let marker = fence_marker(chunk);
        match fence {
            Some((open_char, open_len)) => {
                if marker.is_some_and(|(ch, len)| ch == open_char && len >= open_len) {
                    fence = None;
                }
            }
            None => {
                if chunk.trim().is_empty() {
                    stable = end;
                } else if let Some(open) = marker {
                    fence = Some(open);
                }
            }
        }
        offset = end;
    }
    stable
}

/// Role prefix lines resolved once from a style's `messages({role})`
/// component. Prefixes are emitted exactly as returned, including any
/// spacing, and are applied only to the first line of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessagePrefixes {
    pub user: Vec<StyledLine>,
    pub assistant: Vec<StyledLine>,
    /// Messages a plugin sent to the agent.
    pub message: Vec<StyledLine>,
}

impl Default for MessagePrefixes {
    fn default() -> MessagePrefixes {
        MessagePrefixes {
            user: super::native::user_message_prefix(),
            assistant: Vec::new(),
            message: agent_message_prefix(),
        }
    }
}

/// Bundled marker of a message that a plugin sent to the agent.
pub fn agent_message_prefix() -> Vec<StyledLine> {
    vec![StyledLine::new(vec![Span::new(
        format!("{}◇ ", super::native::GUTTER),
        Token::new(tokens::TEXT_MUTED),
    )])]
}

/// Native label, aligned with the indented body rows.
pub fn thinking_prefix() -> Vec<StyledLine> {
    let token = Token::new(tokens::MESSAGE_THINKING);
    vec![
        StyledLine::new(vec![Span::new("  Thinking", token.clone())]),
        StyledLine::new(vec![Span::new("  ", token)]),
    ]
}

pub fn render_thinking(
    text: &str,
    width: usize,
    style: &markdown::MarkdownStyle,
    prefix: &[StyledLine],
) -> Vec<StyledLine> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let mut body = markdown::render(
        text.trim_matches('\n'),
        message_body_width(width, prefix),
        style,
    );
    for line in &mut body {
        line.background = None;
        for span in &mut line.spans {
            span.token = Token::new(tokens::MESSAGE_THINKING);
            span.background = None;
        }
    }
    apply_message_prefix(prefix, body, true)
}

/// Columns occupied by the inline prefix on the first message row.
pub fn message_prefix_width(prefix: &[StyledLine]) -> usize {
    prefix
        .last()
        .map(|line| display_width(&line.plain_text()))
        .unwrap_or(0)
}

/// Body width left after reserving the inline prefix columns.
pub fn message_body_width(width: usize, prefix: &[StyledLine]) -> usize {
    width.saturating_sub(message_prefix_width(prefix)).max(1)
}

/// Pane columns left for assistant prose. The transcript gutter is drawn
/// beside prose only when the messages hook supplies no assistant prefix.
pub fn assistant_pane_width(width: usize, prefix: &[StyledLine], gutter: usize) -> usize {
    if prefix.is_empty() {
        width.saturating_sub(gutter).max(1)
    } else {
        width
    }
}

/// Body width left for an assistant reply after its prefix and the gutter
/// the transcript draws beside prose without one.
pub fn assistant_body_width(width: usize, prefix: &[StyledLine], gutter: usize) -> usize {
    message_body_width(assistant_pane_width(width, prefix, gutter), prefix)
}

fn indent_line(line: &mut StyledLine, width: usize) {
    if width == 0 || line.spans.is_empty() {
        return;
    }
    line.spans
        .insert(0, Span::new(" ".repeat(width), Token::default()));
}

/// Apply role prefix lines to body rows. `include_marker` emits the
/// prefix before the first row; otherwise rows receive continuation
/// indentation aligned under the body. Empty rows (Markdown separators)
/// stay empty.
pub fn apply_message_prefix(
    prefix: &[StyledLine],
    mut lines: Vec<StyledLine>,
    include_marker: bool,
) -> Vec<StyledLine> {
    let Some(last_prefix) = prefix.last() else {
        return lines;
    };
    if lines.is_empty() {
        return lines;
    }
    let indent = message_prefix_width(prefix);
    if include_marker {
        let mut out = Vec::with_capacity(prefix.len() + lines.len());
        out.extend(prefix[..prefix.len() - 1].iter().cloned());
        let mut first = lines.remove(0);
        let mut spans = last_prefix.spans.clone();
        spans.append(&mut first.spans);
        first.spans = spans;
        if first.background.is_none() {
            first.background = last_prefix.background.clone();
        }
        out.push(first);
        for mut line in lines {
            if !line.plain_text().is_empty() {
                indent_line(&mut line, indent);
            }
            out.push(line);
        }
        out
    } else {
        if indent == 0 {
            return lines;
        }
        for line in &mut lines {
            if !line.plain_text().is_empty() {
                indent_line(line, indent);
            }
        }
        lines
    }
}

/// Render a complete assistant reply body with the active Markdown style,
/// reserving prefix columns and emitting the role prefix once.
pub fn render_assistant_markdown(
    source: &str,
    width: usize,
    gutter: usize,
    style: &markdown::MarkdownStyle,
    prefix: &[StyledLine],
) -> Vec<StyledLine> {
    let source = source.trim_matches('\n');
    if source.trim().is_empty() {
        return Vec::new();
    }
    let body_width = assistant_body_width(width, prefix, gutter);
    apply_message_prefix(prefix, markdown::render(source, body_width, style), true)
}

/// Render a user message with its resolved role prefix. Background and
/// padding on the final prefix line style the whole message: horizontal
/// padding is reserved before wrapping, and top/bottom padding becomes
/// tinted blank rows. Vertical padding is capped so style data cannot
/// allocate an unbounded number of rows. Narrow widths collapse padding,
/// then drop the inline marker when needed to keep message content visible.
pub fn render_user_message(text: &str, width: usize, prefix: &[StyledLine]) -> Vec<StyledLine> {
    user_message(&text.into(), width, prefix)
}

/// The rows of a user's text. A message with chips is wrapped span by span,
/// so that each keeps its colour across rows.
fn user_body(text: &UserText, width: usize) -> Vec<StyledLine> {
    let token = Token::new(tokens::MESSAGE_USER);
    if text.chips.is_empty() {
        return wrap_styled_text(text, width, &token);
    }
    let mut lines = vec![Vec::new()];
    for (piece, chip) in text.pieces() {
        let token = match chip {
            true => Token::new(tokens::ACCENT),
            false => token.clone(),
        };
        for (index, part) in piece.split('\n').enumerate() {
            if index > 0 {
                lines.push(Vec::new());
            }
            if let Some(line) = lines.last_mut()
                && !part.is_empty()
            {
                line.push(Span::new(part, token.clone()));
            }
        }
    }
    lines
        .into_iter()
        .flat_map(|spans| wrap_styled_line(&StyledLine::new(spans), width))
        .collect()
}

fn user_message(text: &UserText, width: usize, prefix: &[StyledLine]) -> Vec<StyledLine> {
    const MAX_VERTICAL_ROWS: usize = 1;
    let width = width.max(1);
    let last_prefix = prefix.last();
    let background = last_prefix.and_then(|line| line.background.clone());
    let padding = last_prefix.map(|line| line.padding).unwrap_or_default();
    let min_content = width.min(2);
    let marker_width = message_prefix_width(prefix);
    let mut left = padding.left.min(width);
    let mut right = padding.right.min(width.saturating_sub(left));
    if marker_width
        .saturating_add(left)
        .saturating_add(right)
        .saturating_add(min_content)
        > width
    {
        left = 0;
        right = 0;
    }
    let keep_marker = marker_width.saturating_add(min_content) <= width;
    if !keep_marker {
        left = 0;
        right = 0;
    }
    let reserved_marker = if keep_marker { marker_width } else { 0 };
    let horizontal = left.saturating_add(right);
    let body_width = width
        .saturating_sub(reserved_marker)
        .saturating_sub(horizontal)
        .max(1);
    let body = user_body(text, body_width);
    let (mut lines, start) = if keep_marker {
        (
            apply_message_prefix(prefix, body, true),
            prefix.len().saturating_sub(1),
        )
    } else {
        (body, 0)
    };
    for line in lines.iter_mut().skip(start) {
        if background.is_some() {
            line.background = background.clone();
        }
        line.padding = Padding::horizontal(left, right);
    }
    // Below the band's minimum width the band loses its vertical padding.
    let vertical = if width < super::native::BAND_VERTICAL_MIN_WIDTH {
        0
    } else {
        MAX_VERTICAL_ROWS
    };
    let top = padding.top.min(vertical);
    let bottom = padding.bottom.min(vertical);
    if top == 0 && bottom == 0 {
        return lines;
    }
    let mut blank = StyledLine::default();
    blank.padding = Padding::horizontal(left, right);
    blank.background = background;
    let mut out = Vec::with_capacity(lines.len() + top + bottom);
    out.extend(std::iter::repeat_n(blank.clone(), top));
    out.append(&mut lines);
    out.extend(std::iter::repeat_n(blank, bottom));
    out
}

fn assistant_call_lines(calls: &[crate::contracts::Call], width: usize) -> Vec<StyledLine> {
    calls
        .iter()
        .flat_map(|call| super::native::call_rows(call, width))
        .collect()
}

/// Render one accepted record independently with its Markdown style and
/// role prefixes. Assistant replies never reuse a live streaming attempt.
pub fn render_record_styled_with_style(
    record: &Record,
    width: usize,
    gutter: usize,
    style: &markdown::MarkdownStyle,
    prefixes: &MessagePrefixes,
) -> Vec<StyledLine> {
    match &record.entry {
        Entry::Assistant(reply) => {
            let mut lines =
                render_assistant_markdown(&reply.text, width, gutter, style, &prefixes.assistant);
            let body_width = message_body_width(width, &prefixes.assistant);
            let calls = assistant_call_lines(&reply.calls, body_width);
            lines.extend(apply_message_prefix(&prefixes.assistant, calls, false));
            lines
        }
        Entry::User(text) => user_message(text, width, &prefixes.user),
        Entry::Message(message) => {
            super::native::agent_message_rows(message, width, &prefixes.message, false)
        }
        _ => render_record_styled(record, width),
    }
}

/// Render one accepted history record as committed lines.
pub fn render_record(record: &Record, width: usize) -> Vec<String> {
    match &record.entry {
        Entry::User(text) => wrap_prefixed("›", &text.shown(), width),
        Entry::Message(message) => {
            super::native::agent_message_rows(message, width, &agent_message_prefix(), false)
                .iter()
                .map(|row| row.plain_text())
                .collect()
        }
        Entry::Assistant(reply) => {
            let mut lines = wrap_text(&reply.text, width);
            for call in &reply.calls {
                lines.extend(
                    super::native::call_rows(call, width)
                        .iter()
                        .flat_map(|row| wrap_line(&row.plain_text(), width)),
                );
            }
            lines
        }
        Entry::Tool(outcome) => super::native::outcome_rows(outcome, width)
            .iter()
            .flat_map(|row| wrap_line(&row.plain_text(), width))
            .collect(),
        // Saved extension state is not transcript text: no row, no gap.
        // A command the user ran is the exception.
        Entry::Extension(_) => shell_view::record_rows(&record.entry, width, false)
            .unwrap_or_default()
            .iter()
            .map(|row| row.plain_text())
            .collect(),
    }
}

fn wrap_prefixed(prefix: &str, text: &str, width: usize) -> Vec<String> {
    let indent = " ".repeat(display_width(prefix) + 1);
    let mut lines = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let body = if index == 0 {
            format!("{prefix} {line}")
        } else {
            format!("{indent}{line}")
        };
        lines.extend(wrap_line(&body, width));
    }
    if lines.is_empty() {
        lines.push(prefix.to_string());
    }
    lines
}

/// Wrap multi-line text into default-token styled lines. Uses the same
/// block/table layout as [`wrap_text`].
pub fn wrap_styled_text(text: &str, width: usize, token: &Token) -> Vec<StyledLine> {
    wrap_text(text, width)
        .into_iter()
        .map(|line| StyledLine::new(vec![Span::new(line, token.clone())]))
        .collect()
}

fn styled_span(text: impl Into<String>, token: &str) -> Span {
    Span::new(text, Token::new(token))
}

fn wrap_styled_prefixed(
    prefix: &str,
    text: &str,
    width: usize,
    prefix_token: &str,
    content_token: &str,
) -> Vec<StyledLine> {
    let indent = " ".repeat(display_width(prefix) + 1);
    let mut lines = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let styled = if index == 0 {
            StyledLine::new(vec![
                styled_span(format!("{prefix} "), prefix_token),
                styled_span(line.to_string(), content_token),
            ])
        } else {
            StyledLine::new(vec![
                styled_span(indent.clone(), prefix_token),
                styled_span(line.to_string(), content_token),
            ])
        };
        lines.extend(wrap_styled_line(&styled, width));
    }
    if lines.is_empty() {
        lines.push(StyledLine::new(vec![styled_span(
            prefix.to_string(),
            prefix_token,
        )]));
    }
    lines
}

/// Structured record rendering: the same visible text as
/// [`render_record`], with semantic spans for prefix, content, tools and
/// child details.
pub fn render_record_styled(record: &Record, width: usize) -> Vec<StyledLine> {
    match &record.entry {
        Entry::User(text) => wrap_styled_prefixed(
            "›",
            &text.shown(),
            width,
            tokens::MESSAGE_USER,
            tokens::MESSAGE_USER,
        ),
        Entry::Message(message) => {
            super::native::agent_message_rows(message, width, &agent_message_prefix(), false)
        }
        Entry::Assistant(reply) => {
            let mut lines =
                wrap_styled_text(&reply.text, width, &Token::new(tokens::MESSAGE_ASSISTANT));
            for call in &reply.calls {
                lines.extend(super::native::call_rows(call, width));
            }
            lines
        }
        Entry::Tool(outcome) => super::native::outcome_rows(outcome, width),
        // Saved extension state is not transcript text: no row, no gap.
        // A command the user ran is the exception.
        Entry::Extension(_) => {
            shell_view::record_rows(&record.entry, width, false).unwrap_or_default()
        }
    }
}

/// The recorded call a live activity stands for, with its outcome if known.
/// Only a preview that is a JSON object is used as arguments.
fn activity_presentation(call: &CallActivity) -> ToolPresentation {
    let args = call
        .preview
        .clone()
        .filter(|preview| {
            serde_json::from_str::<serde_json::Value>(preview).is_ok_and(|value| value.is_object())
        })
        .unwrap_or_default();
    let recorded = crate::contracts::Call {
        id: call.id.clone(),
        name: call.name.clone(),
        args,
    };
    ToolPresentation::from_recorded(&recorded, call.outcome())
}

/// Structured one-row call rendering in the native look. Not clipped; callers
/// wrap it to their width.
pub fn render_call_styled(call: &CallActivity) -> StyledLine {
    super::native::call_header(&activity_presentation(call), usize::MAX)
}

/// The live call header followed by its child calls, in the native look.
pub fn render_call_rows(call: &CallActivity) -> Vec<StyledLine> {
    super::native::call_header_rows(&activity_presentation(call), usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ChildCallRecord, Status};

    #[test]
    fn thinking_renders_muted_markdown_with_an_aligned_label() {
        let rows = render_thinking(
            "**Inspecting main diff**\n\nCheck `src/main.rs` and *tests*.\n\n```rust\nlet ready = true;\n```",
            60,
            &markdown::MarkdownStyle::default(),
            &thinking_prefix(),
        );
        let text = rows.iter().map(StyledLine::plain_text).collect::<Vec<_>>();
        assert_eq!(text[0], "  Thinking");
        assert_eq!(text[1], "  Inspecting main diff");
        assert!(
            text.iter()
                .any(|line| line.contains("Check src/main.rs and tests."))
        );
        assert!(text.iter().any(|line| line.contains("let ready = true;")));
        assert!(
            text.iter()
                .all(|line| line.is_empty() || line.starts_with("  "))
        );
        assert!(
            text.iter()
                .all(|line| !line.contains("**") && !line.contains('`'))
        );
        assert!(
            rows.iter()
                .flat_map(|line| &line.spans)
                .any(|span| { span.text.contains("Inspecting main diff") && span.attributes.bold })
        );
        for line in &rows {
            assert!(line.background.is_none());
            for span in line
                .spans
                .iter()
                .filter(|span| !span.text.trim().is_empty())
            {
                assert_eq!(span.token, Token::new(tokens::MESSAGE_THINKING));
                assert!(span.background.is_none());
            }
        }
    }

    #[test]
    fn thinking_markdown_wraps_with_custom_prefixes_and_omits_empty_content() {
        let style = markdown::MarkdownStyle::default();
        let prefix = vec![StyledLine::plain("~ ")];
        for width in [12, 20, 40] {
            let rows = render_thinking(
                "**Inspecting main diff**\n\n- Check the current branch before changing files.",
                width,
                &style,
                &prefix,
            );
            assert!(rows[0].plain_text().starts_with("~ Inspecting"));
            assert!(
                rows.iter()
                    .all(|line| display_width(line.plain_text().trim_end()) <= width),
                "width {width}: {rows:?}"
            );
            assert!(rows.iter().all(|line| !line.plain_text().contains("**")));
        }
        assert!(render_thinking(" \n ", 40, &style, &prefix).is_empty());
    }

    #[test]
    fn capped_wrap_is_an_exact_uncapped_prefix() {
        for (text, width) in [
            ("a bbbb", 2),
            ("abcdefgh", 3),
            ("a b c d", 2),
            ("https://example.com/a/very/long/path", 8),
        ] {
            let full = wrap_line(text, width);
            for cap in 0..=full.len() + 1 {
                assert_eq!(
                    wrap_line_capped(text, width, cap),
                    full.iter().take(cap).cloned().collect::<Vec<_>>(),
                    "text={text:?}, width={width}, cap={cap}"
                );
            }
        }
        assert_eq!(wrap_line_capped("a bbbb", 2, 1), ["a"]);
    }

    #[test]
    fn wrap_breaks_on_words_and_hard_breaks_long_words() {
        assert_eq!(wrap_line("one two three", 7), vec!["one two", "three"]);
        assert_eq!(wrap_line("abcdefgh", 3), vec!["abc", "def", "gh"]);
        assert_eq!(wrap_line("", 10), vec![""]);
        assert_eq!(wrap_text("a b\nc", 10), vec!["a b", "c"]);
    }

    #[test]
    fn table_aligns_and_widens_to_widest_cell_when_closed() {
        let text = "| Name | Done |\n|:---|---:|\n| a | yes |\n| longername | no |\n";
        assert_eq!(
            wrap_text(text, 40),
            vec![
                "| Name       | Done |",
                "| :--------- | ---: |",
                "| a          |  yes |",
                "| longername |   no |",
                "",
            ]
        );
    }

    #[test]
    fn table_header_delimiter_split_across_updates_stays_prose() {
        // No delimiter row yet: the header cannot be a table.
        assert_eq!(
            wrap_text("prose\n\n| a | b |", 40),
            vec!["prose", "", "| a | b |"]
        );
        // A partial delimiter (one cell) does not match either.
        assert_eq!(
            wrap_text("prose\n\n| a | b |\n| ---", 40),
            vec!["prose", "", "| a | b |", "| ---"]
        );
        // Once the delimiter completes, the same text is a table.
        let lines = wrap_text("prose\n\n| a | b |\n|---|---|\n| x | y |", 40);
        assert_eq!(lines[2], "| a   | b   |");
        assert_eq!(lines[4], "| x   | y   |");
    }

    #[test]
    fn pipes_inside_code_fence_are_literal() {
        let text = "```\n| a | b |\n|---|---|\n\nstill code | x\n```\n\n| h |\n|---|\n| v |";
        let lines = wrap_text(text, 40);
        assert_eq!(
            lines[..6],
            ["```", "| a | b |", "|---|---|", "", "still code | x", "```"]
        );
        // The real table after the fence still aligns.
        assert_eq!(lines[7..], ["| h   |", "| :-- |", "| v   |"]);
    }

    #[test]
    fn table_final_line_without_newline_is_rendered() {
        let lines = wrap_text("| a |\n|---|\n| x |", 40);
        assert_eq!(lines, vec!["| a   |", "| :-- |", "| x   |"]);
    }

    #[test]
    fn table_resize_shrinks_columns_instead_of_breaking() {
        let text = "| Name | Done |\n|---|---|\n| longername | no |";
        let lines = wrap_text(text, 20);
        assert!(lines.iter().all(|line| display_width(line) <= 20));
        // Columns shrink (10 -> 9) and the long cell wraps inside
        // its column; the table structure survives the resize.
        assert!(lines.iter().any(|line| line.contains("longernam")));
        assert!(lines.iter().all(|line| line.starts_with('|')));
    }

    fn tool_record_with_children() -> Record {
        let mut outcome =
            crate::contracts::Outcome::new("c1", Status::Succeeded, "review complete");
        outcome.children = vec![
            ChildCallRecord::new("r1", "read", "c1", Status::Rejected),
            ChildCallRecord::new("r2", "edit", "c1", Status::Succeeded),
        ];
        Record {
            pos: 1,
            entry: Entry::Tool(outcome),
        }
    }

    #[test]
    fn tool_record_renders_persisted_children_compactly() {
        // Decision 0038: each child shows id, name, parent, and
        // status; records carry no intermediate content to dump.
        assert_eq!(
            render_record(&tool_record_with_children(), 120),
            vec![
                " • tool",
                "   × read  denied",
                "   • edit",
                "   review complete",
            ]
        );
    }

    #[test]
    fn tool_record_without_children_renders_one_call() {
        let record = Record {
            pos: 1,
            entry: Entry::Tool(crate::contracts::Outcome::new(
                "c1",
                Status::Succeeded,
                "review complete",
            )),
        };
        assert_eq!(
            render_record(&record, 120),
            vec![" • tool", "   review complete"]
        );
    }

    #[test]
    fn live_parent_outcome_renders_child_records_without_contents() {
        let mut outcome =
            crate::contracts::Outcome::new("c1", Status::Succeeded, "review complete");
        outcome.children = vec![ChildCallRecord::new("r1", "read", "c1", Status::Rejected)];
        let call = CallActivity {
            id: "c1".to_string(),
            name: "review".to_string(),
            parent: None,
            state: crate::contracts::CallState::Settled(outcome),
            preview: None,
        };
        assert_eq!(render_call_styled(&call).plain_text(), " • review");
        assert_eq!(
            render_call_rows(&call)
                .iter()
                .map(StyledLine::plain_text)
                .collect::<Vec<_>>(),
            vec![" • review", "   × read  denied"]
        );
    }

    #[test]
    fn stable_prefix_ignores_blank_lines_inside_fences_and_open_tables() {
        // Blank line inside the fence is not a boundary; the one
        // after the closing fence is (offset 20).
        assert_eq!(stable_prefix_len("```\ncode\n\nmore\n```\n\ntail"), 20);
        // Table still open at end of preview: only prose is stable.
        assert_eq!(stable_prefix_len("prose\n\n| a |\n|---|\n| x |"), 7);
        // Blank line closes the table (offset 26).
        assert_eq!(
            stable_prefix_len("prose\n\n| a |\n|---|\n| x |\n\nopen"),
            26
        );
    }

    #[test]
    fn stable_prefix_covers_blocks_before_last_blank_line() {
        assert_eq!(stable_prefix_len("only open"), 0);
        assert_eq!(stable_prefix_len("one\n\ntwo"), 5);
        assert_eq!(stable_prefix_len("one\n\ntwo\n\nthree"), 10);
        assert_eq!(stable_prefix_len("one\n"), 0);
    }

    #[test]
    fn extension_records_render_no_rows_for_any_owner() {
        let record = |owner: &str, kind: &str| Record {
            pos: crate::contracts::Pos::default(),
            entry: Entry::Extension(crate::contracts::ExtensionEntry {
                owner: owner.to_string(),
                kind: kind.to_string(),
                payload: serde_json::json!({"requested": "high"}),
            }),
        };
        for (owner, kind) in [
            (crate::contracts::EFFORT_OWNER, "selected"),
            (crate::contracts::MODEL_OWNER, "selected"),
            ("ext.plugin", "selected"),
            ("fixture.context", "policy"),
        ] {
            assert!(
                render_record(&record(owner, kind), 40).is_empty(),
                "{owner}:{kind} plain"
            );
            assert!(
                render_record_styled(&record(owner, kind), 40).is_empty(),
                "{owner}:{kind} styled"
            );
        }
    }
}
