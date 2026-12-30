//! Rows of a `!` command: the finished block, which looks like a `shell`
//! tool call labelled with the marker the user typed, the running block, and
//! the line under the composer that says a draft will run.

use std::collections::{HashMap, VecDeque};

use crate::contracts::{Call, Entry, Outcome, Status};
use crate::sanitize::sanitize_text;
use crate::terminal::frontend::native::render_tool_group;
use crate::terminal::frontend::render::wrap_line;
use crate::terminal::frontend::styled::{Span, StyledLine, Token, tokens, wrap_styled_line};
use crate::terminal::frontend::tool_presentation::ToolPresentation;
use crate::terminal::frontend::ui_helpers::strip_ansi;
use crate::user_shell::{ShellCommand, ShellRecord};

/// Lines of a running command's output kept on screen.
const LIVE_ROWS: usize = 5;
/// Bytes of a running command's output kept to draw them from.
const LIVE_BYTES: usize = 8 * 1024;
const CALL_ID: &str = "user-shell";

/// The newest output of a running command. Its size is bounded however much
/// the command prints.
#[derive(Debug, Default)]
pub struct LiveTail(VecDeque<u8>);

impl LiveTail {
    pub fn push(&mut self, chunk: &str) {
        let bytes = chunk.as_bytes();
        self.0
            .extend(&bytes[bytes.len().saturating_sub(LIVE_BYTES)..]);
        let excess = self.0.len().saturating_sub(LIVE_BYTES);
        self.0.drain(..excess);
    }

    fn text(&self) -> String {
        let (front, back) = self.0.as_slices();
        String::from_utf8_lossy(&[front, back].concat()).into_owned()
    }
}

fn presentation(shell: &ShellCommand, outcome: Option<Outcome>) -> ToolPresentation {
    let call = Call {
        id: CALL_ID.to_string(),
        name: "shell".to_string(),
        args: serde_json::json!({ "command": shell.command }).to_string(),
    };
    let mut tool = ToolPresentation::from_recorded(&call, outcome.as_ref());
    tool.display.label = Some(shell.marker().to_string());
    tool
}

/// The block of a finished run.
pub fn finished_rows(
    shell: &ShellCommand,
    status: &Status,
    output: &str,
    width: usize,
    expanded: bool,
) -> Vec<StyledLine> {
    let outcome = Outcome::new(CALL_ID, status.clone(), output);
    let tool = presentation(shell, Some(outcome));
    render_tool_group(&[tool], &HashMap::new(), width, expanded)
}

/// The block of a saved run, when `entry` is one. Only `!` runs are saved.
pub fn record_rows(entry: &Entry, width: usize, expanded: bool) -> Option<Vec<StyledLine>> {
    let run = ShellRecord::from_entry(entry)?;
    let shell = ShellCommand {
        command: run.command,
        hidden: false,
    };
    Some(finished_rows(
        &shell,
        &run.status,
        &run.output,
        width,
        expanded,
    ))
}

/// The live block of a command that has not ended.
pub fn running_rows(
    shell: &ShellCommand,
    tail: &LiveTail,
    elapsed_ms: u64,
    stopping: bool,
    width: usize,
) -> Vec<StyledLine> {
    let tool = presentation(shell, None);
    let elapsed = HashMap::from([(CALL_ID.to_string(), elapsed_ms)]);
    let mut rows = render_tool_group(&[tool], &elapsed, width, false);
    let muted =
        |text: String| StyledLine::new(vec![Span::new(text, Token::new(tokens::TEXT_MUTED))]);
    let indent = if width >= 24 { "   " } else { "" };
    let body_width = width.saturating_sub(indent.len()).max(1);
    let text = tail.text();
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let mut body: Vec<StyledLine> = lines
        .iter()
        .skip(lines.len().saturating_sub(LIVE_ROWS))
        .flat_map(|line| {
            // A progress bar redraws one line: show what it shows now.
            let line = line
                .rsplit('\r')
                .find(|part| !part.is_empty())
                .unwrap_or("");
            let clean = sanitize_text(&strip_ansi(line).replace('\t', "    "));
            wrap_styled_line(&muted(clean), body_width)
        })
        .collect();
    body.drain(..body.len().saturating_sub(LIVE_ROWS));
    body.push(muted(
        if stopping {
            "stopping…"
        } else {
            "Esc to stop"
        }
        .to_string(),
    ));
    for mut row in body {
        if !indent.is_empty() {
            row.spans.insert(0, Span::new(indent, Token::default()));
        }
        rows.push(row);
    }
    rows
}

/// What would happen on Enter to a draft that starts with `!`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftState {
    /// Enter runs it.
    Ready,
    /// The `!` came from a paste, so the first Enter only says so.
    Pasted,
    /// Said so: the next Enter runs it.
    Confirmed,
    /// A turn is running.
    Turn,
    /// Another command is running.
    Busy,
}

/// The line under the composer while the draft starts with `!`.
pub fn draft_hint(shell: &ShellCommand, state: DraftState, width: usize) -> Vec<StyledLine> {
    let lines = shell.command.lines().count();
    let text = match state {
        DraftState::Turn => "shell mode · a turn is running, so this cannot run yet".to_string(),
        DraftState::Busy => "shell mode · a command is running · Esc stops it".to_string(),
        DraftState::Pasted => "pasted text would run as a shell command · Enter twice runs it · \
             a space first sends it"
            .to_string(),
        DraftState::Confirmed => "press Enter again to run this pasted command".to_string(),
        DraftState::Ready if shell.command.is_empty() => {
            "shell mode · type a command · !! hides it from the model · a space first sends it"
                .to_string()
        }
        DraftState::Ready => {
            let what = if lines > 1 {
                format!("Enter runs all {lines} lines in the shell")
            } else {
                "Enter runs this in the shell".to_string()
            };
            let who = if shell.hidden {
                "the model never sees it"
            } else {
                "the model sees it with your next message"
            };
            format!("{what} · {who}")
        }
    };
    wrap_line(&text, width.saturating_sub(1).max(1))
        .into_iter()
        .map(|line| {
            StyledLine::new(vec![Span::new(
                format!(" {line}"),
                Token::new(tokens::WARNING),
            )])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::frontend::styled::to_plain_lines;

    fn shell(command: &str, hidden: bool) -> ShellCommand {
        ShellCommand {
            command: command.to_string(),
            hidden,
        }
    }

    #[test]
    fn a_finished_run_reads_like_a_shell_call_with_the_typed_marker() {
        let rows = finished_rows(
            &shell("make", true),
            &Status::Failed,
            "boom\nexit status: 2",
            60,
            false,
        );
        assert_eq!(to_plain_lines(&rows), [" × !! make  exit 2", "   boom"]);
        let rows = finished_rows(
            &shell("true", false),
            &Status::Succeeded,
            "exit status: 0",
            60,
            false,
        );
        assert_eq!(to_plain_lines(&rows), [" • ! true"]);
    }

    #[test]
    fn a_running_command_shows_the_newest_lines_and_drops_controls() {
        let mut tail = LiveTail::default();
        tail.push(&"x".repeat(3 * LIVE_BYTES));
        for line in 1..=9 {
            tail.push(&format!("\nline {line}"));
        }
        tail.push("\n10%\r\u{1b}[31m90%\u{1b}[0m\r\n");
        assert!(tail.0.len() <= LIVE_BYTES);
        let rows = to_plain_lines(&running_rows(
            &shell("build", false),
            &tail,
            2_000,
            false,
            60,
        ));
        assert_eq!(
            rows,
            [
                " · ! build  2.0s",
                "   line 6",
                "   line 7",
                "   line 8",
                "   line 9",
                "   90%",
                "   Esc to stop",
            ]
        );
    }
}
