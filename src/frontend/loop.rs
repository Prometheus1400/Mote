//! Event loop connecting a [`SessionPort`], an [`InputSource`], a
//! [`Clock`], and an [`OutputSink`] through the [`TerminalCore`].
//!
//! - Attach (including overflow re-attach) is awaited inline: the
//!   session registers the receiver atomically before replying, so
//!   events arriving meanwhile buffer in the bounded channel.
//! - History pages run concurrently as futures tagged with their
//!   [`PageToken`]; replies are fed back to the core, which scopes
//!   viewer replies and buffers live records behind catch-up pages.
//! - Control and invoke calls are awaited inline (they are
//!   acknowledgements, not turn execution); an error reply restores
//!   the draft in the core.
//! - Spinner ticks come from one interval sleep pinned for the
//!   whole run (reset only when it fires, never on input): while a
//!   turn is active it synthesizes a `Tick` per interval. Idle, the
//!   tick branch is disabled in `select!`, so an idle terminal
//!   never spins. The injected clock remains available to the
//!   sink/tests for timestamps.

use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};

use crate::contracts::{Fault, Pending, ResultOf};
use crate::terminal::frontend::clock::Clock;
use crate::terminal::frontend::core::{Effect, PageToken, TerminalCore};
use crate::terminal::frontend::input::{InputEvent, InputSource};
use crate::terminal::frontend::session_port::{Attached, SessionPort};
use crate::terminal::frontend::writer::OutputSink;

pub const TICK_INTERVAL: Duration = Duration::from_millis(120);
pub const PAGE_LIMIT: usize = crate::contracts::MAX_PAGE_ENTRIES;

type PageReply = Pending<'static, (PageToken, ResultOf<crate::contracts::Page>)>;

pub struct LoopConfig {
    pub width: u16,
    pub height: u16,
    pub tick_interval: Duration,
}

impl Default for LoopConfig {
    fn default() -> LoopConfig {
        LoopConfig {
            width: 80,
            height: 24,
            tick_interval: TICK_INTERVAL,
        }
    }
}

/// Run the terminal until input ends, the session closes, or the
/// core requests quit (idle Ctrl-C with an empty draft).
pub async fn run_terminal<P, I, S>(
    port: Arc<P>,
    mut input: I,
    mut sink: S,
    _clock: Arc<dyn Clock>,
    config: LoopConfig,
) -> ResultOf<()>
where
    P: SessionPort + 'static,
    I: InputSource,
    S: OutputSink,
{
    let mut core = TerminalCore::new(config.width, config.height);
    let mut source: Option<Box<dyn crate::terminal::frontend::session_port::LiveSource>> = None;
    let mut pages = FuturesUnordered::new();
    let mut pending_effects: Vec<Effect> = vec![Effect::Attach];
    // One pinned sleep for the whole run: input and live events do
    // not restart the spinner cadence; only a fired tick rearms it.
    let mut tick_sleep = Box::pin(tokio::time::sleep(config.tick_interval));
    // EOF bookkeeping: a branch that ends is disabled. EOF from
    // either side (real stdin closing while the session receiver
    // stays live, or the session ending while input stays open)
    // starts a drain: already-queued page replies, live events and
    // input events are still processed, but nothing new is waited
    // for. A zero-timeout branch in the select detects quiescence
    // and the loop exits (or a fatal effect such as a failed save
    // propagates its error instead of being drained away). This
    // keeps live events from being starved by a burst of queued
    // input and never hangs on one side staying open.
    let mut input_done = false;
    let mut source_done = false;
    let mut eof_drain = false;

    loop {
        if !pending_effects.is_empty() {
            let effects = std::mem::take(&mut pending_effects);
            for effect in effects {
                match effect {
                    Effect::Attach => match port.attach().await {
                        Ok(Attached {
                            snapshot,
                            source: new_source,
                        }) => {
                            source = Some(new_source);
                            pending_effects.extend(core.on_attached(snapshot));
                        }
                        Err(fault) => {
                            let _ = sink
                                .live(&[format!("attach failed: {fault:?}"), "> ▌".to_string()]);
                            return Err(fault);
                        }
                    },
                    Effect::Page(token) => {
                        let port = Arc::clone(&port);
                        let page_session = token.session.clone();
                        let through = token.through;
                        let cursor = token.cursor;
                        let limit = PAGE_LIMIT;
                        pages.push(Box::pin(async move {
                            let reply = port.page(page_session, through, cursor, limit).await;
                            (token, reply)
                        }) as PageReply);
                    }
                    Effect::Prompt(text) => {
                        let reply = port.prompt(text).await;
                        pending_effects.extend(core.on_control_reply(reply));
                    }
                    Effect::Steer(turn, text) => {
                        let reply = port.steer(turn, text).await;
                        pending_effects.extend(core.on_control_reply(reply));
                    }
                    Effect::FollowUp(text) => {
                        let reply = port.followup(text).await;
                        pending_effects.extend(core.on_control_reply(reply));
                    }
                    Effect::Interrupt(turn) => {
                        let reply = port.interrupt(turn).await;
                        pending_effects.extend(core.on_control_reply(reply));
                    }
                    Effect::ResumeFollowUps => {
                        let reply = port.resume_followups().await;
                        pending_effects.extend(core.on_followup_reply(reply, "resumed"));
                    }
                    Effect::RemoveFollowUp(index) => {
                        let reply = port.remove_followup(index).await.map(|_| ());
                        pending_effects.extend(core.on_followup_reply(reply, "updated"));
                    }
                    Effect::Invoke { name, args } => {
                        let reply = port.invoke(&name, args).await;
                        pending_effects.extend(core.on_invoke_reply(&name, reply));
                    }
                    Effect::UiCommand { name, args, draft } => {
                        let reply = port.ui_command(&name, args, draft).await;
                        pending_effects.extend(core.on_ui_reply(&name, reply));
                    }
                    Effect::FetchDefinitions => {
                        let reply = port.command_definitions().await;
                        pending_effects.extend(core.on_definitions(reply));
                    }
                    Effect::CompleteArgument {
                        name,
                        prefix,
                        preceding,
                    } => {
                        let reply = port.complete_argument(&name, &prefix, preceding).await;
                        pending_effects.extend(core.on_completions(reply));
                    }
                    Effect::Commit(lines) => sink
                        .commit(&lines)
                        .map_err(|error| Fault::Read(error.to_string()))?,
                    Effect::Live(lines) => sink
                        .live(&lines)
                        .map_err(|error| Fault::Read(error.to_string()))?,
                    Effect::EnterViewer => sink
                        .enter_viewer()
                        .map_err(|error| Fault::Read(error.to_string()))?,
                    Effect::Viewer(lines) => sink
                        .viewer(&lines)
                        .map_err(|error| Fault::Read(error.to_string()))?,
                    Effect::ExitViewer => sink
                        .exit_viewer()
                        .map_err(|error| Fault::Read(error.to_string()))?,
                    Effect::Resize { width, height } => sink
                        .resize(width, height)
                        .map_err(|error| Fault::Read(error.to_string()))?,
                    Effect::Quit => {
                        sink.finish()
                            .map_err(|error| Fault::Read(error.to_string()))?;
                        return Ok(());
                    }
                    Effect::Fatal(fault) => {
                        // Clean terminal exit with the session error
                        // (e.g. `Fault::Save`): finish the sink, then
                        // propagate instead of hanging or reporting Ok.
                        let _ = sink.finish();
                        return Err(fault);
                    }
                }
            }
            continue;
        }

        if core.is_quit() || eof_drain {
            let _ = sink.finish();
            return Ok(());
        }

        let want_tick = core.wants_tick();
        let interval = config.tick_interval;

        let input_future = input.next();
        tokio::pin!(input_future);
        let recv_future = async {
            match source.as_mut() {
                Some(source) => source.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(recv_future);

        tokio::select! {
            biased;
            Some((token, reply)) = pages.next() => {
                pending_effects.extend(core.on_page(token, reply));
            }
            event = &mut recv_future, if !source_done => {
                match event {
                    Some(event) => pending_effects.extend(core.on_live(event)),
                    None => source_done = true,
                }
            }
            input = &mut input_future, if !input_done => {
                match input {
                    Some(event) => {
                        // Enforce the effective height: the core's
                        // live area is capped at the configured
                        // inline height, so a taller terminal leaves
                        // rows above the live area for scrollback
                        // instead of pushing the composer out of
                        // the capped viewport.
                        let event = match event {
                            InputEvent::Resize { width, height } => InputEvent::Resize {
                                width,
                                height: height.min(config.height).max(1),
                            },
                            other => other,
                        };
                        pending_effects.extend(core.on_input(event));
                    }
                    None => input_done = true,
                }
            }
            _ = tokio::time::sleep(Duration::ZERO), if input_done || source_done => {
                // Nothing queued was ready in this pass: the drain
                // is complete. Effects produced by the last drained
                // events are processed at the top of the loop
                // (and a fatal one returns its error there) before
                // the exit check above runs again.
                eof_drain = true;
            }
            _ = &mut tick_sleep, if want_tick => {
                tick_sleep
                    .as_mut()
                    .reset(tokio::time::Instant::now() + interval);
                pending_effects.extend(core.on_input(InputEvent::Tick));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ControlReply;
    use crate::contracts::{Entry, Fault, InvokeOutcome, LiveEvent, Page, Phase, Record, Snapshot};
    use crate::terminal::frontend::clock::ManualClock;
    use crate::terminal::frontend::input::{QueueInput, SharedQueueInput};
    use crate::terminal::frontend::session_port::{Attached, LiveSource, SessionPort};
    use crate::terminal::frontend::writer::{CaptureSink, WriteKind};
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;

    struct FakeSource {
        events: VecDeque<LiveEvent>,
        never_eof: bool,
    }

    impl LiveSource for FakeSource {
        fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
            if let Some(event) = self.events.pop_front() {
                return Box::pin(async move { Some(event) });
            }
            if self.never_eof {
                // A live session receiver with nothing (yet) to
                // deliver: pending forever, never EOF.
                Box::pin(std::future::pending())
            } else {
                Box::pin(async move { None })
            }
        }
    }

    #[derive(Default)]
    struct FakeState {
        prompts: Vec<String>,
        invokes: Vec<(String, Vec<String>)>,
        invoke_outcome: Option<InvokeOutcome>,
    }

    struct FakePort {
        state: Arc<StdMutex<FakeState>>,
        snapshot_through: u64,
        page_records: Vec<Record>,
        live_events: Vec<LiveEvent>,
        source_never_eof: bool,
    }

    impl SessionPort for FakePort {
        fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
            let snapshot = Snapshot {
                session: Some("s1".to_string()),
                turn: None,
                phase: Phase::Idle,
                step: 0,
                attempt: 0,
                through: self.snapshot_through,
                confirmed_through: self.snapshot_through,
                pending_input: Vec::new(),
                partial_reply: String::new(),
                provisional_tool: None,
                calls: Vec::new(),
            };
            let source = FakeSource {
                events: self.live_events.iter().cloned().collect(),
                never_eof: self.source_never_eof,
            };
            Box::pin(async move {
                Ok(Attached {
                    snapshot,
                    source: Box::new(source),
                })
            })
        }

        fn page(
            &self,
            _session: Option<crate::contracts::SessionId>,
            _through: crate::contracts::Pos,
            cursor: crate::contracts::Pos,
            limit: usize,
        ) -> Pending<'_, ResultOf<Page>> {
            let records: Vec<Record> = self
                .page_records
                .iter()
                .filter(|record| record.pos >= cursor)
                .take(limit)
                .cloned()
                .collect();
            let next = if records.len() < limit {
                None
            } else {
                records.last().map(|record| record.pos + 1)
            };
            Box::pin(async move { Ok(Page { records, next }) })
        }

        fn invoke(
            &self,
            name: &str,
            arguments: Vec<String>,
        ) -> Pending<'_, ResultOf<InvokeOutcome>> {
            let state = Arc::clone(&self.state);
            let name = name.to_string();
            Box::pin(async move {
                let outcome = {
                    let mut state = state.lock().unwrap();
                    state.invokes.push((name.clone(), arguments));
                    state.invoke_outcome.clone()
                };
                Ok(outcome.unwrap_or(InvokeOutcome::Handled))
            })
        }

        fn command_definitions(
            &self,
        ) -> Pending<'_, ResultOf<Vec<crate::commands::CommandDefinition>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn complete_argument(
            &self,
            _name: &str,
            _prefix: &str,
            _preceding: Vec<String>,
        ) -> Pending<'_, ResultOf<Vec<String>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn ui_command(
            &self,
            _name: &str,
            _arguments: Vec<String>,
            _draft: String,
        ) -> Pending<'_, ResultOf<Option<String>>> {
            Box::pin(async move { Ok(None) })
        }

        fn prompt(&self, text: String) -> Pending<'_, ResultOf<ControlReply>> {
            let state = Arc::clone(&self.state);
            Box::pin(async move {
                state.lock().unwrap().prompts.push(text);
                Ok(ControlReply::Started(1))
            })
        }

        fn steer(
            &self,
            turn: crate::contracts::TurnId,
            _text: String,
        ) -> Pending<'_, ResultOf<ControlReply>> {
            Box::pin(async move { Ok(ControlReply::Queued(turn)) })
        }

        fn followup(&self, _text: String) -> Pending<'_, ResultOf<ControlReply>> {
            Box::pin(async move { Ok(ControlReply::QueuedForLater) })
        }

        fn interrupt(&self, turn: crate::contracts::TurnId) -> Pending<'_, ResultOf<ControlReply>> {
            Box::pin(async move { Ok(ControlReply::Stopping(turn)) })
        }

        fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
            Box::pin(async move { Ok(()) })
        }

        fn remove_followup(&self, _index: usize) -> Pending<'_, ResultOf<String>> {
            Box::pin(async move { Ok(String::new()) })
        }
    }

    fn typed(text: &str) -> Vec<InputEvent> {
        text.chars().map(InputEvent::Char).collect()
    }

    #[tokio::test]
    async fn loop_prints_history_prompt_and_streamed_reply_once() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 1,
            page_records: vec![Record {
                pos: 1,
                entry: Entry::User("question".to_string()),
            }],
            live_events: vec![
                LiveEvent::Preview {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    preview: crate::contracts::Preview::Text(
                        "Answer block.\n\ntail end".to_string(),
                    ),
                },
                LiveEvent::Accepted {
                    turn: 1,
                    record: Record {
                        pos: 2,
                        entry: Entry::Assistant(crate::contracts::Reply {
                            usage: None,
                            metadata: None,
                            text: "Answer block.\n\ntail end".to_string(),
                            calls: Vec::new(),
                        }),
                    },
                },
                LiveEvent::Completed {
                    turn: 1,
                    through: 2,
                },
            ],
            source_never_eof: false,
        });
        let mut events = typed("hello");
        events.push(InputEvent::Enter);
        let input = QueueInput::new(events);
        run_terminal(
            port,
            input,
            sink,
            clock,
            LoopConfig {
                width: 40,
                height: 12,
                tick_interval: Duration::from_millis(5),
            },
        )
        .await
        .unwrap();

        assert_eq!(state.lock().unwrap().prompts, vec!["hello".to_string()]);
        let trace = trace.lock().unwrap().clone();
        let committed: Vec<String> = trace
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect();
        assert_eq!(
            committed,
            vec![
                "› question".to_string(),
                "Answer block.".to_string(),
                "tail end".to_string()
            ]
        );
        // Spinner/live redraws never added committed writes: exactly
        // the three commits above, one per stable piece.
        assert_eq!(
            trace
                .iter()
                .filter(|entry| entry.kind == WriteKind::Committed)
                .count(),
            3
        );
        assert!(trace.iter().any(|entry| entry.kind == WriteKind::Live
            && entry.lines.iter().any(|line| line.contains("tail end"))));
        let _ = Fault::Busy;
    }

    #[tokio::test]
    async fn loop_missing_args_reinvokes_with_collected_argument() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock);
        let state = Arc::new(StdMutex::new(FakeState {
            invoke_outcome: Some(InvokeOutcome::MissingArgs),
            ..FakeState::default()
        }));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: Vec::new(),
            source_never_eof: false,
        });
        let mut events = typed("/goal");
        events.push(InputEvent::Enter);
        events.extend(typed("fix tests"));
        events.push(InputEvent::Enter);
        run_terminal(
            port,
            QueueInput::new(events),
            sink,
            Arc::new(ManualClock::new()),
            LoopConfig::default(),
        )
        .await
        .unwrap();
        let invokes = state.lock().unwrap().invokes.clone();
        assert_eq!(invokes.len(), 2);
        assert_eq!(invokes[0], ("goal".to_string(), Vec::new()));
        assert_eq!(
            invokes[1],
            ("goal".to_string(), vec!["fix tests".to_string()])
        );
        assert!(state.lock().unwrap().prompts.is_empty());
    }

    #[tokio::test]
    async fn loop_tall_resize_keeps_live_within_configured_height() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: crate::contracts::Preview::Text(
                    "l1\n\nl2\n\nl3\n\nl4\n\nl5\n\nl6\n\nl7\n\nopen".to_string(),
                ),
            }],
            source_never_eof: false,
        });
        // A resize far taller than the configured inline height (6).
        let input = QueueInput::new(vec![InputEvent::Resize {
            width: 40,
            height: 100,
        }]);
        run_terminal(
            port,
            input,
            sink,
            clock,
            LoopConfig {
                width: 40,
                height: 6,
                tick_interval: Duration::from_millis(5),
            },
        )
        .await
        .unwrap();
        let trace = trace.lock().unwrap().clone();
        let resize_at = trace
            .iter()
            .position(|entry| matches!(entry.kind, WriteKind::Resize { .. }))
            .expect("resize reached the sink");
        // The sink only ever sees the effective (capped) height.
        assert!(trace[resize_at..].iter().all(|entry| {
            !matches!(entry.kind, WriteKind::Resize { height, .. } if height > 6)
        }));
        for entry in &trace[resize_at..] {
            if entry.kind == WriteKind::Live {
                assert!(
                    entry.lines.len() <= 6,
                    "live frame exceeds effective height: {:?}",
                    entry.lines
                );
            }
        }
        let last_live = trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .expect("live frame after resize");
        assert!(
            last_live.lines.iter().any(|l| l.contains('▌')),
            "composer stays visible after a tall resize: {:?}",
            last_live.lines
        );
    }

    #[tokio::test]
    async fn loop_save_failure_exits_with_error_not_ok() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![LiveEvent::Failed {
                turn: 1,
                fault: Fault::Save("disk full".to_string()),
            }],
            source_never_eof: false,
        });
        let result = run_terminal(
            port,
            QueueInput::new(Vec::new()),
            sink,
            clock,
            LoopConfig::default(),
        )
        .await;
        assert!(
            matches!(result, Err(Fault::Save(_))),
            "save failure must propagate as Err: {result:?}"
        );
    }

    fn committed_lines(trace: &[crate::terminal::frontend::writer::TraceEntry]) -> Vec<String> {
        trace
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.iter().cloned())
            .collect()
    }

    #[tokio::test]
    async fn loop_input_eof_with_pending_source_drains_live_events_and_exits() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![
                LiveEvent::Preview {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    preview: crate::contracts::Preview::Text("answer block\n\ntail".to_string()),
                },
                LiveEvent::Accepted {
                    turn: 1,
                    record: Record {
                        pos: 1,
                        entry: Entry::Assistant(crate::contracts::Reply {
                            usage: None,
                            metadata: None,
                            text: "answer block\n\ntail".to_string(),
                            calls: Vec::new(),
                        }),
                    },
                },
            ],
            source_never_eof: true,
        });
        // Input is at EOF immediately while the source still has
        // queued events and then stays pending forever (a live
        // session receiver). The loop must drain the queued live
        // events and exit instead of hanging on the open source.
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_terminal(
                port,
                QueueInput::new(Vec::new()),
                sink,
                clock,
                LoopConfig::default(),
            ),
        )
        .await
        .expect("loop must not hang when input EOFs but the source stays live");
        result.unwrap();
        assert_eq!(
            committed_lines(&trace.lock().unwrap()),
            vec!["answer block", "tail"]
        );
    }

    #[tokio::test]
    async fn loop_source_eof_with_pending_input_drains_queued_input_and_exits() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: Vec::new(),
            source_never_eof: false,
        });
        // Source EOFs immediately; input stays open forever with
        // one already-queued character. The loop must apply the
        // queued input and exit instead of hanging on the open
        // input side.
        let input = SharedQueueInput::new();
        input.push(InputEvent::Char('x'));
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_terminal(port, input, sink, clock, LoopConfig::default()),
        )
        .await
        .expect("loop must not hang when the source EOFs but input stays live");
        result.unwrap();
        let trace = trace.lock().unwrap();
        let last_live = trace
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .expect("live frame after drained input");
        assert!(
            last_live.lines.iter().any(|line| line.contains('x')),
            "queued input applied during drain: {:?}",
            last_live.lines
        );
    }

    #[tokio::test]
    async fn loop_save_failure_during_eof_drain_still_errors() {
        let clock = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let state = Arc::new(StdMutex::new(FakeState::default()));
        let port = Arc::new(FakePort {
            state: Arc::clone(&state),
            snapshot_through: 0,
            page_records: Vec::new(),
            live_events: vec![LiveEvent::Failed {
                turn: 1,
                fault: Fault::Save("disk full".to_string()),
            }],
            source_never_eof: true,
        });
        // Input EOFs at once and the source never EOFs: the queued
        // save failure is drained, and its error must surface as
        // Err — never hidden behind a clean Ok exit.
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_terminal(
                port,
                QueueInput::new(Vec::new()),
                sink,
                clock,
                LoopConfig::default(),
            ),
        )
        .await
        .expect("loop must not hang when input EOFs but the source stays live");
        assert!(
            matches!(result, Err(Fault::Save(_))),
            "save failure during drain must propagate as Err: {result:?}"
        );
    }
}
