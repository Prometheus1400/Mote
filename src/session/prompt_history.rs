//! Earlier prompts, read back from the saved sessions. The session store is
//! the only place Mote keeps them, so deleting a session forgets its prompts,
//! a store of any kind works and a resumed session brings its own. Browsing
//! and searching belong to `clients::tui`.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::contracts::{Entry, Pos, ResultOf, SessionBackend, SessionDescriptor};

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

/// Whose prompts to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptScope {
    /// The open session.
    Session,
    /// Sessions of exactly this directory.
    Directory(PathBuf),
    /// Sessions of this directory and of those in it, links resolved.
    Under(PathBuf),
    /// Every session in the store.
    All,
}

impl PromptScope {
    fn keep(&self, sessions: &mut Vec<SessionDescriptor>, current: Option<&str>) {
        match self {
            PromptScope::Session => {
                sessions.retain(|session| Some(session.id.as_str()) == current);
            }
            PromptScope::Directory(directory) => {
                sessions.retain(|session| session.directory == *directory);
            }
            PromptScope::Under(directory) => {
                let resolved = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
                let top = resolved(directory);
                // Many sessions share few directories.
                let mut inside: HashMap<PathBuf, bool> = HashMap::new();
                sessions.retain(|session| {
                    *inside
                        .entry(session.directory.clone())
                        .or_insert_with(|| resolved(&session.directory).starts_with(&top))
                });
            }
            PromptScope::All => {}
        }
    }
}

/// The newest prompts of the sessions in `scope`, each text once. Session
/// `current` goes first, then the others from the last used; a store that
/// records no times keeps its own order. A session that cannot be read is left
/// out.
pub async fn saved_prompts(
    store: &dyn SessionBackend,
    current: Option<&str>,
    scope: &PromptScope,
) -> ResultOf<Vec<SavedPrompt>> {
    let mut sessions = store.list().await?;
    scope.keep(&mut sessions, current);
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
            let size = PAGE.min(RECORD_LIMIT - records);
            let start = end.saturating_sub(size - 1).max(1);
            let Ok(page) = store.read(&session.id, start, end).await else {
                break;
            };
            records += end - start + 1;
            for record in page.records.into_iter().rev() {
                if let Entry::User(text) = record.entry
                    && !text.trim().is_empty()
                    && seen.insert(text.text.clone())
                {
                    prompts.push(SavedPrompt {
                        text: text.text,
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;
    use crate::contracts::{ForkRequest, OpenedSession, Page, Pending, Record, UserText};

    /// A store of sessions that keeps only the prompts, at their positions.
    /// `saved_prompts` counts positions, not the records a read returns, and
    /// it never reads `Record::pos`, so the other records are not kept. Every
    /// read is logged, so a test can check the order and size of the reads.
    struct FakeStore {
        sessions: Vec<(SessionDescriptor, BTreeMap<Pos, Entry>)>,
        reads: Mutex<Vec<(String, Pos, Pos)>>,
    }

    impl SessionBackend for FakeStore {
        fn list(&self) -> Pending<'_, ResultOf<Vec<SessionDescriptor>>> {
            let sessions = self.sessions.iter().map(|(s, _)| s.clone()).collect();
            Box::pin(async move { Ok(sessions) })
        }

        fn read(&self, id: &str, first: Pos, last: Pos) -> Pending<'_, ResultOf<Page>> {
            self.reads
                .lock()
                .unwrap()
                .push((id.to_owned(), first, last));
            let (session, entries) = self
                .sessions
                .iter()
                .find(|(s, _)| s.id == id)
                .expect("read of an unknown session");
            assert!(
                1 <= first && first <= last && last <= session.confirmed,
                "read {first}..={last} outside 1..={}",
                session.confirmed
            );
            let records = entries
                .range(first..=last)
                .map(|(pos, entry)| Record {
                    pos: *pos,
                    entry: entry.clone(),
                })
                .collect();
            Box::pin(async move {
                Ok(Page {
                    records,
                    next: None,
                })
            })
        }

        fn create(
            &self,
            _id: &str,
            _directory: &std::path::Path,
        ) -> Pending<'_, ResultOf<SessionDescriptor>> {
            unreachable!("saved_prompts does not create sessions")
        }

        fn open(&self, _id: &str) -> Pending<'_, ResultOf<OpenedSession>> {
            unreachable!("saved_prompts does not open sessions")
        }

        fn fork(&self, _req: ForkRequest) -> Pending<'_, ResultOf<SessionDescriptor>> {
            unreachable!("saved_prompts does not fork sessions")
        }

        fn append(&self, _record: Record) -> Pending<'_, ResultOf<Pos>> {
            unreachable!("saved_prompts does not append records")
        }
    }

    /// A session of `confirmed` records whose user prompts sit at `prompts`.
    fn session(
        id: &str,
        confirmed: Pos,
        updated_at: i64,
        prompts: &[Pos],
    ) -> (SessionDescriptor, BTreeMap<Pos, Entry>) {
        let descriptor = SessionDescriptor {
            id: id.to_owned(),
            directory: PathBuf::from("/work"),
            confirmed,
            updated_at: Some(updated_at),
            ..Default::default()
        };
        let entries = prompts
            .iter()
            .map(|&pos| {
                let text = format!("{id} prompt at {pos}");
                (pos, Entry::User(UserText::new(text, Vec::new())))
            })
            .collect();
        (descriptor, entries)
    }

    /// The `(first, last)` of each read of `id`, in the order they happened.
    fn reads_of(store: &FakeStore, id: &str) -> Vec<(Pos, Pos)> {
        store
            .reads
            .lock()
            .unwrap()
            .iter()
            .filter(|(read_id, _, _)| read_id == id)
            .map(|(_, first, last)| (*first, *last))
            .collect()
    }

    /// Reads of `id` run from `confirmed` down, each one page or less, with
    /// no gap or overlap between them.
    fn assert_newest_first(reads: &[(Pos, Pos)], confirmed: Pos) {
        let mut next_last = confirmed;
        for &(first, last) in reads {
            assert_eq!(
                last, next_last,
                "read {first}..={last} leaves a gap or overlaps"
            );
            assert!(
                first <= last && last - first < PAGE,
                "read {first}..={last} is too large"
            );
            next_last = first - 1;
        }
    }

    #[tokio::test]
    async fn reads_stop_at_the_record_limit() {
        // Prompts every 1000 positions: the budget covers 10001..=20000.
        let prompts: Vec<Pos> = (1..=20).map(|n| n * 1000).collect();
        let store = FakeStore {
            sessions: vec![session("only", 20_000, 1, &prompts)],
            reads: Mutex::new(Vec::new()),
        };

        let found = saved_prompts(&store, None, &PromptScope::All)
            .await
            .unwrap();

        let reads = reads_of(&store, "only");
        let positions: Pos = reads.iter().map(|(first, last)| last - first + 1).sum();
        assert_eq!(positions, RECORD_LIMIT);
        assert_eq!(reads.last(), Some(&(10_001, 10_016)));
        assert_newest_first(&reads, 20_000);
        let texts: Vec<String> = found.into_iter().map(|p| p.text).collect();
        let expected: Vec<String> = (11..=20)
            .rev()
            .map(|n| format!("only prompt at {}", n * 1000))
            .collect();
        assert_eq!(texts, expected);
    }

    #[tokio::test]
    async fn budget_spanning_sessions_has_no_gaps_or_overlap() {
        // The newer session uses 9,990 of the budget, so the older one gets
        // the last 10 positions, 91..=100, and its prompt at 1 is not read.
        let store = FakeStore {
            sessions: vec![
                session("newer", 9_990, 2, &[9_990, 3]),
                session("older", 100, 1, &[95, 1]),
            ],
            reads: Mutex::new(Vec::new()),
        };

        let found = saved_prompts(&store, None, &PromptScope::All)
            .await
            .unwrap();

        let newer = reads_of(&store, "newer");
        let older = reads_of(&store, "older");
        assert_newest_first(&newer, 9_990);
        assert_newest_first(&older, 100);
        assert_eq!(older.last(), Some(&(91, 100)));
        let positions: Pos = newer
            .iter()
            .chain(&older)
            .map(|(first, last)| last - first + 1)
            .sum();
        assert_eq!(positions, RECORD_LIMIT);
        let texts: Vec<String> = found.into_iter().map(|p| p.text).collect();
        assert_eq!(
            texts,
            [
                "newer prompt at 9990",
                "newer prompt at 3",
                "older prompt at 95"
            ]
        );
    }
}
