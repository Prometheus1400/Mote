//! Where the terminal cursor is while a live frame is on screen.
//!
//! Drawing ends on the last live row, and every later write starts from there.
//! Between writes the cursor rests on the caret, where the user sees it and an
//! input method opens its popup. A frame without a caret has it hidden.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

use ratatui::backend::Backend;

use super::RatatuiSink;
use crate::terminal::frontend::styled::{self, Caret};

/// What the panic hook has to undo, since it cannot reach the sink.
static ROWS_BELOW: AtomicU16 = AtomicU16::new(0);
static SHAPED: AtomicBool = AtomicBool::new(false);

/// DECSCUSR: a steady block, a blinking bar, and the user's own shape.
const STEADY_BLOCK: &[u8] = b"\x1b[2 q";
const BLINKING_BAR: &[u8] = b"\x1b[5 q";
const DEFAULT_SHAPE: &[u8] = b"\x1b[0 q";

/// The caret of a planned live frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CaretCell {
    row: u16,
    column: u16,
    shape: Caret,
}

/// Where the cursor was left in the live frame on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Parked {
    row: u16,
    column: u16,
    /// Rows from there down to the last one.
    below: u16,
}

#[derive(Default)]
pub(super) struct CursorState {
    /// `None` while the cursor is where drawing left it.
    parked: Option<Parked>,
    /// Whether the terminal was told to show the cursor.
    shown: bool,
    /// The shape it was told, or `None` for the user's own.
    shape: Option<&'static [u8]>,
}

/// Take the caret marks out of the planned rows and say where the caret is: the
/// first mark of the last marked row, among the `shown` rows that reach the
/// screen.
pub(super) fn take_caret(rows: &mut [styled::TypedLine], shown: usize) -> Option<CaretCell> {
    let mut found = None;
    for (y, row) in rows.iter_mut().enumerate() {
        let mut first = None;
        for (x, cell) in row.cells.iter_mut().enumerate() {
            if let Some(shape) = cell.style.attributes.caret.take()
                && first.is_none()
            {
                first = Some(CaretCell {
                    row: y as u16,
                    column: x as u16,
                    shape,
                });
            }
        }
        if y < shown {
            found = first.or(found);
        }
    }
    found
}

/// Put the terminal back for a panic message: below the live frame, with the
/// user's cursor shape.
pub(crate) fn restore_after_panic(out: &mut impl Write) {
    let below = ROWS_BELOW.swap(0, Ordering::Relaxed);
    if below > 0 {
        let _ = write!(out, "\x1b[{below}B\r\n");
    }
    if SHAPED.swap(false, Ordering::Relaxed) {
        let _ = out.write_all(DEFAULT_SHAPE);
    }
}

impl<W: Write> RatatuiSink<W> {
    /// Go back to the last live row, before a write that starts there.
    pub(super) fn return_from_caret(&mut self) -> io::Result<()> {
        if let Some(parked) = self.cursor.parked.take() {
            ROWS_BELOW.store(0, Ordering::Relaxed);
            // Stops at the screen's last row, so it cannot overshoot.
            if parked.below > 0 {
                write!(self.backend, "\x1b[{}B", parked.below)?;
            }
        }
        Ok(())
    }

    /// Show the cursor on the caret of the drawn frame of `height` rows, or
    /// hide it without one. The cursor is on the last of them, or where an
    /// earlier call put it. Writes nothing when nothing changes.
    pub(super) fn place_cursor(&mut self, caret: Option<CaretCell>, height: u16) -> io::Result<()> {
        let target = caret.map(|caret| Parked {
            row: caret.row,
            column: caret.column,
            below: height.saturating_sub(caret.row + 1),
        });
        if target != self.cursor.parked {
            self.return_from_caret()?;
            if let Some(parked) = target {
                if parked.below > 0 {
                    write!(self.backend, "\x1b[{}A", parked.below)?;
                }
                write!(self.backend, "\x1b[{}G", parked.column + 1)?;
                self.cursor.parked = target;
                ROWS_BELOW.store(parked.below, Ordering::Relaxed);
            }
        }
        if let Some(caret) = caret {
            self.set_shape(match caret.shape {
                Caret::Default => None,
                Caret::Block => Some(STEADY_BLOCK),
                Caret::Bar => Some(BLINKING_BAR),
            })?;
        }
        if self.cursor.shown != caret.is_some() {
            self.cursor.shown = caret.is_some();
            if self.cursor.shown {
                self.backend.show_cursor()?;
            } else {
                self.backend.hide_cursor()?;
            }
        }
        Ok(())
    }

    /// Clear the live frame from the caret, and report whether the cursor was
    /// there. The frame may have been rewrapped to `width`, and after a height
    /// shrink the terminal may have dropped rows below the cursor. So this goes
    /// up from the cursor to the frame's top and clears downward: a line feed
    /// moves down or scrolls, and either way the top stays the same number of
    /// rows above. Leaves the cursor on the top row.
    pub(super) fn clear_from_caret(
        &mut self,
        heights: &[usize],
        width: u16,
        rows: u16,
    ) -> io::Result<bool> {
        let Some(parked) = self.cursor.parked.take() else {
            return Ok(false);
        };
        ROWS_BELOW.store(0, Ordering::Relaxed);
        let row = usize::from(parked.row).min(heights.len().saturating_sub(1));
        // A terminal keeps a cursor past a line's text on its last wrapped row.
        // Too few rows up leaves a live row behind, too many would clear history.
        let within = usize::from(parked.column / width.max(1))
            .min(heights.get(row).map_or(0, |height| height - 1));
        let above = heights[..row].iter().sum::<usize>() + within;
        if above > 0 {
            write!(self.backend, "\x1b[{above}A")?;
        }
        self.write_bytes(b"\r\x1b[2K")?;
        for _ in 1..rows {
            self.write_bytes(b"\r\n\x1b[2K")?;
        }
        if rows > 1 {
            write!(self.backend, "\x1b[{}A", rows - 1)?;
        }
        Ok(true)
    }

    /// The screen was cleared, so there is no caret to come back from.
    pub(super) fn forget_caret(&mut self) {
        self.cursor.parked = None;
        ROWS_BELOW.store(0, Ordering::Relaxed);
    }

    /// Ask for a shape, or with `None` give back the user's.
    fn set_shape(&mut self, shape: Option<&'static [u8]>) -> io::Result<()> {
        if self.cursor.shape != shape {
            self.write_bytes(shape.unwrap_or(DEFAULT_SHAPE))?;
            self.cursor.shape = shape;
            SHAPED.store(shape.is_some(), Ordering::Relaxed);
        }
        Ok(())
    }

    /// Show the cursor, with the user's shape, to a program that takes over.
    pub(super) fn show_cursor_for_another_program(&mut self) -> io::Result<()> {
        self.set_shape(None)?;
        self.cursor.shown = true;
        self.backend.show_cursor()
    }

    /// Hide it once the terminal is Mote's again.
    pub(super) fn hide_cursor_again(&mut self) -> io::Result<()> {
        self.cursor.shown = false;
        self.backend.hide_cursor()
    }

    /// Before the terminal is given up for good. The caller shows the cursor.
    pub(super) fn leave_caret(&mut self) -> io::Result<()> {
        let returned = self.return_from_caret();
        returned.and(self.set_shape(None))
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::terminal::frontend::styled::{Attributes, Span, StyledLine};
    use crate::terminal::frontend::writer::OutputSink as _;

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The panic hook reads statics that every sink of a process writes, so
    /// this runs in a process of its own.
    #[test]
    fn after_a_panic_the_cursor_is_below_the_frame_with_the_users_shape() {
        const CHILD: &str = "MOTE_TEST_PANIC_RESTORE";
        if std::env::var_os(CHILD).is_none() {
            let (_, module) = module_path!().split_once("::").unwrap();
            let name = format!(
                "{module}::after_a_panic_the_cursor_is_below_the_frame_with_the_users_shape"
            );
            let output = Command::new(std::env::current_exe().unwrap())
                .args([&name, "--exact", "--test-threads=1"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{report}");
            assert!(report.contains("1 passed"), "{report}");
            return;
        }
        let mut sink = RatatuiSink::new_with_size(Shared::default(), 4, 20, 8).unwrap();
        let bar = Span::plain(" ").with_attributes(Attributes::caret(Caret::Bar));
        sink.live_styled(&[
            StyledLine::new(vec![Span::plain("> "), bar]),
            StyledLine::plain("border"),
            StyledLine::plain("footer"),
        ])
        .unwrap();

        let mut out = Vec::new();
        restore_after_panic(&mut out);
        assert_eq!(out, b"\x1b[2B\r\n\x1b[0 q");
        // Once is enough.
        out.clear();
        restore_after_panic(&mut out);
        assert_eq!(out, b"");
    }
}
