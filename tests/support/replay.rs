//! Shared offline replay port: a scripted record list served by page, with
//! a few fault modes. No store, provider or network is involved.

#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mote::contracts::{
    Call, Entry, InvokeOutcome, MAX_PAGE_ENTRIES, Outcome, Page, Phase, Pos, Record, Reply,
    ResultOf, SessionId, Snapshot, Status, TurnId,
};
use mote::terminal::frontend::session_port::SessionPort;

pub fn snapshot(through: Pos) -> Snapshot {
    Snapshot {
        ended_undelivered: None,
        session: Some("expand-session".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through,
        confirmed_through: through,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMode {
    Normal,
    Empty,
    Gap,
    ShortPremature,
    ShortWithNext,
    InvalidNext,
    StepOne,
}

pub fn user(pos: Pos, text: impl Into<String>) -> Record {
    Record {
        pos,
        entry: Entry::User(text.into()),
    }
}

pub fn assistant(pos: Pos, text: impl Into<String>, calls: Vec<Call>) -> Record {
    Record {
        pos,
        entry: Entry::Assistant(Reply {
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: text.into(),
            calls,
        }),
    }
}

pub fn tool(pos: Pos, id: &str, status: Status, content: &str) -> Record {
    Record {
        pos,
        entry: Entry::Tool(Outcome {
            id: id.to_string(),
            status,
            content: content.to_string(),
            children: Vec::new(),
            images: Vec::new(),
        }),
    }
}

pub struct ReplayPort {
    records: Vec<Record>,
    mode: PageMode,
    pages: Arc<AtomicUsize>,
}

impl ReplayPort {
    pub fn new(records: Vec<Record>) -> (Arc<Self>, Arc<AtomicUsize>) {
        Self::with_mode(records, PageMode::Normal)
    }

    pub fn with_mode(records: Vec<Record>, mode: PageMode) -> (Arc<Self>, Arc<AtomicUsize>) {
        let pages = Arc::new(AtomicUsize::new(0));
        (
            Arc::new(Self {
                records,
                mode,
                pages: Arc::clone(&pages),
            }),
            pages,
        )
    }
}

impl SessionPort for ReplayPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<mote::terminal::Attached>> {
        panic!("replay source never reattaches")
    }

    fn page(
        &self,
        _session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> mote::contracts::Pending<'_, ResultOf<Page>> {
        self.pages.fetch_add(1, Ordering::SeqCst);
        let mode = self.mode;
        let limit = limit.min(MAX_PAGE_ENTRIES);
        let mut records: Vec<Record> = if through < cursor || limit == 0 {
            Vec::new()
        } else {
            self.records
                .iter()
                .filter(|record| record.pos >= cursor && record.pos <= through)
                .cloned()
                .collect()
        };
        if mode == PageMode::Empty {
            records.clear();
        }
        if mode == PageMode::Gap {
            records.retain(|record| record.pos != 2);
        }
        if mode == PageMode::StepOne || mode == PageMode::ShortWithNext {
            records.truncate(1);
        }
        if mode == PageMode::ShortPremature {
            records.truncate(1);
        } else {
            records.truncate(limit);
        }
        let next = match mode {
            PageMode::Empty | PageMode::ShortPremature => None,
            PageMode::ShortWithNext | PageMode::StepOne => records
                .last()
                .filter(|record| record.pos < through)
                .map(|record| record.pos + 1),
            PageMode::InvalidNext => records.last().map(|record| record.pos + 2),
            _ => records
                .last()
                .filter(|record| record.pos < through)
                .map(|record| record.pos + 1),
        };
        Box::pin(async move { Ok(Page { records, next }) })
    }

    fn invoke(
        &self,
        _name: &str,
        _arguments: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<InvokeOutcome>> {
        panic!("replay must not invoke tools")
    }

    fn command_definitions(
        &self,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        panic!("replay must not discover commands")
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<String>>> {
        panic!("replay must not complete arguments")
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> mote::contracts::Pending<'_, ResultOf<Option<String>>> {
        panic!("replay must not run UI commands")
    }

    fn prompt(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not submit prompts")
    }

    fn steer(
        &self,
        _turn: TurnId,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not steer")
    }

    fn followup(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not queue follow-ups")
    }

    fn interrupt(
        &self,
        _turn: TurnId,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not interrupt")
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        panic!("replay must not resume follow-ups")
    }

    fn remove_followup(
        &self,
        _index: usize,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<String>> {
        panic!("replay must not mutate follow-ups")
    }
}
