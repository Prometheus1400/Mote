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
    TranscriptPreview, TranscriptReplay, ViewerState,
};
pub use frontend::input::{CrosstermInput, InputEvent, InputSource, QueueInput, SharedQueueInput};
pub use frontend::loop_::{LoopConfig, run_terminal, run_terminal_with_theme};
pub use frontend::picker::{
    MaskedPrompt, ModelPicker, ProviderActionReply, ProviderOverview, SecretInput, model_label,
};
pub use frontend::render::{render_call_styled, render_record_styled, wrap_styled_text};
pub use frontend::session_port::{Attached, LiveSource, ReceiverSource, SessionPort};
pub use frontend::styled::{
    Alignment, Attributes, Border, BorderKind, Color, DefaultPalette, Padding, Palette,
    ResolvedStyle, Rule, Span, StyledBlock, StyledLine, Token, TypedCell, TypedLine, display_width,
    from_plain_lines, layout_styled_line, layout_styled_lines, rule_line, sanitize_styled_lines,
    sanitize_text, to_plain_lines, tokens, wrap_styled_line,
};
pub use frontend::theme::{ColorCapability, ThemeCatalog, ThemePalette, ThemePicker, ThemeSession};
pub use frontend::writer::{
    CaptureSink, OutputSink, RatatuiSink, TraceEntry, TypedTraceEntry, WriteKind,
};

use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// Run the real interactive terminal on stdout: raw mode, inline
/// Ratatui viewport (native scrollback above, live region below),
/// crossterm input. Committed lines enter scrollback through
/// `insert_before`; the viewer uses the alternate screen.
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

/// [`run_real`] over an explicit writer, kept separate so tests can
/// inject a capturing writer without a TTY.
pub async fn run_real_with_writer<P, W>(
    port: Arc<P>,
    writer: W,
    config: LoopConfig,
) -> crate::contracts::ResultOf<()>
where
    P: SessionPort + 'static,
    W: Write + Send + 'static,
{
    run_real_with_writer_and_startup_lines(port, writer, config, &[]).await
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
    crossterm::terminal::enable_raw_mode()
        .map_err(|error| crate::contracts::Fault::Read(error.to_string()))?;
    let terminal_mode = TerminalModeGuard;
    execute!(io::stdout(), EnableBracketedPaste)
        .map_err(|error| crate::contracts::Fault::Read(error.to_string()))?;
    let mut config = config;
    config.width = width.max(1);
    config.height = height.max(1);
    let result = async {
        let sink = RatatuiSink::new_with_startup_lines(writer, config.height, startup_lines)
            .map_err(|error| crate::contracts::Fault::Read(error.to_string()))?;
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

struct TerminalModeGuard;

impl Drop for TerminalModeGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        let _ = crossterm::terminal::disable_raw_mode();
    }
}
