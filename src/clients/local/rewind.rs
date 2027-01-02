//! Rewind: go on from before an earlier prompt, in a fork of the open session
//! that the store copies with its first record.

use crate::contracts::{
    EFFORT_KIND, EFFORT_OWNER, EFFORT_REQUESTED_KEY, Entry, Fault, Lineage, MODEL_OWNER, Record,
    ResultOf, SESSION_OWNER, SESSION_TITLE_KEY, SessionDescriptor,
};
use crate::providers::catalog::management::ModelKey;
use crate::providers::effort::EffortChoice;
use crate::session::Session;
use crate::session::catalog::{first_line, generated_session_id};
use crate::session::rewind::{RewindTarget, Rewound, rewind_targets};

use super::{LocalCore, OpenNow, Pos, title_of};

/// The model and effort to enter a session with, in place of what its history
/// says.
#[derive(Default)]
pub(super) struct Choices {
    pub(super) model: Option<ModelKey>,
    pub(super) effort: Option<EffortChoice>,
}

impl LocalCore {
    /// The prompts `/rewind` offers, oldest first.
    pub async fn rewind_targets(&self) -> ResultOf<Vec<RewindTarget>> {
        self.ensure_switch_idle()?;
        let session = self.open_session_arc()?;
        Ok(rewind_targets(&self.history(&session).await?))
    }

    /// Leave the open session for a fork of it that ends before the prompt at
    /// `prompt`, keeping the model and effort in use. Before the first prompt
    /// there is nothing to fork, so that is a new session. Either is saved with
    /// its first record. Files on disk are not touched.
    pub async fn rewind(&self, prompt: Pos) -> ResultOf<Rewound> {
        let _op = self.try_op()?;
        self.ensure_switch_idle()?;
        let session = self.open_session_arc()?;
        let records = self.history(&session).await?;
        // The newest name may still be on its way to the store.
        let name = session
            .accepted_view()
            .latest(SESSION_OWNER, SESSION_TITLE_KEY)
            .await?
            .as_ref()
            .and_then(title_of);
        // Entering again closes the session, which needs the only handle.
        drop(session);
        let original = name.or_else(|| first_prompt(&records));
        let target = rewind_targets(&records)
            .into_iter()
            .find(|target| target.prompt == prompt)
            .ok_or_else(|| Fault::Invalid("that prompt is not in this session".into()))?;
        let previous = self
            .open_to_return_to()
            .await
            .ok_or_else(|| Fault::Invalid("no session is open".into()))?;
        // An unsaved fork is read from its parent, so fork that again.
        let source = match previous.unsaved.lock().unwrap().as_ref() {
            Some(unsaved) => unsaved.lineage.parent.clone(),
            None => Some(previous.id.clone()),
        };
        let lineage = match (target.fork_at, source) {
            (Some(through), Some(parent)) => Lineage {
                parent: Some(parent),
                forked_through: Some(through),
            },
            _ => Lineage::default(),
        };
        let next = SessionDescriptor {
            id: generated_session_id(),
            directory: self.directory(),
            confirmed: lineage.forked_through.unwrap_or(0),
            lineage,
            ..SessionDescriptor::default()
        };
        let id = next.id.clone();
        let choices = self.choices().await;
        if let Err(fault) = self.enter_unsaved(next, &choices).await {
            return Err(self.reopen(Some(previous), fault).await);
        }
        self.state.lock().unwrap().unrecorded_choices = Some(id);
        Ok(Rewound {
            draft: target.text,
            original,
        })
    }

    async fn history(&self, session: &Session) -> ResultOf<Vec<Record>> {
        let through = session.confirmed_through();
        let mut records = Vec::new();
        let mut cursor = 1;
        while cursor <= through {
            let page = session
                .page(self.session_id(), through, cursor, 256)
                .await?;
            records.extend(page.records);
            match page.next {
                Some(next) if next > cursor => cursor = next,
                _ => break,
            }
        }
        Ok(records)
    }

    /// The model and effort in use.
    async fn choices(&self) -> Choices {
        let state = match self.session() {
            Some(session) => session.effort_state().await.ok(),
            None => None,
        };
        Choices {
            model: self.active_model_key(),
            // A choice whose save is not confirmed yet is the newest one.
            effort: state.map(|state| state.pending.unwrap_or(state.selected)),
        }
    }

    /// The open session, to come back to if leaving it fails.
    pub(super) async fn open_to_return_to(&self) -> Option<OpenNow> {
        let mut open = self.open_now()?;
        // The effort may have no record, as after `--effort`. The history has
        // the model, unless a rewind has yet to record it.
        open.choices = self.choices().await;
        if self.state.lock().unwrap().unrecorded_choices.as_ref() != Some(&open.id) {
            open.choices.model = None;
        }
        Some(open)
    }

    /// Before the first prompt after a rewind, record the model and effort in
    /// use where the history says otherwise, so resuming keeps them.
    pub(super) async fn record_choices(&self, session: &Session) -> ResultOf<()> {
        {
            let state = self.state.lock().unwrap();
            if state.unrecorded_choices.is_none() || state.unrecorded_choices != state.session_id {
                return Ok(());
            }
        }
        let view = session.view(session.confirmed_through());
        if let Some(key) = self.active_model_key() {
            let recorded = view.latest(MODEL_OWNER, "selection").await?;
            let recorded = match recorded.map(|record| record.entry) {
                Some(Entry::Extension(extension)) => extension
                    .payload
                    .get("selection")
                    .and_then(|value| serde_json::from_value::<ModelKey>(value.clone()).ok()),
                _ => match self.provider_actions() {
                    Some(actions) => actions.default_model()?,
                    None => None,
                },
            };
            if recorded.as_ref() != Some(&key) {
                self.append_model_selection(session, &key).await?;
            }
        }
        let state = session.effort_state().await?;
        let selected = state.pending.unwrap_or(state.selected);
        let recorded = view.latest(EFFORT_OWNER, EFFORT_REQUESTED_KEY).await?;
        let restored = match recorded.map(|record| record.entry) {
            Some(Entry::Extension(extension)) => extension
                .payload
                .get(EFFORT_REQUESTED_KEY)
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            _ => Some(self.configured_effort_default()?),
        };
        if restored != Some(selected) {
            let pos = session
                .append_extension(
                    EFFORT_OWNER.to_string(),
                    EFFORT_KIND.to_string(),
                    serde_json::json!({ "version": 1, EFFORT_REQUESTED_KEY: selected }),
                )
                .await?;
            session.wait_confirmed(pos).await?;
        }
        self.state.lock().unwrap().unrecorded_choices = None;
        Ok(())
    }
}

fn first_prompt(records: &[Record]) -> Option<String> {
    records.iter().find_map(|record| match &record.entry {
        Entry::User(text) => first_line(text),
        _ => None,
    })
}
