//! Shell mode in the terminal: what Enter does with a draft that starts with
//! `!`, the running command, and the runs that history does not hold.

use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::{Effect, NoticeLevel, TerminalCore};
use crate::contracts::{Pos, Record, ResultOf, SessionId};
use crate::terminal::frontend::input::InputEvent;
use crate::terminal::frontend::render::fault_label;
use crate::terminal::frontend::shell_view::{
    DraftState, LiveTail, draft_hint, finished_rows, record_rows, running_rows,
};
use crate::terminal::frontend::spacing::BlockKind;
use crate::terminal::frontend::styled::StyledLine;
use crate::user_shell::{ShellCommand, ShellDone, ShellOutputSink, ShellRecord, ShellResult};

/// Runs kept for a redraw, newest last, and their total output.
const LOCAL_RUNS: usize = 20;
const LOCAL_BYTES: usize = 512 * 1024;

/// How the draft's leading `!` got there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Origin {
    #[default]
    Typed,
    /// Pasted, put back, or left at the start by a deletion: the first Enter
    /// only says it would run.
    Pasted,
    Confirmed,
}

#[derive(Debug)]
struct Running {
    shell: ShellCommand,
    tail: Arc<Mutex<LiveTail>>,
    started: Instant,
    stopping: bool,
    /// The saved record is in the transcript; only the reply is awaited.
    printed: bool,
    /// Ended and saved at this position, whose record is not printed yet.
    done: Option<(Pos, ShellResult)>,
}

/// A finished run the transcript cannot be rebuilt from: a `!!` run, or one
/// that could not be saved. It lasts as long as this process.
#[derive(Clone, Debug)]
pub(super) struct LocalRun {
    pub session: Option<SessionId>,
    pub after: Pos,
    pub order: u64,
    pub shell: ShellCommand,
    pub result: ShellResult,
}

#[derive(Debug, Default)]
pub(super) struct ShellState {
    running: Option<Running>,
    pub(super) local: Vec<LocalRun>,
    origin: Cell<Origin>,
    /// The draft started with `!` when it was last looked at.
    was_command: Cell<bool>,
    /// The input being handled is a typed `!`.
    typing_bang: bool,
}

impl TerminalCore {
    /// Whether a `!` command has not ended.
    pub fn shell_running(&self) -> bool {
        self.shell
            .running
            .as_ref()
            .is_some_and(|running| running.done.is_none())
    }

    /// Called with every input before it can edit the draft.
    pub(crate) fn note_input(&mut self, input: &InputEvent) {
        self.shell.typing_bang = match input {
            InputEvent::Char(c) => *c == '!',
            InputEvent::Key(stroke) => stroke.key == "!",
            _ => false,
        };
    }

    /// How the draft's `!` got there. Every draw and every Enter looks, so a
    /// `!` that did not arrive by typing it is noticed however it came.
    fn origin(&self) -> Origin {
        let draft = self.composer.draft();
        let command = draft.starts_with('!');
        // With nothing after the marker there is nothing to run unnoticed.
        if !command || ShellCommand::parse(draft).is_some_and(|shell| shell.command.is_empty()) {
            self.shell.origin.set(Origin::Typed);
        } else if !self.shell.was_command.get() {
            self.shell.origin.set(if self.shell.typing_bang {
                Origin::Typed
            } else {
                Origin::Pasted
            });
        }
        self.shell.was_command.set(command);
        self.shell.origin.get()
    }

    /// Where the running command's output goes.
    pub fn shell_sink(&self) -> ShellOutputSink {
        let tail = self
            .shell
            .running
            .as_ref()
            .map(|running| Arc::clone(&running.tail))
            .unwrap_or_default();
        Arc::new(move |chunk| tail.lock().unwrap().push(&chunk))
    }

    /// Enter on `draft`, with its large pastes in full, when it is a command,
    /// or when a running command holds it back. `None` leaves the draft to the
    /// usual handling. `slash` is the slash command it holds, if any.
    pub(super) fn submit_shell(&mut self, draft: &str, slash: Option<&str>) -> Option<Vec<Effect>> {
        // The marker has to be in the composer: one inside a large paste is
        // not on screen, so it must not run anything.
        let marked = ShellCommand::parse(self.composer.draft()).is_some();
        let Some(shell) = ShellCommand::parse(draft).filter(|_| marked) else {
            return self.held_by_shell(draft, slash);
        };
        if shell.command.is_empty() {
            return Some(vec![self.live()]);
        }
        let refusal = if self.active_turn.is_some() {
            Some("a turn is running · wait for it or press Esc, then run the command")
        } else if self.shell_running() {
            Some("a command is already running · Esc stops it")
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.post_notice(refusal, NoticeLevel::Warning);
            return Some(vec![self.live()]);
        }
        if self.origin() == Origin::Pasted {
            self.shell.origin.set(Origin::Confirmed);
            return Some(vec![self.live()]);
        }
        self.dismiss_startup();
        self.take_draft();
        self.shell.running = Some(Running {
            shell: shell.clone(),
            tail: Arc::default(),
            started: self.clock.now(),
            stopping: false,
            printed: false,
            done: None,
        });
        Some(vec![Effect::RunShell(shell), self.live()])
    }

    /// A message or a session command would reach the model, or leave the
    /// session, before the running command's output is saved.
    fn held_by_shell(&mut self, draft: &str, slash: Option<&str>) -> Option<Vec<Effect>> {
        if !self.shell_running() || draft.trim().is_empty() || self.collecting.is_some() {
            return None;
        }
        if let Some(command) = slash {
            let name = command.split_whitespace().next().unwrap_or_default();
            if name == "interrupt" {
                self.take_draft();
                return Some(self.stop_shell());
            }
            const HELD: [&str; 10] = [
                "compact",
                "followup",
                "follow-up",
                "fork",
                "new",
                "reload",
                "resume",
                "resume-followups",
                "retry",
                "rewind",
            ];
            if !HELD.contains(&name) {
                return None;
            }
        }
        self.post_notice(
            "a command is running · send this when it ends, or press Esc to stop it",
            NoticeLevel::Warning,
        );
        Some(vec![self.live()])
    }

    /// Stop the running command. Its output so far is kept.
    pub(super) fn stop_shell(&mut self) -> Vec<Effect> {
        match &mut self.shell.running {
            Some(running) if running.done.is_none() => {
                running.stopping = true;
                vec![Effect::StopShell, self.live()]
            }
            _ => Vec::new(),
        }
    }

    /// The command ended, or could not be run.
    pub fn on_shell_done(&mut self, reply: ResultOf<ShellDone>) -> Vec<Effect> {
        let running = self.shell.running.take();
        let done = match reply {
            Ok(done) => done,
            Err(fault) => {
                if let Some(running) = running {
                    let shell = running.shell;
                    let draft = format!("{}{}", shell.marker(), shell.command);
                    self.restore_before_draft(&draft);
                }
                self.post_notice(fault_label(&fault), NoticeLevel::Error);
                return vec![self.live()];
            }
        };
        let Some(mut running) = running else {
            return vec![self.live()];
        };
        match done.saved {
            Ok(Some(pos)) => {
                if !running.printed && pos > self.printed_here() {
                    running.done = Some((pos, done.result));
                    self.shell.running = Some(running);
                }
                vec![self.live()]
            }
            Ok(None) => vec![self.commit_local(running.shell, done.result), self.live()],
            Err(fault) => {
                let commit = self.commit_local(running.shell, done.result);
                self.post_not_saved(&fault_label(&fault));
                vec![commit, self.live()]
            }
        }
    }

    fn post_not_saved(&mut self, reason: &str) {
        self.post_notice(
            format!("the command was not saved, so the model will not see it: {reason}"),
            NoticeLevel::Error,
        );
    }

    fn commit_local(&mut self, shell: ShellCommand, result: ShellResult) -> Effect {
        let rows = finished_rows(
            &shell,
            &result.status,
            &result.output,
            self.width(),
            self.replay_view.expanded,
        );
        let order = self.replay_notice_order;
        self.replay_notice_order = self.replay_notice_order.wrapping_add(1);
        let run = LocalRun {
            session: self.session.clone(),
            after: self.printed_here(),
            order,
            shell,
            result,
        };
        let local = &mut self.shell.local;
        local.push(run);
        let size = |runs: &[LocalRun]| {
            runs.iter()
                .map(|run| run.result.output.len())
                .sum::<usize>()
        };
        while local.len() > 1 && (local.len() > LOCAL_RUNS || size(local) > LOCAL_BYTES) {
            local.remove(0);
            self.replay_truncated = true;
        }
        self.bump_transcript_revision();
        self.emit_block(BlockKind::Shell, rows)
    }

    /// Rows of a saved run being printed for the first time, and the end of
    /// the live block it replaces. `None` for any other record.
    pub(super) fn print_shell_record(
        &mut self,
        record: &Record,
        live_accepted: bool,
    ) -> Option<Vec<StyledLine>> {
        let rows = record_rows(&record.entry, self.width(), self.replay_view.expanded)?;
        if let Some(running) = &mut self.shell.running {
            match &running.done {
                Some((pos, _)) if *pos == record.pos => self.shell.running = None,
                // The record can be announced before the reply arrives.
                None if live_accepted && !running.shell.hidden => running.printed = true,
                _ => {}
            }
        }
        Some(rows)
    }

    /// The live block of the running command, empty when there is none.
    pub(super) fn shell_live_rows(&self) -> Vec<StyledLine> {
        let Some(running) = &self.shell.running else {
            return Vec::new();
        };
        if running.printed {
            return Vec::new();
        }
        if let Some((pos, result)) = &running.done {
            if *pos <= self.printed_here() {
                return Vec::new();
            }
            return finished_rows(
                &running.shell,
                &result.status,
                &result.output,
                self.width(),
                self.replay_view.expanded,
            );
        }
        let elapsed = self.clock.now().saturating_duration_since(running.started);
        running_rows(
            &running.shell,
            &running.tail.lock().unwrap(),
            elapsed.as_millis() as u64,
            running.stopping,
            self.width(),
        )
    }

    /// The line under the composer while the draft starts with `!`.
    pub(super) fn shell_hint_rows(&self) -> Vec<StyledLine> {
        let origin = self.origin();
        let Some(shell) = ShellCommand::parse(self.composer.draft()) else {
            return Vec::new();
        };
        if self.collecting.is_some() {
            return Vec::new();
        }
        let state = if self.active_turn.is_some() {
            DraftState::Turn
        } else if self.shell_running() {
            DraftState::Busy
        } else {
            match origin {
                Origin::Typed => DraftState::Ready,
                Origin::Pasted => DraftState::Pasted,
                Origin::Confirmed => DraftState::Confirmed,
            }
        };
        draft_hint(&shell, state, self.width())
    }
}

/// Whether `record` is a saved run, which is spaced as its own block.
pub(super) fn is_shell_record(record: &Record) -> bool {
    ShellRecord::from_entry(&record.entry).is_some()
}
