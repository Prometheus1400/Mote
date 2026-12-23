//! Terminal output behind a sink trait so the core is testable with a
//! capturing writer. Two kinds of writes are traced separately:
//!
//! - **committed** lines enter native scrollback exactly once and are
//!   never rewritten (Decision 0019);
//! - **live** lines redraw only the live region (Decision 0048), so a
//!   spinner tick costs one live write and zero committed writes.
//!
//! The real sink is an inline Ratatui terminal: committed lines go
//! through `insert_before`, live lines draw in the inline viewport,
//! and the viewer uses the alternate screen. Commits issued while the
//! viewer is open are buffered and flushed, in order, on return.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Rect, Size};
use ratatui::style::{Color as RatColor, Modifier, Style};
use ratatui::text::{Line as RatLine, Span as RatSpan, Text as RatText};
use ratatui::widgets::Widget;

use crate::terminal::frontend::clock::Clock;
use crate::terminal::frontend::styled::{
    self, Color, Palette, ResolvedStyle, StyledLine, sanitize_styled_lines,
};

#[derive(Clone, Debug, PartialEq)]
pub enum WriteKind {
    /// Lines appended to native scrollback (printed once, immutable).
    Committed,
    /// Lines drawn in the live region (redrawn freely).
    Live,
    /// Lines drawn in the alternate-screen viewer.
    Viewer,
    EnterViewer,
    ExitViewer,
    Resize {
        width: u16,
        height: u16,
    },
}

/// One traced write. Tests compare kinds and text, never timing.
#[derive(Clone, Debug, PartialEq)]
pub struct TraceEntry {
    pub kind: WriteKind,
    pub lines: Vec<String>,
    pub at: Instant,
}

/// Typed capture of one write, retaining semantic spans and resolved
/// presentation input for cell snapshots. Plain `TraceEntry` remains the
/// compatibility projection.
#[derive(Clone, Debug, PartialEq)]
pub struct TypedTraceEntry {
    pub kind: WriteKind,
    pub lines: Vec<StyledLine>,
    pub at: Instant,
}
pub trait OutputSink: Send {
    fn commit(&mut self, lines: &[String]) -> io::Result<()>;
    fn live(&mut self, lines: &[String]) -> io::Result<()>;
    fn enter_viewer(&mut self) -> io::Result<()>;
    fn viewer(&mut self, lines: &[String]) -> io::Result<()>;
    fn exit_viewer(&mut self) -> io::Result<()>;
    fn resize(&mut self, width: u16, height: u16) -> io::Result<()>;
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// The last live frame's drawn geometry: `(first_row_y,
    /// start_index, drawn_rows)` — the absolute terminal row at
    /// which the frame's line `start_index` was drawn, and how
    /// many of its lines were actually drawn (clipping applied).
    /// Pointer routing maps clicks through this, never through
    /// guessed viewport arithmetic.
    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        None
    }
    /// Enable or disable pointer (mouse) capture. Off by
    /// default so native terminal scrollback/selection keeps
    /// working; the loop enables it only while the host has
    /// registered interactive (focusable) views.
    fn set_pointer_capture(&mut self, _enabled: bool) -> io::Result<()> {
        Ok(())
    }
    /// Install the active theme palette. Sinks that do not project colors
    /// (capture/testing sinks) return false; an explicitly configured
    /// palette also wins over theme injection. Returns whether accepted.
    fn set_palette(&mut self, _palette: Box<dyn Palette + Send + Sync>) -> bool {
        false
    }
    /// Report the terminal's color capability to a concrete sink.
    fn set_color_capability(
        &mut self,
        _capability: crate::terminal::frontend::theme::ColorCapability,
    ) {
    }
    /// Styled output seam. Defaults project through the plain methods
    /// above so existing sinks and test fakes keep working unchanged.
    fn commit_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.commit(&styled::to_plain_lines(lines))
    }
    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.live(&styled::to_plain_lines(lines))
    }
    fn viewer_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.viewer(&styled::to_plain_lines(lines))
    }
}

/// Capturing writer for tests: records every write with its kind and
/// the injected clock's instant. This is the render trace the phase
/// exit evidence asks for (spinner redraws vs. committed writes).
pub struct CaptureSink {
    trace: Arc<Mutex<Vec<TraceEntry>>>,
    typed: Arc<Mutex<Vec<TypedTraceEntry>>>,
    clock: Arc<dyn Clock>,
    pointer_capture_calls: Arc<Mutex<Vec<bool>>>,
}

impl CaptureSink {
    pub fn new(clock: Arc<dyn Clock>) -> CaptureSink {
        CaptureSink {
            trace: Arc::new(Mutex::new(Vec::new())),
            typed: Arc::new(Mutex::new(Vec::new())),
            clock,
            pointer_capture_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Shared handle so a test can assert capture enable/disable
    /// calls (gating + exit cleanup) after the sink moved into
    /// the event loop.
    pub fn pointer_capture_handle(&self) -> Arc<Mutex<Vec<bool>>> {
        Arc::clone(&self.pointer_capture_calls)
    }

    pub fn trace(&self) -> Vec<TraceEntry> {
        self.trace
            .lock()
            .expect("capture trace lock poisoned")
            .clone()
    }

    /// Shared handle so a test can inspect the trace after the sink
    /// has moved into the event loop.
    pub fn trace_handle(&self) -> Arc<Mutex<Vec<TraceEntry>>> {
        Arc::clone(&self.trace)
    }

    /// Typed semantic trace alongside the plain compatibility trace.
    pub fn typed_trace(&self) -> Vec<TypedTraceEntry> {
        self.typed
            .lock()
            .expect("typed trace lock poisoned")
            .clone()
    }

    pub fn typed_trace_handle(&self) -> Arc<Mutex<Vec<TypedTraceEntry>>> {
        Arc::clone(&self.typed)
    }

    pub fn styled_committed(&self) -> Vec<StyledLine> {
        self.typed_trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect()
    }

    pub fn styled_live(&self) -> Vec<StyledLine> {
        self.typed_trace()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .map(|entry| entry.lines.clone())
            .unwrap_or_default()
    }

    pub fn styled_viewer(&self) -> Vec<StyledLine> {
        self.typed_trace()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Viewer)
            .map(|entry| entry.lines.clone())
            .unwrap_or_default()
    }

    pub fn committed(&self) -> Vec<String> {
        self.trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect()
    }

    pub fn committed_writes(&self) -> usize {
        self.trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .count()
    }

    pub fn live_writes(&self) -> usize {
        self.trace()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .count()
    }

    pub fn last_live(&self) -> Vec<String> {
        self.trace()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .map(|entry| entry.lines.clone())
            .unwrap_or_default()
    }

    fn record(&self, kind: WriteKind, lines: &[String]) {
        let lines: Vec<String> = lines
            .iter()
            .map(|line| styled::sanitize_text(line))
            .collect();
        self.trace
            .lock()
            .expect("capture trace lock poisoned")
            .push(TraceEntry {
                kind: kind.clone(),
                lines,
                at: self.clock.now(),
            });
        self.typed
            .lock()
            .expect("typed trace lock poisoned")
            .push(TypedTraceEntry {
                kind,
                lines: Vec::new(),
                at: self.clock.now(),
            });
    }

    fn record_styled(&mut self, kind: WriteKind, lines: &[StyledLine]) {
        let clean = sanitize_styled_lines(lines);
        self.record(kind, &styled::to_plain_lines(&clean));
        if let Some(entry) = self
            .typed
            .lock()
            .expect("typed trace lock poisoned")
            .last_mut()
        {
            entry.lines = clean;
        }
    }
}

impl OutputSink for CaptureSink {
    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        self.commit_styled(&styled::from_plain_lines(lines))
    }

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.live_styled(&styled::from_plain_lines(lines))
    }

    fn commit_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.record_styled(WriteKind::Committed, lines);
        Ok(())
    }

    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.record_styled(WriteKind::Live, lines);
        Ok(())
    }

    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        // Test geometry: the recorded frame drawn from row 0,
        // unclipped.
        let trace = self.trace.lock().unwrap();
        trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .map(|entry| (0, 0, entry.lines.len()))
    }

    fn set_pointer_capture(&mut self, enabled: bool) -> io::Result<()> {
        self.pointer_capture_calls.lock().unwrap().push(enabled);
        Ok(())
    }

    fn enter_viewer(&mut self) -> io::Result<()> {
        self.record_styled(WriteKind::EnterViewer, &[]);
        Ok(())
    }

    fn viewer(&mut self, lines: &[String]) -> io::Result<()> {
        self.viewer_styled(&styled::from_plain_lines(lines))
    }

    fn viewer_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.record_styled(WriteKind::Viewer, lines);
        Ok(())
    }

    fn exit_viewer(&mut self) -> io::Result<()> {
        self.record(WriteKind::ExitViewer, &[]);
        Ok(())
    }

    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        self.record(WriteKind::Resize { width, height }, &[]);
        Ok(())
    }
}

/// Cursor-tracking wrapper around [`CrosstermBackend`].
///
/// Ratatui's inline viewport asks the backend for the cursor
/// position when it is created, again on every resize, and again on
/// every `clear`. The stock backend answers each ask by writing
/// `ESC[6n` and polling for a reply for up to two seconds; a
/// terminal that never answers device-status reports (Rex on macOS
/// is one) therefore killed startup outright, and would stall
/// later asks the same way.
///
/// This wrapper never queries the terminal at all — startup stays
/// instant on every terminal, responding or not, and no input is
/// ever consumed by a reply wait. The first ask instead puts the
/// cursor at a known position unilaterally: it clears the visible
/// screen (`ESC[2J` only — scrollback is preserved, never purged
/// Translate crossterm's 256-color sequences for the 16 basic colors to
/// classic SGR codes when the terminal advertises only 16-color support.
struct BasicAnsiWriter<W: Write> {
    inner: W,
    basic: Arc<std::sync::atomic::AtomicBool>,
    pending: Vec<u8>,
}

impl<W: Write> BasicAnsiWriter<W> {
    fn transform(&mut self, bytes: &[u8], at_end: bool) -> Vec<u8> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(self.pending.len());
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index] != 0x1b {
                if let Some(next) = self.pending[index..].iter().position(|b| *b == 0x1b) {
                    out.extend_from_slice(&self.pending[index..index + next]);
                    index += next;
                } else {
                    out.extend_from_slice(&self.pending[index..]);
                    index = self.pending.len();
                }
                continue;
            }
            // CSI ... m is the only sequence carrying colors we rewrite.
            if index + 1 >= self.pending.len() {
                break;
            }
            if self.pending[index + 1] != b'[' {
                out.push(0x1b);
                index += 1;
                continue;
            }
            let end = self.pending[index + 2..]
                .iter()
                .position(|b| (0x40..=0x7e).contains(b))
                .map(|offset| index + 2 + offset);
            let Some(end) = end else {
                break;
            };
            if self.pending[end] != b'm' {
                out.extend_from_slice(&self.pending[index..=end]);
                index = end + 1;
                continue;
            }
            let params = std::str::from_utf8(&self.pending[index + 2..end]).unwrap_or("");
            let mut converted = Vec::new();
            let mut parts = params.split(';').peekable();
            let mut changed = false;
            while let Some(part) = parts.next() {
                if part == "38" || part == "48" {
                    if parts.peek() == Some(&"5") {
                        parts.next();
                        if let Some(value) = parts.next().and_then(|v| v.parse::<u8>().ok()) {
                            if value < 16 {
                                let code = if part == "38" {
                                    if value < 8 {
                                        30 + value
                                    } else {
                                        90 + value - 8
                                    }
                                } else if value < 8 {
                                    40 + value
                                } else {
                                    100 + value - 8
                                };
                                converted.push(code.to_string());
                                changed = true;
                                continue;
                            }
                            converted.push(format!("38;5;{value}"));
                            changed = true;
                            continue;
                        }
                    }
                }
                converted.push(part.to_string());
            }
            out.extend_from_slice(b"\x1b[");
            if changed {
                let params = converted.join(";");
                out.extend_from_slice(&params.as_bytes());
            } else {
                out.extend_from_slice(&self.pending[index + 2..end]);
            }
            out.push(b'm');
            index = end + 1;
        }
        if index < self.pending.len() && !at_end {
            self.pending.drain(..index);
        } else {
            self.pending.clear();
        }
        out
    }
}

impl<W: Write> Write for BasicAnsiWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let out = if self.basic.load(std::sync::atomic::Ordering::Relaxed) {
            self.transform(buf, false)
        } else {
            self.pending.clear();
            buf.to_vec()
        };
        self.inner.write_all(&out)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// with `ESC[3J`) and homes the cursor to the top-left, then
/// reports that position. The inline viewport therefore anchors
/// at the top of the screen instead of a screenful of blank
/// scroll below the previous output. Anything worth keeping from
/// before startup (provider/session lines, diagnostics) must be
/// handed to the sink as startup lines and committed after this
/// anchor, so it lands in scrollback above the live prompt
/// rather than being erased with the visible screen. After the
/// anchor, every answer comes from tracked state: every
/// cursor-moving backend operation updates the tracked position,
/// and alternate-screen entry/exit (which save and restore the
/// cursor in the terminal) save and restore it here.

pub struct TrackedBackend<W: Write> {
    inner: CrosstermBackend<BasicAnsiWriter<W>>,
    basic_ansi: Arc<std::sync::atomic::AtomicBool>,
    /// Last known cursor position, established by the first
    /// clear+home anchor and updated by every move.
    cursor: Option<Position>,
    /// `Some(saved)` while on the alternate screen, where `saved`
    /// is the main-screen cursor the terminal will restore on exit
    /// (`None` inside means it was unknown when entering).
    alternate_saved: Option<Option<Position>>,
    /// Test seam: report this size instead of querying the terminal.
    size_override: Option<Size>,
}

impl<W: Write> TrackedBackend<W> {
    pub fn new(writer: W) -> TrackedBackend<W> {
        let basic_ansi = Arc::new(std::sync::atomic::AtomicBool::new(false));
        TrackedBackend {
            inner: CrosstermBackend::new(BasicAnsiWriter {
                inner: writer,
                basic: Arc::clone(&basic_ansi),
                pending: Vec::new(),
            }),
            basic_ansi,
            cursor: None,
            alternate_saved: None,
            size_override: None,
        }
    }

    fn set_basic_ansi(&mut self, basic: bool) {
        self.basic_ansi
            .store(basic, std::sync::atomic::Ordering::Relaxed);
    }

    fn known_size(&self) -> Option<Size> {
        self.size_override
            .or_else(|| Backend::size(&self.inner).ok())
    }

    /// Enter the alternate screen, remembering the main-screen
    /// cursor the terminal saves and restores around it.
    pub fn enter_alternate_screen(&mut self) -> io::Result<()> {
        crossterm::execute!(self.inner, crossterm::terminal::EnterAlternateScreen)?;
        self.alternate_saved = Some(self.cursor.take());
        self.cursor = Some(Position { x: 0, y: 0 });
        Ok(())
    }

    /// Leave the alternate screen, restoring the tracked
    /// main-screen cursor.
    pub fn leave_alternate_screen(&mut self) -> io::Result<()> {
        crossterm::execute!(self.inner, crossterm::terminal::LeaveAlternateScreen)?;
        self.cursor = self.alternate_saved.take().unwrap_or(None);
        Ok(())
    }

    /// Clear the visible screen and home the cursor to the
    /// top-left, then report that position. Without a position
    /// query the starting row is unknowable; clearing only the
    /// visible screen (`ESC[2J`, never a scrollback purge) puts
    /// the cursor at a known row without a screenful of blank
    /// scroll, and scrollback above the live area stays intact.
    fn anchor_at_top(&mut self) -> io::Result<Position> {
        Backend::clear_region(&mut self.inner, ClearType::All)?;
        let pos = Position { x: 0, y: 0 };
        Backend::set_cursor_position(&mut self.inner, pos)?;
        Write::flush(&mut self.inner)?;
        self.cursor = Some(pos);
        Ok(pos)
    }
}

impl<W: Write> Write for TrackedBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Write::write(&mut self.inner, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }
}

impl<W: Write> Backend for TrackedBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let cells: Vec<(u16, u16, Cell)> =
            content.map(|(x, y, cell)| (x, y, cell.clone())).collect();
        Backend::draw(
            &mut self.inner,
            cells.iter().map(|(x, y, cell)| (*x, *y, cell)),
        )?;
        if let Some(&(x, y, _)) = cells.last() {
            // Printing one cell leaves the cursor one step right of
            // it, held on the last column when the cell is the
            // final one. Only the row is load-bearing for the
            // inline viewport math; the column is best-effort.
            let max_x = self
                .known_size()
                .map(|size| size.width.saturating_sub(1))
                .unwrap_or(u16::MAX);
            self.cursor = Some(Position {
                x: x.saturating_add(1).min(max_x),
                y,
            });
        }
        Ok(())
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        Backend::append_lines(&mut self.inner, n)?;
        if let Some(pos) = self.cursor {
            // Each LF moves one row down; at the bottom row the
            // terminal scrolls and the cursor stays put.
            let max_y = self
                .known_size()
                .map(|size| size.height.saturating_sub(1))
                .unwrap_or(u16::MAX);
            self.cursor = Some(Position {
                x: pos.x,
                y: pos.y.saturating_add(n).min(max_y),
            });
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        Backend::hide_cursor(&mut self.inner)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        Backend::show_cursor(&mut self.inner)
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        match self.cursor {
            Some(pos) => Ok(pos),
            None => self.anchor_at_top(),
        }
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        let pos = position.into();
        Backend::set_cursor_position(&mut self.inner, pos)?;
        self.cursor = Some(pos);
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        Backend::clear(&mut self.inner)
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        Backend::clear_region(&mut self.inner, clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        match self.size_override {
            Some(size) => Ok(size),
            None => Backend::size(&self.inner),
        }
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        Backend::window_size(&mut self.inner)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }
}

/// Real inline terminal on top of crossterm + Ratatui.
pub struct RatatuiSink<W: Write> {
    terminal: Terminal<TrackedBackend<W>>,
    live_lines: Vec<StyledLine>,
    pending_commits: Vec<StyledLine>,
    palette: Box<dyn Palette + Send + Sync>,
    explicit_palette: bool,
    in_viewer: bool,
    clear_live_first: bool,
    /// Geometry of the last drawn live frame:
    /// `(first_row_y, start_index, drawn_rows)`.
    last_live: Option<(u16, usize, usize)>,
    pointer_capture: bool,
    /// Configured inline cap: the live area never grows past it,
    /// whatever height a resize reports.
    cap_height: u16,
    /// Effective live height: `min(reported, cap)`, at least 1.
    /// Live draws clip to the last `height` lines so the composer
    /// (the final line) can never be pushed out of the viewport
    /// by a tall resize.
    height: u16,
}

impl<W: Write> RatatuiSink<W> {
    /// Use an alternate palette for token resolution (Phase 8B seam).
    pub fn with_palette<P: Palette + Send + Sync + 'static>(mut self, palette: P) -> Self {
        self.palette = Box::new(palette);
        self.explicit_palette = true;
        self
    }

    fn numeric_to_color(color: Color) -> RatColor {
        match color {
            Color::Default => RatColor::Reset,
            // Indices 0..=15 are the terminal's ANSI palette; emit the
            // protocol-level basic colors so named ANSI theme colors are
            // not forced through 256-color index sequences.
            Color::Indexed(index @ 0..=15) => match index {
                0 => RatColor::Black,
                1 => RatColor::Red,
                2 => RatColor::Green,
                3 => RatColor::Yellow,
                4 => RatColor::Blue,
                5 => RatColor::Magenta,
                6 => RatColor::Cyan,
                7 => RatColor::Gray,
                8 => RatColor::DarkGray,
                9 => RatColor::LightRed,
                10 => RatColor::LightGreen,
                11 => RatColor::LightYellow,
                12 => RatColor::LightBlue,
                13 => RatColor::LightMagenta,
                14 => RatColor::LightCyan,
                _ => RatColor::White,
            },
            Color::Indexed(index) => RatColor::Indexed(index),
            Color::Rgb(r, g, b) => RatColor::Rgb(r, g, b),
        }
    }

    fn resolved_to_style(style: ResolvedStyle) -> Style {
        let mut modifiers = Modifier::empty();
        if style.attributes.bold {
            modifiers |= Modifier::BOLD;
        }
        if style.attributes.dim {
            modifiers |= Modifier::DIM;
        }
        if style.attributes.italic {
            modifiers |= Modifier::ITALIC;
        }
        if style.attributes.underline {
            modifiers |= Modifier::UNDERLINED;
        }
        Style::default()
            .fg(Self::numeric_to_color(style.foreground))
            .bg(Self::numeric_to_color(style.background))
            .add_modifier(modifiers)
    }

    fn styled_text(lines: &[StyledLine], width: u16, palette: &dyn Palette) -> RatText<'static> {
        let typed = styled::layout_styled_lines(lines, width.max(1) as usize, palette);
        let rendered: Vec<RatLine<'static>> = typed
            .into_iter()
            .map(|cells| {
                let mut spans: Vec<RatSpan<'static>> = Vec::new();
                let mut current_style: Option<ResolvedStyle> = None;
                let mut current_text = String::new();
                let flush = |spans: &mut Vec<RatSpan<'static>>,
                             text: &mut String,
                             style: Option<ResolvedStyle>| {
                    if let Some(style) = style {
                        if !text.is_empty() {
                            spans.push(RatSpan::styled(
                                std::mem::take(text),
                                Self::resolved_to_style(style),
                            ));
                        }
                    }
                };
                for cell in cells {
                    if cell.symbol.is_empty() {
                        continue;
                    }
                    if current_style != Some(cell.style) {
                        flush(&mut spans, &mut current_text, current_style);
                        current_style = Some(cell.style);
                    }
                    current_text.push_str(&cell.symbol);
                }
                flush(&mut spans, &mut current_text, current_style);
                RatLine::from(spans)
            })
            .collect();
        RatText::from(rendered)
    }

    pub fn new(writer: W, inline_height: u16) -> io::Result<RatatuiSink<W>> {
        RatatuiSink::new_with_startup_lines(writer, inline_height, &[])
    }

    /// Start with lines of pre-terminal output (provider/session
    /// info, diagnostics) already printed by the caller. The first
    /// cursor ask clears the visible screen and homes the cursor,
    /// so those lines are committed to scrollback immediately
    /// after the anchor — visible above the live prompt instead
    /// of erased by the clear.
    /// Build a sink against a fixed terminal size. Used by offline render
    /// fixtures; the writer must implement `Write` (for example a buffer).
    pub fn new_with_size(
        writer: W,
        inline_height: u16,
        width: u16,
        height: u16,
    ) -> io::Result<RatatuiSink<W>> {
        let mut backend = TrackedBackend::new(writer);
        backend.size_override = Some(Size { width, height });
        RatatuiSink::with_backend(backend, inline_height, &[])
    }

    pub fn new_with_startup_lines(
        writer: W,
        inline_height: u16,
        startup_lines: &[String],
    ) -> io::Result<RatatuiSink<W>> {
        RatatuiSink::with_backend(TrackedBackend::new(writer), inline_height, startup_lines)
    }

    fn with_backend(
        backend: TrackedBackend<W>,
        inline_height: u16,
        startup_lines: &[String],
    ) -> io::Result<RatatuiSink<W>> {
        let cap_height = inline_height.max(1);
        let startup_width = backend.size()?.width.max(1) as usize;
        let options = ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Inline(cap_height),
        };
        let terminal = Terminal::with_options(backend, options)?;
        let mut sink = RatatuiSink {
            terminal,
            live_lines: Vec::new(),
            pending_commits: Vec::new(),
            palette: Box::new(styled::DefaultPalette),
            explicit_palette: false,
            in_viewer: false,
            clear_live_first: false,
            last_live: None,
            pointer_capture: false,
            cap_height,
            height: cap_height,
        };
        if !startup_lines.is_empty() {
            // The terminal is constructed (and the visible screen
            // cleared/homed) before this commit, so the replayed
            // lines land in scrollback above the live area. Wrap
            // each startup row at the actual terminal width here;
            // ordinary commits keep their existing behavior.
            let wrapped = startup_lines
                .iter()
                .flat_map(|line| {
                    styled::wrap_styled_line(&StyledLine::plain(line.clone()), startup_width)
                })
                .collect::<Vec<_>>();
            sink.commit_lines(&wrapped)?;
        }
        Ok(sink)
    }

    /// Effective live height after the last resize (or at start).
    pub fn height(&self) -> u16 {
        self.height
    }

    fn clamp_height(&self, reported: u16) -> u16 {
        clamp_height(self.cap_height, reported)
    }

    /// The last `height` lines: the composer is always the final
    /// live line, so clipping keeps it visible while older live
    /// lines (above the viewport, i.e. in scrollback room) drop.
    fn clipped<'a>(&self, lines: &'a [StyledLine]) -> &'a [StyledLine] {
        clip_styled_lines(lines, self.height)
    }

    fn draw_live(&mut self) -> io::Result<()> {
        let lines: Vec<StyledLine> = self.clipped(&self.live_lines).to_vec();
        let start = self.live_lines.len().saturating_sub(lines.len());
        self.draw_lines_at(&lines, Some(start))
    }

    fn draw_lines(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.draw_lines_at(lines, None)
    }

    fn draw_styled_at(
        &mut self,
        lines: &[StyledLine],
        live_start: Option<usize>,
    ) -> io::Result<()> {
        let owned = lines.to_vec();
        let drawn_y = std::cell::Cell::new(0u16);
        let drawn_rows = std::cell::Cell::new(0usize);
        let palette = self.palette.as_ref();
        self.terminal.draw(|frame| {
            let area = frame.area();
            drawn_y.set(area.y);
            drawn_rows.set((area.height as usize).min(owned.len()));
            let text = Self::styled_text(&owned, area.width, palette);
            text.render(area, frame.buffer_mut());
        })?;
        if let Some(start) = live_start {
            self.last_live = Some((drawn_y.get(), start, drawn_rows.get()));
        }
        Ok(())
    }

    fn draw_lines_at(&mut self, lines: &[StyledLine], live_start: Option<usize>) -> io::Result<()> {
        self.draw_styled_at(lines, live_start)
    }

    fn flush_commits(&mut self) -> io::Result<()> {
        if self.pending_commits.is_empty() {
            return Ok(());
        }
        let lines = std::mem::take(&mut self.pending_commits);
        let height = lines.len() as u16;
        let palette = self.palette.as_ref();
        self.terminal.insert_before(height, |buf: &mut Buffer| {
            let area = Rect {
                x: 0,
                y: 0,
                width: buf.area.width,
                height: height.min(buf.area.height),
            };
            let text = Self::styled_text(&lines, area.width, palette);
            text.render(area, buf);
        })?;
        Ok(())
    }
}

/// Effective live height for a reported terminal height under an
/// inline cap: at most the cap, at least one row.
fn clamp_height(cap: u16, reported: u16) -> u16 {
    reported.min(cap).max(1)
}

#[cfg(test)]
fn clip_lines(lines: &[String], limit: u16) -> &[String] {
    let limit = limit as usize;
    if lines.len() > limit {
        &lines[lines.len() - limit..]
    } else {
        lines
    }
}

fn clip_styled_lines(lines: &[StyledLine], limit: u16) -> &[StyledLine] {
    let limit = limit as usize;
    if lines.len() > limit {
        &lines[lines.len() - limit..]
    } else {
        lines
    }
}

impl<W: Write> RatatuiSink<W> {
    fn commit_lines(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        if self.in_viewer {
            // Committed scrollback stays untouched by the viewer;
            // new stable output is emitted in order on return.
            self.pending_commits.extend(lines.iter().cloned());
            return Ok(());
        }
        self.pending_commits.extend(lines.iter().cloned());
        self.flush_commits()?;
        // Starting below existing output after a resize whose effect
        // on the live position is uncertain.
        if self.clear_live_first {
            self.clear_live_first = false;
        }
        self.draw_live()
    }
}

impl<W: Write + Send> OutputSink for RatatuiSink<W> {
    fn set_palette(&mut self, palette: Box<dyn Palette + Send + Sync>) -> bool {
        if self.explicit_palette {
            return false;
        }
        self.palette = palette;
        true
    }

    fn set_color_capability(
        &mut self,
        capability: crate::terminal::frontend::theme::ColorCapability,
    ) {
        self.terminal.backend_mut().set_basic_ansi(matches!(
            capability,
            crate::terminal::frontend::theme::ColorCapability::Ansi16
        ));
    }

    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        self.commit_styled(&styled::from_plain_lines(lines))
    }

    fn commit_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.commit_lines(lines)
    }

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.live_styled(&styled::from_plain_lines(lines))
    }

    fn live_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        self.live_lines = lines.to_vec();
        if self.in_viewer {
            return Ok(());
        }
        if self.clear_live_first {
            self.terminal.clear()?;
            self.clear_live_first = false;
        }
        self.draw_live()
    }

    fn last_live_area(&self) -> Option<(u16, usize, usize)> {
        self.last_live
    }

    fn set_pointer_capture(&mut self, enabled: bool) -> io::Result<()> {
        if self.pointer_capture == enabled {
            return Ok(());
        }
        self.pointer_capture = enabled;
        if enabled {
            crossterm::execute!(
                self.terminal.backend_mut(),
                crossterm::event::EnableMouseCapture
            )?;
        } else {
            crossterm::execute!(
                self.terminal.backend_mut(),
                crossterm::event::DisableMouseCapture
            )?;
        }
        Ok(())
    }

    fn enter_viewer(&mut self) -> io::Result<()> {
        self.terminal.backend_mut().enter_alternate_screen()?;
        self.terminal.clear()?;
        self.in_viewer = true;
        Ok(())
    }

    fn viewer(&mut self, lines: &[String]) -> io::Result<()> {
        self.viewer_styled(&styled::from_plain_lines(lines))
    }

    fn viewer_styled(&mut self, lines: &[StyledLine]) -> io::Result<()> {
        if !self.in_viewer {
            return Ok(());
        }
        self.draw_lines(lines)
    }

    fn exit_viewer(&mut self) -> io::Result<()> {
        if !self.in_viewer {
            return Ok(());
        }
        self.terminal.backend_mut().leave_alternate_screen()?;
        self.in_viewer = false;
        self.terminal.clear()?;
        self.flush_commits()?;
        self.draw_live()
    }

    fn resize(&mut self, _width: u16, height: u16) -> io::Result<()> {
        // Enforce the effective height: a taller terminal does not
        // grow the live area past the inline cap, leaving the rows
        // above it for native scrollback (and the composer inside
        // the viewport the terminal actually has).
        self.height = self.clamp_height(height);
        self.terminal.autoresize()?;
        // The live region's position may be uncertain after a resize;
        // start below existing output on the next frame. Committed
        // rows above the viewport are never rewritten.
        self.clear_live_first = true;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.in_viewer {
            self.exit_viewer()?;
        }
        // Mouse capture must not outlive the terminal session:
        // leaving it on would keep the user's shell reporting
        // pointer events. No-op when already disabled.
        if self.pointer_capture {
            self.set_pointer_capture(false)?;
        }
        self.terminal.show_cursor()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_height_clamps_to_cap_and_clip_keeps_composer() {
        // Pure helpers: constructing a RatatuiSink needs a TTY.
        assert_eq!(clamp_height(3, 50), 3, "tall terminal stays at cap");
        assert_eq!(clamp_height(3, 2), 2);
        assert_eq!(clamp_height(3, 0), 1);
        // Live clipping keeps the last lines, composer included.
        let lines: Vec<String> = ["a", "b", "c", "> draft"].map(str::to_string).to_vec();
        assert_eq!(clip_lines(&lines, 3), &lines[1..]);
        assert_eq!(clip_lines(&lines, 2), &lines[2..]);
        assert_eq!(clip_lines(&lines, 9), &lines[..]);
    }

    #[derive(Clone, Default)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn tracked_backend() -> (TrackedBackend<SharedWriter>, SharedWriter) {
        let written = SharedWriter::default();
        let mut backend = TrackedBackend::new(written.clone());
        backend.size_override = Some(Size {
            width: 80,
            height: 24,
        });
        (backend, written)
    }

    fn written_bytes(written: &SharedWriter) -> Vec<u8> {
        written.0.lock().unwrap().clone()
    }

    #[test]
    fn first_cursor_ask_clears_visible_screen_and_homes_without_querying() {
        // No ESC[6n is ever sent: a terminal that never answers it
        // (Rex) must not stall or fail startup. The wrapper instead
        // clears only the visible screen and homes the cursor to a
        // known top-left position (scrollback preserved, never
        // purged), reports it once, then answers from tracked state.
        let (mut backend, written) = tracked_backend();
        let started = Instant::now();
        let pos = backend.get_cursor_position().unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "first cursor ask must be effectively instant"
        );
        assert_eq!(pos, Position { x: 0, y: 0 });
        let bytes = written_bytes(&written);
        assert!(
            bytes.windows(4).any(|w| w == b"\x1b[2J"),
            "visible screen is cleared (ESC[2J)"
        );
        assert!(
            bytes.windows(6).any(|w| w == b"\x1b[1;1H"),
            "cursor is homed to the top-left"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "scrollback must never be purged (no ESC[3J)"
        );
        assert!(
            !bytes.starts_with(&b"\r\n".repeat(24)),
            "no screenful of blank scroll is emitted"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "terminal must never be queried for its cursor position"
        );
        assert_eq!(backend.get_cursor_position().unwrap(), pos);
        assert_eq!(
            written_bytes(&written),
            bytes,
            "later asks write nothing and re-anchor nothing"
        );
    }

    #[test]
    fn no_cursor_query_is_ever_sent() {
        // Every backend operation Ratatui performs (including the
        // ones behind clear/resize) must reuse tracked state; the
        // bytes on the wire contain the anchor and draw commands
        // but never a device-status-report query.
        let (mut backend, written) = tracked_backend();
        backend.get_cursor_position().unwrap();
        backend
            .set_cursor_position(Position { x: 3, y: 5 })
            .unwrap();
        backend.append_lines(2).unwrap();
        backend.clear().unwrap();
        backend.clear_region(ClearType::All).unwrap();
        let bytes = written_bytes(&written);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "no ESC[6n cursor query may be sent"
        );
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 3, y: 7 }
        );
    }

    #[test]
    fn tracked_cursor_follows_moves_draws_and_appends() {
        let (mut backend, _) = tracked_backend();
        // First ask anchors at the top row after clear+home.
        assert_eq!(backend.get_cursor_position().unwrap().y, 0);
        backend
            .set_cursor_position(Position { x: 2, y: 7 })
            .unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 2, y: 7 }
        );
        backend.append_lines(3).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 2, y: 10 }
        );
        // At the bottom row further LFs scroll; the row stays.
        backend.append_lines(100).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 2, y: 23 }
        );
        let mut cell = Cell::default();
        cell.set_symbol("x");
        backend.draw(std::iter::once((5, 6, &cell))).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 6, y: 6 }
        );
        backend.draw(std::iter::once((79, 6, &cell))).unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 79, y: 6 }
        );
    }

    #[test]
    fn tracked_cursor_survives_alternate_screen_round_trip() {
        let (mut backend, written) = tracked_backend();
        assert_eq!(backend.get_cursor_position().unwrap().y, 0);
        backend
            .set_cursor_position(Position { x: 4, y: 9 })
            .unwrap();
        backend.enter_alternate_screen().unwrap();
        backend
            .set_cursor_position(Position { x: 1, y: 2 })
            .unwrap();
        backend.leave_alternate_screen().unwrap();
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 4, y: 9 }
        );
        let bytes = written_bytes(&written);
        assert!(bytes.windows(8).any(|w| w == b"\x1b[?1049h"));
        assert!(bytes.windows(8).any(|w| w == b"\x1b[?1049l"));
    }

    #[test]
    fn sink_starts_and_resizes_without_any_cursor_query() {
        // Regression: RatatuiSink::new propagated the inline
        // viewport's ESC[6n timeout (two seconds, then fatal) for
        // terminals that never answer it. Construction must now be
        // pure local work plus the clear+home anchor.
        let (backend, written) = tracked_backend();
        let started = Instant::now();
        let mut sink = RatatuiSink::with_backend(backend, 2, &[]).unwrap();
        sink.live(&["> ".to_string()]).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "sink construction must be effectively instant"
        );
        // Top-anchored two-row viewport in a 24-row terminal: the
        // prompt starts near the top, not a screenful down.
        assert_eq!(sink.last_live_area(), Some((0, 0, 1)));
        let bytes = written_bytes(&written);
        assert!(
            bytes.windows(4).any(|w| w == b"\x1b[2J"),
            "anchor cleared the visible screen first"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "scrollback must never be purged (no ESC[3J)"
        );
        assert!(
            !bytes.starts_with(&b"\r\n".repeat(24)),
            "no screenful of blank scroll is emitted"
        );
        let bytes = written_bytes(&written);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "no ESC[6n cursor query may be sent"
        );
        // A later resize (and the clear it arms) must reuse tracked
        // state, not query the terminal again.
        sink.terminal.backend_mut().size_override = Some(Size {
            width: 80,
            height: 10,
        });
        sink.resize(80, 10).unwrap();
        sink.live(&["> hi".to_string()]).unwrap();
        let bytes = written_bytes(&written);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "resize/clear must not query the cursor either"
        );
    }

    #[test]
    fn startup_lines_are_committed_after_the_clear_anchor() {
        // Lines printed before the terminal took over would be
        // erased by the clear+home anchor; handed to the sink as
        // startup lines they are committed afterwards, so they
        // land in scrollback above the live prompt.
        let (backend, written) = tracked_backend();
        let startup = [
            "mote: offline scripted model".to_string(),
            "mote: session s1 (resume with --session s1)".to_string(),
        ];
        let mut sink = RatatuiSink::with_backend(backend, 2, &startup).unwrap();
        sink.live(&["> ".to_string()]).unwrap();
        let bytes = written_bytes(&written);
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            bytes.windows(4).any(|w| w == b"\x1b[2J"),
            "visible screen was cleared first"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "scrollback must never be purged (no ESC[3J)"
        );
        assert!(
            text.contains("offline scripted model"),
            "provider line survives startup: {text:?}"
        );
        assert!(
            text.contains("session s1"),
            "session line survives startup: {text:?}"
        );
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "no ESC[6n cursor query may be sent"
        );
    }

    fn strip_terminal_escapes(bytes: &[u8]) -> String {
        let mut text = String::new();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == 0x1b {
                index += 1;
                if index < bytes.len() && bytes[index] == b'[' {
                    index += 1;
                    while index < bytes.len() {
                        let byte = bytes[index];
                        index += 1;
                        if (0x40..=0x7e).contains(&byte) {
                            break;
                        }
                    }
                } else if index < bytes.len() {
                    index += 1;
                }
            } else {
                text.push(bytes[index] as char);
                index += 1;
            }
        }
        text
    }

    #[test]
    fn narrow_startup_wraps_full_rows_at_terminal_width_and_keeps_boundaries() {
        let (mut backend, written) = tracked_backend();
        backend.size_override = Some(Size {
            width: 24,
            height: 24,
        });
        let startup = [
            "mote: offline scripted model - no provider is configured; connect one with /login"
                .to_string(),
            "mote: diagnostic: bundled.context: context store failed".to_string(),
        ];
        let mut sink = RatatuiSink::with_backend(backend, 2, &startup).unwrap();
        sink.live(&["> ".to_string()]).unwrap();
        let bytes = written_bytes(&written);
        let clear_at = bytes
            .windows(4)
            .position(|window| window == b"\x1b[2J")
            .expect("startup clear anchor");
        let text = strip_terminal_escapes(&bytes[clear_at..]);
        let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        for expected in &startup {
            let expected: String = expected.chars().filter(|ch| !ch.is_whitespace()).collect();
            assert!(
                compact.contains(&expected),
                "wrapped startup kept complete row: {expected:?}; rendered {text:?}"
            );
        }
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[6n"),
            "wrapping must not query the cursor"
        );
        // Wrapping each row independently preserves row boundaries. A trailing
        // breakable space may hang one cell past the width in the wrapped model;
        // layout clips it at the terminal width.
        let palette = styled::DefaultPalette;
        let wrapped = startup
            .iter()
            .flat_map(|line| styled::wrap_styled_line(&StyledLine::plain(line.clone()), 24))
            .collect::<Vec<_>>();
        assert!(wrapped.len() > startup.len());
        assert!(
            wrapped
                .iter()
                .any(|line| line.plain_text().contains("offline"))
        );
        assert!(
            wrapped
                .iter()
                .any(|line| line.plain_text().contains("bundled.context"))
        );
        for line in &wrapped {
            let laid_out = styled::layout_styled_line(line, 24, &palette);
            let visible: usize = laid_out
                .cells
                .iter()
                .map(|cell| styled::display_width(&cell.symbol))
                .sum();
            assert!(visible <= 24, "rendered cells fit terminal width");
        }
    }

    #[test]
    fn resize_after_wrapped_startup_preserves_startup_above_first_live_draw() {
        let (mut backend, written) = tracked_backend();
        backend.size_override = Some(Size {
            width: 80,
            height: 24,
        });
        let startup = [
            "mote: offline scripted model - no provider is configured; connect one with /login"
                .to_string(),
            "mote: session 0123456789abcdef0123456789abcdef0123 (resume with --session 0123456789abcdef0123456789abcdef0123)".to_string(),
        ];
        let mut sink = RatatuiSink::with_backend(backend, 23, &startup).unwrap();
        let first = styled::from_plain_lines(&[
            "older live".to_string(),
            "› ▌ Write a message…".to_string(),
            "~/proj · main".to_string(),
        ]);
        sink.live_styled(&first).unwrap();
        let resize_at = written_bytes(&written).len();
        sink.terminal.backend_mut().size_override = Some(Size {
            width: 117,
            height: 60,
        });
        sink.resize(117, 60).unwrap();
        let second = styled::from_plain_lines(&[
            "› ▌ Write a message…".to_string(),
            "~/proj · main".to_string(),
        ]);
        sink.live_styled(&second).unwrap();
        let bytes = written_bytes(&written);
        let after_resize = &bytes[resize_at..];
        let text = String::from_utf8_lossy(after_resize);
        assert!(
            !bytes.windows(4).any(|w| w == b"\x1b[3J"),
            "startup scrollback is never purged"
        );
        assert!(
            !text.contains("\u{1b}[2J"),
            "resize must not clear the visible screen"
        );
        assert!(
            text.contains("\u{1b}[2;1H"),
            "resize clear starts below the preserved startup row: {text:?}"
        );
        assert!(
            !text.contains("\u{1b}[6n"),
            "resize must not query the cursor"
        );
        let startup_bytes = strip_terminal_escapes(&bytes[..resize_at]);
        for line in &startup {
            let compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
            let emitted: String = startup_bytes
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect();
            assert!(
                emitted.contains(&compact),
                "startup row stays in native scrollback: {line:?}"
            );
        }
        assert!(sink.height() == 23);
    }
}
