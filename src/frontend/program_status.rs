//! What the terminal is told about this program with OSC 7501, so that someone
//! in another tab sees when Mote needs an answer or has finished:
//! <https://www.superlogical.com/rex/docs/build/program-status>
//!
//! Mote keeps one record, for the session on screen. A report replaces it and
//! holds fixed words only. [`StatusTracker`] says where things stand, and an
//! [`OutputSink`](super::writer::OutputSink) writes what changed with a
//! [`StatusWriter`].

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::core::TerminalCore;
use super::input::InputEvent;
use crate::contracts::{Fault, InvokeOutcome, LiveEvent, PendingKind, ResultOf, Status, WaitKind};
use crate::user_shell::ShellDone;

/// Where the program stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramStatus {
    Idle,
    Working,
    /// It waits for the user.
    Blocked(WaitKind),
    /// Work succeeded, and the user has not acted since.
    Done,
    /// Work failed, and the user has not acted since.
    Error,
}

impl ProgramStatus {
    fn sequence(self) -> &'static [u8] {
        match self {
            ProgramStatus::Idle => b"\x1b]7501;state=idle:app=mote\x1b\\",
            ProgramStatus::Working => b"\x1b]7501;state=working:app=mote\x1b\\",
            ProgramStatus::Blocked(WaitKind::Question) => {
                b"\x1b]7501;state=blocked:app=mote:kind=question\x1b\\"
            }
            ProgramStatus::Blocked(WaitKind::Permission) => {
                b"\x1b]7501;state=blocked:app=mote:kind=permission\x1b\\"
            }
            ProgramStatus::Blocked(WaitKind::Auth) => {
                b"\x1b]7501;state=blocked:app=mote:kind=auth\x1b\\"
            }
            ProgramStatus::Blocked(WaitKind::Other) => b"\x1b]7501;state=blocked:app=mote\x1b\\",
            ProgramStatus::Done => b"\x1b]7501;state=done:app=mote\x1b\\",
            ProgramStatus::Error => b"\x1b]7501;state=error:app=mote\x1b\\",
        }
    }
}

/// Removes the record, and every record under it.
const CLEAR: &[u8] = b"\x1b]7501;state=clear\x1b\\";

/// One thing written to the terminal, as a capturing sink records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusReport {
    State(ProgramStatus),
    Clear,
}

/// Whether reports go to this output. VTE before 0.54 prints a sequence that it
/// does not know.
pub(crate) fn supported(is_terminal: bool, vte_version: Option<&str>) -> bool {
    let version = vte_version.and_then(|version| version.parse::<u32>().ok());
    is_terminal && version.is_none_or(|version| version >= 5400)
}

/// Whether the terminal holds a record of this process. The sink, the mode guard
/// and the panic hook share it, so that one of them clears it, once. Nothing
/// else is cleared: a program that set no record leaves those of others alone.
#[derive(Clone, Debug, Default)]
pub(crate) struct StatusRecord(Arc<AtomicBool>);

impl StatusRecord {
    /// Whether there was a record to clear.
    pub(crate) fn clear(&self, out: &mut impl Write) -> io::Result<bool> {
        if !self.0.swap(false, Ordering::SeqCst) {
            return Ok(false);
        }
        let written = out.write_all(CLEAR).and_then(|()| out.flush());
        if written.is_err() {
            // The next restore tries again.
            self.0.store(true, Ordering::SeqCst);
        }
        written.map(|()| true)
    }
}

/// Writes a status only when it differs from the last one written.
#[derive(Debug, Default)]
pub(crate) struct StatusWriter {
    written: Option<ProgramStatus>,
    record: StatusRecord,
}

impl StatusWriter {
    pub(crate) fn new(record: StatusRecord) -> StatusWriter {
        StatusWriter {
            written: None,
            record,
        }
    }

    /// Whether anything was written.
    pub(crate) fn report(
        &mut self,
        out: &mut impl Write,
        status: ProgramStatus,
    ) -> io::Result<bool> {
        if self.written == Some(status) {
            return Ok(false);
        }
        // Before the write: one that fails half way may still have arrived.
        self.record.0.store(true, Ordering::SeqCst);
        out.write_all(status.sequence())?;
        out.flush()?;
        self.written = Some(status);
        Ok(true)
    }

    /// Remove the record, and write the next status again, whatever it is.
    pub(crate) fn clear(&mut self, out: &mut impl Write) -> io::Result<bool> {
        self.written = None;
        self.record.clear(out)
    }

    /// Leave the last report in the terminal after the program has ended.
    pub(crate) fn keep(&mut self) {
        self.record.0.store(false, Ordering::SeqCst);
    }
}

/// How work ended, until the user acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Done,
    Error,
}

/// What the terminal state does not say by itself: how the last work ended, and
/// a compaction that the event loop waits for. Only what happens while Mote
/// runs counts, never what a session is read back from.
#[derive(Debug, Default)]
pub(crate) struct StatusTracker {
    ended: Option<Ended>,
    compacting: bool,
}

impl StatusTracker {
    /// An event of the session on screen, as it arrives.
    pub(crate) fn on_live(&mut self, event: &LiveEvent) {
        match event {
            LiveEvent::Completed { .. } => self.ended = Some(Ended::Done),
            LiveEvent::Failed { .. } => self.ended = Some(Ended::Error),
            LiveEvent::Interrupted { .. } => self.ended = None,
            _ => {}
        }
    }

    pub(crate) fn on_shell_done(&mut self, reply: &ResultOf<ShellDone>) {
        self.ended = match reply {
            Err(Fault::Cancelled) => None,
            Err(_) => Some(Ended::Error),
            Ok(done) if done.saved.is_err() => Some(Ended::Error),
            Ok(done) => match done.result.status {
                Status::Succeeded => Some(Ended::Done),
                Status::Cancelled => None,
                _ => Some(Ended::Error),
            },
        };
    }

    pub(crate) fn begin_compaction(&mut self) {
        self.compacting = true;
    }

    pub(crate) fn on_compacted(&mut self, reply: &ResultOf<InvokeOutcome>) {
        self.compacting = false;
        self.ended = match reply {
            Ok(InvokeOutcome::Handled) => Some(Ended::Done),
            Err(Fault::Cancelled) => None,
            _ => Some(Ended::Error),
        };
    }

    /// A key or a paste says that the user has seen how work ended.
    pub(crate) fn on_input(&mut self, input: &InputEvent) {
        if !matches!(
            input,
            InputEvent::Resize { .. } | InputEvent::Tick | InputEvent::Pointer(_)
        ) {
            self.ended = None;
        }
    }

    /// Another session is on screen.
    pub(crate) fn reset(&mut self) {
        self.ended = None;
    }

    /// Where things stand now. `wait` is the newest one that plugins declare.
    pub(crate) fn status(&mut self, core: &TerminalCore, wait: Option<WaitKind>) -> ProgramStatus {
        let running = core.active_turn().is_some() || core.shell_running() || self.compacting;
        if running {
            self.ended = None;
        }
        // The session ends one turn before it starts the next with a follow-up.
        // After a failure it holds them only with its next event, so how the
        // turn ended is kept until the queue says which it is.
        let next = (core.pending_input().iter())
            .any(|input| input.kind == PendingKind::FollowUp && !input.held);
        if core.masked_prompt().is_some() {
            ProgramStatus::Blocked(WaitKind::Auth)
        } else if let Some(kind) = wait {
            ProgramStatus::Blocked(kind)
        } else if running || next {
            ProgramStatus::Working
        } else {
            match self.ended {
                Some(Ended::Done) => ProgramStatus::Done,
                Some(Ended::Error) => ProgramStatus::Error,
                None => ProgramStatus::Idle,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::contracts::{ControlReply, EffortState, PendingInput, Phase, Snapshot};
    use crate::terminal::frontend::picker::ProviderActionReply;
    use crate::terminal::frontend::writer::{OutputSink as _, RatatuiSink};
    use crate::user_shell::{ShellCommand, ShellResult};

    #[derive(Clone, Default)]
    struct Terminal {
        bytes: Arc<Mutex<Vec<u8>>>,
        /// Refuse every write of a status, as a terminal that is going away.
        deaf: Arc<AtomicBool>,
    }

    impl Write for Terminal {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.deaf.load(Ordering::SeqCst) && buf.starts_with(b"\x1b]7501") {
                return Err(io::Error::other("gone"));
            }
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Terminal {
        fn text(&self) -> String {
            String::from_utf8(self.bytes.lock().unwrap().clone()).unwrap()
        }

        /// The body of every report, in order.
        fn reports(&self) -> Vec<String> {
            let text = self.text();
            let after = text.split("\x1b]7501;").skip(1);
            after
                .map(|rest| rest.split_once("\x1b\\").expect("terminated").0.to_string())
                .collect()
        }

        fn sink(&self) -> RatatuiSink<Terminal> {
            RatatuiSink::new_with_size(self.clone(), 10, 40, 10)
                .unwrap()
                .reporting_program_status()
        }
    }

    #[test]
    fn each_status_is_these_bytes() {
        use ProgramStatus::*;
        let mut out = Vec::new();
        for status in [
            Idle,
            Working,
            Blocked(WaitKind::Question),
            Blocked(WaitKind::Permission),
            Blocked(WaitKind::Auth),
            Blocked(WaitKind::Other),
            Done,
            Error,
        ] {
            out.extend_from_slice(status.sequence());
        }
        out.extend_from_slice(CLEAR);
        let want: &[&[u8]] = &[
            b"\x1b]7501;state=idle:app=mote\x1b\\",
            b"\x1b]7501;state=working:app=mote\x1b\\",
            b"\x1b]7501;state=blocked:app=mote:kind=question\x1b\\",
            b"\x1b]7501;state=blocked:app=mote:kind=permission\x1b\\",
            b"\x1b]7501;state=blocked:app=mote:kind=auth\x1b\\",
            b"\x1b]7501;state=blocked:app=mote\x1b\\",
            b"\x1b]7501;state=done:app=mote\x1b\\",
            b"\x1b]7501;state=error:app=mote\x1b\\",
            b"\x1b]7501;state=clear\x1b\\",
        ];
        assert_eq!(out, want.concat());
    }

    #[test]
    fn reports_go_to_a_terminal_that_ignores_what_it_does_not_know() {
        assert!(supported(true, None));
        assert!(supported(true, Some("5400")));
        assert!(supported(true, Some("7600")));
        assert!(supported(true, Some("not a number")));
        assert!(!supported(true, Some("5399")));
        assert!(!supported(false, None), "a pipe or a file");
    }

    #[test]
    fn the_sink_writes_changes_once_and_clears_around_another_program() {
        let terminal = Terminal::default();
        let mut sink = terminal.sink();
        sink.report_status(ProgramStatus::Working).unwrap();
        // Frames in between neither repeat it nor lose it.
        for frame in ["one", "two", "three"] {
            sink.live(&[frame.to_string()]).unwrap();
            sink.report_status(ProgramStatus::Working).unwrap();
        }
        let blocked = ProgramStatus::Blocked(WaitKind::Question);
        sink.report_status(blocked).unwrap();
        sink.report_status(ProgramStatus::Blocked(WaitKind::Auth))
            .unwrap();
        sink.suspend().unwrap();
        // The terminal belongs to the other program.
        sink.report_status(ProgramStatus::Done).unwrap();
        sink.resume().unwrap();
        sink.report_status(ProgramStatus::Done).unwrap();
        sink.finish().unwrap();
        sink.report_status(ProgramStatus::Working).unwrap();
        drop(sink);
        assert_eq!(
            terminal.reports(),
            [
                "state=working:app=mote",
                "state=blocked:app=mote:kind=question",
                "state=blocked:app=mote:kind=auth",
                "state=clear",
                "state=done:app=mote",
                "state=clear",
            ]
        );
    }

    #[test]
    fn a_dropped_sink_clears_and_a_kept_report_stays() {
        let terminal = Terminal::default();
        let mut sink = terminal.sink();
        sink.report_status(ProgramStatus::Working).unwrap();
        drop(sink);
        assert_eq!(
            terminal.reports(),
            ["state=working:app=mote", "state=clear"]
        );

        let terminal = Terminal::default();
        let mut sink = terminal.sink();
        sink.report_status(ProgramStatus::Error).unwrap();
        sink.keep_status();
        sink.finish().unwrap();
        drop(sink);
        assert_eq!(terminal.reports(), ["state=error:app=mote"]);
    }

    #[test]
    fn a_record_is_cleared_by_one_of_those_that_share_it() {
        let record = StatusRecord::default();
        let mut out = Vec::new();
        let mut writer = StatusWriter::new(record.clone());
        writer.report(&mut out, ProgramStatus::Idle).unwrap();
        // The panic hook comes first, then the sink as it is dropped.
        assert!(record.clear(&mut out).unwrap());
        assert!(!writer.clear(&mut out).unwrap());
        assert_eq!(out, [ProgramStatus::Idle.sequence(), CLEAR].concat());
    }

    #[test]
    fn nothing_is_cleared_that_was_never_set() {
        let terminal = Terminal::default();
        let mut sink = terminal.sink();
        sink.suspend().unwrap();
        sink.resume().unwrap();
        sink.finish().unwrap();
        let without = Terminal::default();
        let mut sink = RatatuiSink::new_with_size(without.clone(), 10, 40, 10).unwrap();
        sink.report_status(ProgramStatus::Working).unwrap();
        sink.finish().unwrap();
        assert_eq!(terminal.reports(), Vec::<String>::new());
        assert_eq!(without.reports(), Vec::<String>::new());
    }

    #[test]
    fn the_terminal_is_restored_when_a_report_cannot_be_written() {
        let terminal = Terminal::default();
        let mut sink = terminal.sink();
        sink.report_status(ProgramStatus::Working).unwrap();
        terminal.deaf.store(true, Ordering::SeqCst);
        assert!(sink.report_status(ProgramStatus::Done).is_err());
        let before = terminal.text().len();
        assert!(sink.finish().is_err());
        assert!(terminal.text()[before..].contains("\x1b[?25h"), "cursor");
    }

    fn snapshot(turn: Option<u64>) -> Snapshot {
        Snapshot {
            ended_undelivered: None,
            session: Some("s1".to_string()),
            turn,
            phase: if turn.is_some() {
                Phase::Running
            } else {
                Phase::Idle
            },
            step: 1,
            attempt: 1,
            through: 0,
            confirmed_through: 0,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            partial_thinking: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: EffortState::default(),
        }
    }

    /// The terminal state and the tracker, fed as the event loop feeds them.
    struct Frontend {
        core: TerminalCore,
        tracker: StatusTracker,
    }

    impl Frontend {
        fn attached(turn: Option<u64>) -> Frontend {
            let mut core = TerminalCore::new(60, 20);
            let _ = core.on_attached(snapshot(turn));
            Frontend {
                core,
                tracker: StatusTracker::default(),
            }
        }

        fn live(&mut self, event: LiveEvent) -> ProgramStatus {
            self.tracker.on_live(&event);
            let _ = self.core.on_live(event);
            self.status()
        }

        fn status(&mut self) -> ProgramStatus {
            self.tracker.status(&self.core, None)
        }

        fn input(&mut self, input: InputEvent) -> ProgramStatus {
            self.tracker.on_input(&input);
            self.status()
        }

        fn queue(&mut self, kind: PendingKind, held: bool) -> ProgramStatus {
            self.live(LiveEvent::PendingInput {
                pending_input: vec![PendingInput {
                    id: 1,
                    kind,
                    text: "next".into(),
                    chips: Vec::new(),
                    held,
                }],
            })
        }

        fn starts(&mut self, turn: u64) -> ProgramStatus {
            let _ = self.core.on_control_reply(Ok(ControlReply::Started(turn)));
            self.status()
        }
    }

    fn completed(turn: u64) -> LiveEvent {
        LiveEvent::Completed { turn, through: 0 }
    }

    fn failed(turn: u64) -> LiveEvent {
        LiveEvent::Failed {
            turn,
            fault: Fault::Read("lost".into()),
            undelivered: None,
        }
    }

    fn interrupted(turn: u64) -> LiveEvent {
        LiveEvent::Interrupted {
            turn,
            through: 0,
            undelivered: None,
        }
    }

    #[test]
    fn a_turn_ends_as_its_event_says_until_a_key_or_a_paste() {
        use ProgramStatus::*;
        let mut at = Frontend::attached(None);
        assert_eq!(at.status(), Idle);
        for (end, result) in [
            (completed(1), Done),
            (failed(1), Error),
            (interrupted(1), Idle),
        ] {
            assert_eq!(at.starts(1), Working);
            assert_eq!(at.live(end), result);
        }
        for act in [
            InputEvent::Char('a'),
            InputEvent::Paste("a".into()),
            InputEvent::Escape,
        ] {
            at.starts(2);
            assert_eq!(at.live(completed(2)), Done);
            let resize = InputEvent::Resize {
                width: 50,
                height: 20,
            };
            assert_eq!(at.input(resize), Done);
            assert_eq!(at.input(InputEvent::Tick), Done);
            assert_eq!(at.input(act), Idle);
        }
    }

    #[test]
    fn the_first_of_auth_wait_work_and_result_is_told() {
        use ProgramStatus::*;
        let mut at = Frontend::attached(None);
        at.starts(1);
        at.live(completed(1));
        let question = Some(WaitKind::Question);
        assert_eq!(
            at.tracker.status(&at.core, question),
            Blocked(WaitKind::Question)
        );
        // A wait hides the result and gives it back.
        assert_eq!(at.status(), Done);
        at.starts(2);
        assert_eq!(
            at.tracker.status(&at.core, question),
            Blocked(WaitKind::Question)
        );
        let _ = at.core.on_provider_login(Ok(ProviderActionReply::Secret {
            prompt: "API key".to_string(),
        }));
        assert_eq!(
            at.tracker.status(&at.core, question),
            Blocked(WaitKind::Auth)
        );
    }

    #[test]
    fn a_picker_is_no_wait() {
        let mut at = Frontend::attached(None);
        at.core.open_theme_picker(vec!["mote".into()], "mote");
        assert!(at.core.provider_modal_active());
        assert_eq!(at.status(), ProgramStatus::Idle);
    }

    #[test]
    fn a_follow_up_keeps_it_working_and_a_held_one_does_not() {
        use ProgramStatus::*;
        let mut at = Frontend::attached(None);
        at.starts(1);
        assert_eq!(at.queue(PendingKind::FollowUp, false), Working);
        // The session ends the turn, then starts the next one.
        assert_eq!(at.live(completed(1)), Working);
        assert_eq!(at.starts(2), Working);
        assert_eq!(at.queue(PendingKind::FollowUp, true), Working);
        assert_eq!(at.live(completed(2)), Done);

        // A failure is told before the queue says that it is held.
        at.starts(3);
        at.queue(PendingKind::FollowUp, false);
        assert_eq!(at.live(failed(3)), Working);
        assert_eq!(at.queue(PendingKind::FollowUp, true), Error);

        at.starts(4);
        assert_eq!(at.queue(PendingKind::Steering, false), Working);
        assert_eq!(at.live(completed(4)), Done);
    }

    #[test]
    fn a_snapshot_gives_the_work_that_runs_and_no_result() {
        use ProgramStatus::*;
        let mut at = Frontend::attached(Some(3));
        assert_eq!(at.status(), Working);
        assert_eq!(at.live(LiveEvent::Overflow), Working);
        // Its end was among what was lost.
        let _ = at.core.on_attached(snapshot(None));
        assert_eq!(at.status(), Idle);

        at.starts(4);
        at.live(completed(4));
        at.tracker.reset();
        assert_eq!(at.status(), Idle, "another session");
    }

    #[test]
    fn shell_commands_and_compaction_end_as_their_replies_say() {
        use ProgramStatus::*;
        let done = |status, saved: ResultOf<Option<u64>>| {
            Ok(ShellDone {
                result: ShellResult {
                    status,
                    output: String::new(),
                },
                saved,
            })
        };
        let mut at = Frontend::attached(None);
        let cases = [
            (done(Status::Succeeded, Ok(Some(1))), Done),
            (done(Status::Succeeded, Ok(None)), Done),
            (done(Status::Failed, Ok(Some(1))), Error),
            (done(Status::Cancelled, Ok(Some(1))), Idle),
            (
                done(Status::Succeeded, Err(Fault::Save("full".into()))),
                Error,
            ),
            (Err(Fault::Busy), Error),
        ];
        for (reply, result) in cases {
            for c in "!true".chars() {
                let _ = at.core.on_input(InputEvent::Char(c));
            }
            let effects = at.core.on_input(InputEvent::Enter);
            let shell = ShellCommand::parse("!true").unwrap();
            assert!(effects.contains(&crate::terminal::frontend::core::Effect::RunShell(shell)));
            assert_eq!(at.status(), Working);
            at.tracker.on_shell_done(&reply);
            let _ = at.core.on_shell_done(reply);
            assert_eq!(at.status(), result);
            // A command that could not run is put back.
            let _ = at.core.on_input(InputEvent::InterruptKey);
        }
        for (reply, result) in [
            (Ok(InvokeOutcome::Handled), Done),
            (Ok(InvokeOutcome::Unavailable), Error),
            (Err(Fault::Read("lost".into())), Error),
            (Err(Fault::Cancelled), Idle),
        ] {
            at.tracker.begin_compaction();
            assert_eq!(at.status(), Working);
            at.tracker.on_compacted(&reply);
            assert_eq!(at.status(), result);
        }
    }
}
