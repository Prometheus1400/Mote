//! Earlier prompts, read back from the saved sessions. The session store is
//! the only place Mote keeps them, so deleting a session forgets its prompts,
//! a store of any kind works and a resumed session brings its own. Browsing
//! and searching belong to the frontend.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::contracts::{Entry, Pos, ResultOf, SessionBackend};

/// Most prompts offered. Older ones are still in their sessions.
const PROMPT_LIMIT: usize = 500;
/// Most records read to find them, so long tool-heavy sessions stay cheap.
const RECORD_LIMIT: Pos = 10_000;
/// Most sessions read. The JSONL store keeps each one it has read open.
const SESSION_LIMIT: usize = 100;
/// Records per read.
const PAGE: Pos = 64;

/// One prompt from a saved session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedPrompt {
    pub text: String,
    /// When its session was last used, in Unix milliseconds. Records have no
    /// time of their own.
    pub session_used_at: Option<i64>,
    pub directory: PathBuf,
}

/// The newest prompts of the sessions of `directory`, or of every directory
/// in the store, each text once. Session `current` goes first, then the
/// others from the last used; a store that records no times keeps its own
/// order. A session that cannot be read is left out.
pub async fn saved_prompts(
    store: &dyn SessionBackend,
    current: Option<&str>,
    directory: Option<&Path>,
) -> ResultOf<Vec<SavedPrompt>> {
    let mut sessions = store.list().await?;
    sessions.retain(|session| directory.is_none_or(|directory| session.directory == directory));
    sessions.sort_by_key(|session| {
        let other = Some(session.id.as_str()) != current;
        (other, Reverse(session.updated_at))
    });

    let mut prompts = Vec::new();
    // A fork repeats the prompts of its parent.
    let mut seen = HashSet::new();
    let mut records = 0;
    let used = sessions.into_iter().filter(|session| session.confirmed > 0);
    'sessions: for session in used.take(SESSION_LIMIT) {
        let mut end = session.confirmed;
        while end > 0 {
            if prompts.len() >= PROMPT_LIMIT || records >= RECORD_LIMIT {
                break 'sessions;
            }
            let start = end.saturating_sub(PAGE - 1).max(1);
            let Ok(page) = store.read(&session.id, start, end).await else {
                break;
            };
            records += end - start + 1;
            for record in page.records.into_iter().rev() {
                if let Entry::User(text) = record.entry
                    && !text.trim().is_empty()
                    && seen.insert(text.clone())
                {
                    prompts.push(SavedPrompt {
                        text,
                        session_used_at: session.updated_at,
                        directory: session.directory.clone(),
                    });
                }
            }
            end = start - 1;
        }
    }
    prompts.truncate(PROMPT_LIMIT);
    Ok(prompts)
}
