//! Scripted session port for the offline terminal UI tests. Attach hands out
//! one live source: either a fixed event script or a channel the test feeds.
//! Every other call answers with an empty history or an accepted control
//! reply, so no provider, network or session store is involved.

use mote::clients::port::{Attached, LiveSource, SessionPort};
use mote::contracts::UserText;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use mote::contracts::{
    ControlReply, InvokeOutcome, LiveEvent, Page, Phase, Pos, ResultOf, Snapshot, TurnId,
};
use mote::extensions::host::Loaded;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;

enum Feed {
    Events(VecDeque<LiveEvent>),
    Channel(UnboundedReceiver<LiveEvent>),
}

struct Source(Feed);

impl LiveSource for Source {
    fn recv(&mut self) -> mote::contracts::Pending<'_, Option<LiveEvent>> {
        match &mut self.0 {
            Feed::Events(events) => {
                let next = events.pop_front();
                Box::pin(async move { next })
            }
            Feed::Channel(rx) => Box::pin(rx.recv()),
        }
    }
}

/// What one attach hands out.
struct Attachment {
    session: String,
    turn: Option<TurnId>,
    feed: Feed,
}

pub struct ScriptPort {
    host: Option<Arc<Loaded>>,
    attachments: Mutex<VecDeque<Attachment>>,
    commands: Vec<mote::commands::CommandDefinition>,
    /// Holds back the reply to the next command.
    invoke: Mutex<Option<oneshot::Receiver<ResultOf<InvokeOutcome>>>>,
}

impl ScriptPort {
    /// An idle session with no history and no live events.
    pub fn new(host: Option<Arc<Loaded>>) -> ScriptPort {
        let first = Attachment {
            session: "scripted".to_string(),
            turn: None,
            feed: Feed::Events(VecDeque::new()),
        };
        ScriptPort {
            host,
            attachments: Mutex::new(VecDeque::from([first])),
            commands: Vec::new(),
            invoke: Mutex::new(None),
        }
    }

    fn first(&mut self) -> &mut Attachment {
        let attachments = self.attachments.get_mut().unwrap();
        attachments.front_mut().expect("not attached yet")
    }

    pub fn session(mut self, name: &str) -> ScriptPort {
        self.first().session = name.to_string();
        self
    }

    /// The first snapshot has this turn running.
    pub fn running(mut self, turn: TurnId) -> ScriptPort {
        self.first().turn = Some(turn);
        self
    }

    /// The next attach shows `session`, idle, with these live events.
    pub fn then(self, session: &str, events: Vec<LiveEvent>) -> ScriptPort {
        self.attachments.lock().unwrap().push_back(Attachment {
            session: session.to_string(),
            turn: None,
            feed: Feed::Events(VecDeque::from(events)),
        });
        self
    }

    pub fn commands(mut self, commands: Vec<mote::commands::CommandDefinition>) -> ScriptPort {
        self.commands = commands;
        self
    }

    /// The next command gets its reply when the test sends it.
    pub fn held_invoke(mut self, reply: oneshot::Receiver<ResultOf<InvokeOutcome>>) -> ScriptPort {
        *self.invoke.get_mut().unwrap() = Some(reply);
        self
    }

    /// Live events delivered in order, then end of stream.
    pub fn events(mut self, events: Vec<LiveEvent>) -> ScriptPort {
        self.first().feed = Feed::Events(VecDeque::from(events));
        self
    }

    /// Live events fed by the test through `tx`; the source ends when the
    /// receiver's sender is dropped.
    pub fn channel(mut self, rx: UnboundedReceiver<LiveEvent>) -> ScriptPort {
        self.first().feed = Feed::Channel(rx);
        self
    }

    fn snapshot(session: String, turn: Option<TurnId>) -> Snapshot {
        Snapshot {
            ended_undelivered: None,
            session: Some(session),
            turn,
            phase: match turn {
                Some(_) => Phase::Running,
                None => Phase::Idle,
            },
            step: 0,
            attempt: 0,
            through: 0,
            confirmed_through: 0,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            partial_thinking: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        }
    }
}

impl SessionPort for ScriptPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<Attached>> {
        let next = self.attachments.lock().unwrap().pop_front();
        let next = next.expect("an attach that the test did not script");
        let snapshot = Self::snapshot(next.session, next.turn);
        Box::pin(async move {
            Ok(Attached {
                snapshot,
                source: Box::new(Source(next.feed)),
            })
        })
    }

    fn page(
        &self,
        _session: Option<mote::contracts::SessionId>,
        _through: Pos,
        _cursor: Pos,
        _limit: usize,
    ) -> mote::contracts::Pending<'_, ResultOf<Page>> {
        Box::pin(async move {
            Ok(Page {
                records: Vec::new(),
                next: None,
            })
        })
    }

    fn invoke(
        &self,
        _name: &str,
        _arguments: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<InvokeOutcome>> {
        let held = self.invoke.lock().unwrap().take();
        Box::pin(async move {
            match held {
                Some(reply) => reply.await.expect("the test replies"),
                None => Ok(InvokeOutcome::Handled),
            }
        })
    }

    fn command_definitions(
        &self,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        let commands = self.commands.clone();
        Box::pin(async move { Ok(commands) })
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> mote::contracts::Pending<'_, ResultOf<Option<String>>> {
        Box::pin(async move { Ok(None) })
    }

    fn prompt(
        &self,
        _text: UserText,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Started(1)) })
    }

    fn steer(
        &self,
        _turn: TurnId,
        _text: UserText,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Queued(1)) })
    }

    fn followup(
        &self,
        _text: UserText,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(ControlReply::QueuedForLater) })
    }

    fn interrupt(
        &self,
        _turn: TurnId,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Stopping(1)) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        self.host.clone()
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        Box::pin(async move { Ok(()) })
    }
}
