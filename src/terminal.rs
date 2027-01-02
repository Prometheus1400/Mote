//! Terminal frontend (Phase 3C), implemented against the attach,
//! paging, live-subscription, and invoke contract in
//! [`crate::contracts`].
//!
//! The implementation lives in [`frontend`]: a pure core state
//! machine, an event loop over injectable input / clock / writer, and
//! a real crossterm + inline-Ratatui backend. Phase 3D connects it by
//! calling [`run_real`] with its production
//! [`frontend::SessionPort`], or drives [`frontend::run_terminal`]
//! directly in tests.

#[path = "frontend/mod.rs"]
pub mod frontend;

pub use frontend::clock::{Clock, ManualClock, SystemClock};
pub use frontend::core::{
    Effect, PagePurpose, PageToken, TRANSCRIPT_ROW_BUDGET, TerminalCore, TranscriptBoundary,
    TranscriptPreview, TranscriptReplay,
};
pub use frontend::input::{CrosstermInput, InputEvent, InputSource, QueueInput, SharedQueueInput};
pub use frontend::loop_::{LoopConfig, run_terminal, run_terminal_with_theme};
pub use frontend::picker::{
    MaskedPrompt, ModelPicker, ProviderActionReply, ProviderOverview, SecretInput, model_label,
};
pub use frontend::program_status::{ProgramStatus, StatusReport};
pub use frontend::render::{render_call_styled, render_record_styled, wrap_styled_text};
pub use frontend::session_port::{Attached, LiveSource, ReceiverSource, SessionPort};
pub use frontend::styled::{
    Alignment, Attributes, Border, BorderKind, Caret, Color, DefaultPalette, Padding, Palette,
    ResolvedStyle, Rule, SemanticToken, Span, StyledBlock, StyledLine, Token, TypedCell, TypedLine,
    display_width, from_plain_lines, layout_styled_line, layout_styled_lines, rule_line,
    sanitize_styled_lines, to_plain_lines, tokens, wrap_styled_line,
};
pub use frontend::theme::{ColorCapability, ThemeCatalog, ThemePalette, ThemePicker, ThemeSession};
pub use frontend::writer::{
    CaptureSink, OutputSink, RatatuiSink, TraceEntry, TypedTraceEntry, WriteKind,
};

use frontend::program_status::{self, StatusRecord};
use frontend::terminal_modes::{KeyboardProtocol, RealTerminal, TerminalModes};
use std::io::{self, IsTerminal as _, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once};

/// Run the real interactive terminal on stdout: raw mode, inline
/// Ratatui viewport (native scrollback above, live region below),
/// crossterm input. Committed lines enter scrollback through
/// `insert_before`.
///
/// The caller owns session setup and supplies the production
/// `SessionPort` (Phase 3D, over the headless core).
pub async fn run_real<P>(port: Arc<P>, config: LoopConfig) -> crate::contracts::ResultOf<()>
where
    P: SessionPort + 'static,
{
    run_real_with_startup_lines(port, config, Vec::new()).await
}

/// [`run_real`] with lines already printed before the terminal
/// took over (provider/session info, diagnostics). Startup clears
/// only the visible screen and homes the cursor, so the caller
/// hands those lines over instead of printing them first: they
/// are committed to scrollback above the live prompt, visible
/// rather than erased.
pub async fn run_real_with_startup_lines<P>(
    port: Arc<P>,
    config: LoopConfig,
    startup_lines: Vec<String>,
) -> crate::contracts::ResultOf<()>
where
    P: SessionPort + 'static,
{
    run_real_with_writer_and_startup_lines(port, io::stdout(), config, &startup_lines).await
}

pub async fn run_real_with_writer_and_startup_lines<P, W>(
    port: Arc<P>,
    writer: W,
    config: LoopConfig,
    startup_lines: &[String],
) -> crate::contracts::ResultOf<()>
where
    P: SessionPort + 'static,
    W: Write + Send + 'static,
{
    run_real_with_writer_and_theme(
        port,
        writer,
        config,
        startup_lines,
        None,
        ColorCapability::Ansi256,
    )
    .await
}

/// Production real-terminal launch with explicit theme preferences and
/// terminal color capability. `main` passes its settings root and
/// [`ColorCapability::from_env`]; tests inject a temporary root and a
/// chosen capability without touching ambient preferences.
pub async fn run_real_with_startup_lines_and_theme<P>(
    port: Arc<P>,
    config: LoopConfig,
    startup_lines: Vec<String>,
    settings_root: PathBuf,
    capability: ColorCapability,
) -> crate::contracts::ResultOf<()>
where
    P: SessionPort + 'static,
{
    run_real_with_writer_and_theme(
        port,
        io::stdout(),
        config,
        &startup_lines,
        Some(settings_root),
        capability,
    )
    .await
}

pub async fn run_real_with_writer_and_theme<P, W>(
    port: Arc<P>,
    writer: W,
    config: LoopConfig,
    startup_lines: &[String],
    settings_root: Option<PathBuf>,
    capability: ColorCapability,
) -> crate::contracts::ResultOf<()>
where
    P: SessionPort + 'static,
    W: Write + Send + 'static,
{
    let (width, height) = crossterm::terminal::size().unwrap_or((config.width, config.height));
    let keyboard = KeyboardProtocol::from_env().await;
    let modes = || TerminalModes::new(Box::new(RealTerminal::default()), keyboard);
    let mut terminal_mode = TerminalModeGuard::claim_stdout(modes());
    terminal_mode
        .modes
        .enter(&mut io::stdout())
        .map_err(|error| crate::contracts::Fault::Read(error.to_string()))?;
    let mut config = config;
    config.width = width.max(1);
    config.height = height.max(1);
    // Reports go to stdout's terminal, and never into a pipe or a file.
    let reports = program_status::supported(
        io::stdout().is_terminal(),
        std::env::var("VTE_VERSION").ok().as_deref(),
    );
    let status = terminal_mode.status.clone();
    let result = async {
        let mut sink = RatatuiSink::new_with_startup_lines(writer, config.height, startup_lines)
            .map_err(|error| crate::contracts::Fault::Read(error.to_string()))?
            .with_terminal_modes(modes());
        if reports {
            sink = sink.with_program_status(status);
        }
        let input = CrosstermInput::new();
        run_terminal_with_theme(
            port,
            input,
            sink,
            Arc::new(SystemClock),
            config,
            settings_root,
            capability,
        )
        .await
    }
    .await;
    drop(terminal_mode);
    result
}

/// Process state the panic hook needs without a guard or sink: the keyboard
/// protocol of the terminal this process owns, and the status record it may
/// hold. `Some` only while a claimed guard is alive and the hook has not yet
/// restored the terminal.
static PANIC_STATE: Mutex<Option<(KeyboardProtocol, StatusRecord)>> = Mutex::new(None);
static PANIC_HOOK: Once = Once::new();

/// The single function that restores terminal output state, shared by the
/// mode guard, the panic hook, and the sink's own restore. It turns off
/// mouse capture (when `pointer_capture` is set, which panic paths always
/// do, since they cannot know), resets colours and shows the cursor. It does
/// not close a synchronized update: sinks close their own, and only the panic hook closes
/// one a panic may have left open, because an extra end would unbalance the
/// terminal's update count. Input modes (paste, keyboard protocol, raw mode)
/// belong to [`TerminalModes`] and are restored by the caller after this.
/// Extend here for new output modes. Every sequence is idempotent.
pub(crate) fn restore_terminal_output<W: Write>(
    out: &mut W,
    pointer_capture: bool,
) -> io::Result<()> {
    use crossterm::event::DisableMouseCapture;
    use crossterm::style::{Attribute, Color, Colors, SetAttribute, SetColors};
    if pointer_capture {
        crossterm::queue!(out, DisableMouseCapture)?;
    }
    crossterm::queue!(
        out,
        SetAttribute(Attribute::Reset),
        SetColors(Colors::new(Color::Reset, Color::Reset)),
        crossterm::cursor::Show,
    )?;
    out.flush()
}

/// Restores the terminal when dropped, on normal return, error or unwind.
/// `claim_stdout` also arms the panic hook: on a panic the hook restores the
/// terminal before the previous hook prints the message, and the guard then
/// finds nothing left to do.
pub(crate) struct TerminalModeGuard<W: Write> {
    out: W,
    pub(crate) modes: TerminalModes,
    /// The sink reports with it. The sink clears it first, and this is for
    /// when it could not.
    pub(crate) status: StatusRecord,
    owns_terminal: bool,
}

impl TerminalModeGuard<io::Stdout> {
    pub(crate) fn claim_stdout(modes: TerminalModes) -> Self {
        PANIC_HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                let state = PANIC_STATE.lock().ok().and_then(|mut slot| slot.take());
                if let Some((keyboard, status)) = state {
                    let mut out = io::stdout();
                    let _ = crossterm::queue!(out, crossterm::terminal::EndSynchronizedUpdate);
                    let _ = out.write_all(frontend::link::CLOSE);
                    frontend::writer::restore_after_panic(&mut out);
                    let _ = status.clear(&mut out);
                    let _ = restore_terminal_output(&mut out, true);
                    let _ = keyboard.pop(&mut out);
                    let _ = crossterm::execute!(out, crossterm::event::DisableBracketedPaste);
                    let _ = crossterm::terminal::disable_raw_mode();
                }
                previous(info);
            }));
        });
        let status = StatusRecord::default();
        if let Ok(mut slot) = PANIC_STATE.lock() {
            *slot = Some((modes.keyboard, status.clone()));
        }
        TerminalModeGuard {
            out: io::stdout(),
            modes,
            status,
            owns_terminal: true,
        }
    }
}

impl<W: Write> TerminalModeGuard<W> {
    /// A guard over an injected writer and device. Does not touch the panic
    /// hook or the process state, so tests stay off the developer's terminal.
    #[cfg(test)]
    pub(crate) fn new(out: W, modes: TerminalModes) -> Self {
        TerminalModeGuard {
            out,
            modes,
            status: StatusRecord::default(),
            owns_terminal: false,
        }
    }
}

impl<W: Write> Drop for TerminalModeGuard<W> {
    fn drop(&mut self) {
        if self.owns_terminal {
            // Taking the state tells us whether the panic hook already
            // restored the terminal; if so, do nothing (no second pop).
            let hook_ran = PANIC_STATE
                .lock()
                .map(|mut slot| slot.take().is_none())
                .unwrap_or(false);
            if hook_ran {
                return;
            }
        }
        let _ = self.status.clear(&mut self.out);
        let _ = restore_terminal_output(&mut self.out, true);
        let _ = self.modes.leave(&mut self.out);
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use crate::terminal::frontend::terminal_modes::TerminalDevice;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    #[derive(Clone, Default)]
    struct Bytes(Arc<Mutex<Vec<u8>>>);

    impl Write for Bytes {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct FakeDevice {
        raw_left: Arc<AtomicBool>,
    }

    impl TerminalDevice for FakeDevice {
        fn enter_raw(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn leave_raw(&mut self) -> io::Result<()> {
            self.raw_left.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn size(&self) -> io::Result<(u16, u16)> {
            Ok((80, 24))
        }
    }

    #[test]
    fn the_guard_clears_a_record_that_the_sink_could_not() {
        let out = Bytes::default();
        let device = FakeDevice {
            raw_left: Arc::default(),
        };
        let modes = TerminalModes::new(Box::new(device), KeyboardProtocol::LEGACY);
        let guard = TerminalModeGuard::new(out.clone(), modes);
        let mut writer = program_status::StatusWriter::new(guard.status.clone());
        writer
            .report(&mut Vec::new(), ProgramStatus::Working)
            .unwrap();
        drop(guard);
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("\x1b]7501;state=clear\x1b\\"), "{text:?}");
    }

    #[test]
    fn panic_inside_guarded_section_restores_paste_mouse_colours_keyboard_and_raw_mode() {
        let out = Bytes::default();
        let raw_left = Arc::new(AtomicBool::new(false));
        let device = FakeDevice {
            raw_left: Arc::clone(&raw_left),
        };
        let modes = TerminalModes::new(Box::new(device), KeyboardProtocol::KITTY);
        let captured = out.clone();
        let result = catch_unwind(AssertUnwindSafe(move || {
            let _guard = TerminalModeGuard::new(captured, modes);
            panic!("boom");
        }));
        assert!(result.is_err());
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        assert!(
            text.contains("\x1b[?2004l"),
            "bracketed paste off: {text:?}"
        );
        assert!(text.contains("\x1b[?1000l"), "mouse capture off: {text:?}");
        assert!(text.contains("\x1b[0m"), "colours reset: {text:?}");
        assert!(text.contains("\x1b[?25h"), "cursor shown: {text:?}");
        assert!(
            text.contains("\x1b[<1u"),
            "keyboard protocol popped: {text:?}"
        );
        assert!(raw_left.load(Ordering::SeqCst), "raw mode left");
    }
}
