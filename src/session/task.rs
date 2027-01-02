use super::*;

pub(super) fn entry_kind(entry: &Entry) -> &'static str {
    match entry {
        Entry::User(_) => "user",
        Entry::Message(_) => "message",
        Entry::Assistant(_) => "assistant",
        Entry::Tool(_) => "tool",
        Entry::Extension(_) => "extension",
    }
}

enum HeldEnd {
    Answer {
        through: Pos,
        reply: oneshot::Sender<ResultOf<Next>>,
    },
    Failed {
        through: Pos,
        fault: Fault,
        reply: oneshot::Sender<ResultOf<Next>>,
    },
    Interrupted {
        through: Pos,
        reply: oneshot::Sender<ResultOf<Next>>,
    },
}

impl HeldEnd {
    fn through(&self) -> Pos {
        match self {
            HeldEnd::Answer { through, .. }
            | HeldEnd::Failed { through, .. }
            | HeldEnd::Interrupted { through, .. } => *through,
        }
    }

    fn reply(self) -> oneshot::Sender<ResultOf<Next>> {
        match self {
            HeldEnd::Answer { reply, .. }
            | HeldEnd::Failed { reply, .. }
            | HeldEnd::Interrupted { reply, .. } => reply,
        }
    }
}

pub(super) struct InboxState {
    history: HistorySource,
    release_on_ack: bool,
    observe: Observe,
    live: Option<LiveHook>,
    next_pos: Pos,
    next_turn_id: TurnId,
    last_turn_id: TurnId,
    active: Option<TurnId>,
    held: Option<HeldEnd>,
    confirmed_through: Pos,
    save_fault: Option<Fault>,
    active_flag: Arc<AtomicBool>,
    context_use: Arc<Mutex<ContextUse>>,
    confirmed_tx: watch::Sender<Pos>,
    /// For turn handles, which wait for saves themselves.
    save_rx: watch::Receiver<Option<Fault>>,
    step: u64,
    attempt: u64,
    preview: PreviewState,
    calls: Vec<CallActivity>,
    /// Top-level call ids whose outcome entry was accepted this
    /// turn, plus their tracked descendant ids at acceptance.
    /// Reports parented by any of these arrive too late to attach
    /// (the parent is already saved) and are dropped, so a late
    /// child cannot leak into a later step or turn. Cleared with the turn,
    /// except that a fresh accepted top-level call removes its
    /// own id (ids may be reused across steps; descendant ids
    /// are Rust-assigned monotonic and stay recorded).
    recorded_parents: HashSet<String>,
    phase: Phase,
    turn_cancel: Option<CancelToken>,
    cancelling: bool,
    /// Steering queued for the active turn's next boundary.
    steering: VecDeque<Queued>,
    /// Undelivered steering of the last ended turn (see `Snapshot`).
    ended_undelivered: Option<Undelivered>,
    /// Messages from plugins and whether each may start or prolong a turn.
    /// Apart from the user's queue, so they never return to the composer.
    messages: VecDeque<(AgentMessage, bool)>,
    /// Follow-ups waiting for a later turn (in memory only).
    follow_ups: VecDeque<Queued>,
    next_queue_id: QueueId,
    /// What was last published of both, for [`Session::queue`].
    queue: Arc<Mutex<Vec<PendingInput>>>,
    follow_ups_paused: bool,
    /// A resume arrived while this turn was cancelling; the pending
    /// interruption must not re-pause the queue.
    resume_requested: bool,
    /// A follow-up already accepted into history, awaiting handoff
    /// via `take_next_turn`.
    ready_turn: Option<PendingTurn>,
    /// Confirmed selection: the value a step boundary freezes.
    effort_selected: EffortChoice,
    /// Accepted selection records awaiting confirmation, in position order.
    effort_pending: VecDeque<(Pos, EffortChoice)>,
    /// Resolved settings of the request currently being prepared or run.
    effort_active: Option<ResolvedEffort>,
    subscribers: Vec<Subscriber>,
    session_span: tracing::Span,
    turn_span: Option<tracing::Span>,
    turn_started: Option<Instant>,
}

/// A message the user wrote that waits to be sent.
struct Queued {
    id: QueueId,
    text: UserText,
}

struct Subscriber {
    reliable: mpsc::Sender<LiveEvent>,
    slot: Arc<PreviewSlot>,
    overflow: Arc<AtomicBool>,
}

impl InboxState {
    #[expect(
        clippy::too_many_arguments,
        reason = "keep independent history policy, observers, published state cells and persistence watches explicit at task startup"
    )]
    pub(super) fn new(
        history: HistorySource,
        observe: Observe,
        live: Option<LiveHook>,
        start_confirmed: Pos,
        release_on_ack: bool,
        active_flag: Arc<AtomicBool>,
        context_use: Arc<Mutex<ContextUse>>,
        queue: Arc<Mutex<Vec<PendingInput>>>,
        confirmed_tx: watch::Sender<Pos>,
        save_rx: watch::Receiver<Option<Fault>>,
        session_span: tracing::Span,
    ) -> InboxState {
        InboxState {
            history,
            release_on_ack,
            observe,
            live,
            next_pos: start_confirmed + 1,
            next_turn_id: 1,
            last_turn_id: 0,
            active: None,
            held: None,
            confirmed_through: start_confirmed,
            save_fault: None,
            active_flag,
            context_use,
            confirmed_tx,
            save_rx,
            step: 0,
            attempt: 0,
            preview: PreviewState::default(),
            calls: Vec::new(),
            recorded_parents: HashSet::new(),
            phase: Phase::Idle,
            turn_cancel: None,
            cancelling: false,
            steering: VecDeque::new(),
            ended_undelivered: None,
            messages: VecDeque::new(),
            follow_ups: VecDeque::new(),
            next_queue_id: 1,
            queue,
            follow_ups_paused: false,
            resume_requested: false,
            ready_turn: None,
            effort_selected: EffortChoice::ProviderDefault,
            effort_pending: VecDeque::new(),
            effort_active: None,
            subscribers: Vec::new(),
            session_span,
            turn_span: None,
            turn_started: None,
        }
    }

    fn accepted_max(&self) -> Pos {
        self.next_pos - 1
    }

    fn active_turn_id(&self) -> TurnId {
        self.active.unwrap_or(self.last_turn_id)
    }

    fn is_active(&self, turn: TurnId) -> bool {
        self.active == Some(turn)
    }

    /// The turn that observers and live subscribers are told for a record
    /// that does not come from the loop. Live, it is 0 between turns, so it
    /// never lights up a finished turn's spinner.
    fn outside_turns(&self) -> (TurnId, TurnId) {
        let turn = self.active_turn_id();
        let running = self.active.is_some() || self.held.is_some();
        (turn, if running { turn } else { 0 })
    }

    fn sync_active_flag(&self) {
        self.active_flag.store(
            self.active.is_some() || self.held.is_some(),
            Ordering::SeqCst,
        );
    }

    /// Undelivered input: steering for the active turn, then
    /// follow-ups waiting for later turns (held while paused).
    fn pending_snapshot(&self) -> Vec<PendingInput> {
        let held = self.follow_ups_paused;
        self.steering
            .iter()
            .map(|queued| PendingInput {
                id: queued.id,
                kind: PendingKind::Steering,
                text: queued.text.text.clone(),
                chips: queued.text.chips.clone(),
            })
            .chain(self.follow_ups.iter().map(|queued| PendingInput {
                id: queued.id,
                kind: PendingKind::FollowUp { held },
                text: queued.text.text.clone(),
                chips: queued.text.chips.clone(),
            }))
            .collect()
    }

    fn publish_pending(&mut self) {
        let pending_input = self.pending_snapshot();
        self.queue.lock().unwrap().clone_from(&pending_input);
        self.broadcast_reliable(&LiveEvent::PendingInput { pending_input });
    }

    fn enqueue(&mut self, text: UserText) -> Queued {
        let id = self.next_queue_id;
        self.next_queue_id += 1;
        Queued { id, text }
    }

    /// Take the messages with these ids out of the queue, in queue order.
    fn unqueue(&mut self, ids: &[QueueId]) -> Vec<Queued> {
        let mut taken = Vec::new();
        for queue in [&mut self.steering, &mut self.follow_ups] {
            let (out, stay) = std::mem::take(queue)
                .into_iter()
                .partition::<VecDeque<_>, _>(|queued| ids.contains(&queued.id));
            taken.extend(out);
            *queue = stay;
        }
        taken
    }

    /// See [`Session::change_queue`]. Starting a turn is left to the caller.
    fn change_queue(&mut self, change: &QueueChange) -> ResultOf<Vec<String>> {
        if let Some(fault) = self.save_fault.clone() {
            return Err(fault);
        }
        let one;
        let ids = match change {
            QueueChange::Take { ids } | QueueChange::Steer { ids } | QueueChange::Send { ids } => {
                ids.as_slice()
            }
            QueueChange::Move { id, .. } => {
                one = [*id];
                &one
            }
        };
        let waiting = |id: &QueueId| {
            let mut all = self.steering.iter().chain(&self.follow_ups);
            all.any(|queued| queued.id == *id)
        };
        if !ids.iter().all(waiting) {
            return Err(Fault::Invalid(
                "the queue changed; that message is no longer in it".to_string(),
            ));
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut texts = Vec::new();
        match change {
            QueueChange::Take { .. } => {
                let taken = self.unqueue(ids).into_iter();
                texts.extend(taken.map(|queued| queued.text.text));
            }
            QueueChange::Steer { .. } => {
                if self.active.is_none() || self.held.is_some() || self.cancelling {
                    return Err(Fault::Invalid(
                        "no turn is running that could take it".to_string(),
                    ));
                }
                let ids: Vec<_> = ids
                    .iter()
                    .copied()
                    .filter(|id| self.follow_ups.iter().any(|queued| queued.id == *id))
                    .collect();
                let steering = self.unqueue(&ids);
                self.steering.extend(steering);
            }
            QueueChange::Move { id, to } => {
                let from = self.follow_ups.iter().position(|queued| queued.id == *id);
                let Some(moved) = from.and_then(|from| self.follow_ups.remove(from)) else {
                    return Err(Fault::Invalid(
                        "the running turn gets that message next; it has no place to change"
                            .to_string(),
                    ));
                };
                self.follow_ups
                    .insert((*to).min(self.follow_ups.len()), moved);
            }
            QueueChange::Send { .. } => {
                let sent = self.unqueue(ids);
                let first = Queued {
                    id: sent[0].id,
                    text: UserText::join(sent.iter().map(|queued| &queued.text)),
                };
                self.follow_ups.push_front(first);
                self.follow_ups_paused = false;
                if let Some(turn) = self.active {
                    self.resume_requested = true;
                    // A turn that is already ending is not stopped.
                    let _ = self.cancel(turn);
                }
            }
        }
        self.publish_pending();
        Ok(texts)
    }

    fn cancel(&mut self, turn: TurnId) -> ResultOf<ControlReply> {
        if let Some(fault) = self.save_fault.clone() {
            return Err(fault);
        }
        if self.active != Some(turn) {
            return Err(Fault::StaleTurn);
        }
        if self.held.is_some() {
            // Final saving has begun: the original outcome stands and the
            // token is not fired.
            return Err(Fault::Busy);
        }
        self.cancelling = true;
        self.phase = Phase::Cancelling;
        if let Some(token) = &self.turn_cancel {
            token.cancel();
        }
        let session_id = self.history.id.clone().unwrap_or_default();
        let span = self.trace_span();
        tracing::debug!(
            name: "turn.cancel",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn,
            outcome = "stopping"
        );
        Ok(ControlReply::Stopping(turn))
    }

    fn snapshot(&self) -> Snapshot {
        let running = self.active.is_some() || self.held.is_some();
        Snapshot {
            session: self.history.id.clone(),
            ended_undelivered: self.ended_undelivered.clone(),
            turn: self.active,
            phase: if self.held.is_some() {
                Phase::Closing
            } else if self.active.is_some() {
                self.phase
            } else {
                Phase::Idle
            },
            step: if running { self.step } else { 0 },
            attempt: if running { self.attempt } else { 0 },
            through: self.accepted_max(),
            confirmed_through: self.confirmed_through,
            pending_input: self.pending_snapshot(),
            partial_reply: self.preview.text.clone(),
            partial_thinking: self.preview.thinking.clone(),
            provisional_tool: self.preview.tool.clone(),
            calls: self.calls.clone(),
            effort: self.effort_state(),
        }
    }

    fn effort_state(&self) -> EffortState {
        EffortState {
            selected: self.effort_selected,
            pending: self.effort_pending.back().map(|(_, choice)| *choice),
            active: self.effort_active.clone(),
        }
    }

    /// Newest accepted selection, confirmed or not: the no-op reference.
    fn effort_latest_choice(&self) -> EffortChoice {
        self.effort_pending
            .back()
            .map(|(_, choice)| *choice)
            .unwrap_or(self.effort_selected)
    }

    /// Apply every pending selection whose record is now confirmed.
    fn apply_effort_confirmed(&mut self, ack: Pos) -> bool {
        let mut applied = false;
        while let Some((pos, choice)) = self.effort_pending.front().copied() {
            if pos > ack {
                break;
            }
            self.effort_pending.pop_front();
            self.effort_selected = choice;
            applied = true;
        }
        if applied {
            self.publish_effort();
        }
        applied
    }

    fn publish_effort(&mut self) {
        let state = self.effort_state();
        self.broadcast_reliable(&LiveEvent::Effort(state));
    }

    fn trace_span(&self) -> tracing::Span {
        self.turn_span
            .clone()
            .unwrap_or_else(|| self.session_span.clone())
    }

    fn save_origin(&self, turn_id: TurnId) -> SaveOrigin {
        let span = if turn_id == 0 || self.active.is_none() || self.turn_span.is_none() {
            self.session_span.clone()
        } else {
            self.turn_span.clone().expect("active turn has a span")
        };
        SaveOrigin {
            session_id: self.history.id.clone().unwrap_or_default(),
            turn_id,
            span,
        }
    }

    fn turn_end_fields(&self, outcome: &'static str) -> (String, TurnId, tracing::Span, u64) {
        let elapsed_ms = self
            .turn_started
            .map(|started| started.elapsed().as_millis() as u64)
            .unwrap_or(0);
        let session_id = self.history.id.clone().unwrap_or_default();
        let turn_id = self.active_turn_id();
        let span = self.trace_span();
        span.record("outcome", outcome);
        span.record("elapsed_ms", elapsed_ms);
        (session_id, turn_id, span, elapsed_ms)
    }

    /// Start a turn and announce it. Every turn starts here, so subscribers
    /// hear of each one before its records and until its one terminal event.
    fn begin_turn(&mut self, cause: TurnCause) -> TurnId {
        let turn_id = self.next_turn_id;
        self.next_turn_id += 1;
        self.last_turn_id = turn_id;
        self.active = Some(turn_id);
        self.sync_active_flag();
        self.ended_undelivered = None;
        self.step = 1;
        self.attempt = 1;
        self.preview = PreviewState::default();
        self.calls.clear();
        self.recorded_parents.clear();
        self.phase = Phase::Preparing;
        self.turn_cancel = Some(CancelToken::new());
        self.cancelling = false;
        self.resume_requested = false;
        self.steering.clear();
        let session_id = self.history.id.clone().unwrap_or_default();
        let span = tracing::info_span!(
            target: "mote::session",
            parent: &self.session_span,
            "turn",
            session_id = %session_id,
            turn_id = turn_id,
            outcome = Empty,
            elapsed_ms = Empty
        );
        tracing::info!(
            name: "turn.started",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id
        );
        self.turn_span = Some(span);
        self.turn_started = Some(Instant::now());
        self.broadcast_reliable(&LiveEvent::Started {
            turn: turn_id,
            cause,
        });
        turn_id
    }

    /// Start a turn with `entry`, followed by the plugin messages that wait,
    /// and return the newest position. A record is refused only by a save
    /// fault, which has then ended the turn ([`Self::handle_save_fault`]).
    fn begin_turn_with(
        &mut self,
        entry: Entry,
        writer_tx: &WriterSender,
    ) -> ResultOf<(TurnId, Pos)> {
        let turn = self.begin_turn(match entry {
            Entry::Message(_) => TurnCause::Message,
            _ => TurnCause::Prompt,
        });
        let pos = self.accept(turn, turn, entry, writer_tx)?;
        let pos = self.drain_messages(turn, writer_tx)?.unwrap_or(pos);
        Ok((turn, pos))
    }

    fn next_step(&mut self) {
        self.step += 1;
        self.attempt = 1;
        self.preview = PreviewState::default();
        self.calls.clear();
        self.clear_preview_slots();
    }

    fn clear_finished_turn(&mut self) {
        if self.effort_active.take().is_some() {
            self.publish_effort();
        }
        self.step = 0;
        self.attempt = 0;
        self.preview = PreviewState::default();
        self.calls.clear();
        self.recorded_parents.clear();
        self.phase = Phase::Idle;
        self.turn_cancel = None;
        self.cancelling = false;
        self.resume_requested = false;
        self.steering.clear();
        self.clear_preview_slots();
        self.turn_span = None;
        self.turn_started = None;
    }

    fn make_handle(&self, turn: TurnId, tx: mpsc::UnboundedSender<Command>) -> Arc<dyn ActiveTurn> {
        Arc::new(TurnHandle {
            turn,
            tx,
            history: self.history.clone(),
            confirmed_rx: self.confirmed_tx.subscribe(),
            save_rx: self.save_rx.clone(),
            cancel: self.turn_cancel.clone().unwrap_or_default(),
            turn_span: self.trace_span(),
        }) as Arc<dyn ActiveTurn>
    }

    /// Take the steering this turn never delivered, in send order. A
    /// message is either recorded by a step boundary or returned here,
    /// never both. The caller publishes the queue after the turn's
    /// terminal event, when the queue has changed.
    fn take_undelivered(&mut self) -> Option<Undelivered> {
        let texts = self.steering.drain(..).map(|queued| queued.text.text);
        let texts: Vec<String> = texts.collect();
        (!texts.is_empty()).then(|| Undelivered::new(texts))
    }

    /// Record queued steering for this turn, once each, returning the
    /// newest accepted position.
    fn drain_steering(&mut self, turn: TurnId, writer_tx: &WriterSender) -> ResultOf<Pos> {
        let mut through = self.accepted_max();
        let mut drained = false;
        while let Some(queued) = self.steering.pop_front() {
            through = self.accept(turn, turn, Entry::User(queued.text), writer_tx)?;
            drained = true;
        }
        if drained {
            self.publish_pending();
        }
        Ok(self.drain_messages(turn, writer_tx)?.unwrap_or(through))
    }

    /// Record every waiting plugin message for this turn, returning the newest
    /// accepted position if there was one.
    fn drain_messages(&mut self, turn: TurnId, writer_tx: &WriterSender) -> ResultOf<Option<Pos>> {
        let mut through = None;
        while let Some((message, _)) = self.messages.pop_front() {
            through = Some(self.accept(turn, turn, Entry::Message(message), writer_tx)?);
        }
        Ok(through)
    }

    fn has_waking_message(&self) -> bool {
        self.messages.iter().any(|(_, wake)| *wake)
    }

    /// The user stopped the turn, or it failed: what is waiting must not
    /// start the agent again by itself. It joins the next turn.
    fn hold_messages(&mut self) {
        for (_, wake) in &mut self.messages {
            *wake = false;
        }
    }

    /// Accept the first unpaused follow-up, or else a waking plugin message,
    /// as a new turn awaiting handoff. Caller guarantees no turn is active or
    /// held.
    fn start_next_followup(
        &mut self,
        writer_tx: &WriterSender,
        turn_tx: &mpsc::WeakUnboundedSender<Command>,
    ) -> bool {
        if self.active.is_some() || self.held.is_some() || self.save_fault.is_some() {
            return false;
        }
        let Some(turn_tx) = turn_tx.upgrade() else {
            return false;
        };
        let entry = if !self.follow_ups_paused && !self.follow_ups.is_empty() {
            self.follow_ups
                .pop_front()
                .map(|queued| Entry::User(queued.text))
        } else if self.has_waking_message() {
            self.messages
                .pop_front()
                .map(|(message, _)| Entry::Message(message))
        } else {
            None
        };
        let Some(entry) = entry else {
            return false;
        };
        let Ok((turn, through)) = self.begin_turn_with(entry, writer_tx) else {
            return false;
        };
        let handle = self.make_handle(turn, turn_tx);
        self.ready_turn = Some(PendingTurn {
            turn,
            through,
            handle,
        });
        self.publish_pending();
        true
    }

    fn broadcast_reliable(&mut self, event: &LiveEvent) {
        if let Some(live) = &self.live {
            live(event);
        }
        let mut index = 0;
        while index < self.subscribers.len() {
            match self.subscribers[index].reliable.try_send(event.clone()) {
                Ok(()) => index += 1,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.subscribers[index]
                        .overflow
                        .store(true, Ordering::SeqCst);
                    self.subscribers.remove(index);
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.subscribers.remove(index);
                }
            }
        }
    }

    fn broadcast_preview(&self, event: LiveEvent) {
        if let Some((last, others)) = self.subscribers.split_last() {
            for subscriber in others {
                subscriber.slot.offer(Some(event.clone()));
            }
            last.slot.offer(Some(event));
        }
    }

    fn clear_preview_slots(&self) {
        for subscriber in &self.subscribers {
            subscriber.slot.offer(None);
        }
    }

    /// Attach compact records for tracked descendants to `outcome`
    /// before it is saved (ADR 0038): the model keeps receiving the
    /// single parent result, while history and the frontend retain
    /// every child, denials included. A descendant reported but not
    /// yet settled (cancellation grace expiry, an abandoned child)
    /// is recorded `Unresolved` — settled later, it stays late and
    /// is dropped by the recorded-parent guard instead of mutating
    /// the saved entry.
    ///
    /// Reports are applied through the same FIFO command channel as
    /// record commands, so by the time a parent outcome is recorded,
    /// every child that settled before the parent is already tracked.
    fn attach_children(&self, outcome: &mut Outcome) {
        let recorded: HashSet<&str> = outcome.children.iter().map(|c| c.id.as_str()).collect();
        let new_children: Vec<ChildCallRecord> = descendants(self.calls.iter(), &outcome.id)
            .into_iter()
            .filter(|activity| !recorded.contains(activity.id.as_str()))
            .map(|activity| {
                let status = activity
                    .outcome()
                    .map(|settled| settled.status.clone())
                    .unwrap_or(Status::Unresolved);
                ChildCallRecord::new(
                    activity.id.clone(),
                    activity.name.clone(),
                    activity.parent.clone().unwrap_or_default(),
                    status,
                )
            })
            .collect();
        outcome.children.extend(new_children);
    }

    fn apply_call_report(&mut self, report: &CallReport) -> CallActivity {
        let incoming = match report {
            CallReport::Provisional {
                id,
                name,
                parent,
                preview,
            } => CallActivity {
                id: id.clone(),
                name: name.clone(),
                parent: parent.clone(),
                state: CallState::Provisional,
                preview: Some(preview.clone()),
            },
            CallReport::Settled { outcome, parent } => CallActivity {
                id: outcome.id.clone(),
                name: String::new(),
                parent: parent.clone(),
                state: CallState::Settled(outcome.clone()),
                preview: None,
            },
        };
        merge_call(&mut self.calls, incoming)
    }

    fn sync_save_fault(&mut self, save_rx: &watch::Receiver<Option<Fault>>) {
        if self.save_fault.is_some() {
            return;
        }
        let current = save_rx.borrow().clone();
        if let Some(fault) = current {
            self.handle_save_fault(fault);
        }
    }

    fn handle_save_fault(&mut self, fault: Fault) {
        if self.save_fault.is_some() {
            return;
        }
        self.save_fault = Some(fault.clone());
        self.effort_pending.clear();
        if let Some(held) = self.held.take() {
            let _ = held.reply().send(Err(fault.clone()));
        }
        // Stop dispatch cleanly: signal pending operations, finish
        // the turn without starting queued work. The process is
        // expected to exit on this failure.
        if let Some(token) = &self.turn_cancel {
            token.cancel();
        }
        let had_turn = self.active.is_some();
        let turn = self.active_turn_id();
        if had_turn {
            let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("failed");
            let category = fault.category();
            tracing::warn!(
                name: "turn.failed",
                target: "mote::session",
                parent: &span,
                session_id = %session_id,
                turn_id = turn_id,
                outcome = "failed",
                category = category,
                save_fault = true,
                through = self.accepted_max(),
                elapsed_ms = elapsed_ms
            );
        } else {
            let session_id = self.history.id.clone().unwrap_or_default();
            tracing::warn!(
                name: "session.save_failed",
                target: "mote::session",
                parent: &self.session_span,
                session_id = %session_id,
                turn_id = 0u64,
                outcome = "failed",
                category = fault.category()
            );
        }
        let undelivered = if had_turn {
            self.take_undelivered()
        } else {
            None
        };
        if had_turn {
            self.active = None;
            self.last_turn_id = turn;
            self.sync_active_flag();
            self.clear_finished_turn();
        }
        // A real turn's failure is observed and broadcast under its
        // id. An idle failure has no turn to observe against, but
        // live subscribers still get exactly one terminal Failed
        // (turn 0 sentinel) instead of hanging.
        let live_turn = if had_turn { turn } else { 0 };
        if had_turn {
            (self.observe)(turn, Event::Failed(fault.clone()));
        }
        let queue_changed = undelivered.is_some();
        self.broadcast_reliable(&LiveEvent::Failed {
            turn: live_turn,
            fault,
            undelivered,
        });
        if queue_changed {
            self.publish_pending();
        }
    }

    /// Record a writer confirmation: advance the confirmed
    /// position, observe `Confirmed`, and broadcast it live (turn
    /// 0 sentinel on the live stream when idle). Returns true when
    /// the ack advanced the confirmed position.
    fn apply_confirmed(&mut self, ack: Pos, origin: &SaveOrigin) -> bool {
        if ack <= self.confirmed_through {
            return false;
        }
        let previous = self.confirmed_through;
        let batch_size = ack.saturating_sub(previous);
        self.confirmed_through = ack;
        self.history.confirmed.store(ack, Ordering::SeqCst);
        let _ = self.confirmed_tx.send(ack);
        self.apply_effort_confirmed(ack);
        if self.release_on_ack {
            self.history
                .records
                .lock()
                .expect("accepted records lock poisoned")
                .drop_through(ack);
        }
        let remaining = self.accepted_max().saturating_sub(ack);
        tracing::debug!(
            name: "save.confirmed",
            target: "mote::session",
            parent: &origin.span,
            session_id = %origin.session_id,
            turn_id = origin.turn_id,
            pos = ack,
            through = ack,
            batch_size = batch_size,
            remaining = remaining
        );
        let turn = self.active_turn_id();
        (self.observe)(turn, Event::Confirmed(ack));
        // Idle confirmations (external appends) use the turn 0 live
        // sentinel; observe keeps the last turn id.
        let live_turn = if self.active.is_some() || self.held.is_some() {
            turn
        } else {
            0
        };
        self.broadcast_reliable(&LiveEvent::Confirmed {
            turn: live_turn,
            through: ack,
        });
        true
    }

    fn accept(
        &mut self,
        turn: TurnId,
        live_turn: TurnId,
        entry: Entry,
        writer_tx: &WriterSender,
    ) -> ResultOf<Pos> {
        if let Some(fault) = self.save_fault.clone() {
            return Err(fault);
        }
        let pos = self.next_pos;
        let record = Record { pos, entry };
        self.history
            .records
            .lock()
            .expect("accepted records lock poisoned")
            .push(record.clone());
        let accepted_record = record.clone();
        let origin = self.save_origin(live_turn);
        let kind = entry_kind(&record.entry);
        let queued = QueuedRecord {
            record,
            origin: origin.clone(),
            kind,
        };
        if writer_tx.send(queued).is_err() {
            self.history
                .records
                .lock()
                .expect("accepted records lock poisoned")
                .pop_last();
            let fault = Fault::Save("session writer is unavailable".into());
            self.handle_save_fault(fault.clone());
            return Err(fault);
        }
        self.next_pos += 1;
        tracing::debug!(
            name: "save.enqueued",
            target: "mote::session",
            parent: &origin.span,
            session_id = %origin.session_id,
            turn_id = origin.turn_id,
            pos = pos,
            kind = kind
        );
        if let Some(context_use) = ContextUse::after(&accepted_record.entry) {
            *self.context_use.lock().expect("context use lock poisoned") = context_use;
        }
        (self.observe)(turn, Event::Accepted(pos));
        self.broadcast_reliable(&LiveEvent::Accepted {
            turn: live_turn,
            record: accepted_record,
        });
        Ok(pos)
    }

    fn resolve_held(
        &mut self,
        writer_tx: &WriterSender,
        turn_tx: &mpsc::WeakUnboundedSender<Command>,
    ) {
        let Some(through) = self.held.as_ref().map(HeldEnd::through) else {
            return;
        };
        if self.confirmed_through < through {
            return;
        }
        let held = self.held.take().expect("held end present");
        match held {
            HeldEnd::Answer { through, reply } => {
                self.finish_answer(through, reply, writer_tx, turn_tx)
            }
            HeldEnd::Failed { fault, reply, .. } => self.finish_failed(fault, reply),
            HeldEnd::Interrupted { through, reply } => self.finish_interrupted(through, reply),
        }
    }

    fn finish_answer(
        &mut self,
        through: Pos,
        reply: oneshot::Sender<ResultOf<Next>>,
        writer_tx: &WriterSender,
        turn_tx: &mpsc::WeakUnboundedSender<Command>,
    ) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("completed");
        tracing::info!(
            name: "turn.completed",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id,
            outcome = "completed",
            through = through,
            elapsed_ms = elapsed_ms
        );
        (self.observe)(turn, Event::Completed(through));
        self.broadcast_reliable(&LiveEvent::Completed { turn, through });
        self.clear_finished_turn();
        let _ = reply.send(Ok(Next::Closed));
        // Confirmed completion is the only automatic start: accept
        // the next follow-up (unless paused) as a ready turn.
        self.start_next_followup(writer_tx, turn_tx);
    }

    fn finish_interrupted(&mut self, through: Pos, reply: oneshot::Sender<ResultOf<Next>>) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("interrupted");
        tracing::info!(
            name: "turn.interrupted",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id,
            outcome = "interrupted",
            through = through,
            elapsed_ms = elapsed_ms
        );
        (self.observe)(turn, Event::Interrupted(through));
        self.hold_messages();
        // Follow-ups pause until an explicit resume or removal.
        let was_held = self.follow_ups_paused;
        self.follow_ups_paused = !self.resume_requested;
        let undelivered = self.take_undelivered();
        self.ended_undelivered = undelivered.clone();
        let queue_changed = undelivered.is_some()
            || (was_held != self.follow_ups_paused && !self.follow_ups.is_empty());
        self.broadcast_reliable(&LiveEvent::Interrupted {
            turn,
            through,
            undelivered,
        });
        self.clear_finished_turn();
        if queue_changed {
            self.publish_pending();
        }
        let _ = reply.send(Ok(Next::Closed));
    }

    fn finish_failed(&mut self, fault: Fault, reply: oneshot::Sender<ResultOf<Next>>) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        let through = self.accepted_max();
        let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("failed");
        let category = fault.category();
        let (stop, http_status) = match &fault {
            Fault::Model(error) => (error.stop.category(), error.http_status),
            _ => ("", None),
        };
        tracing::warn!(
            name: "turn.failed",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id,
            outcome = "failed",
            category = category,
            stop = stop,
            http_status = http_status,
            through = through,
            elapsed_ms = elapsed_ms
        );
        (self.observe)(turn, Event::Failed(fault.clone()));
        self.hold_messages();
        // A failed turn pauses queued follow-ups just as an interrupt does.
        let was_held = self.follow_ups_paused;
        self.follow_ups_paused = !self.resume_requested;
        let undelivered = self.take_undelivered();
        self.ended_undelivered = undelivered.clone();
        let queue_changed = undelivered.is_some()
            || (was_held != self.follow_ups_paused && !self.follow_ups.is_empty());
        self.broadcast_reliable(&LiveEvent::Failed {
            turn,
            fault: fault.clone(),
            undelivered,
        });
        self.clear_finished_turn();
        if queue_changed {
            self.publish_pending();
        }
        let _ = reply.send(Err(fault));
    }
}

/// The activities descended from `root` through parent links, in the
/// order they were first reported. Each id reachable from `root` is
/// returned once, and the walk ends on any cycle. `root` itself is
/// returned only when a cycle leads back to it. The walk keeps an
/// explicit stack, so a deep chain does not recurse.
pub(super) fn descendants<'a>(
    calls: impl Iterator<Item = &'a CallActivity> + Clone,
    root: &str,
) -> Vec<&'a CallActivity> {
    let mut children: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    for call in calls.clone() {
        if let Some(parent) = call.parent.as_deref() {
            children.entry(parent).or_default().push(call.id.as_str());
        }
    }
    let mut visited: HashSet<&'a str> = HashSet::new();
    let mut stack: Vec<&str> = vec![root];
    while let Some(parent) = stack.pop() {
        for &child in children.get(parent).into_iter().flatten() {
            if visited.insert(child) {
                stack.push(child);
            }
        }
    }
    calls
        .filter(|call| visited.contains(call.id.as_str()))
        .collect()
}

/// Merge one call-activity report into the active step's call list,
/// returning the merged entry. A settled report always wins; an
/// accepted report never downgrades a settled call; a provisional
/// report never downgrades an accepted or settled call.
fn merge_call(calls: &mut Vec<CallActivity>, incoming: CallActivity) -> CallActivity {
    let Some(existing) = calls.iter_mut().find(|call| call.id == incoming.id) else {
        calls.push(incoming.clone());
        return incoming;
    };
    if incoming.parent.is_some() {
        existing.parent = incoming.parent;
    }
    if !incoming.name.is_empty() {
        existing.name = incoming.name;
    }
    if incoming.preview.is_some() {
        existing.preview = incoming.preview;
    }
    match incoming.state {
        settled @ CallState::Settled(_) => existing.state = settled,
        CallState::Accepted => {
            if existing.outcome().is_none() {
                existing.state = CallState::Accepted;
            }
        }
        CallState::Provisional => {}
    }
    existing.clone()
}

#[expect(
    clippy::too_many_lines,
    reason = "one inbox orders commands against writer reports and keeps save-fault checks, held replies and the final report drain visible together"
)]
pub(super) async fn inbox_task(
    mut state: InboxState,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    writer_tx: WriterSender,
    mut report_rx: mpsc::UnboundedReceiver<Report>,
    save_rx: watch::Receiver<Option<Fault>>,
    turn_tx: mpsc::WeakUnboundedSender<Command>,
) -> ResultOf<()> {
    let mut report_open = true;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    if let Some(held) = state.held.take() {
                        let _ = held.reply().send(Err(Fault::StaleTurn));
                    }
                    drop(writer_tx);
                    // The last owner may have been dropped precisely
                    // because it observed a save failure on the watch
                    // channel, racing this branch against the
                    // writer's Failed report. Drain the writer's
                    // remaining reports so a final failure is always
                    // broadcast before subscribers are dropped.
                    drain_reports(&mut state, &mut report_rx, &save_rx).await;
                    break;
                };
                state.sync_save_fault(&save_rx);
                match cmd {
                    Command::Submit { text, reply, turn_tx } => {
                        if let Some(fault) = state.save_fault.clone() {
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        if state.active.is_some() {
                            let _ = reply.send(Err(Fault::Busy));
                            continue;
                        }
                        let started = state
                            .begin_turn_with(Entry::User(text), &writer_tx)
                            .map(|(turn, pos)| (turn, pos, state.make_handle(turn, turn_tx)));
                        let _ = reply.send(started);
                    }
                    Command::Retry { reply, turn_tx } => {
                        if let Some(fault) = state.save_fault.clone() {
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        if state.active.is_some() {
                            let _ = reply.send(Err(Fault::Busy));
                            continue;
                        }
                        let turn = state.begin_turn(TurnCause::Retry);
                        let handle = state.make_handle(turn, turn_tx);
                        let _ = reply.send(Ok((turn, state.accepted_max(), handle)));
                    }
                    Command::Record { turn, entry, reply } => {
                        let mut entry = entry;
                        // Attach tracked descendants before the
                        // entry is accepted/saved (and before the
                        // settled clone below) so history, the
                        // frontend snapshot, and reopen all see
                        // the same compact child records, and the
                        // model is told what they did when the call
                        // did not succeed.
                        if let Entry::Tool(outcome) = &mut entry {
                            state.attach_children(outcome);
                            outcome.account_for_children();
                        }
                        let is_assistant = matches!(entry, Entry::Assistant(_));
                        let accepted_calls: Vec<(String, String)> = match &entry {
                            Entry::Assistant(reply) => reply
                                .calls
                                .iter()
                                .map(|call| (call.id.clone(), call.name.clone()))
                                .collect(),
                            _ => Vec::new(),
                        };
                        let settled_outcome: Option<Outcome> = match &entry {
                            Entry::Tool(outcome) => Some(outcome.clone()),
                            _ => None,
                        };
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if !state.is_active(turn) {
                            Err(Fault::StaleTurn)
                        } else if state.held.is_some() {
                            Err(Fault::Busy)
                        } else {
                            let as_accepted = entry.clone();
                            state
                                .accept(turn, turn, entry, &writer_tx)
                                .map(|pos| Record {
                                    pos,
                                    entry: as_accepted,
                                })
                        };
                        if result.is_ok() {
                            if is_assistant {
                                state.preview = PreviewState::default();
                                state.clear_preview_slots();
                            }
                            for (id, name) in accepted_calls {
                                // A fresh top-level call may reuse an
                                // earlier step's id (no cross-step
                                // uniqueness is enforced; providers
                                // dedup only within one reply). Re-arm
                                // only its own top-level id so its
                                // children report and attach normally.
                                // Recorded descendant ids stay in the
                                // set for the turn: child ids are
                                // Rust-assigned from a monotonic
                                // sequence, so fresh children never
                                // collide with them, and stale reports
                                // for settled descendants still drop.
                                state.recorded_parents.remove(&id);
                                merge_call(
                                    &mut state.calls,
                                    CallActivity {
                                        id,
                                        name,
                                        parent: None,
                                        state: CallState::Accepted,
                                        preview: None,
                                    },
                                );
                            }
                            if let Some(outcome) = settled_outcome {
                                // Close this parent (and its tracked
                                // descendants) to late reports: anything
                                // parented by these ids from now on
                                // settles after the save and must not
                                // affect later steps or turns.
                                let descendant_ids: Vec<String> =
                                    descendants(state.calls.iter(), &outcome.id)
                                        .into_iter()
                                        .map(|call| call.id.clone())
                                        .collect();
                                state.recorded_parents.insert(outcome.id.clone());
                                state.recorded_parents.extend(descendant_ids);
                                let id = outcome.id.clone();
                                merge_call(
                                    &mut state.calls,
                                    CallActivity {
                                        id,
                                        name: String::new(),
                                        parent: None,
                                        state: CallState::Settled(outcome),
                                        preview: None,
                                    },
                                );
                            }
                        }
                        let _ = reply.send(result);
                    }
                    Command::EndStep { turn, reason, reply } => {
                        if let Some(fault) = state.save_fault.clone() {
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        if !state.is_active(turn) {
                            let _ = reply.send(Err(Fault::StaleTurn));
                            continue;
                        }
                        if state.held.is_some() {
                            let _ = reply.send(Err(Fault::Busy));
                            continue;
                        }
                        // Cancellation requested before this boundary
                        // converts it: no further continuation is
                        // honoured, and the interruption waits for the
                        // same save barrier as a normal ending.
                        if state.cancelling
                            && matches!(
                                reason,
                                StepEnd::Tools | StepEnd::Answer | StepEnd::Workflow(_)
                            )
                        {
                            let through = state.accepted_max();
                            if state.confirmed_through >= through {
                                state.finish_interrupted(through, reply);
                            } else {
                                state.held = Some(HeldEnd::Interrupted { through, reply });
                            }
                            continue;
                        }
                        match reason {
                            StepEnd::Tools => {
                                match state.drain_steering(turn, &writer_tx) {
                                    Ok(through) => {
                                        state.next_step();
                                        let _ = reply.send(Ok(Next::Continue(through)));
                                    }
                                    Err(fault) => {
                                        let _ = reply.send(Err(fault));
                                    }
                                }
                            }
                            StepEnd::Answer => {
                                if !state.steering.is_empty() || state.has_waking_message() {
                                    // Steering or a waking message
                                    // pending at the answer boundary:
                                    // record it once and continue the
                                    // turn.
                                    match state.drain_steering(turn, &writer_tx) {
                                        Ok(through) => {
                                            state.next_step();
                                            let _ = reply.send(Ok(Next::Continue(through)));
                                        }
                                        Err(fault) => {
                                            let _ = reply.send(Err(fault));
                                        }
                                    }
                                } else {
                                    let through = state.accepted_max();
                                    if state.confirmed_through >= through {
                                        state.finish_answer(through, reply, &writer_tx, &turn_tx);
                                    } else {
                                        state.held = Some(HeldEnd::Answer { through, reply });
                                    }
                                }
                            }
                            StepEnd::Interrupted => {
                                let through = state.accepted_max();
                                if state.confirmed_through >= through {
                                    state.finish_interrupted(through, reply);
                                } else {
                                    state.held = Some(HeldEnd::Interrupted { through, reply });
                                }
                            }
                            StepEnd::Workflow(feedback) => {
                                let mut result = Ok(Next::Continue(state.accepted_max()));
                                for fb in feedback {
                                    let entry = Entry::Extension(ExtensionEntry {
                                        owner: fb.owner,
                                        kind: FEEDBACK_KIND.to_string(),
                                        payload: serde_json::json!({
                                            "source": fb.source,
                                            "text": fb.text,
                                        }),
                                    });
                                    match state.accept(turn, turn, entry, &writer_tx) {
                                        Ok(_) => result = Ok(Next::Continue(state.accepted_max())),
                                        Err(fault) => {
                                            result = Err(fault);
                                            break;
                                        }
                                    }
                                }
                                match result {
                                    Ok(_) => match state.drain_steering(turn, &writer_tx) {
                                        Ok(through) => {
                                            state.next_step();
                                            let _ = reply.send(Ok(Next::Continue(through)));
                                        }
                                        Err(fault) => {
                                            let _ = reply.send(Err(fault));
                                        }
                                    },
                                    Err(fault) => {
                                        let _ = reply.send(Err(fault));
                                    }
                                }
                            }
                            StepEnd::Failed(fault) => {
                                let through = state.accepted_max();
                                if state.confirmed_through >= through {
                                    state.finish_failed(fault, reply);
                                } else {
                                    state.held = Some(HeldEnd::Failed {
                                        through,
                                        fault,
                                        reply,
                                    });
                                }
                            }
                        }
                    }
                    Command::CheckActive { turn, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.is_active(turn) && state.cancelling {
                            Err(Fault::Cancelled)
                        } else if state.is_active(turn) {
                            Ok(())
                        } else {
                            Err(Fault::StaleTurn)
                        };
                        let _ = reply.send(result);
                    }
                    Command::Progress { turn, preview } => {
                        if state.save_fault.is_some()
                            || state.held.is_some()
                            || !state.is_active(turn)
                        {
                            continue;
                        }
                        state.preview.update(&preview);
                        state.broadcast_preview(LiveEvent::Preview {
                            turn,
                            step: state.step,
                            attempt: state.attempt,
                            preview: state.preview.clone(),
                        });
                        (state.observe)(turn, Event::Preview(preview));
                    }
                    Command::Retrying { turn, wait } => {
                        if state.save_fault.is_some()
                            || state.held.is_some()
                            || !state.is_active(turn)
                        {
                            continue;
                        }
                        state.attempt += 1;
                        state.preview = PreviewState::default();
                        state.clear_preview_slots();
                        state.broadcast_reliable(&LiveEvent::Retrying {
                            turn,
                            step: state.step,
                            attempt: state.attempt,
                            wait: wait.clone(),
                        });
                        (state.observe)(turn, Event::Retrying(wait));
                    }
                    Command::CallReport { turn, report } => {
                        if state.save_fault.is_some()
                            || state.held.is_some()
                            || !state.is_active(turn)
                        {
                            continue;
                        }
                        // Late cleanup: a report whose parent (or
                        // whose own id) was already recorded this
                        // turn settles after the parent's save. Drop
                        // it instead of merging it into a later
                        // step's call list, where it could attach
                        // to a future call reusing the parent id.
                        let (report_id, report_parent): (&str, Option<&str>) = match &report {
                            CallReport::Provisional {
                                id, parent, ..
                            } => (id.as_str(), parent.as_deref()),
                            CallReport::Settled { outcome, parent } => {
                                (outcome.id.as_str(), parent.as_deref())
                            }
                        };
                        if state.recorded_parents.contains(report_id)
                            || report_parent
                                .is_some_and(|parent| state.recorded_parents.contains(parent))
                        {
                            continue;
                        }
                        let call = state.apply_call_report(&report);
                        state.broadcast_reliable(&LiveEvent::Call {
                            turn,
                            step: state.step,
                            attempt: state.attempt,
                            call,
                        });
                    }
                    Command::Steer { turn, text, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.active == Some(turn)
                            && state.held.is_none()
                            && !state.cancelling
                        {
                            let queued = state.enqueue(text);
                            state.steering.push_back(queued);
                            state.publish_pending();
                            Ok(ControlReply::Queued(turn))
                        } else {
                            Err(Fault::StaleTurn)
                        };
                        let _ = reply.send(result);
                    }
                    Command::FollowUp { text, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            // A pause only holds older follow-ups: when
                            // none are waiting, the new one starts as usual.
                            if state.follow_ups.is_empty() {
                                state.follow_ups_paused = false;
                            }
                            let queued = state.enqueue(text);
                            state.follow_ups.push_back(queued);
                            state.publish_pending();
                            Ok(ControlReply::QueuedForLater)
                        };
                        let _ = reply.send(result);
                    }
                    Command::Message {
                        message,
                        wake,
                        reply,
                    } => {
                        let result = match state.save_fault.clone() {
                            Some(fault) => Err(fault),
                            None => {
                                state.messages.push_back((message, wake && !state.cancelling));
                                Ok(())
                            }
                        };
                        let _ = reply.send(result);
                    }
                    Command::Cancel { turn, reply } => {
                        let result = state.cancel(turn);
                        if let Err(fault) = &result {
                            let session_id = state.history.id.clone().unwrap_or_default();
                            let span = state.trace_span();
                            tracing::debug!(
                                name: "turn.cancel",
                                target: "mote::session",
                                parent: &span,
                                session_id = %session_id,
                                turn_id = turn,
                                outcome = fault.category()
                            );
                        }
                        let _ = reply.send(result);
                    }
                    Command::ResumeFollowUps { reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            state.follow_ups_paused = false;
                            state.publish_pending();
                            if state.cancelling {
                                state.resume_requested = true;
                            }
                            if state.active.is_none() {
                                state.start_next_followup(&writer_tx, &turn_tx);
                            }
                            Ok(state.ready_turn.take())
                        };
                        let _ = reply.send(result);
                    }
                    Command::TakeNextTurn { reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            if state.ready_turn.is_none() && state.active.is_none() {
                                state.start_next_followup(&writer_tx, &turn_tx);
                            }
                            Ok(state.ready_turn.take())
                        };
                        let _ = reply.send(result);
                    }
                    Command::ChangeQueue { change, reply } => {
                        let send = matches!(change, QueueChange::Send { .. });
                        let result = state.change_queue(&change).map(|texts| {
                            let started = send
                                && state.active.is_none()
                                && state.start_next_followup(&writer_tx, &turn_tx);
                            let turn = started.then(|| state.ready_turn.take()).flatten();
                            (texts, turn)
                        });
                        let _ = reply.send(result);
                    }
                    Command::SetPhase { turn, phase } => {
                        if state.is_active(turn)
                            && state.held.is_none()
                            && !state.cancelling
                            && matches!(phase, Phase::Preparing | Phase::Executing)
                        {
                            state.phase = phase;
                        }
                    }
                    Command::Attach { reply } => {
                        if let Some(fault) = state.save_fault.clone() {
                            // After a fatal save failure a new
                            // subscriber would miss the terminal
                            // Failed event and could overflow-hide
                            // it on reattach; surface the fault here.
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        let (reliable_tx, reliable_rx) = mpsc::channel(LIVE_CAPACITY);
                        let slot = Arc::new(PreviewSlot::new());
                        let overflow = Arc::new(AtomicBool::new(false));
                        state.subscribers.push(Subscriber {
                            reliable: reliable_tx,
                            slot: Arc::clone(&slot),
                            overflow: Arc::clone(&overflow),
                        });
                        let attachment = Attachment {
                            snapshot: state.snapshot(),
                            receiver: LiveReceiver::new(reliable_rx, slot, overflow),
                        };
                        let _ = reply.send(Ok(attachment));
                    }
                    Command::ExternalAppend { entry, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.active.is_some() || state.held.is_some() {
                            Err(Fault::Busy)
                        } else {
                            // Idle appends belong to no turn: on the
                            // live stream they carry the turn 0
                            // sentinel so they never light up a
                            // finished turn's spinner. The reliable
                            // observe stream keeps the last turn id.
                            let turn = state.active_turn_id();
                            state.accept(turn, 0, entry, &writer_tx)
                        };
                        let _ = reply.send(result);
                    }
                    Command::RecordNotice { payload, reply } => {
                        let (turn, live_turn) = state.outside_turns();
                        let entry = Entry::Extension(ExtensionEntry {
                            owner: NOTICE_OWNER.to_string(),
                            kind: NOTICE_KIND.to_string(),
                            payload,
                        });
                        // A save fault is returned from here.
                        let _ = reply.send(state.accept(turn, live_turn, entry, &writer_tx));
                    }
                    Command::SetEffort {
                        choice,
                        diagnostic,
                        reply,
                    } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.effort_latest_choice() == choice {
                            Ok(EffortChange::Unchanged)
                        } else {
                            let (turn, live_turn) = state.outside_turns();
                            let entry = Entry::Extension(ExtensionEntry {
                                owner: EFFORT_OWNER.to_string(),
                                kind: EFFORT_KIND.to_string(),
                                payload: serde_json::json!({
                                    "version": 1,
                                    EFFORT_REQUESTED_KEY: choice,
                                    "diagnostic": diagnostic,
                                }),
                            });
                            match state.accept(turn, live_turn, entry, &writer_tx) {
                                Ok(pos) => {
                                    state.effort_pending.push_back((pos, choice));
                                    state.publish_effort();
                                    Ok(EffortChange::Recorded(pos))
                                }
                                Err(fault) => Err(fault),
                            }
                        };
                        let _ = reply.send(result);
                    }
                    Command::RestoreEffort { choice, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            if state.effort_selected != choice {
                                state.effort_selected = choice;
                                state.publish_effort();
                            }
                            Ok(())
                        };
                        let _ = reply.send(result);
                    }
                    Command::EffortState { reply } => {
                        let result = match state.save_fault.clone() {
                            Some(fault) => Err(fault),
                            None => Ok(state.effort_state()),
                        };
                        let _ = reply.send(result);
                    }
                    Command::EffortBoundary {
                        turn,
                        through,
                        reply,
                    } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if !state.is_active(turn) {
                            Err(Fault::StaleTurn)
                        } else {
                            Ok(EffortSelectionBoundary {
                                through,
                                requested: state.effort_selected,
                            })
                        };
                        let _ = reply.send(result);
                    }
                    Command::SetActiveEffort { turn, resolved } => {
                        if state.is_active(turn) && state.effort_active != resolved {
                            state.effort_active = resolved;
                            state.publish_effort();
                        }
                    }
                    Command::Shutdown { reply } => {
                        state.sync_save_fault(&save_rx);
                        if state.save_fault.is_none()
                            && let Some(held) = state.held.take()
                        {
                            let _ = held.reply().send(Err(Fault::StaleTurn));
                        }
                        drop(writer_tx);
                        // A failure persisted by a still-running
                        // writer must reach live subscribers before
                        // this receiver closes.
                        drain_reports(&mut state, &mut report_rx, &save_rx).await;
                        let result = match state.save_fault.clone() {
                            Some(fault) => Err(fault),
                            None => Ok(()),
                        };
                        let _ = reply.send(());
                        return result;
                    }
                }
            }
            report = report_rx.recv(), if report_open => {
                let Some(report) = report else {
                    report_open = false;
                    if state.save_fault.is_none() {
                        state.handle_save_fault(Fault::Save("session writer stopped".into()));
                    }
                    continue;
                };
                state.sync_save_fault(&save_rx);
                match report {
                    Report::Confirmed { ack, origin } => {
                        if state.save_fault.is_some() {
                            continue;
                        }
                        if state.apply_confirmed(ack, &origin) {
                            state.resolve_held(&writer_tx, &turn_tx);
                        }
                    }
                    Report::Failed(fault) => {
                        state.handle_save_fault(fault);
                    }
                }
            }
        }
    }

    match state.save_fault {
        Some(fault) => Err(fault),
        None => Ok(()),
    }
}

/// Consume writer reports until the writer exits or a save fault
/// has been handled, so the final failure is broadcast to live
/// subscribers before the inbox state (and with it every
/// subscriber sender) is dropped. The watch channel is synced
/// first and after every report: the writer publishes the fault
/// there before sending its Failed report, so either racing exit
/// path of the inbox loop observes it. The caller has already
/// dropped the writer sender, so the writer finishes its queued
/// records and then closes the report channel.
async fn drain_reports(
    state: &mut InboxState,
    report_rx: &mut mpsc::UnboundedReceiver<Report>,
    save_rx: &watch::Receiver<Option<Fault>>,
) {
    state.sync_save_fault(save_rx);
    if state.save_fault.is_some() {
        return;
    }
    while let Some(report) = report_rx.recv().await {
        state.sync_save_fault(save_rx);
        match report {
            Report::Confirmed { ack, origin } => {
                if state.save_fault.is_none() {
                    state.apply_confirmed(ack, &origin);
                }
            }
            Report::Failed(fault) => {
                state.handle_save_fault(fault);
                break;
            }
        }
        if state.save_fault.is_some() {
            break;
        }
    }
    state.sync_save_fault(save_rx);
}
