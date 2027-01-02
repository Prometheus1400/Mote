// Differential draw machinery adapted from openai/codex at
// 16dc7ef1e1e334790a685683969d64c4190d66e7
// (`codex-rs/tui/src/custom_terminal.rs`: `DrawCommand`, `diff_buffers`,
// `draw`, `ModifierDiff`). Codex is licensed under Apache-2.0; its notice
// and Ratatui's MIT notice are preserved in `third_party/codex/`.
//
// Mote adaptations:
// - No images, pets or optional color-disabling flag.
// - OSC 8 hyperlinks come from Mote's own spans. The caller looks them up by
//   position, since a cell holds none.
// - Cursor movement is relative vertically and column-only horizontally,
//   preserving Mote's cursor-relative top-anchored inline geometry instead
//   of Codex's absolute screen addressing.
// - Draw ends parked at the caller's target row/column so the next live
//   frame knows its cursor anchor.

use std::io;
use std::io::Write;

use crossterm::cursor::{MoveDown, MoveToColumn, MoveUp};
use crossterm::queue;
use crossterm::style::Attribute as CAttribute;
use crossterm::style::Colors;
use crossterm::style::Print;
use crossterm::style::SetAttribute;
use crossterm::style::SetBackgroundColor;
use crossterm::style::SetColors;
use crossterm::style::SetForegroundColor;
use crossterm::terminal::Clear;
use crossterm::terminal::ClearType as CtsClearType;
use ratatui::backend::IntoCrossterm;
use ratatui::buffer::Buffer;
use ratatui::buffer::Cell;
use ratatui::buffer::CellDiffOption;
use ratatui::buffer::CellWidth;
use ratatui::layout::Position;
use ratatui::style::Color;
use ratatui::style::Modifier;

use crate::terminal::frontend::link::{Link, OpenLink};

#[derive(Debug)]
pub(super) enum DrawCommand {
    Put { x: u16, y: u16, cell: Cell },
    ClearToEnd { x: u16, y: u16 },
}

#[expect(
    deprecated,
    reason = "a widget may still set the deprecated `Cell::skip`"
)]
fn is_skip(cell: &Cell) -> bool {
    cell.diff_option == CellDiffOption::Skip
        || (cell.skip && cell.diff_option == CellDiffOption::None)
}

pub(super) fn diff_buffers(a: &Buffer, b: &Buffer) -> Vec<DrawCommand> {
    let next_buffer = &b.content;

    let mut updates = vec![];
    let mut cell_updates = Vec::new();
    let mut last_nonblank_columns = vec![0; a.area.height as usize];
    for y in 0..a.area.height {
        let row_start = y as usize * a.area.width as usize;
        let row_end = row_start + a.area.width as usize;
        let previous_row = &a.content[row_start..row_end];
        let row = &next_buffer[row_start..row_end];

        // Only erase a tail of blanks with the default background. Apple Terminal can
        // lose a background applied by an erase when a later frame clears part of
        // the row. Printed spaces keep their color when the diff skips them.
        let mut last_nonblank_column = 0usize;
        let mut column = 0usize;
        while column < row.len() {
            let cell = &row[column];
            let width = usize::from(cell.cell_width());
            // Ratatui can skip a VS16 emoji's overlay or its removal if either cell stays unchanged.
            if width == 2 && column + 1 < row.len() && cell.symbol().contains('\u{fe0f}') {
                let pair = &row[column..column + 2];
                let old = &previous_row[column..column + 2];
                if pair != old
                    && (pair[1].symbol() != " " || old[1].symbol() != " ")
                    && pair
                        .iter()
                        .all(|c| !is_skip(c) && c.diff_option == CellDiffOption::None)
                {
                    let (x, y) = a.pos_of(row_start + column);
                    cell_updates.extend([(x, y, cell), (x + 1, y, &pair[1])]);
                }
            }
            // A trailing clear must neither swallow a forced repaint nor erase skipped cells.
            if cell.symbol() != " "
                || cell.bg != Color::Reset
                || cell.modifier != Modifier::empty()
                || matches!(
                    cell.diff_option,
                    CellDiffOption::AlwaysUpdate | CellDiffOption::Skip
                )
            {
                last_nonblank_column = column + (width.saturating_sub(1));
            }
            column += width.max(1); // treat zero-width symbols as width 1
        }

        let clear_start = last_nonblank_column + 1;
        if clear_start < row.len() {
            // Equal cached tails need no clear when the buffers reflect the terminal.
            // Viewport invalidation marks old cells, so out-of-band writes force inequality.
            let tail_changed = previous_row[clear_start..] != row[clear_start..];

            // Wide-glyph continuation cells look blank, so an equal tail can still overlap
            // a glyph whose leader lies before the clear boundary.
            let wide_char_overlaps_tail = previous_row[..clear_start]
                .iter()
                .enumerate()
                .rev()
                .find(|(_, cell)| cell.symbol() != " " || cell.cell_width() > 1)
                .is_some_and(|(column, cell)| {
                    column + usize::from(cell.cell_width()) > clear_start
                });
            if tail_changed || wide_char_overlaps_tail {
                let (x, y) = a.pos_of(row_start + clear_start);
                updates.push(DrawCommand::ClearToEnd { x, y });
            }
        }

        last_nonblank_columns[y as usize] = last_nonblank_column as u16;
    }

    let visible_on_blank = Modifier::REVERSED
        .union(Modifier::UNDERLINED)
        .union(Modifier::SLOW_BLINK)
        .union(Modifier::RAPID_BLINK)
        .union(Modifier::CROSSED_OUT);
    let has_visible_style =
        |cell: &Cell| cell.bg != Color::Reset || cell.modifier.intersects(visible_on_blank);

    // Preserve Ratatui's native Skip, AlwaysUpdate, and multi-width diff semantics.
    for (x, y, cell) in a.diff_iter(b) {
        cell_updates.push((x, y, cell));
        let width = cell.cell_width();
        let end = x.saturating_add(width);
        if width < 2 || end >= b.area.right() {
            continue;
        }
        // When a wide glyph overwrites another's leader, Foot can clear the
        // exposed columns even if both buffers store the same styled blanks.
        let previous_end = (x..end)
            .map(|col| col.saturating_add(a[(col, y)].cell_width()))
            .max()
            .unwrap_or(end)
            .min(b.area.right());
        let mut col = end;
        while col < previous_end {
            let exposed = &b[(col, y)];
            if exposed.symbol() == " " && has_visible_style(exposed) && !is_skip(exposed) {
                cell_updates.push((col, y, exposed));
            }
            // Never repaint a continuation inside another new glyph.
            col = col.saturating_add(exposed.cell_width().max(1));
        }
    }
    // Ratatui's ForcedWidth path skips trailing-cell invalidation when a styled wide cell shrinks.
    for (i, (current, previous)) in next_buffer.iter().zip(a.content.iter()).enumerate() {
        let CellDiffOption::ForcedWidth(current_width) = current.diff_option else {
            continue;
        };
        let current_width = usize::from(current_width.get());
        let previous_width = usize::from(previous.cell_width());
        if previous_width <= current_width || !has_visible_style(previous) {
            continue;
        }

        for (index, cell) in next_buffer
            .iter()
            .enumerate()
            .skip(i + current_width)
            .take(previous_width - current_width)
        {
            if !is_skip(cell) {
                let (x, y) = a.pos_of(index);
                cell_updates.push((x, y, cell));
            }
        }
    }
    cell_updates.sort_unstable_by_key(|(x, y, _)| (*y, *x));
    cell_updates.dedup_by_key(|(x, y, _)| (*y, *x));

    // Paint covered spaces before their glyph, but leave visible overlays on top.
    for i in 1..cell_updates.len() {
        let (x, y, cell) = cell_updates[i - 1];
        let (next_x, next_y, next) = cell_updates[i];
        // Some terminals draw • across two columns. Paint its padding first so it
        // cannot overwrite the message, even when only the prefix is redrawn.
        if y == next_y
            && next.symbol() == " "
            && (next_x - x < cell.cell_width() || (cell.symbol() == "•" && next_x == x + 1))
        {
            cell_updates.swap(i - 1, i);
        }
    }

    for (x, y, cell) in cell_updates {
        let row = usize::from(y - a.area.y);
        if x - a.area.x <= last_nonblank_columns[row] {
            updates.push(DrawCommand::Put {
                x,
                y,
                cell: cell.clone(),
            });
        }
    }
    updates
}

fn move_to_row<W: Write>(writer: &mut W, current_row: &mut u16, target_row: u16) -> io::Result<()> {
    if target_row > *current_row {
        queue!(writer, MoveDown(target_row - *current_row))?;
        *current_row = target_row;
    } else if target_row < *current_row {
        queue!(writer, MoveUp(*current_row - target_row))?;
        *current_row = target_row;
    }
    Ok(())
}

/// Draw diff commands relative to `start_row`, then park the cursor at
/// `end_row`/`end_column`. Rows are absolute screen rows but emitted only as
/// relative vertical deltas so native terminal shifts stay authoritative.
pub(super) fn draw_relative<'a, W: Write>(
    writer: &mut W,
    commands: impl Iterator<Item = DrawCommand>,
    link_at: impl Fn(u16, u16) -> Option<&'a Link>,
    start_row: u16,
    end_row: u16,
    end_column: u16,
) -> io::Result<()> {
    let mut fg = Color::Reset;
    let mut bg = Color::Reset;
    let mut modifier = Modifier::empty();
    let mut last_pos: Option<Position> = None;
    let mut current_row = start_row;
    let mut open = OpenLink::default();
    for command in commands {
        let (x, y) = match &command {
            DrawCommand::Put { x, y, .. } => (x, y),
            DrawCommand::ClearToEnd { x, y } => (x, y),
        };
        // Move the cursor if the previous location was not (x - 1, y).
        if !matches!(last_pos, Some(p) if *x == p.x + 1 && *y == p.y) {
            move_to_row(writer, &mut current_row, *y)?;
            queue!(writer, MoveToColumn(*x))?;
        }
        let position = Position { x: *x, y: *y };
        last_pos = Some(position);
        match command {
            DrawCommand::Put { cell, .. } => {
                if cell.modifier != modifier {
                    ModifierDiff {
                        from: modifier,
                        to: cell.modifier,
                    }
                    .queue(writer)?;
                    modifier = cell.modifier;
                }
                if cell.fg != fg || cell.bg != bg {
                    queue!(
                        writer,
                        SetColors(Colors::new(
                            cell.fg.into_crossterm(),
                            cell.bg.into_crossterm()
                        ))
                    )?;
                    fg = cell.fg;
                    bg = cell.bg;
                }
                open.set(writer, link_at(position.x, position.y))?;
                queue!(writer, Print(cell.symbol()))?;
                if cell.cell_width() > 1 {
                    last_pos = None;
                }
            }
            DrawCommand::ClearToEnd { .. } => {
                open.set(writer, None)?;
                queue!(writer, SetAttribute(CAttribute::Reset))?;
                modifier = Modifier::empty();
                fg = Color::Reset;
                bg = Color::Reset;
                queue!(writer, Clear(CtsClearType::UntilNewLine))?;
            }
        }
    }

    open.set(writer, None)?;
    move_to_row(writer, &mut current_row, end_row)?;
    queue!(writer, MoveToColumn(end_column))?;
    queue!(
        writer,
        SetForegroundColor(crossterm::style::Color::Reset),
        SetBackgroundColor(crossterm::style::Color::Reset),
        SetAttribute(CAttribute::Reset),
    )?;
    Ok(())
}

/// The `ModifierDiff` struct is used to calculate the difference between two `Modifier`
/// values. This is useful when updating the terminal display, as it allows for more
/// efficient updates by only sending the necessary changes.
struct ModifierDiff {
    from: Modifier,
    to: Modifier,
}

impl ModifierDiff {
    fn queue<W: Write>(self, w: &mut W) -> io::Result<()> {
        let removed = self.from - self.to;
        if removed.contains(Modifier::REVERSED) {
            queue!(w, SetAttribute(CAttribute::NoReverse))?;
        }
        let intensity = Modifier::BOLD | Modifier::DIM;
        let mut added = self.to - self.from;
        if removed.intersects(intensity) {
            // SGR 22 clears both intensities, including one the next cell may retain.
            queue!(w, SetAttribute(CAttribute::NormalIntensity))?;
            added |= self.to & intensity;
        }
        if removed.contains(Modifier::ITALIC) {
            queue!(w, SetAttribute(CAttribute::NoItalic))?;
        }
        if removed.contains(Modifier::UNDERLINED) {
            queue!(w, SetAttribute(CAttribute::NoUnderline))?;
        }
        if removed.contains(Modifier::CROSSED_OUT) {
            queue!(w, SetAttribute(CAttribute::NotCrossedOut))?;
        }
        if removed.contains(Modifier::SLOW_BLINK) || removed.contains(Modifier::RAPID_BLINK) {
            queue!(w, SetAttribute(CAttribute::NoBlink))?;
        }

        if added.contains(Modifier::REVERSED) {
            queue!(w, SetAttribute(CAttribute::Reverse))?;
        }
        if added.contains(Modifier::BOLD) {
            queue!(w, SetAttribute(CAttribute::Bold))?;
        }
        if added.contains(Modifier::ITALIC) {
            queue!(w, SetAttribute(CAttribute::Italic))?;
        }
        if added.contains(Modifier::UNDERLINED) {
            queue!(w, SetAttribute(CAttribute::Underlined))?;
        }
        if added.contains(Modifier::DIM) {
            queue!(w, SetAttribute(CAttribute::Dim))?;
        }
        if added.contains(Modifier::CROSSED_OUT) {
            queue!(w, SetAttribute(CAttribute::CrossedOut))?;
        }
        if added.contains(Modifier::SLOW_BLINK) {
            queue!(w, SetAttribute(CAttribute::SlowBlink))?;
        }
        if added.contains(Modifier::RAPID_BLINK) {
            queue!(w, SetAttribute(CAttribute::RapidBlink))?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    // Adapted from the `diff_buffers` tests in the pinned Codex
    // `codex-rs/tui/src/custom_terminal.rs` revision named at the top of
    // this file, with Mote's relative draw entry points and no hyperlinks.
    use super::*;
    use std::num::NonZeroU16;

    use ratatui::layout::Rect;
    use ratatui::style::Style;

    #[test]
    fn diff_buffers_only_updates_changed_cells_when_row_tails_are_unchanged() {
        let area = Rect::new(0, 0, 10, 2);
        let mut previous = Buffer::empty(area);
        previous.set_string(0, 0, "-", Style::default());
        previous.set_string(0, 1, "中", Style::default());

        assert_eq!(diff_buffers(&previous, &previous).len(), 0);

        let mut next = previous.clone();
        next.set_string(0, 0, "\\", Style::default());

        let commands = diff_buffers(&previous, &next);
        assert_eq!(commands.len(), 1, "unexpected draw commands: {commands:?}");
        assert!(matches!(
            commands.as_slice(),
            [DrawCommand::Put { x: 0, y: 0, cell }] if cell.symbol() == "\\"
        ));
    }

    #[test]
    fn diff_buffers_does_not_emit_clear_to_end_for_full_width_row() {
        let area = Rect::new(0, 0, 3, 2);
        let previous = Buffer::empty(area);
        let mut next = Buffer::empty(area);

        next.cell_mut((2, 0))
            .expect("cell should exist")
            .set_symbol("X");

        let commands = diff_buffers(&previous, &next);

        let clear_count = commands
            .iter()
            .filter(|command| matches!(command, DrawCommand::ClearToEnd { y, .. } if *y == 0))
            .count();
        assert_eq!(
            0, clear_count,
            "expected diff_buffers not to emit ClearToEnd; commands: {commands:?}",
        );
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, DrawCommand::Put { x: 2, y: 0, .. })),
            "expected diff_buffers to update the final cell; commands: {commands:?}",
        );
    }

    #[test]
    fn diff_buffers_clear_to_end_starts_after_wide_char() {
        let area = Rect::new(0, 0, 10, 1);
        for (before, after) in [("中文", "中"), ("ｶﾞﾞ", "ｶﾞ")] {
            let mut previous = Buffer::empty(area);
            let mut next = Buffer::empty(area);

            previous.set_string(0, 0, before, Style::default());
            next.set_string(0, 0, after, Style::default());

            // Current ratatui's CellWidth reports an extra cell for halfwidth
            // sound marks, so derive the tail boundary from its stored cell.
            let expected_clear = next[(0, 0)].cell_width();
            let commands = diff_buffers(&previous, &next);
            assert!(
                commands.iter().any(|command| matches!(
                    command,
                    DrawCommand::ClearToEnd { x, y: 0 } if *x == expected_clear
                )),
                "expected clear-to-end at {expected_clear} after {before:?} became {after:?}; commands: {commands:?}"
            );
        }
    }

    #[test]
    fn diff_buffers_emits_always_update_cells() {
        for text in ["abc", "a  "] {
            let mut previous = Buffer::with_lines([text]);
            let mut next = Buffer::with_lines([text]);
            previous[(1, 0)].set_diff_option(CellDiffOption::AlwaysUpdate);
            next[(1, 0)].set_diff_option(CellDiffOption::AlwaysUpdate);

            let commands = diff_buffers(&previous, &next);
            assert!(
                commands
                    .iter()
                    .any(|command| matches!(command, DrawCommand::Put { x: 1, y: 0, .. })),
                "expected the always-update cell in {text:?} to be emitted; commands: {commands:?}"
            );
            next[(1, 0)].set_diff_option(CellDiffOption::Skip);
            assert!(diff_buffers(&previous, &next).is_empty());
        }
    }

    #[test]
    fn diff_buffers_clears_styled_trailing_cell_replaced_by_forced_width_cell() {
        let area = Rect::new(0, 0, 7, 1);
        let mut previous = Buffer::empty(area);
        let mut next = Buffer::empty(area);
        previous.set_string(
            0,
            0,
            "漢 tail",
            Style::default()
                .bg(Color::Blue)
                .add_modifier(Modifier::UNDERLINED),
        );
        next.set_string(0, 0, "a tail", Style::default());
        next[(0, 0)]
            .set_symbol("a")
            .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::MIN));

        let commands = diff_buffers(&previous, &next);

        assert!(
            commands
                .iter()
                .any(|command| matches!(command, DrawCommand::Put { x: 1, y: 0, .. })),
            "expected the styled trailing cell to be cleared; commands: {commands:?}"
        );
    }

    #[test]
    fn diff_buffers_preserves_vs16_pair_and_wide_glyph_exposed_background() {
        let area = Rect::new(0, 0, 8, 1);
        let mut previous = Buffer::empty(area);
        let mut next = Buffer::empty(area);
        previous.set_string(0, 0, "ab", Style::default());
        next.set_string(0, 0, "❤️", Style::default());

        let commands = diff_buffers(&previous, &next);
        let puts = commands
            .iter()
            .filter(|command| matches!(command, DrawCommand::Put { .. }))
            .count();
        assert!(
            puts >= 2,
            "VS16 pair must be emitted together: {commands:?}"
        );

        previous.set_string(0, 0, "漢", Style::default());
        next = Buffer::empty(area);
        next.set_string(0, 0, "a", Style::default());
        next[(1, 0)].set_bg(Color::Blue);
        let commands = diff_buffers(&previous, &next);
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, DrawCommand::Put { x: 1, y: 0, .. })),
            "exposed styled column after wide glyph must be painted: {commands:?}"
        );
    }
}
