//! Pure text layout: width-aware wrapping and entry rendering. Source
//! positions (byte offsets into a cumulative preview) are tracked by
//! the core independently of terminal width, so a resize only rewraps
//! text that has not entered scrollback yet.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::contracts::{CallActivity, ChildCallRecord, Entry, Fault, Record, Status};

/// Width in terminal columns of `text`.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Wrap one logical line (no `\n`) to `width` columns, breaking on
/// whitespace where possible and hard-breaking long words. The result
/// always has at least one line.
pub fn wrap_line(line: &str, width: usize) -> Vec<String> {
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
            }
            let mut chunk = String::new();
            let mut chunk_width = 0usize;
            for grapheme in trimmed.graphemes(true) {
                let w = display_width(grapheme);
                if chunk_width + w > width && !chunk.is_empty() {
                    lines.push(std::mem::take(&mut chunk));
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
            current_width = 0;
        }
        if current_width > 0 && !current.ends_with(' ') {
            current.push(' ');
            current_width += 1;
        }
        current.push_str(trimmed);
        current_width += display_width(trimmed);
    }
    lines.push(current);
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
/// rows) renders aligned via [`render_table`]; lines inside a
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
        if line.contains('|') && index + 1 < lines.len() {
            if let Some(aligns) = delimiter_aligns(lines[index + 1]) {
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

/// Render one accepted history record as committed lines.
pub fn render_record(record: &Record, width: usize) -> Vec<String> {
    match &record.entry {
        Entry::User(text) => wrap_prefixed("›", text, width),
        Entry::Assistant(reply) => {
            let mut lines = wrap_text(&reply.text, width);
            for call in &reply.calls {
                let args: String = call
                    .args
                    .chars()
                    .take(80)
                    .collect::<String>()
                    .replace('\n', " ");
                lines.extend(wrap_line(&format!("  → {} {}", call.name, args), width));
            }
            lines
        }
        Entry::Tool(outcome) => {
            let word = match outcome.status {
                Status::Succeeded => "✓",
                Status::Rejected => "⊘",
                Status::Failed => "✗",
                Status::Cancelled => "✗",
                Status::Unresolved => "?",
            };
            let content = outcome.content.replace('\n', " ");
            let content: String = content.chars().take(160).collect();
            let mut lines = wrap_prefixed(word, &content, width);
            for child in &outcome.children {
                lines.extend(wrap_line(&child_line(child), width));
            }
            lines
        }
        Entry::Extension(ext) => wrap_line(&format!("· {}:{}", ext.owner, ext.kind), width),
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

/// Human-readable status word for a compact child record.
fn status_word(status: &Status) -> &'static str {
    match status {
        Status::Succeeded => "succeeded",
        Status::Rejected => "rejected",
        Status::Failed => "failed",
        Status::Cancelled => "cancelled",
        Status::Unresolved => "unresolved",
    }
}

/// Compact summary of one nested call: id, name, parent, and status
/// only (Decision 0038). Child records carry no args or output, so
/// rendering them never dumps intermediate content.
fn child_summary(child: &ChildCallRecord) -> String {
    format!(
        "{} · {} · in {} · {}",
        child.id,
        child.name,
        child.parent,
        status_word(&child.status)
    )
}

fn child_line(child: &ChildCallRecord) -> String {
    format!("  ↳ {}", child_summary(child))
}

/// One-line rendering of a call for the live area.
pub fn render_call(call: &CallActivity) -> String {
    let state = match call.state {
        crate::contracts::CallState::Provisional => "…",
        crate::contracts::CallState::Accepted => "→",
        crate::contracts::CallState::Settled => "✓",
    };
    let parent = match &call.parent {
        Some(parent) => format!(" (in {parent})"),
        None => String::new(),
    };
    let outcome = match &call.outcome {
        Some(outcome) => {
            let content: String = outcome
                .content
                .replace('\n', " ")
                .chars()
                .take(80)
                .collect();
            if outcome.children.is_empty() {
                format!(": {content}")
            } else {
                let children: Vec<String> = outcome.children.iter().map(child_summary).collect();
                format!(": {content} [children: {}]", children.join("; "))
            }
        }
        None => match &call.preview {
            Some(preview) => {
                let preview: String = preview.replace('\n', " ").chars().take(80).collect();
                format!(" {preview}")
            }
            None => String::new(),
        },
    };
    format!("{state} {}{parent}{outcome}", call.name)
}

/// Short human label for a fault, used in status and markers.
pub fn fault_label(fault: &Fault) -> String {
    match fault {
        Fault::Busy => "busy".to_string(),
        Fault::StaleTurn => "stale turn".to_string(),
        Fault::Cancelled => "interrupted".to_string(),
        Fault::Invalid(message) => format!("invalid: {message}"),
        Fault::Extension { owner, message } => format!("extension {owner}: {message}"),
        Fault::Read(message) => format!("read failed: {message}"),
        Fault::Save(message) => format!("save failed: {message}"),
        Fault::Model(error) => {
            let label = match error.stop {
                crate::contracts::Stop::Transient => "model: transient failure".to_string(),
                crate::contracts::Stop::Failed => "model: failed".to_string(),
                crate::contracts::Stop::Truncated => "model: truncated response".to_string(),
                crate::contracts::Stop::ContextOverflow => "model: context overflow".to_string(),
                crate::contracts::Stop::Cancelled => "interrupted".to_string(),
                crate::contracts::Stop::Limit => "model: usage limit reached".to_string(),
                crate::contracts::Stop::AuthDenied => "model: credential denied".to_string(),
            };
            match &error.code {
                Some(code) => format!("{label} ({code})"),
                None => label,
            }
        }
        Fault::Budget => "budget exhausted".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                "✓ review complete",
                "  ↳ r1 · read · in c1 · rejected",
                "  ↳ r2 · edit · in c1 · succeeded",
            ]
        );
    }

    #[test]
    fn tool_record_without_children_is_unchanged() {
        let record = Record {
            pos: 1,
            entry: Entry::Tool(crate::contracts::Outcome::new(
                "c1",
                Status::Succeeded,
                "review complete",
            )),
        };
        assert_eq!(render_record(&record, 120), vec!["✓ review complete"]);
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
            state: crate::contracts::CallState::Settled,
            preview: None,
            outcome: Some(outcome),
        };
        assert_eq!(
            render_call(&call),
            "✓ review: review complete [children: r1 · read · in c1 · rejected]"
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
}
