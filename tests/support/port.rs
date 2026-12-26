//! Scripted session port for the offline terminal UI tests. Attach hands out
//! one live source: either a fixed event script or a channel the test feeds.
//! Every other call answers with an empty history or an accepted control
//! reply, so no provider, network or session store is involved.

#![allow(dead_code)]

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use mote::contracts::{
    ControlReply, InvokeOutcome, LiveEvent, Page, Phase, Pos, ResultOf, Snapshot, TurnId,
};
use mote::extensions::host::Loaded;
use mote::terminal::{Attached, LiveSource, SessionPort};
use tokio::sync::mpsc::UnboundedReceiver;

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

pub struct ScriptPort {
    host: Option<Arc<Loaded>>,
    session: String,
    feed: Mutex<Option<Feed>>,
}

impl ScriptPort {
    /// An idle session with no history and no live events.
    pub fn new(host: Option<Arc<Loaded>>) -> ScriptPort {
        ScriptPort {
            host,
            session: "scripted".to_string(),
            feed: Mutex::new(Some(Feed::Events(VecDeque::new()))),
        }
    }

    pub fn session(mut self, name: &str) -> ScriptPort {
        self.session = name.to_string();
        self
    }

    /// Live events delivered in order, then end of stream.
    pub fn events(self, events: Vec<LiveEvent>) -> ScriptPort {
        *self.feed.lock().unwrap() = Some(Feed::Events(VecDeque::from(events)));
        self
    }

    /// Live events fed by the test through `tx`; the source ends when the
    /// receiver's sender is dropped.
    pub fn channel(self, rx: UnboundedReceiver<LiveEvent>) -> ScriptPort {
        *self.feed.lock().unwrap() = Some(Feed::Channel(rx));
        self
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            ended_undelivered: None,
            session: Some(self.session.clone()),
            turn: None,
            phase: Phase::Idle,
            step: 0,
            attempt: 0,
            through: 0,
            confirmed_through: 0,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        }
    }
}

impl SessionPort for ScriptPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<Attached>> {
        let snapshot = self.snapshot();
        let feed = self
            .feed
            .lock()
            .unwrap()
            .take()
            .expect("attach requested once");
        Box::pin(async move {
            Ok(Attached {
                snapshot,
                source: Box::new(Source(feed)),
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
        Box::pin(async move { Ok(InvokeOutcome::Handled) })
    }

    fn command_definitions(
        &self,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        Box::pin(async move { Ok(Vec::new()) })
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
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Started(1)) })
    }

    fn steer(
        &self,
        _turn: TurnId,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Queued(1)) })
    }

    fn followup(
        &self,
        _text: String,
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

    fn remove_followup(
        &self,
        _index: usize,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<String>> {
        Box::pin(async move { Ok(String::new()) })
    }
}
