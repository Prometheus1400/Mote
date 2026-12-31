//! Terminal geometry regressions against emitted bytes interpreted by a
//! small offline VT screen. No provider, TTY, or terminal query is involved.
//!
//! Scroll-region committed-row insertion and the full-screen fallback
//! adapt openai/codex at 16dc7ef1e1e334790a685683969d64c4190d66e7
//! (`codex-rs/tui/src/insert_history.rs` and
//! `codex-rs/tui/src/tui/scrollback.rs`). The emulator adds resize
//! reflow and cursor-relative clearing regressions for Mote.

use mote::contracts::UserText;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use mote::terminal::{
    Attributes, Caret, Color, OutputSink, Palette, RatatuiSink, ResolvedStyle, Span, StyledLine,
    Token, tokens, wrap_styled_line,
};

struct GeometryPalette;

impl Palette for GeometryPalette {
    fn resolve(&self, token: &Token) -> ResolvedStyle {
        ResolvedStyle {
            foreground: Color::Default,
            background: if token.as_str() == tokens::DIFF_ADDED_BACKGROUND {
                Color::Rgb(1, 2, 3)
            } else {
                Color::Default
            },
            attributes: Attributes::NONE,
        }
    }
}
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Default)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl SharedWriter {
    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct Screen {
    cols: usize,
    rows: usize,
    x: usize,
    y: usize,
    scroll_top: usize,
    scroll_bottom: usize,
    grid: Vec<Vec<String>>,
}

impl Screen {
    fn blank(cols: usize, rows: usize) -> Screen {
        Screen {
            cols,
            rows,
            x: 0,
            y: 0,
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
            grid: vec![vec![" ".to_string(); cols]; rows],
        }
    }

    fn text_rows(&self) -> Vec<String> {
        self.grid.iter().map(|row| row.concat()).collect()
    }
}

fn cell_width(symbol: &str) -> usize {
    symbol
        .chars()
        .next()
        .and_then(UnicodeWidthChar::width)
        .unwrap_or(1)
}

fn row_trim(row: &[String]) -> String {
    row.concat().trim_end().to_string()
}

struct Terminal {
    main: Screen,
    alt: Option<Screen>,
    scrollback: Vec<String>,
    saw_purge_scrollback: bool,
    purge_scrollback_enabled: bool,
    visible_clear_enabled: bool,
    restore_on_grow: bool,
    pending_restore: Vec<Vec<String>>,
    synchronized_updates: usize,
    synchronized_open: bool,
    synchronized_unbalanced: bool,
    cursor_visible: bool,
    /// The last DECSCUSR shape asked for; 0 is the user's own.
    cursor_shape: usize,
}

impl Terminal {
    fn new(cols: usize, rows: usize) -> Terminal {
        Terminal {
            main: Screen::blank(cols, rows),
            alt: None,
            scrollback: Vec::new(),
            saw_purge_scrollback: false,
            purge_scrollback_enabled: true,
            visible_clear_enabled: true,
            restore_on_grow: false,
            pending_restore: Vec::new(),
            synchronized_updates: 0,
            synchronized_open: false,
            synchronized_unbalanced: false,
            cursor_visible: true,
            cursor_shape: 0,
        }
    }

    fn restore_on_grow(&mut self, enabled: bool) {
        self.restore_on_grow = enabled;
    }

    fn ignore_scrollback_purge(&mut self) {
        self.purge_scrollback_enabled = false;
    }

    fn ignore_visible_clear(&mut self) {
        self.visible_clear_enabled = false;
    }

    fn active(&self) -> &Screen {
        self.alt.as_ref().unwrap_or(&self.main)
    }

    fn active_mut(&mut self) -> &mut Screen {
        self.alt.as_mut().unwrap_or(&mut self.main)
    }

    fn feed(&mut self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\x1b' => {
                    if chars.peek() == Some(&'[') {
                        chars.next();
                        let mut seq = String::new();
                        for next in chars.by_ref() {
                            if ('@'..='~').contains(&next) {
                                self.csi(&seq, next);
                                break;
                            }
                            seq.push(next);
                        }
                    } else if let Some(next) = chars.next()
                        && next == ']'
                    {
                        // OSC: ignore until BEL or ST.
                        for osc in chars.by_ref() {
                            if osc == '\x07' {
                                break;
                            }
                        }
                    }
                }
                '\r' => self.active_mut().x = 0,
                '\n' => self.line_feed(),
                ch if ch.is_control() => {}
                ch => self.put_char(ch),
            }
        }
    }

    fn csi(&mut self, seq: &str, final_ch: char) {
        if seq.starts_with('?') {
            if seq == "?25" {
                self.cursor_visible = final_ch == 'h';
            } else if final_ch == 'h' && seq == "?1049" {
                let (cols, rows) = (self.main.cols, self.main.rows);
                self.alt = Some(Screen::blank(cols, rows));
            } else if final_ch == 'l' && seq == "?1049" {
                self.alt = None;
            } else if seq == "?2026" && final_ch == 'h' {
                if self.synchronized_open {
                    self.synchronized_unbalanced = true;
                }
                self.synchronized_open = true;
                self.synchronized_updates += 1;
            } else if seq == "?2026" && final_ch == 'l' {
                if !self.synchronized_open {
                    self.synchronized_unbalanced = true;
                }
                self.synchronized_open = false;
            }
            return;
        }
        if final_ch == 'q'
            && let Some(shape) = seq.strip_suffix(' ')
        {
            self.cursor_shape = shape.parse().unwrap_or(0);
            return;
        }
        let params: Vec<usize> = if seq.is_empty() {
            Vec::new()
        } else {
            seq.split(';')
                .map(|part| part.parse::<usize>().unwrap_or(0))
                .collect()
        };
        match final_ch {
            'A' => {
                let count = params.first().copied().unwrap_or(1).max(1);
                let screen = self.active_mut();
                screen.y = screen.y.saturating_sub(count);
            }
            'B' => {
                let count = params.first().copied().unwrap_or(1).max(1);
                let screen = self.active_mut();
                screen.y = (screen.y + count).min(screen.rows.saturating_sub(1));
            }
            'C' => {
                let count = params.first().copied().unwrap_or(1).max(1);
                let screen = self.active_mut();
                screen.x = (screen.x + count).min(screen.cols.saturating_sub(1));
            }
            'D' => {
                let count = params.first().copied().unwrap_or(1).max(1);
                let screen = self.active_mut();
                screen.x = screen.x.saturating_sub(count);
            }
            'H' | 'f' => {
                let row = params.first().copied().unwrap_or(1).max(1) - 1;
                let col = params.get(1).copied().unwrap_or(1).max(1) - 1;
                let screen = self.active_mut();
                screen.y = row.min(screen.rows.saturating_sub(1));
                screen.x = col.min(screen.cols.saturating_sub(1));
            }
            'J' => {
                let mode = params.first().copied().unwrap_or(0);
                match mode {
                    3 => {
                        self.saw_purge_scrollback = true;
                        if self.purge_scrollback_enabled {
                            self.scrollback.clear();
                        }
                    }
                    2 => {
                        if self.visible_clear_enabled {
                            let screen = self.active_mut();
                            for row in &mut screen.grid {
                                row.fill(" ".to_string());
                            }
                        }
                    }
                    0 => {
                        let (cols, x, y) = {
                            let screen = self.active();
                            (screen.cols, screen.x, screen.y)
                        };
                        let screen = self.active_mut();
                        let col = x.min(cols);
                        screen.grid[y][col..].fill(" ".to_string());
                        for row in &mut screen.grid[(y + 1).min(screen.rows)..] {
                            row.fill(" ".to_string());
                        }
                    }
                    _ => {}
                }
            }
            'K' => {
                let mode = params.first().copied().unwrap_or(0);
                let (cols, x, y) = {
                    let screen = self.active();
                    (screen.cols, screen.x, screen.y)
                };
                let col = x.min(cols.saturating_sub(1));
                let screen = self.active_mut();
                let row = &mut screen.grid[y];
                match mode {
                    2 => row.fill(" ".to_string()),
                    0 => row[col..].fill(" ".to_string()),
                    1 => row[..=col].fill(" ".to_string()),
                    _ => {}
                }
            }
            'M' => {
                let count = params.first().copied().unwrap_or(1).max(1);
                let (cols, y, top, bottom) = {
                    let screen = self.active();
                    (
                        screen.cols,
                        screen.y,
                        screen.scroll_top,
                        screen.scroll_bottom,
                    )
                };
                if (top..=bottom).contains(&y) {
                    let screen = self.active_mut();
                    let end = (y + count).min(bottom + 1);
                    let blank = end - y;
                    screen.grid.drain(y..end);
                    let insert_at = bottom.saturating_add(1).saturating_sub(blank);
                    for _ in 0..blank {
                        screen.grid.insert(insert_at, vec![" ".to_string(); cols]);
                    }
                    // Keep the grid at screen height; trimming above was
                    // only within the scroll region.
                    screen.grid.truncate(screen.rows);
                }
            }
            'L' => {
                let count = params.first().copied().unwrap_or(1).max(1);
                let (cols, y, top, bottom) = {
                    let screen = self.active();
                    (
                        screen.cols,
                        screen.y,
                        screen.scroll_top,
                        screen.scroll_bottom,
                    )
                };
                if (top..=bottom).contains(&y) {
                    let screen = self.active_mut();
                    let room = bottom + 1 - y;
                    let blank = count.min(room);
                    for _ in 0..blank {
                        screen.grid.remove(bottom);
                        screen.grid.insert(y, vec![" ".to_string(); cols]);
                    }
                }
            }
            'r' => {
                let top = params.first().copied().unwrap_or(1).max(1) - 1;
                let bottom_param = params.get(1).copied().unwrap_or(0);
                let screen = self.active_mut();
                let bottom = if bottom_param == 0 {
                    screen.rows.saturating_sub(1)
                } else {
                    (bottom_param - 1).min(screen.rows.saturating_sub(1))
                };
                if top <= bottom {
                    screen.scroll_top = top;
                    screen.scroll_bottom = bottom;
                } else {
                    screen.scroll_top = 0;
                    screen.scroll_bottom = screen.rows.saturating_sub(1);
                }
            }
            'G' => {
                let column = params.first().copied().unwrap_or(1).max(1) - 1;
                let screen = self.active_mut();
                screen.x = column.min(screen.cols.saturating_sub(1));
            }
            _ => {}
        }
    }

    fn line_feed(&mut self) {
        let (y, rows, bottom) = {
            let screen = self.active();
            (screen.y, screen.rows, screen.scroll_bottom)
        };
        if y == bottom {
            self.scroll_up(1);
        } else if y + 1 < rows {
            self.active_mut().y = y + 1;
        }
    }

    fn scroll_up(&mut self, count: usize) {
        for _ in 0..count {
            let (cols, top, bottom, is_alt) = {
                let screen = self.active();
                (
                    screen.cols,
                    screen.scroll_top,
                    screen.scroll_bottom,
                    self.alt.is_some(),
                )
            };
            let removed = {
                let screen = self.active_mut();
                let removed = screen.grid.remove(top);
                screen.grid.insert(bottom, vec![" ".to_string(); cols]);
                removed
            };
            if !is_alt && top == 0 {
                self.scrollback.push(row_trim(&removed));
            }
        }
    }

    fn put_char(&mut self, ch: char) {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width == 0 {
            let screen = self.active_mut();
            if screen.x > 0 {
                let col = screen.x.saturating_sub(1).min(screen.cols - 1);
                screen.grid[screen.y][col].push(ch);
            }
            return;
        }
        let width = width.min(2);
        let wraps = {
            let screen = self.active();
            screen.x >= screen.cols || screen.x + width > screen.cols
        };
        if wraps {
            self.active_mut().x = 0;
            self.line_feed();
        }
        let (cols, x, y) = {
            let screen = self.active();
            (screen.cols, screen.x, screen.y)
        };
        {
            let screen = self.active_mut();
            let row = &mut screen.grid[y];
            for col in x..(x + width).min(cols) {
                if row[col].is_empty() {
                    if col > 0 && cell_width(&row[col - 1]) > 1 {
                        row[col - 1] = " ".to_string();
                    }
                } else if cell_width(&row[col]) > 1 && col + 1 < cols {
                    row[col + 1] = " ".to_string();
                }
                row[col] = " ".to_string();
            }
            row[x] = ch.to_string();
            if width == 2 && x + 1 < cols {
                row[x + 1] = String::new();
            }
            screen.x = x + width;
        }
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        let main = std::mem::replace(&mut self.main, Screen::blank(1, 1));
        self.main = resize_screen(
            main,
            cols,
            rows,
            Some(&mut self.scrollback),
            self.restore_on_grow,
            &mut self.pending_restore,
        );
        if let Some(alt) = self.alt.take() {
            self.alt = Some(resize_screen(
                alt,
                cols,
                rows,
                None,
                false,
                &mut self.pending_restore,
            ));
        }
    }

    fn main_text(&self) -> String {
        let mut combined = self.scrollback.join("\n");
        combined.push('\n');
        for row in self.main.text_rows() {
            combined.push_str(row.trim_end());
            combined.push('\n');
        }
        combined
    }
}

fn resize_screen(
    mut screen: Screen,
    cols: usize,
    rows: usize,
    mut scrollback: Option<&mut Vec<String>>,
    restore_on_grow: bool,
    pending_restore: &mut Vec<Vec<String>>,
) -> Screen {
    let old_cols = screen.cols;
    if cols < old_cols {
        // Model native wrapping of the active logical rows at the new
        // width. Trailing empty viewport rows are not committed content
        // and do not force content into scrollback; only expanded rows
        // beyond the new screen height scroll off the top.
        let content_rows = screen
            .grid
            .iter()
            .rposition(|row| row.iter().any(|cell| !cell.trim().is_empty()))
            .map(|index| index + 1)
            .unwrap_or(0);
        let mut expanded = Vec::new();
        let mut cursor_row = None;
        for (index, row) in screen.grid.iter().take(content_rows).enumerate() {
            let used = row
                .iter()
                .rposition(|cell| !cell.trim().is_empty())
                .map(|last| last + 1)
                .unwrap_or(0);
            let chunks = if used == 0 { 1 } else { used.div_ceil(cols) };
            if index == screen.y {
                cursor_row = Some(expanded.len() + (screen.x / cols).min(chunks - 1));
            }
            for chunk in 0..chunks {
                let mut next = vec![" ".to_string(); cols];
                for (col, cell) in next.iter_mut().enumerate() {
                    let source = chunk * cols + col;
                    if source < old_cols {
                        *cell = row[source].clone();
                    }
                }
                expanded.push(next);
            }
        }
        let overflow = expanded.len().saturating_sub(screen.rows);
        if overflow > 0 {
            let drained: Vec<String> = expanded
                .drain(0..overflow)
                .map(|row| row_trim(&row))
                .collect();
            if let Some(scrollback) = scrollback.as_deref_mut() {
                scrollback.extend(drained);
            }
            if let Some(row) = cursor_row.as_mut() {
                *row = row.saturating_sub(overflow);
            }
        }
        while expanded.len() < screen.rows {
            expanded.push(vec![" ".to_string(); cols]);
        }
        expanded.truncate(screen.rows);
        let cursor_row = cursor_row
            .or_else(|| (screen.y < content_rows).then_some(screen.y))
            .unwrap_or_else(|| {
                content_rows
                    .saturating_sub(1)
                    .min(screen.rows.saturating_sub(1))
            });
        screen.grid = expanded;
        screen.y = cursor_row.min(screen.rows.saturating_sub(1));
        screen.x %= cols;
    } else if cols > old_cols {
        for row in &mut screen.grid {
            row.resize(cols, " ".to_string());
        }
        screen.x = screen.x.min(cols.saturating_sub(1));
    }
    screen.cols = cols;

    let old_rows = screen.rows;
    if rows < old_rows {
        // Height shrink keeps the cursor visible: rows above the new
        // height only move out when the cursor would otherwise fall off
        // the bottom. Remaining bottom rows are cropped.
        let shift = screen.y.saturating_sub(rows.saturating_sub(1));
        for _ in 0..shift {
            let row = screen.grid.remove(0);
            if restore_on_grow {
                let mut restored = vec![" ".to_string(); cols];
                for (slot, cell) in restored.iter_mut().zip(&row) {
                    *slot = cell.clone();
                }
                pending_restore.push(restored);
            }
            if let Some(scrollback) = scrollback.as_deref_mut() {
                scrollback.push(row_trim(&row));
            }
        }
        screen.y = screen.y.saturating_sub(shift);
        screen.grid.truncate(rows);
    } else if rows > old_rows {
        let extra = rows - old_rows;
        let mut shift = 0;
        if restore_on_grow {
            for _ in 0..extra {
                let Some(row) = pending_restore.pop() else {
                    break;
                };
                if let Some(scrollback) = scrollback.as_deref_mut()
                    && let Some(index) = scrollback
                        .iter()
                        .rposition(|saved| *saved == row_trim(&row))
                {
                    scrollback.remove(index);
                }
                screen.grid.insert(0, row);
                shift += 1;
            }
        }
        while screen.grid.len() < rows {
            screen.grid.push(vec![" ".to_string(); cols]);
        }
        screen.grid.truncate(rows);
        screen.y = (screen.y + shift).min(rows.saturating_sub(1));
    }
    screen.rows = rows;
    screen.scroll_top = 0;
    screen.scroll_bottom = rows.saturating_sub(1);
    screen.y = screen.y.min(rows.saturating_sub(1));
    screen.x = screen.x.min(cols.saturating_sub(1));
    screen
}

fn occurrences(haystack: &str, needle: &str) -> usize {
    haystack.match_indices(needle).count()
}

fn pump(term: &mut Terminal, writer: &SharedWriter, seen: &mut usize) {
    let bytes = writer.bytes();
    term.feed(&bytes[*seen..]);
    *seen = bytes.len();
}

#[test]
fn wide_cjk_committed_rows_keep_glyphs_contiguous() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(100, 12);
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 100, 12).unwrap();
    let cjk = "界".repeat(39);
    sink.commit(&[format!("BEGIN {cjk} END"), "tail".to_string()])
        .unwrap();
    sink.finish().unwrap();
    term.feed(&writer.bytes());

    let expected = format!("BEGIN {cjk} END");
    assert!(
        term.main_text().contains(&expected),
        "wide glyph row must be emitted contiguously, without spaces in wide continuation cells"
    );
    assert!(!term.saw_purge_scrollback);
}

#[test]
fn wide_cjk_wrapped_startup_preserves_all_39_glyphs() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 20);
    let cjk = "界".repeat(39);
    let wrapped = wrap_styled_line(&StyledLine::plain(cjk.clone()), 40)
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>();
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 20).unwrap();
    sink.commit(&wrapped).unwrap();
    term.feed(&writer.bytes());

    let combined = term.main_text();
    let count = combined.chars().filter(|ch| *ch == '界').count();
    assert_eq!(
        count,
        39,
        "all wrapped wide glyphs survive: main={:?} scrollback={:?}",
        term.main.text_rows(),
        term.scrollback
    );
    for row in term.scrollback.iter().chain(term.main.text_rows().iter()) {
        if row.contains('界') {
            let trimmed = row.trim();
            assert!(
                !trimmed.contains(' '),
                "wrapped wide glyph row has no injected spacing: {trimmed:?}"
            );
        }
    }
}

#[test]
fn resize_preserves_committed_history_without_stale_live_duplicates() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8).unwrap();
    let live = ["LIVE-A".to_string(), "LIVE-B".to_string()];
    sink.live(&live).unwrap();
    for index in 0..4 {
        sink.commit(&[format!("MSG-{index}")]).unwrap();
    }
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 5);
    sink.resize(30, 5).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.commit(&["MSG-AFTER-SHRINK".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 8);
    sink.resize(30, 8).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 3);
    sink.resize(30, 3).unwrap();
    pump(&mut term, &writer, &mut seen);

    // On a 3-row screen the next commit must clear old live rows before
    // scrolling committed history into native scrollback.
    sink.commit(&["MSG-SMALL".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 6);
    sink.resize(30, 6).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.finish().unwrap();
    pump(&mut term, &writer, &mut seen);

    let text = term.main_text();
    for needle in [
        "LIVE-A",
        "LIVE-B",
        "MSG-0",
        "MSG-1",
        "MSG-2",
        "MSG-3",
        "MSG-AFTER-SHRINK",
        "MSG-SMALL",
    ] {
        assert_eq!(
            occurrences(&text, needle),
            1,
            "{needle} must occur exactly once after resizing: {text:?}"
        );
    }
    assert_eq!(
        occurrences(&term.scrollback.join("\n"), "LIVE-A"),
        0,
        "live rows must never be pushed into native scrollback as stale duplicates"
    );
    assert_eq!(occurrences(&term.scrollback.join("\n"), "LIVE-B"), 0);
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "MSG-SMALL");
    assert_eq!(rows[1].trim(), "LIVE-A");
    assert_eq!(rows[2].trim(), "LIVE-B");
    assert!(
        rows[3..].iter().all(|row| row.trim().is_empty()),
        "unused rows stay below the top-anchored live frame: {rows:?}"
    );
    assert!(!term.saw_purge_scrollback, "scrollback is never purged");
}

#[test]
fn narrow_resize_reflows_live_rows_without_touching_history() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 12);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 12, 40, 12).unwrap();
    sink.live(&["W".repeat(40), "LIVE-END".to_string()])
        .unwrap();
    for index in 0..4 {
        sink.commit(&[format!("MSG-{index}")]).unwrap();
    }
    pump(&mut term, &writer, &mut seen);

    term.resize(17, 12);
    sink.resize(17, 12).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert!(
        !term.scrollback.iter().any(|row| row.contains('W')),
        "wrapped old live rows must be cleared, not left in scrollback: {:?}",
        term.scrollback
    );
    let rows = term.main.text_rows();
    for (index, expected) in ["MSG-0", "MSG-1", "MSG-2", "MSG-3"].iter().enumerate() {
        assert_eq!(rows[index].trim(), *expected);
    }
    assert!(
        !rows[8].contains('W') && !rows[9].contains('W'),
        "old wrapped live chunks were cleared: {rows:?}"
    );
    assert!(
        rows[4].starts_with("WWWWWWWWWWWWWWWWW"),
        "live frame immediately follows history at the new width: {rows:?}"
    );
    assert_eq!(rows[5].trim(), "LIVE-END");
    assert!(rows[6..].iter().all(|row| row.trim().is_empty()));

    sink.commit(&["AFTER-NARROW".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);
    let text = term.main_text();
    for needle in [
        "MSG-0",
        "MSG-1",
        "MSG-2",
        "MSG-3",
        "AFTER-NARROW",
        "LIVE-END",
    ] {
        assert_eq!(
            occurrences(&text, needle),
            1,
            "{needle} must occur exactly once after narrowing: {text:?}"
        );
    }
    assert_eq!(
        term.scrollback
            .iter()
            .filter(|row| row.contains('W'))
            .count(),
        0
    );
    assert!(!term.saw_purge_scrollback);
}

#[test]
fn live_height_shrink_does_not_leave_gap_in_history() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 24, 10).unwrap();
    sink.live(&[
        "LIVE-1".to_string(),
        "LIVE-2".to_string(),
        "LIVE-3".to_string(),
        "LIVE-4".to_string(),
    ])
    .unwrap();
    sink.commit(&["H0".to_string()]).unwrap();
    sink.commit(&["H1".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);

    sink.live(&["TAIL-1".to_string(), "TAIL-2".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    for line in ["H2", "H3", "H4", "H5"] {
        sink.commit(&[line.to_string()]).unwrap();
    }
    sink.finish().unwrap();
    pump(&mut term, &writer, &mut seen);

    let text = term.main_text();
    for needle in ["H0", "H1", "H2", "H3", "H4", "H5", "TAIL-1", "TAIL-2"] {
        assert_eq!(occurrences(&text, needle), 1, "{needle}: {text:?}");
    }
    let start = text.find("H0").unwrap();
    let end = text.find("H5").unwrap() + 2;
    assert_eq!(
        text[start..end]
            .lines()
            .filter(|line| line.trim().is_empty())
            .count(),
        0,
        "commits fill the gap without inserting blank history rows: {:?}",
        &text[start..end]
    );
    for stale in ["LIVE-1", "LIVE-2", "LIVE-3", "LIVE-4"] {
        assert_eq!(occurrences(&text, stale), 0, "{stale} leaked: {text:?}");
    }
    assert!(!term.saw_purge_scrollback);
}

#[test]
fn short_height_shrink_preserves_top_history_with_free_trailing_rows() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 30, 10).unwrap();
    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    for index in 0..4 {
        sink.commit(&[format!("H{index}")]).unwrap();
    }
    pump(&mut term, &writer, &mut seen);

    // Content ends at row 5 with free rows below; shrinking 10 -> 8 must
    // not subtract the height delta from the history position.
    term.resize(30, 8);
    sink.resize(30, 8).unwrap();
    pump(&mut term, &writer, &mut seen);
    let rows = term.main.text_rows();
    let expected = ["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B", "", ""];
    for (index, value) in expected.iter().enumerate() {
        assert_eq!(rows[index].trim(), *value, "row {index}: {rows:?}");
    }
    let text = term.main_text();
    for needle in ["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B"] {
        assert_eq!(occurrences(&text, needle), 1, "{needle}: {text:?}");
    }
}

#[test]
fn grow_restores_shrink_pushed_rows_only_when_terminal_does() {
    for restore_on_grow in [false, true] {
        let writer = SharedWriter::default();
        let mut term = Terminal::new(30, 8);
        term.restore_on_grow(restore_on_grow);
        let mut seen = 0;
        let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8)
            .unwrap()
            .with_resize_scrollback_restore(restore_on_grow);
        sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
            .unwrap();
        for index in 0..4 {
            sink.commit(&[format!("H{index}")]).unwrap();
        }
        pump(&mut term, &writer, &mut seen);

        // Shrinking 8 -> 4 pushes the two rows above the cursor-visible
        // window into scrollback.
        term.resize(30, 4);
        sink.resize(30, 4).unwrap();
        pump(&mut term, &writer, &mut seen);
        let shrunk = term.main.text_rows();
        assert_eq!(shrunk[0].trim(), "H2");
        assert_eq!(shrunk[1].trim(), "H3");
        assert_eq!(shrunk[2].trim(), "LIVE-A");
        assert_eq!(shrunk[3].trim(), "LIVE-B");

        term.resize(30, 8);
        sink.resize(30, 8).unwrap();
        pump(&mut term, &writer, &mut seen);
        let rows = term.main.text_rows();
        if restore_on_grow {
            assert_eq!(
                &rows[..6].iter().map(|row| row.trim()).collect::<Vec<_>>(),
                &["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B"]
            );
            assert!(rows[6..].iter().all(|row| row.trim().is_empty()));
            assert!(term.scrollback.is_empty());
        } else {
            assert_eq!(
                &rows[..4].iter().map(|row| row.trim()).collect::<Vec<_>>(),
                &["H2", "H3", "LIVE-A", "LIVE-B"]
            );
            assert!(rows[4..].iter().all(|row| row.trim().is_empty()));
            assert_eq!(&term.scrollback, &["H0".to_string(), "H1".to_string()]);
        }
        let text = term.main_text();
        for needle in ["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B"] {
            assert_eq!(
                occurrences(&text, needle),
                1,
                "restore={restore_on_grow} {needle}: {text:?}"
            );
        }
    }
}

#[test]
fn wrapped_last_live_row_is_fully_cleared_on_narrow_resize() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(20, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 20, 10).unwrap();
    sink.commit(&["H0".to_string()]).unwrap();
    sink.commit(&["H1".to_string()]).unwrap();
    sink.live(&["LIVE-0".to_string(), "W".repeat(20)]).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(8, 10);
    sink.resize(8, 10).unwrap();
    pump(&mut term, &writer, &mut seen);
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "H0");
    assert_eq!(rows[1].trim(), "H1");
    assert_eq!(rows[2].trim(), "LIVE-0");
    assert!(
        rows[3].starts_with("WWWWWWWW") && !rows[3].contains(' '),
        "live row is displayed at the new width: {rows:?}"
    );
    for (index, row) in rows.iter().enumerate().skip(4) {
        assert!(
            !row.contains('W'),
            "continuation of the wrapped last live row must not remain stale at row {index}: {rows:?}"
        );
    }
}

const REPLAY_CLEAR: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[H";

struct FailOnceWriter {
    shared: SharedWriter,
    fail_at: Arc<Mutex<Option<usize>>>,
}

impl FailOnceWriter {
    fn new(shared: SharedWriter) -> (FailOnceWriter, Arc<Mutex<Option<usize>>>) {
        let fail_at = Arc::new(Mutex::new(None));
        (
            FailOnceWriter {
                shared,
                fail_at: fail_at.clone(),
            },
            fail_at,
        )
    }
}

impl Write for FailOnceWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut fail_at = self.fail_at.lock().unwrap();
        if let Some(target) = *fail_at {
            let written = self.shared.0.lock().unwrap().len();
            if written >= target {
                *fail_at = None;
                return Err(io::Error::other("scripted terminal write failure"));
            }
        }
        drop(fail_at);
        self.shared.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct FailFlushWriter {
    shared: SharedWriter,
    fail_next_flush: Arc<Mutex<bool>>,
}

impl FailFlushWriter {
    fn new(shared: SharedWriter) -> (FailFlushWriter, Arc<Mutex<bool>>) {
        let fail_next_flush = Arc::new(Mutex::new(false));
        (
            FailFlushWriter {
                shared,
                fail_next_flush: fail_next_flush.clone(),
            },
            fail_next_flush,
        )
    }
}

impl Write for FailFlushWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.shared.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        if std::mem::take(&mut *self.fail_next_flush.lock().unwrap()) {
            Err(io::Error::other("scripted terminal flush failure"))
        } else {
            self.shared.flush()
        }
    }
}

fn replay_clear_count(bytes: &[u8]) -> usize {
    bytes
        .windows(REPLAY_CLEAR.len())
        .filter(|window| *window == REPLAY_CLEAR)
        .count()
}

fn wrapped_replay_rows(width: u16, count: usize) -> Vec<StyledLine> {
    let mut rows = Vec::new();
    for index in 0..count {
        let line = StyledLine::plain(format!("M-REPLAY-{index:02} {}", "xyz".repeat(8)));
        rows.extend(wrap_styled_line(&line, width as usize));
    }
    rows
}

fn assert_once_in_order(text: &str, markers: &[&str]) {
    let mut previous = 0;
    for marker in markers {
        assert_eq!(
            occurrences(text, marker),
            1,
            "{marker} must occur exactly once: {text:?}"
        );
        let position = text.find(marker).unwrap();
        assert!(
            position >= previous,
            "{marker} must occur in retained order: {text:?}"
        );
        previous = position;
    }
}

#[test]
fn replay_rebuilds_scrollback_and_visible_rows_across_repeated_resizes() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(42, 9);
    for index in 0..3 {
        term.scrollback.push(format!("SHELL-SAVED-{index:02}"));
    }
    term.feed(b"SHELL-VISIBLE-0\r\nSHELL-VISIBLE-1");
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 9, 42, 9).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert!(
        !term.main_text().contains("SHELL-VISIBLE"),
        "startup clear removes visible pre-launch shell output"
    );
    assert_eq!(occurrences(&term.main_text(), "SHELL-SAVED-00"), 1);

    let ordinary_from = writer.bytes().len();
    sink.commit(&["M-ORDINARY-00".to_string()]).unwrap();
    let ordinary = writer.bytes()[ordinary_from..].to_vec();
    assert_eq!(
        replay_clear_count(&ordinary),
        0,
        "ordinary commits do not emit replay clears"
    );
    sink.live(&["LIVE-REPLAY-A".to_string(), "LIVE-REPLAY-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let stages: [(u16, u16); 8] = [
        (42, 9),
        (30, 7),
        (18, 6),
        (18, 4),
        (18, 8),
        (36, 8),
        (20, 5),
        (44, 9),
    ];
    let markers = [
        "M-REPLAY-00",
        "M-REPLAY-01",
        "M-REPLAY-02",
        "M-REPLAY-03",
        "M-REPLAY-04",
        "LIVE-REPLAY-A",
        "LIVE-REPLAY-B",
    ];
    let mut previous = (42u16, 9u16);
    for &(width, height) in &stages {
        if (width, height) != previous {
            term.resize(width as usize, height as usize);
            sink.resize(width, height).unwrap();
            pump(&mut term, &writer, &mut seen);
            previous = (width, height);
        }
        let before = writer.bytes().len();
        let rows = wrapped_replay_rows(width, 5);
        sink.replace_styled(&rows).unwrap();
        pump(&mut term, &writer, &mut seen);
        let segment = writer.bytes()[before..].to_vec();
        assert_eq!(
            replay_clear_count(&segment),
            1,
            "one replay clear at {width}x{height}"
        );
        let emitted = String::from_utf8_lossy(&segment);
        assert!(emitted.contains("\x1b[?2026h"));
        assert!(emitted.contains("\x1b[?2026l"));
        assert!(
            !emitted.contains("SHELL-SAVED"),
            "pre-launch shell markers are never replayed as Mote rows"
        );
        let text = term.main_text();
        assert!(
            !text.contains("SHELL-SAVED"),
            "supported purge clears pre-launch shell scrollback at {width}x{height}: {text:?}"
        );
        assert!(
            !text.contains("M-ORDINARY-00"),
            "replay replaces earlier ordinary commits at {width}x{height}: {text:?}"
        );
        assert_once_in_order(&text, &markers);
        if (width, height) == (18, 4) {
            let saved = term.scrollback.join("\n");
            let visible = term.main.text_rows().join("\n");
            assert!(
                saved.contains("M-REPLAY-00"),
                "small-screen replay leaves replayed transcript in native scrollback: {saved:?}"
            );
            assert_eq!(occurrences(&saved, "M-REPLAY-00"), 1);
            assert!(visible.contains("xyz"), "{visible:?}");
            assert!(saved.contains("M-REPLAY-04"), "{saved:?}");
            assert!(visible.contains("LIVE-REPLAY-A"), "{visible:?}");
            assert!(visible.contains("LIVE-REPLAY-B"));
        }
    }

    term.feed(&writer.bytes()[seen..]);
    assert_eq!(replay_clear_count(&writer.bytes()), stages.len());
    assert!(
        term.synchronized_updates >= stages.len(),
        "each replay is a synchronized update: updates={} stages={}",
        term.synchronized_updates,
        stages.len()
    );
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
    assert!(term.scrollback.is_empty());
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), format!("M-REPLAY-00 {}", "xyz".repeat(8)));
    assert_eq!(rows[4].trim(), format!("M-REPLAY-04 {}", "xyz".repeat(8)));
    assert_eq!(rows[5].trim(), "LIVE-REPLAY-A");
    assert_eq!(rows[6].trim(), "LIVE-REPLAY-B");
    assert!(rows[7].trim().is_empty());
    assert!(rows[8].trim().is_empty());
    assert!(!term.main_text().contains("SHELL"));
    assert_eq!(
        occurrences(&String::from_utf8_lossy(&writer.bytes()), "SHELL"),
        0
    );
    assert!(!String::from_utf8_lossy(&writer.bytes()).contains("\x1b[6n"));
}

#[test]
fn replay_empty_transcript_clears_history_then_clears_empty_live_frame() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(28, 6);
    term.scrollback.push("SHELL-SAVED-0".to_string());
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 6, 28, 6).unwrap();
    sink.commit(&["OLD-HISTORY-0".to_string()]).unwrap();
    sink.commit(&["OLD-HISTORY-1".to_string()]).unwrap();
    sink.live(&["LIVE-EMPTY-A".to_string(), "LIVE-EMPTY-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    sink.replace_styled(&[]).unwrap();
    pump(&mut term, &writer, &mut seen);
    let segment = writer.bytes()[before..].to_vec();
    assert_eq!(replay_clear_count(&segment), 1);
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "LIVE-EMPTY-A");
    assert_eq!(rows[1].trim(), "LIVE-EMPTY-B");
    assert!(rows[2..].iter().all(|row| row.trim().is_empty()));
    let text = term.main_text();
    assert!(!text.contains("OLD-HISTORY"));
    assert!(!text.contains("SHELL-SAVED"));

    sink.live(&[]).unwrap();
    let before = writer.bytes().len();
    sink.replace_styled(&[]).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(replay_clear_count(&writer.bytes()[before..]), 1);
    assert!(
        term.main
            .text_rows()
            .iter()
            .all(|row| row.trim().is_empty())
    );
    assert!(term.scrollback.is_empty());
    sink.finish().unwrap();
    term.feed(&writer.bytes()[seen..]);
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn replay_keeps_live_frame_at_the_bottom_when_the_transcript_is_short() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8).unwrap();
    let rows = (0..6)
        .map(|index| format!("OLD-{index:02}"))
        .collect::<Vec<_>>();
    sink.commit(&rows).unwrap();
    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(term.main.text_rows()[7].trim(), "LIVE-B");

    // A transient taller frame (such as an open menu) pushes the live frame
    // off the bottom; the composer was still bottom-anchored before it.
    sink.live(&[
        "MENU-0".to_string(),
        "MENU-1".to_string(),
        "LIVE-A".to_string(),
        "LIVE-B".to_string(),
    ])
    .unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let rebuilt = [StyledLine::plain("SHORT-A"), StyledLine::plain("SHORT-B")];
    sink.replace_styled(&rebuilt).unwrap();
    pump(&mut term, &writer, &mut seen);
    let screen = term.main.text_rows();
    assert!(
        screen[..4].iter().all(|row| row.trim().is_empty()),
        "rows above the short replay are blank: {screen:?}"
    );
    assert_eq!(screen[4].trim(), "SHORT-A");
    assert_eq!(screen[5].trim(), "SHORT-B");
    assert_eq!(screen[6].trim(), "LIVE-A");
    assert_eq!(screen[7].trim(), "LIVE-B");
    assert!(term.scrollback.is_empty());

    sink.replace_styled(&[]).unwrap();
    pump(&mut term, &writer, &mut seen);
    let screen = term.main.text_rows();
    assert!(
        screen[..6].iter().all(|row| row.trim().is_empty()),
        "an empty replay keeps the live frame at the bottom: {screen:?}"
    );
    assert_eq!(screen[6].trim(), "LIVE-A");
    assert_eq!(screen[7].trim(), "LIVE-B");
    assert!(term.scrollback.is_empty());
}

#[test]
fn replacement_draws_the_final_live_frame_at_the_bottom() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8).unwrap();
    let tall = ["TALL-A", "TALL-B", "TALL-C", "TALL-D"]
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
    sink.commit(&[
        "OLD-00".to_string(),
        "OLD-01".to_string(),
        "OLD-02".to_string(),
        "OLD-03".to_string(),
    ])
    .unwrap();
    sink.live(&tall).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(term.main.text_rows()[7].trim(), "TALL-D");

    let rebuilt = [StyledLine::plain("SHORT-A"), StyledLine::plain("SHORT-B")];
    let live = [StyledLine::plain("LIVE-A"), StyledLine::plain("LIVE-B")];
    let live_plain = ["LIVE-A".to_string(), "LIVE-B".to_string()];
    sink.replace_styled_with_live(&rebuilt, &live).unwrap();
    pump(&mut term, &writer, &mut seen);
    let screen = term.main.text_rows();
    assert!(
        screen[..4].iter().all(|row| row.trim().is_empty()),
        "rows above the short replay are blank: {screen:?}"
    );
    assert_eq!(screen[4].trim(), "SHORT-A");
    assert_eq!(screen[5].trim(), "SHORT-B");
    assert_eq!(screen[6].trim(), "LIVE-A");
    assert_eq!(screen[7].trim(), "LIVE-B");

    // The loop's following live effect sees the same frame and draws nothing.
    let before = writer.bytes().len();
    sink.live(&live_plain).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(writer.bytes().len(), before);
    assert_eq!(term.main.text_rows(), screen);
}

#[test]
fn replay_write_failure_restores_terminal_modes_without_querying_cursor() {
    let written = SharedWriter::default();
    let (failing, fail_at) = FailOnceWriter::new(written.clone());
    let mut term = Terminal::new(28, 6);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 6, 28, 6).unwrap();
    sink.set_pointer_capture(true).unwrap();
    sink.commit(&["OLD-ROW".to_string()]).unwrap();
    sink.live(&["LIVE-FAIL".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);

    let before = written.bytes().len();
    let updates_before = term.synchronized_updates;
    *fail_at.lock().unwrap() = Some(before + b"\x1b[?2026h".len() + REPLAY_CLEAR.len());
    let error = sink
        .replace_styled(&[StyledLine::plain("M-REPLAY-00".to_string())])
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    pump(&mut term, &written, &mut seen);

    let bytes = written.bytes();
    let residue = String::from_utf8_lossy(&bytes[before..]);
    assert_eq!(replay_clear_count(&bytes[before..]), 1);
    assert!(residue.contains("\x1b[?2026l"));
    assert!(residue.contains("\x1b[?1006l"));
    assert!(residue.contains("\x1b[?25h"));
    assert!(!residue.contains("\x1b[6n"));
    assert!(
        term.synchronized_updates == updates_before + 1
            && !term.synchronized_open
            && !term.synchronized_unbalanced,
        "failed replay closes its synchronized update: updates={} open={} unbalanced={} residue={:?}",
        term.synchronized_updates,
        term.synchronized_open,
        term.synchronized_unbalanced,
        residue
    );
    let rejected_before = written.bytes().len();
    assert!(
        sink.replace_styled(&[StyledLine::plain("M-REPLAY-NO-RETRY".to_string())])
            .is_err()
    );
    assert!(sink.live(&["NO-LIVE-RECOVERY".to_string()]).is_err());
    assert!(sink.resize(28, 6).is_err());
    assert_eq!(
        written.bytes().len(),
        rejected_before,
        "closed sink rejects all rendering without emitting bytes"
    );
    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
    assert!(!String::from_utf8_lossy(&written.bytes()).contains("\x1b[6n"));
}

#[test]
fn replay_on_terminal_ignoring_scrollback_purge_records_duplicates_not_shell_rows() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 5);
    term.ignore_scrollback_purge();
    term.scrollback.push("SHELL-SAVED-0".to_string());
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 5, 24, 5).unwrap();
    let rows = [
        "M-REPLAY-00".to_string(),
        "M-REPLAY-01".to_string(),
        "M-REPLAY-02".to_string(),
        "M-REPLAY-03".to_string(),
        "M-REPLAY-04".to_string(),
        "M-REPLAY-05".to_string(),
    ];
    sink.commit(&rows).unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    let styled_rows = rows
        .iter()
        .map(|row| StyledLine::plain(row.clone()))
        .collect::<Vec<_>>();
    sink.replace_styled(&styled_rows).unwrap();
    pump(&mut term, &writer, &mut seen);
    let replay_bytes = writer.bytes();
    let segment = String::from_utf8_lossy(&replay_bytes[before..]);
    assert_eq!(replay_clear_count(&replay_bytes[before..]), 1);
    assert!(term.saw_purge_scrollback);
    assert!(
        !segment.contains("SHELL-SAVED"),
        "the unsupported purge never replays pre-launch shell output"
    );
    let saved = term.scrollback.join("\n");
    assert_eq!(
        occurrences(&saved, "SHELL-SAVED-0"),
        1,
        "terminal ignored 3J so pre-launch saved shell marker remains: {saved:?}"
    );
    assert!(
        occurrences(&term.main_text(), "M-REPLAY-00") > 1,
        "without 3J, old saved transcript stays duplicated by replay: {:?}",
        term.main_text()
    );
    assert!(!String::from_utf8_lossy(&writer.bytes()).contains("SHELL-SAVED"));
}

#[test]
fn replay_on_terminal_ignoring_visible_clear_leaves_tail_but_never_replays_shell() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 6);
    term.ignore_visible_clear();
    term.scrollback.push("SHELL-SAVED-0".to_string());
    term.feed(b"SHELL-VISIBLE-0\r\nSHELL-VISIBLE-1\r\nSHELL-VISIBLE-2\r\nSHELL-VISIBLE-3");
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 6, 24, 6).unwrap();
    sink.commit(&["OLD-00".to_string(), "OLD-01".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    sink.replace_styled(&[StyledLine::plain("M-REPLAY-00")])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    let replay_bytes = writer.bytes();
    let segment = String::from_utf8_lossy(&replay_bytes[before..]);
    assert_eq!(replay_clear_count(&replay_bytes[before..]), 1);
    assert!(term.saw_purge_scrollback);
    assert!(
        term.scrollback.is_empty(),
        "3J still purges saved shell rows"
    );
    assert!(
        !segment.contains("SHELL-VISIBLE"),
        "terminal's leftover shell rows are not replay input"
    );
    let visible = term.main.text_rows().join("\n");
    assert!(visible.contains("M-REPLAY-00"));
    assert!(
        visible.contains("OLD-01") && visible.contains("SHELL-VISIBLE-2"),
        "without 2J, old visible rows below the replay remain on screen: {visible:?}"
    );
    assert!(!String::from_utf8_lossy(&writer.bytes()).contains("SHELL-"));
}

#[test]
fn explicit_visible_only_replay_keeps_newest_rows_above_live_without_scrolling_saved_rows() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 6);
    term.scrollback.push("SHELL-SAVED-0".to_string());
    term.feed(b"SHELL-VISIBLE-0\r\nSHELL-VISIBLE-1");
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 2, 24, 6)
        .unwrap()
        .with_scrollback_purge(false);
    sink.commit(&[
        "OLD-00".to_string(),
        "OLD-01".to_string(),
        "OLD-02".to_string(),
    ])
    .unwrap();
    sink.live(&["LIVE-OLD-A".to_string(), "LIVE-OLD-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    assert!(!term.main_text().contains("SHELL-VISIBLE"));
    assert!(term.main_text().contains("OLD-00"));
    let saved_before = term.scrollback.clone();
    assert_eq!(saved_before, vec!["SHELL-SAVED-0".to_string()]);

    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    let before = writer.bytes().len();
    let rows = (0..7)
        .map(|index| StyledLine::plain(format!("M-REPLAY-{index:02}")))
        .collect::<Vec<_>>();
    sink.replace_styled(&rows).unwrap();
    pump(&mut term, &writer, &mut seen);

    let replay_bytes = writer.bytes();
    let segment = String::from_utf8_lossy(&replay_bytes[before..]);
    assert!(segment.contains("\x1b[2J"));
    assert!(
        !segment.contains("\x1b[3J"),
        "known non-purging replay must omit scrollback purge: {segment:?}"
    );
    assert!(segment.contains("\x1b[?2026h") && segment.contains("\x1b[?2026l"));
    assert!(!term.saw_purge_scrollback);
    assert_eq!(
        term.scrollback, saved_before,
        "visible-only replay must not scroll old rows or new duplicates into saved history"
    );

    let visible = term.main.text_rows().join("\n");
    let rows = term.main.text_rows();
    for (index, expected) in ["M-REPLAY-03", "M-REPLAY-04", "M-REPLAY-05", "M-REPLAY-06"]
        .iter()
        .enumerate()
    {
        assert_eq!(rows[index].trim(), *expected);
    }
    assert_eq!(rows[4].trim(), "LIVE-A");
    assert_eq!(rows[5].trim(), "LIVE-B");
    assert!(!visible.contains("OLD-"));
    assert!(!visible.contains("SHELL-"));

    let text = term.main_text();
    assert_once_in_order(
        &text,
        &[
            "SHELL-SAVED-0",
            "M-REPLAY-03",
            "M-REPLAY-04",
            "M-REPLAY-05",
            "M-REPLAY-06",
            "LIVE-A",
            "LIVE-B",
        ],
    );
    for omitted in [
        "M-REPLAY-00",
        "M-REPLAY-01",
        "M-REPLAY-02",
        "OLD-00",
        "SHELL-VISIBLE",
        "LIVE-OLD",
    ] {
        assert_eq!(
            occurrences(&text, omitted),
            0,
            "{omitted} present: {text:?}"
        );
    }
}

#[test]
fn final_response_streaming_commit_keeps_answer_tail_above_short_live_frame() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(32, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 32, 10).unwrap();

    // Pre-existing transcript: messages plus a tool call/result.
    sink.commit_styled(&[StyledLine::plain("PRE-USER-MESSAGE")])
        .unwrap();
    sink.commit_styled(&[StyledLine::plain("PRE-ASSISTANT-REPLY")])
        .unwrap();
    sink.commit_styled(&[StyledLine::plain("TOOL-CALL-READ-FILE")])
        .unwrap();
    sink.commit_styled(&[StyledLine::plain("TOOL-RESULT-OK")])
        .unwrap();

    // Final answer streams in with a paragraph taller than the viewport,
    // growing from a short preview to the clipped live frame.
    let paragraph = format!(
        "FINAL-PARA-START {} FINAL-PARA-END",
        "overflow words ".repeat(24)
    );
    let paragraph_rows = wrap_styled_line(&StyledLine::plain(paragraph), 32);
    assert!(
        paragraph_rows.len() > 10,
        "final paragraph must exceed the viewport: {}",
        paragraph_rows.len()
    );
    let mut final_rows = vec![StyledLine::plain("FINAL-ANSWER-HEADER")];
    final_rows.extend(paragraph_rows);
    final_rows.push(StyledLine::plain("FINAL-ANSWER-TAIL"));
    sink.live_styled(&final_rows[..2]).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live_styled(&final_rows[..5]).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live_styled(&final_rows).unwrap();
    pump(&mut term, &writer, &mut seen);

    // Final answer accepted: commit it and replace the preview with the
    // short composer live frame in one sink operation.
    let composer = ["COMPOSER-PROMPT", "COMPOSER-STATUS"]
        .into_iter()
        .map(StyledLine::plain)
        .collect::<Vec<_>>();
    sink.commit_styled_with_live(std::slice::from_ref(&final_rows), &composer)
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let expected_visible = final_rows
        .iter()
        .skip(final_rows.len() - 8)
        .map(|line| line.plain_text().trim().to_string())
        .chain(
            composer
                .iter()
                .map(|line| line.plain_text().trim().to_string()),
        )
        .collect::<Vec<_>>();
    let visible = term
        .main
        .text_rows()
        .iter()
        .map(|row| row.trim().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        visible, expected_visible,
        "committed final answer tail must stay directly above the short live frame with no blank jump rows"
    );

    // A later short answer streams and commits without disturbing the
    // retained transcript or leaving gaps between history and live rows.
    let short_rows = [
        StyledLine::plain("SHORT-ANSWER-START"),
        StyledLine::plain("SHORT-ANSWER-END"),
    ];
    sink.live_styled(&short_rows[..1]).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live_styled(&short_rows).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.commit_styled_with_live(&[short_rows.to_vec()], &composer)
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let expected_visible = final_rows
        .iter()
        .skip(final_rows.len() - 6)
        .map(|line| line.plain_text().trim().to_string())
        .chain(
            short_rows
                .iter()
                .map(|line| line.plain_text().trim().to_string()),
        )
        .chain(
            composer
                .iter()
                .map(|line| line.plain_text().trim().to_string()),
        )
        .collect::<Vec<_>>();
    let visible = term
        .main
        .text_rows()
        .iter()
        .map(|row| row.trim().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        visible, expected_visible,
        "short answer transition must keep committed rows contiguous above the live frame"
    );

    let text = term.main_text();
    assert_once_in_order(
        &text,
        &[
            "PRE-USER-MESSAGE",
            "PRE-ASSISTANT-REPLY",
            "TOOL-CALL-READ-FILE",
            "TOOL-RESULT-OK",
            "FINAL-ANSWER-HEADER",
            "FINAL-PARA-START",
            "FINAL-PARA-END",
            "FINAL-ANSWER-TAIL",
            "SHORT-ANSWER-START",
            "SHORT-ANSWER-END",
            "COMPOSER-PROMPT",
            "COMPOSER-STATUS",
        ],
    );
    assert!(!term.saw_purge_scrollback);
}

struct FailOnSequenceWriter {
    shared: SharedWriter,
    needle: Arc<Mutex<Option<Vec<u8>>>>,
}

impl FailOnSequenceWriter {
    fn new(shared: SharedWriter) -> (FailOnSequenceWriter, Arc<Mutex<Option<Vec<u8>>>>) {
        let needle = Arc::new(Mutex::new(None));
        (
            FailOnSequenceWriter {
                shared,
                needle: needle.clone(),
            },
            needle,
        )
    }
}

impl Write for FailOnSequenceWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut needle = self.needle.lock().unwrap();
        if let Some(pattern) = needle.as_ref()
            && !pattern.is_empty()
            && buf.windows(pattern.len()).any(|window| window == pattern)
        {
            *needle = None;
            return Err(io::Error::other("scripted terminal write failure"));
        }
        drop(needle);
        self.shared.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn differential_live_updates_only_changed_cells_and_skips_unchanged_frames() {
    if !crate::color::runs_with_color(
        module_path!(),
        "differential_live_updates_only_changed_cells_and_skips_unchanged_frames",
    ) {
        return;
    }
    let writer = SharedWriter::default();
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 28, 8)
        .unwrap()
        .with_palette(GeometryPalette);
    let background = StyledLine::plain("BACKGROUND-ROW")
        .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND));
    let frame = |spinner: &str| {
        vec![
            StyledLine::plain("STATIC-ROW-ONE"),
            StyledLine::plain(format!("SPINNER {spinner}")),
            background.clone(),
            StyledLine::plain("STATIC-ROW-THREE"),
        ]
    };

    sink.live_styled(&frame("/")).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(term.main.text_rows()[0].trim(), "STATIC-ROW-ONE");
    assert_eq!(term.main.text_rows()[1].trim(), "SPINNER /");
    assert_eq!(term.main.text_rows()[3].trim(), "STATIC-ROW-THREE");

    let before = writer.bytes().len();
    let updates_before = term.synchronized_updates;
    sink.live_styled(&frame("|")).unwrap();
    pump(&mut term, &writer, &mut seen);
    let segment = writer.bytes()[before..].to_vec();
    let text = String::from_utf8_lossy(&segment);
    assert!(segment.starts_with(b"\x1b[?2026h"));
    assert!(segment.ends_with(b"\x1b[?2026l"));
    assert_eq!(term.synchronized_updates, updates_before + 1);
    assert!(text.contains('|'), "changed cell is painted: {text:?}");
    for untouched in [
        "STATIC-ROW-ONE",
        "STATIC-ROW-THREE",
        "BACKGROUND-ROW",
        "SPINNER",
        "\x1b[2K",
    ] {
        assert!(
            !text.contains(untouched),
            "unchanged row/cell was rewritten ({untouched}): {text:?}"
        );
    }
    assert_eq!(term.main.text_rows()[1].trim(), "SPINNER |");

    let before = writer.bytes().len();
    sink.live_styled(&frame("|")).unwrap();
    assert_eq!(
        writer.bytes().len(),
        before,
        "identical frame emits no bytes"
    );

    let mut styled = frame("|");
    styled[0] = styled[0]
        .clone()
        .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND));
    let before = writer.bytes().len();
    sink.live_styled(&styled).unwrap();
    pump(&mut term, &writer, &mut seen);
    let text = String::from_utf8_lossy(&writer.bytes()[before..]).to_string();
    assert!(text.contains("STATIC-ROW-ONE"));
    assert!(text.contains("48;"));
    for untouched in ["SPINNER", "BACKGROUND-ROW", "STATIC-ROW-THREE"] {
        assert!(
            !text.contains(untouched),
            "only styled row changed: {text:?}"
        );
    }
    assert_eq!(term.main.text_rows()[0].trim(), "STATIC-ROW-ONE");
}

#[test]
fn differential_live_handles_background_wide_glyphs_zwj_and_removed_tails() {
    if !crate::color::runs_with_color(
        module_path!(),
        "differential_live_handles_background_wide_glyphs_zwj_and_removed_tails",
    ) {
        return;
    }
    let writer = SharedWriter::default();
    let mut term = Terminal::new(32, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 32, 8)
        .unwrap()
        .with_palette(GeometryPalette);
    sink.live_styled(&[
        StyledLine::plain("TAIL-OLD-END"),
        StyledLine::plain("WIDE 中文 END"),
        StyledLine::plain("EMOJI 👩‍💻 OLD"),
        StyledLine::plain("UNCHANGED-ROW"),
    ])
    .unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    sink.live_styled(&[
        StyledLine::plain("TAIL-END"),
        StyledLine::plain("WIDE 文 END"),
        StyledLine::plain("EMOJI 👨‍💻 NEW")
            .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND)),
        StyledLine::plain("UNCHANGED-ROW"),
    ])
    .unwrap();
    pump(&mut term, &writer, &mut seen);
    let segment = writer.bytes()[before..].to_vec();
    let text = String::from_utf8_lossy(&segment);
    assert!(
        text.contains("\x1b[K"),
        "removed tail uses ClearToEnd: {text:?}"
    );
    assert!(
        text.contains("48;"),
        "changed background is emitted: {text:?}"
    );
    assert!(text.contains("👨‍💻"), "ZWJ grapheme is emitted: {text:?}");
    assert!(text.contains("文"), "wide glyph is emitted: {text:?}");
    assert!(!text.contains("UNCHANGED-ROW"));
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "TAIL-END");
    assert_eq!(rows[1].trim(), "WIDE 文 END");
    assert!(
        rows[2].contains("NEW") && !rows[2].contains("OLD"),
        "{rows:?}"
    );
    assert_eq!(rows[3].trim(), "UNCHANGED-ROW");
    assert!(!term.main_text().contains("TAIL-OLD"));
}

/// A spinner row, with the caret after it once it has turned.
fn spinner_row(spinner: &str) -> StyledLine {
    let text = format!("SPINNER {spinner}");
    match spinner {
        "/" => StyledLine::plain(text),
        _ => caret_row(&text, " ", "", Caret::Default),
    }
}

#[test]
fn failed_mid_diff_sync_closes_sink_and_rejects_same_content_or_same_size_retries() {
    let written = SharedWriter::default();
    let (failing, needle) = FailOnSequenceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    let background = StyledLine::plain("BACKGROUND-ROW")
        .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND));
    let frame = |spinner: &str| {
        vec![
            StyledLine::plain("STATIC-ROW-ONE"),
            spinner_row(spinner),
            background.clone(),
        ]
    };
    sink.live_styled(&frame("/")).unwrap();
    pump(&mut term, &written, &mut seen);

    let before_failure = written.bytes().len();
    *needle.lock().unwrap() = Some(b"\x1b[?25h".to_vec());
    let error = sink.live_styled(&frame("|")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_segment = String::from_utf8_lossy(&written.bytes()[before_failure..]).to_string();
    assert!(
        failed_segment.contains('|'),
        "partial diff reached the terminal: {failed_segment:?}"
    );
    assert!(
        failed_segment.contains("\x1b[?2026l"),
        "failed live transaction emits End: {failed_segment:?}"
    );
    pump(&mut term, &written, &mut seen);

    let before_retries = written.bytes().len();
    assert!(
        sink.live_styled(&frame("|")).is_err(),
        "identical content must not take the no-op shortcut after failure"
    );
    assert!(sink.live_styled(&frame("*")).is_err());
    assert!(sink.live_styled(&frame("/")).is_err());
    assert!(sink.commit(&[]).is_err());
    assert!(
        sink.commit_styled(&[StyledLine::plain("NO-COMMIT")])
            .is_err()
    );
    assert!(
        sink.commit_styled_with_live(&[], &[StyledLine::plain("NO-COMBO")])
            .is_err()
    );
    assert!(sink.resize(28, 8).is_err(), "same-size resize must fail");
    assert!(
        sink.replace_styled(&[StyledLine::plain("NO-REPLAY")])
            .is_err()
    );
    assert!(sink.set_pointer_capture(false).is_err());
    assert_eq!(
        written.bytes().len(),
        before_retries,
        "closed sink must not emit any recovery bytes"
    );

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(
        cleanup.contains("\x1b[?25h"),
        "finish still restores the cursor: {cleanup:?}"
    );
    assert!(!cleanup.contains("STATIC-ROW-ONE"));
    assert!(!cleanup.contains("SPINNER"));
    assert!(!cleanup.contains("NO-"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn failed_initial_live_draw_closes_sink_and_rejects_retries() {
    let written = SharedWriter::default();
    let (failing, needle) = FailOnSequenceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    let initial = vec![
        StyledLine::plain("INITIAL-ROW-ONE"),
        caret_row("INITIAL-ROW-TWO", " ", "", Caret::Default),
    ];

    let before_failure = written.bytes().len();
    *needle.lock().unwrap() = Some(b"\x1b[?25h".to_vec());
    let error = sink.live_styled(&initial).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_segment = String::from_utf8_lossy(&written.bytes()[before_failure..]).to_string();
    assert!(failed_segment.contains("INITIAL-ROW-ONE"));
    assert!(failed_segment.contains("\x1b[?2026l"));
    pump(&mut term, &written, &mut seen);

    let before_retries = written.bytes().len();
    assert!(
        sink.live_styled(&initial).is_err(),
        "identical initial frame must not be skipped after failure"
    );
    assert!(
        sink.live_styled(&[StyledLine::plain("RETRY-DIFFERENT")])
            .is_err()
    );
    assert!(sink.resize(28, 8).is_err());
    assert!(
        sink.commit_styled(&[StyledLine::plain("NO-COMMIT")])
            .is_err()
    );
    assert_eq!(written.bytes().len(), before_retries);

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(!cleanup.contains("INITIAL-ROW"));
    assert!(!cleanup.contains("RETRY-DIFFERENT"));
    assert!(cleanup.contains("\x1b[?25h"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn synchronized_begin_failure_attempts_end_and_closes_sink() {
    let written = SharedWriter::default();
    let (failing, fail_at) = FailOnceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    sink.live(&["SETUP".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);
    let before = written.bytes().len();
    *fail_at.lock().unwrap() = Some(before);
    assert!(sink.live(&["BROKEN".to_string()]).is_err());
    let residue = written.bytes()[before..].to_vec();
    assert_eq!(
        String::from_utf8_lossy(&residue),
        "\x1b[?2026l",
        "failed Begin still makes a best-effort End attempt"
    );
    let after_failure = written.bytes().len();
    assert!(
        sink.live(&["BROKEN".to_string()]).is_err(),
        "same content must be rejected after failed Begin"
    );
    assert!(sink.live(&["RECOVERED".to_string()]).is_err());
    assert!(sink.resize(28, 8).is_err());
    assert_eq!(
        written.bytes().len(),
        after_failure,
        "closed sink must not retry or redraw"
    );
    let bytes = written.bytes();
    assert!(!String::from_utf8_lossy(&bytes[after_failure..]).contains("\x1b[?2026h"));
    pump(&mut term, &written, &mut seen);
    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    assert!(!term.synchronized_open);
}

#[test]
fn synchronized_end_failure_best_effort_closes_and_sink_rejects_retries() {
    let written = SharedWriter::default();
    let (failing, needle) = FailOnSequenceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    sink.live(&["BEFORE-END".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);

    let before_failure = written.bytes().len();
    *needle.lock().unwrap() = Some(b"\x1b[?2026l".to_vec());
    let error = sink.live(&["AFTER-END-FAIL".to_string()]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_bytes = written.bytes()[before_failure..].to_vec();
    let failed_segment = String::from_utf8_lossy(&failed_bytes).to_string();
    assert!(failed_segment.contains("\x1b[?2026h"));
    assert!(
        failed_segment.len() > "\x1b[?2026h\x1b[?2026l".len(),
        "diff bytes preceded End failure: {failed_segment:?}"
    );
    assert_eq!(
        failed_segment.matches("\x1b[?2026l").count(),
        1,
        "best-effort retry closes the synchronized update: {failed_segment:?}"
    );
    pump(&mut term, &written, &mut seen);

    let before_retries = written.bytes().len();
    assert!(sink.live(&["AFTER-END-FAIL".to_string()]).is_err());
    assert!(sink.live(&["NO-RECOVERY".to_string()]).is_err());
    assert!(sink.resize(28, 8).is_err());
    assert_eq!(written.bytes().len(), before_retries);

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(!cleanup.contains("NO-RECOVERY"));
    assert!(!cleanup.contains("AFTER-END-FAIL"));
    assert!(cleanup.contains("\x1b[?25h"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn synchronized_flush_failure_closes_sink_and_rejects_retries() {
    let written = SharedWriter::default();
    let (failing, fail_next_flush) = FailFlushWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    sink.live(&["BEFORE-FLUSH".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);

    let before_failure = written.bytes().len();
    *fail_next_flush.lock().unwrap() = true;
    let error = sink.live(&["AFTER-FLUSH-FAIL".to_string()]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_segment = String::from_utf8_lossy(&written.bytes()[before_failure..]).to_string();
    assert!(failed_segment.contains("\x1b[?2026h"));
    assert!(failed_segment.contains("\x1b[?2026l"));
    assert!(
        failed_segment.len() > "\x1b[?2026h\x1b[?2026l".len(),
        "diff bytes preceded flush failure: {failed_segment:?}"
    );
    pump(&mut term, &written, &mut seen);
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);

    let before_retries = written.bytes().len();
    assert!(sink.live(&["AFTER-FLUSH-FAIL".to_string()]).is_err());
    assert!(sink.live(&["NO-RECOVERY".to_string()]).is_err());
    assert!(sink.resize(28, 8).is_err());
    assert!(sink.commit(&[]).is_err());
    assert_eq!(written.bytes().len(), before_retries);

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(!cleanup.contains("NO-RECOVERY"));
    assert!(!cleanup.contains("AFTER-FLUSH-FAIL"));
    assert!(cleanup.contains("\x1b[?25h"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

// Restoration on every exit: sink Drop without finish, idempotent finish,
// injected failures through the output seam, and a failed attach.

use std::time::Duration;

use mote::commands::CommandDefinition;
use mote::contracts::{
    ControlReply, Fault, InvokeOutcome, Page, Pending, Pos, ResultOf, SessionId, TurnId,
};
use mote::terminal::{
    Attached, ColorCapability, LoopConfig, ManualClock, QueueInput, SessionPort,
    run_terminal_with_theme,
};

const SHOW_CURSOR: &str = "\x1b[?25h";
const MOUSE_ON: &str = "\x1b[?1000h";
const MOUSE_OFF: &str = "\x1b[?1000l";
const SYNC_BEGIN: &str = "\x1b[?2026h";
const SYNC_END: &str = "\x1b[?2026l";

fn count_in(bytes: &[u8], needle: &str) -> usize {
    occurrences(&String::from_utf8_lossy(bytes), needle)
}

#[test]
fn drop_without_finish_restores_mouse_cursor_colours_and_balances_sync() {
    let writer = SharedWriter::default();
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.set_pointer_capture(true).unwrap();
    sink.live(&["live frame".to_string()]).unwrap();
    drop(sink);

    let bytes = writer.bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert_eq!(count_in(&bytes, MOUSE_ON), 1, "pointer capture was enabled");
    assert_eq!(
        count_in(&bytes, MOUSE_OFF),
        1,
        "pointer capture restored on drop"
    );
    let begins = count_in(&bytes, SYNC_BEGIN);
    assert!(begins > 0, "a synchronized update was opened");
    assert_eq!(
        begins,
        count_in(&bytes, SYNC_END),
        "synchronized updates balanced"
    );
    let tail = &text[text.rfind(MOUSE_OFF).unwrap()..];
    assert!(
        tail.contains("\x1b[0m"),
        "colours reset after mouse off: {tail:?}"
    );
    assert!(
        tail.contains(SHOW_CURSOR),
        "cursor shown after mouse off: {tail:?}"
    );
}

#[test]
fn finish_then_drop_writes_restore_bytes_once() {
    let writer = SharedWriter::default();
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.set_pointer_capture(true).unwrap();
    sink.live(&["live frame".to_string()]).unwrap();
    sink.finish().unwrap();
    let after_finish = writer.bytes();
    assert_eq!(count_in(&after_finish, MOUSE_OFF), 1);
    assert_eq!(count_in(&after_finish, SHOW_CURSOR), 1);

    sink.finish().unwrap();
    drop(sink);
    assert_eq!(
        writer.bytes(),
        after_finish,
        "a second finish and a drop after finish write nothing"
    );
}

/// Quitting leaves the shell prompt on column 0 of a new row below the final
/// live frame, once: the last composer row is not where the prompt lands.
#[test]
fn finish_leaves_the_cursor_on_a_new_row_below_the_frame_once() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 12);
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.commit(&["history row".to_string()]).unwrap();
    sink.live(&["live row".to_string(), "> composer".to_string()])
        .unwrap();
    sink.finish().unwrap();
    term.feed(&writer.bytes());

    let rows = term.main.text_rows();
    let composer = rows
        .iter()
        .position(|row| row.contains("> composer"))
        .expect("composer row drawn");
    assert_eq!((term.main.x, term.main.y), (0, composer + 1), "{rows:?}");
    assert_eq!(
        row_trim(&term.main.grid[composer + 1]),
        "",
        "new row is empty"
    );

    let after_finish = writer.bytes();
    sink.finish().unwrap();
    drop(sink);
    assert_eq!(
        writer.bytes(),
        after_finish,
        "a second finish writes nothing"
    );
}

/// The same after an error: the sink is dropped without `finish`, and the
/// prompt still lands below the frame, once.
#[test]
fn dropping_after_an_error_leaves_the_cursor_below_the_frame_once() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 12);
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.live(&["live row".to_string(), "> composer".to_string()])
        .unwrap();
    drop(sink);
    term.feed(&writer.bytes());

    let rows = term.main.text_rows();
    let composer = rows
        .iter()
        .position(|row| row.contains("> composer"))
        .expect("composer row drawn");
    assert_eq!((term.main.x, term.main.y), (0, composer + 1), "{rows:?}");
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum FailOn {
    Live,
    Commit,
    Resize,
    PointerCapture,
}

/// Delegates to a real sink but fails one operation without touching it.
struct FailingSink {
    inner: RatatuiSink<SharedWriter>,
    fail: FailOn,
}

impl FailingSink {
    fn check(&self, op: FailOn) -> io::Result<()> {
        if self.fail == op {
            Err(io::Error::other(format!("injected {op:?}")))
        } else {
            Ok(())
        }
    }
}

impl OutputSink for FailingSink {
    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        self.check(FailOn::Commit)?;
        self.inner.commit(lines)
    }
    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.check(FailOn::Live)?;
        self.inner.live(lines)
    }
    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        self.check(FailOn::Resize)?;
        self.inner.resize(width, height)
    }
    fn finish(&mut self) -> io::Result<()> {
        self.inner.finish()
    }
    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        self.inner.last_live_area()
    }
    fn set_pointer_capture(&mut self, enabled: bool) -> io::Result<()> {
        self.check(FailOn::PointerCapture)?;
        self.inner.set_pointer_capture(enabled)
    }
    fn set_palette(&mut self, palette: Box<dyn Palette + Send + Sync>) -> bool {
        self.inner.set_palette(palette)
    }
    fn set_color_capability(&mut self, capability: ColorCapability) {
        self.inner.set_color_capability(capability)
    }
    fn commit_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.check(FailOn::Commit)?;
        self.inner.commit_styled(lines)
    }
    fn replace_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.inner.replace_styled(lines)
    }
    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.check(FailOn::Live)?;
        self.inner.live_styled(lines)
    }
    fn commit_styled_with_live(
        &mut self,
        commits: &[Vec<StyledLine>],
        live: &[StyledLine],
    ) -> io::Result<()> {
        if !commits.is_empty() {
            self.check(FailOn::Commit)?;
        }
        self.check(FailOn::Live)?;
        self.inner.commit_styled_with_live(commits, live)
    }
}

fn drive(sink: &mut FailingSink) -> io::Result<()> {
    sink.commit(&["history".to_string()])?;
    sink.live(&["live frame".to_string()])?;
    sink.set_pointer_capture(true)?;
    sink.resize(50, 12)?;
    sink.finish()
}

#[test]
fn failing_operation_returns_error_and_restores_exactly_once() {
    for fail in [
        FailOn::Live,
        FailOn::Commit,
        FailOn::Resize,
        FailOn::PointerCapture,
    ] {
        let writer = SharedWriter::default();
        let mut sink = FailingSink {
            inner: RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap(),
            fail,
        };
        let error = drive(&mut sink).expect_err("the injected operation must fail");
        assert!(
            error.to_string().contains(&format!("{fail:?}")),
            "{fail:?}: {error}"
        );
        drop(sink);
        assert_eq!(
            count_in(&writer.bytes(), SHOW_CURSOR),
            1,
            "{fail:?}: restoration ran exactly once"
        );
    }
}

struct RefusingPort;

fn refused<T: Send + 'static>() -> Pending<'static, ResultOf<T>> {
    Box::pin(async { Err(Fault::Read("port refused".to_string())) })
}

impl SessionPort for RefusingPort {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        refused()
    }
    fn page(
        &self,
        _session: Option<SessionId>,
        _through: Pos,
        _cursor: Pos,
        _limit: usize,
    ) -> Pending<'_, ResultOf<Page>> {
        refused()
    }
    fn invoke(&self, _name: &str, _arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        refused()
    }
    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        refused()
    }
    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        refused()
    }
    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        refused()
    }
    fn prompt(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn steer(&self, _turn: TurnId, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn followup(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn interrupt(&self, _turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        refused()
    }
}

#[tokio::test]
async fn failed_attach_returns_error_and_restores_exactly_once() {
    let writer = SharedWriter::default();
    let sink = RatatuiSink::new_with_size(writer.clone(), 4, 60, 12).unwrap();
    let config = LoopConfig {
        width: 60,
        height: 12,
        tick_interval: Duration::from_millis(5),
    };
    let result = run_terminal_with_theme(
        Arc::new(RefusingPort),
        QueueInput::new([]),
        sink,
        Arc::new(ManualClock::new()),
        config,
        None,
        ColorCapability::Ansi256,
    )
    .await;
    assert!(result.is_err(), "attach failure is returned");
    assert_eq!(
        count_in(&writer.bytes(), SHOW_CURSOR),
        1,
        "restoration ran exactly once"
    );
}

#[test]
fn unwinding_past_a_sink_with_pointer_capture_restores_once() {
    let writer = SharedWriter::default();
    let captured = writer.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut sink = RatatuiSink::new_with_size(captured, 4, 40, 12).unwrap();
        sink.set_pointer_capture(true).unwrap();
        sink.live(&["live frame".to_string()]).unwrap();
        panic!("simulated failure");
    }));
    assert!(result.is_err());
    let bytes = writer.bytes();
    assert_eq!(count_in(&bytes, MOUSE_OFF), 1);
    assert_eq!(count_in(&bytes, SHOW_CURSOR), 1);
}

/// Serves a fixed record list and no live events to a real loop run.
struct RecordsPort(Vec<mote::contracts::Record>);

struct NoLive;

impl mote::terminal::frontend::session_port::LiveSource for NoLive {
    fn recv(&mut self) -> Pending<'_, Option<mote::contracts::LiveEvent>> {
        Box::pin(async { None })
    }
}

impl SessionPort for RecordsPort {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        let through = self.0.last().map_or(0, |record| record.pos);
        let snapshot = mote::contracts::Snapshot {
            ended_undelivered: None,
            session: Some("vt-expanded".to_string()),
            turn: None,
            phase: mote::contracts::Phase::Idle,
            step: 0,
            attempt: 0,
            through,
            confirmed_through: through,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            partial_thinking: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        };
        Box::pin(async move {
            Ok(Attached {
                snapshot,
                source: Box::new(NoLive),
            })
        })
    }
    fn page(
        &self,
        _session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        _limit: usize,
    ) -> Pending<'_, ResultOf<Page>> {
        let records = self
            .0
            .iter()
            .filter(|record| record.pos >= cursor && record.pos <= through)
            .cloned()
            .collect();
        Box::pin(async move {
            Ok(Page {
                records,
                next: None,
            })
        })
    }
    fn invoke(&self, _name: &str, _arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        refused()
    }
    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        refused()
    }
    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        refused()
    }
    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        refused()
    }
    fn prompt(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn steer(&self, _turn: TurnId, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn followup(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn interrupt(&self, _turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        refused()
    }
    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        refused()
    }
}

/// A turn with a 30-line shell result, then a final answer.
fn shell_records() -> Vec<mote::contracts::Record> {
    use mote::contracts::{Call, Entry, Outcome, Record, Reply, Status};
    let output: String = (1..=30)
        .map(|line| format!("shell-line-{line}\n"))
        .collect();
    let call = Call {
        id: "shell-1".to_string(),
        name: "shell".to_string(),
        args: r#"{"command":"seq 1 30"}"#.to_string(),
    };
    vec![
        Record {
            pos: 1,
            entry: Entry::User("run the shell".into()),
        },
        Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: String::new(),
                calls: vec![call],
            }),
        },
        Record {
            pos: 3,
            entry: Entry::Tool(Outcome::new("shell-1", Status::Succeeded, output)),
        },
        Record {
            pos: 4,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "final answer after the shell".to_string(),
                calls: Vec::new(),
            }),
        },
    ]
}

/// Run the real loop with `inputs` over a scripted record list, feed every
/// emitted byte through the VT emulator, and return its visible text.
async fn emulated_transcript(inputs: Vec<mote::terminal::InputEvent>) -> String {
    let writer = SharedWriter::default();
    let sink = RatatuiSink::new_with_size(writer.clone(), 4, 60, 12).unwrap();
    let result = run_terminal_with_theme(
        Arc::new(RecordsPort(shell_records())),
        QueueInput::new(inputs),
        sink,
        Arc::new(ManualClock::new()),
        LoopConfig {
            width: 60,
            height: 12,
            tick_interval: Duration::from_millis(5),
        },
        None,
        mote::terminal::frontend::theme::ColorCapability::Ansi256,
    )
    .await;
    assert!(result.is_ok(), "loop completes: {result:?}");
    let mut term = Terminal::new(60, 12);
    term.feed(&writer.bytes());
    term.main_text()
}

fn ctrl_o() -> mote::terminal::InputEvent {
    mote::terminal::InputEvent::Key(mote::terminal::frontend::composer::KeyStroke::named(
        "ctrl+o", None,
    ))
}

#[tokio::test]
async fn toggling_expansion_twice_leaves_the_emulated_screen_equal_to_a_fresh_render() {
    let fresh = emulated_transcript(Vec::new()).await;
    assert!(
        fresh.contains("ctrl+o to expand"),
        "collapsed render folds the shell output: {fresh}"
    );
    let toggled = emulated_transcript(vec![ctrl_o(), ctrl_o()]).await;
    assert_eq!(toggled, fresh, "two toggles equal a fresh collapsed render");
    assert_eq!(occurrences(&toggled, "final answer after the shell"), 1);
}

/// A row with the caret on `under`, between `before` and `after`.
fn caret_row(before: &str, under: &str, after: &str, caret: Caret) -> StyledLine {
    StyledLine::new(vec![
        Span::plain(before),
        Span::plain(under).with_attributes(Attributes::caret(caret)),
        Span::plain(after),
    ])
}

/// Output above, an input with rows below it, as a composer has.
fn input_frame(typed: &str, footer: &str) -> Vec<StyledLine> {
    vec![
        StyledLine::plain("working"),
        caret_row(&format!("> {typed}"), "_", " tail", Caret::Default),
        StyledLine::plain("input border"),
        StyledLine::plain(footer),
    ]
}

fn history(count: usize) -> Vec<String> {
    (1..=count).map(|n| format!("history {n}")).collect()
}

/// A sink, the emulator that reads it, and how far it has read.
struct Emulated {
    sink: RatatuiSink<SharedWriter>,
    term: Terminal,
    writer: SharedWriter,
    seen: usize,
}

impl Emulated {
    fn new(cols: u16, rows: u16) -> Emulated {
        let writer = SharedWriter::default();
        let sink = RatatuiSink::new_with_size(writer.clone(), 4, cols, rows).unwrap();
        Emulated {
            sink,
            term: Terminal::new(cols as usize, rows as usize),
            writer,
            seen: 0,
        }
    }

    fn pump(&mut self) -> String {
        let bytes = self.writer.bytes();
        let new = &bytes[self.seen..];
        self.term.feed(new);
        self.seen = bytes.len();
        String::from_utf8_lossy(new).into_owned()
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.pump();
        self.term.resize(cols as usize, rows as usize);
        self.sink.resize(cols, rows).unwrap();
        self.pump();
    }

    fn cursor(&self) -> (usize, usize) {
        (self.term.main.x, self.term.main.y)
    }

    /// The rows on screen, without the empty ones at the end.
    fn rows(&self) -> Vec<String> {
        let mut rows: Vec<String> = self
            .term
            .main
            .grid
            .iter()
            .map(|row| row_trim(row))
            .collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }

    /// Scrollback followed by the screen.
    fn everything(&self) -> Vec<String> {
        let mut rows = self.term.scrollback.clone();
        rows.extend(self.rows());
        rows
    }
}

#[test]
fn the_cursor_is_shown_on_the_caret_between_frames() {
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(2)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3), "{:?}", vt.rows());
    assert!(vt.term.cursor_visible);
    assert_eq!(vt.rows()[3], "> ab_ tail", "the text under it stays");

    // A diff that starts below the caret, then one that moves it.
    vt.sink.live_styled(&input_frame("ab", "other")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3));
    vt.sink.live_styled(&input_frame("abc", "other")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (5, 3));
    assert_eq!(
        vt.rows(),
        [
            "history 1",
            "history 2",
            "working",
            "> abc_ tail",
            "input border",
            "other",
        ]
    );
    assert!(vt.term.cursor_visible);
    let all = String::from_utf8_lossy(&vt.writer.bytes()).into_owned();
    assert!(!all.contains(" q"), "the user's shape stays");
    assert_eq!(all.matches("\u{1b}[?25h").count(), 1, "shown only once");
}

#[test]
fn a_caret_that_moves_over_unchanged_cells_moves_only_the_cursor() {
    let mut vt = Emulated::new(40, 12);
    let frame = |first: bool| {
        let row = |marked: bool| {
            if marked {
                caret_row("> ", "a", "bc", Caret::Default)
            } else {
                StyledLine::plain("> abc")
            }
        };
        vec![row(first), row(!first), StyledLine::plain("footer")]
    };
    vt.sink.live_styled(&frame(true)).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (2, 0));
    let rows = vt.rows();
    vt.sink.live_styled(&frame(false)).unwrap();
    let written = vt.pump();
    assert_eq!(vt.cursor(), (2, 1));
    assert_eq!(vt.rows(), rows);
    assert!(!written.contains("abc"), "no cell is redrawn: {written:?}");

    vt.sink.live_styled(&frame(false)).unwrap();
    assert_eq!(vt.pump(), "", "an unchanged frame writes nothing");
}

#[test]
fn commits_above_a_frame_with_its_caret_in_the_middle_keep_both() {
    let mut vt = Emulated::new(40, 8);
    vt.sink.commit(&history(3)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.pump();
    vt.sink.commit(&["printed".to_string()]).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 5), "{:?}", vt.rows());
    vt.sink
        .commit_styled_with_live(
            &[vec![StyledLine::plain("more")]],
            &input_frame("abc", "footer"),
        )
        .unwrap();
    vt.pump();
    assert_eq!(vt.cursor().0, 5);
    let mut expected = history(3);
    expected.extend(
        [
            "printed",
            "more",
            "working",
            "> abc_ tail",
            "input border",
            "footer",
        ]
        .map(str::to_string),
    );
    assert_eq!(vt.everything(), expected);

    // A frame without rows, then one without a caret.
    vt.sink.live(&[]).unwrap();
    vt.sink.commit(&["last".to_string()]).unwrap();
    vt.sink.live(&["plain".to_string()]).unwrap();
    vt.pump();
    expected.truncate(5);
    expected.extend(["last".to_string(), "plain".to_string()]);
    assert_eq!(vt.everything(), expected);
}

/// Every row of `expected` is there once and in order, and nothing else.
fn assert_screen(vt: &Emulated, live: &[&str], history_count: usize) {
    let mut expected = history(history_count);
    expected.extend(live.iter().map(|row| row.to_string()));
    assert_eq!(vt.everything(), expected);
}

#[test]
fn resizing_with_the_caret_in_the_middle_clears_exactly_the_live_rows() {
    let footer = "footer that is much longer than the narrow width";
    let typed = "a draft long enough to wrap";
    let narrow = [
        "working",
        "> a draft long",
        "input border",
        "footer that is",
    ];
    for history_count in [0, 2, 9] {
        let mut vt = Emulated::new(60, 12);
        if history_count > 0 {
            vt.sink.commit(&history(history_count)).unwrap();
        }
        vt.sink.live_styled(&input_frame(typed, footer)).unwrap();
        // The caret's row and a row below it wrap, the caret onto its second.
        vt.resize(14, 12);
        assert_screen(&vt, &narrow, history_count);
        assert_eq!(vt.cursor().1, vt.rows().len() - 1, "the caret is clipped");
        vt.resize(60, 12);
        let row = format!("> {typed}_ tail");
        assert_screen(
            &vt,
            &["working", &row, "input border", footer],
            history_count,
        );
        assert_eq!(vt.cursor(), (29, vt.rows().len() - 3));
    }
}

#[test]
fn shrinking_the_height_drops_no_history_when_rows_below_the_caret_go_first() {
    let live = ["working", "> ab_ tail", "input border", "footer"];
    for height in [11, 10, 9, 6, 5] {
        let mut vt = Emulated::new(40, 12);
        vt.sink.commit(&history(8)).unwrap();
        vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
        vt.resize(40, height);
        assert_screen(&vt, &live, 8);
        assert_eq!(vt.cursor(), (4, vt.rows().len() - 3), "height {height}");
        vt.resize(40, 12);
        assert_screen(&vt, &live, 8);
    }
    // Narrower and shorter at once.
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(8)).unwrap();
    vt.sink
        .live_styled(&input_frame("a longer draft here", "footer"))
        .unwrap();
    vt.resize(14, 9);
    assert_screen(
        &vt,
        &["working", "> a longer dra", "input border", "footer"],
        8,
    );
}

#[test]
fn wide_characters_before_and_under_the_caret_place_it_by_columns() {
    let mut vt = Emulated::new(20, 12);
    let frame = |drawn: &str, caret: Caret| {
        vec![
            caret_row("> \u{754c}\u{754c}", drawn, "x", caret),
            StyledLine::plain("footer"),
        ]
    };
    vt.sink.live_styled(&frame("_", Caret::Default)).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (6, 0));
    vt.sink
        .live_styled(&frame("\u{754c}", Caret::Default))
        .unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (6, 0));
    // The caret's glyph starts the second wrapped row.
    vt.resize(6, 12);
    assert_eq!(vt.rows().len(), 2, "{:?}", vt.rows());
    assert_eq!(vt.rows()[1], "footer");
}

#[test]
fn a_caret_in_the_last_column_wraps_with_its_row() {
    let mut vt = Emulated::new(20, 12);
    vt.sink.commit(&history(2)).unwrap();
    let frame = [
        caret_row(&"x".repeat(19), "_", "", Caret::Default),
        StyledLine::plain("footer"),
    ];
    vt.sink.live_styled(&frame).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (19, 2));
    vt.resize(19, 12);
    assert_screen(&vt, &[&"x".repeat(19), "footer"], 2);
    vt.resize(20, 12);
    assert_screen(&vt, &[&format!("{}_", "x".repeat(19)), "footer"], 2);
    assert_eq!(vt.cursor(), (19, 2));
}

#[test]
fn a_clipped_caret_is_no_caret_and_the_lowest_one_wins() {
    let mut vt = Emulated::new(20, 4);
    let mut frame = vec![caret_row("", "_", "gone", Caret::Default)];
    frame.extend((1..=4).map(|n| StyledLine::plain(format!("row {n}"))));
    vt.sink.live_styled(&frame).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3), "the cursor stays at the frame's end");
    assert!(!vt.term.cursor_visible, "hidden without a caret");

    let both = [
        caret_row("a", "_", "", Caret::Default),
        caret_row("bb", "_", "", Caret::Default),
        StyledLine::plain("end"),
    ];
    vt.sink.live_styled(&both).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (2, 1));
}

#[test]
fn leaving_the_terminal_goes_below_the_whole_frame() {
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(2)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.sink.suspend().unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (0, 2), "{:?}", vt.rows());
    assert_eq!(vt.rows(), history(2));
    assert!(vt.term.cursor_visible);

    vt.sink.resume().unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3));
    assert!(vt.term.cursor_visible);

    vt.sink.finish().unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (0, 6), "{:?}", vt.rows());
    assert_eq!(vt.rows()[5], "footer");
    assert!(vt.term.cursor_visible);
}

#[test]
fn replacing_the_transcript_draws_the_frame_and_its_caret_again() {
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(2)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.sink
        .replace_styled(&[StyledLine::plain("rebuilt")])
        .unwrap();
    vt.pump();
    assert_eq!(
        vt.rows(),
        ["rebuilt", "working", "> ab_ tail", "input border", "footer"]
    );
    assert_eq!(vt.cursor(), (4, 2));
}

#[test]
fn the_cursor_shape_and_visibility_are_written_only_when_they_change() {
    let mut vt = Emulated::new(40, 12);
    let frame = |under: &str, caret: Caret| {
        vec![
            caret_row("> ab", under, "", caret),
            StyledLine::plain("footer"),
        ]
    };
    vt.sink.live_styled(&frame(" ", Caret::Default)).unwrap();
    let written = vt.pump();
    assert_eq!(vt.rows(), ["> ab", "footer"]);
    assert_eq!(vt.cursor(), (4, 0));
    assert!(vt.term.cursor_visible);
    assert!(
        !written.contains(" q"),
        "the user's shape stays: {written:?}"
    );

    vt.sink.live_styled(&frame("c", Caret::Default)).unwrap();
    let written = vt.pump();
    assert!(!written.contains("\u{1b}[?25"), "still shown: {written:?}");

    // Only the shape changes: a steady block, then a blinking bar.
    vt.sink.live_styled(&frame("c", Caret::Block)).unwrap();
    let written = vt.pump();
    assert_eq!(vt.term.cursor_shape, 2);
    assert!(!written.contains('c'), "{written:?}");
    assert!(!written.contains("\u{1b}[?25"), "{written:?}");
    vt.sink.live_styled(&frame("c", Caret::Bar)).unwrap();
    vt.pump();
    assert_eq!(vt.term.cursor_shape, 5);
    vt.sink.live_styled(&frame("c", Caret::Default)).unwrap();
    vt.pump();
    assert_eq!(vt.term.cursor_shape, 0);

    vt.sink.live(&["no input".to_string()]).unwrap();
    vt.pump();
    assert!(!vt.term.cursor_visible, "hidden without a caret");

    vt.sink.live_styled(&frame("c", Caret::Bar)).unwrap();
    vt.pump();
    assert!(vt.term.cursor_visible);
    vt.sink.suspend().unwrap();
    vt.pump();
    assert_eq!((vt.term.cursor_shape, vt.term.cursor_visible), (0, true));

    vt.sink.resume().unwrap();
    vt.sink.live_styled(&frame("c", Caret::Block)).unwrap();
    vt.pump();
    assert_eq!((vt.term.cursor_shape, vt.term.cursor_visible), (2, true));
    vt.sink.finish().unwrap();
    let written = vt.pump();
    assert_eq!((vt.term.cursor_shape, vt.term.cursor_visible), (0, true));
    assert_eq!(vt.cursor(), (0, 2), "{written:?}");
}

#[tokio::test]
async fn the_cursor_follows_typing_in_the_composer() {
    use mote::terminal::InputEvent;
    let writer = SharedWriter::default();
    let sink = RatatuiSink::new_with_size(writer.clone(), 4, 60, 12).unwrap();
    let inputs = [
        InputEvent::Char('a'),
        InputEvent::Char('b'),
        InputEvent::Char('c'),
        InputEvent::Left,
    ];
    let result = run_terminal_with_theme(
        Arc::new(RecordsPort(shell_records())),
        QueueInput::new(inputs),
        sink,
        Arc::new(ManualClock::new()),
        LoopConfig {
            width: 60,
            height: 12,
            tick_interval: Duration::from_millis(5),
        },
        None,
        mote::terminal::frontend::theme::ColorCapability::Ansi256,
    )
    .await;
    assert!(result.is_ok(), "loop completes: {result:?}");
    let bytes = writer.bytes();
    // Stop before the loop gives the terminal back.
    let end = String::from_utf8_lossy(&bytes)
        .rfind("\u{1b}[?2026l")
        .unwrap();
    let mut term = Terminal::new(60, 12);
    term.feed(&bytes[..end]);
    let screen = term.main.text_rows();
    let row = &screen[term.main.y];
    assert_eq!(row.trim_end(), " abc", "{screen:?}");
    assert_eq!(term.main.x, 3, "{screen:?}");
    assert!(term.cursor_visible);
}
