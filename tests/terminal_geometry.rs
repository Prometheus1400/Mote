//! Terminal geometry regressions against emitted bytes interpreted by a
//! small offline VT screen. No provider, TTY, or terminal query is involved.
//!
//! Scroll-region committed-row insertion and the full-screen fallback
//! adapt openai/codex at 16dc7ef1e1e334790a685683969d64c4190d66e7
//! (`codex-rs/tui/src/insert_history.rs` and
//! `codex-rs/tui/src/tui/scrollback.rs`). The emulator adds resize
//! reflow and cursor-relative clearing regressions for Mote.

use mote::clients::port::{Attached, SessionPort};

use mote::contracts::UserText;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use mote::clients::tui::{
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

/// A spinner row, with the caret after it once it has turned.
fn spinner_row(spinner: &str) -> StyledLine {
    let text = format!("SPINNER {spinner}");
    match spinner {
        "/" => StyledLine::plain(text),
        _ => caret_row(&text, " ", "", Caret::Default),
    }
}

// Restoration on every exit: sink Drop without finish, idempotent finish,
// injected failures through the output seam, and a failed attach.

use std::time::Duration;

use mote::clients::tui::{
    ColorCapability, LoopConfig, ManualClock, QueueInput, run_terminal_with_theme,
};
use mote::commands::CommandDefinition;
use mote::contracts::{
    ControlReply, Fault, InvokeOutcome, Page, Pending, Pos, ResultOf, SessionId, TurnId,
};

const SHOW_CURSOR: &str = "\x1b[?25h";
const MOUSE_ON: &str = "\x1b[?1000h";
const MOUSE_OFF: &str = "\x1b[?1000l";
const SYNC_BEGIN: &str = "\x1b[?2026h";
const SYNC_END: &str = "\x1b[?2026l";

fn count_in(bytes: &[u8], needle: &str) -> usize {
    occurrences(&String::from_utf8_lossy(bytes), needle)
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

/// Serves a fixed record list and no live events to a real loop run.
struct RecordsPort(Vec<mote::contracts::Record>);

struct NoLive;

impl mote::clients::port::LiveSource for NoLive {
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
async fn emulated_transcript(inputs: Vec<mote::clients::tui::InputEvent>) -> String {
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
        mote::clients::tui::theme::ColorCapability::Ansi256,
    )
    .await;
    assert!(result.is_ok(), "loop completes: {result:?}");
    let mut term = Terminal::new(60, 12);
    term.feed(&writer.bytes());
    term.main_text()
}

fn ctrl_o() -> mote::clients::tui::InputEvent {
    mote::clients::tui::InputEvent::Key(mote::clients::tui::composer::KeyStroke::named(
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

/// Every row of `expected` is there once and in order, and nothing else.
fn assert_screen(vt: &Emulated, live: &[&str], history_count: usize) {
    let mut expected = history(history_count);
    expected.extend(live.iter().map(|row| row.to_string()));
    assert_eq!(vt.everything(), expected);
}

#[tokio::test]
async fn the_cursor_follows_typing_in_the_composer() {
    use mote::clients::tui::InputEvent;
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
        mote::clients::tui::theme::ColorCapability::Ansi256,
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

#[path = "terminal_geometry/caret.rs"]
mod caret;
#[path = "terminal_geometry/cell_updates.rs"]
mod cell_updates;
#[path = "terminal_geometry/replay.rs"]
mod replay;
#[path = "terminal_geometry/resize.rs"]
mod resize;
#[path = "terminal_geometry/sink_lifecycle.rs"]
mod sink_lifecycle;
