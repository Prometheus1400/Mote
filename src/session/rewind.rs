//! Where a conversation can be branched again: before each of its prompts.
//! Reading history and switching sessions belong to `clients::local`; the list
//! belongs to `clients::tui`.

use crate::contracts::{Entry, Pos, Record};
use crate::store::CallTracker;

/// One earlier prompt the conversation can go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindTarget {
    /// Position of the user record.
    pub prompt: Pos,
    pub text: String,
    /// The newest finished boundary before the prompt, where the fork ends.
    /// `None` means nothing comes before it, so a new session starts instead.
    pub fork_at: Option<Pos>,
    /// Prompts between that boundary and this one that never got an answer.
    /// The fork drops them too.
    pub dropped_prompts: usize,
}

/// A finished rewind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rewound {
    /// The chosen prompt, to put back in the composer.
    pub draft: String,
    /// The name, else the first prompt, of the conversation left behind.
    pub original: Option<String>,
}

/// The prompts in `records` that can be gone back to, oldest first. That is
/// every one, unless some reply leaves no place to fork after it: a prompt is
/// then left out if going back to it would drop an answered one.
pub fn rewind_targets(records: &[Record]) -> Vec<RewindTarget> {
    let mut tracker = CallTracker::default();
    let mut targets = Vec::new();
    let mut boundary = None;
    let mut unanswered = 0;
    let mut would_drop_an_answer = false;
    for record in records {
        if let Entry::User(text) = &record.entry
            && !would_drop_an_answer
        {
            targets.push(RewindTarget {
                prompt: record.pos,
                text: text.text.clone(),
                fork_at: boundary,
                dropped_prompts: unanswered,
            });
            unanswered += 1;
        }
        tracker.observe_entry(&record.entry);
        if tracker.is_boundary() {
            boundary = Some(record.pos);
            unanswered = 0;
            would_drop_an_answer = false;
        } else {
            would_drop_an_answer |=
                matches!(&record.entry, Entry::Assistant(reply) if reply.calls.is_empty());
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Call, ExtensionEntry, Outcome, Reply, Status};
    use crate::store::{ForkEntry, validate_fork_entries};
    use serde_json::json;

    fn user(text: &str) -> Entry {
        Entry::User(text.into())
    }

    fn answer(calls: &[&str]) -> Entry {
        Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: "answer".to_string(),
            calls: calls
                .iter()
                .map(|id| Call {
                    id: id.to_string(),
                    name: "read".to_string(),
                    args: "{}".to_string(),
                })
                .collect(),
        })
    }

    fn result(id: &str) -> Entry {
        Entry::Tool(Outcome {
            id: id.to_string(),
            status: Status::Succeeded,
            content: String::new(),
            children: Vec::new(),
            images: Vec::new(),
        })
    }

    fn note() -> Entry {
        Entry::Extension(ExtensionEntry {
            owner: "plugin".to_string(),
            kind: "note".to_string(),
            payload: json!({}),
        })
    }

    fn records(entries: Vec<Entry>) -> Vec<Record> {
        entries
            .into_iter()
            .zip(1..)
            .map(|(entry, pos)| Record { pos, entry })
            .collect()
    }

    fn points(records: &[Record]) -> Vec<(Pos, Option<Pos>, usize)> {
        rewind_targets(records)
            .iter()
            .map(|target| (target.prompt, target.fork_at, target.dropped_prompts))
            .collect()
    }

    /// What a store sees of the same records.
    fn metadata(records: &[Record]) -> Vec<ForkEntry> {
        records
            .iter()
            .map(|record| match &record.entry {
                Entry::User(_) | Entry::Message(_) => ForkEntry::User,
                Entry::Assistant(reply) => ForkEntry::Assistant {
                    calls: reply.calls.iter().map(|call| call.id.clone()).collect(),
                },
                Entry::Tool(outcome) => ForkEntry::Tool {
                    outcome_id: Some(outcome.id.clone()),
                },
                Entry::Extension(_) => ForkEntry::Extension,
            })
            .collect()
    }

    #[test]
    fn every_offered_boundary_is_one_the_store_accepts() {
        let history = records(vec![
            note(),
            user("one"),
            answer(&["a", "b"]),
            result("a"),
            result("b"),
            user("steer mid-turn"),
            answer(&[]),
            note(),
            user("interrupted before any reply"),
            user("after a tool turn with no final answer"),
            answer(&["c"]),
            result("c"),
            note(),
        ]);
        assert_eq!(
            points(&history),
            [
                (2, None, 0),
                (6, Some(5), 0),
                (9, Some(8), 0),
                (10, Some(8), 1),
            ]
        );
        let metadata = metadata(&history);
        for through in rewind_targets(&history)
            .iter()
            .filter_map(|target| target.fork_at)
        {
            validate_fork_entries(&metadata, through).unwrap();
        }
    }

    #[test]
    fn prompts_nobody_answered_are_dropped_with_the_next_one() {
        let history = records(vec![
            user("a"),
            note(),
            user("b"),
            user("c"),
            answer(&[]),
            user("d"),
        ]);
        assert_eq!(
            points(&history),
            [(1, None, 0), (3, None, 1), (4, None, 2), (6, Some(5), 0)]
        );
        assert!(rewind_targets(&[]).is_empty());
    }

    #[test]
    fn no_prompt_is_listed_if_going_back_to_it_would_drop_an_answer() {
        let history = records(vec![
            user("one"),
            answer(&[]),
            // No fork can keep this reply or anything after it.
            user("two"),
            answer(&["d", "d"]),
            result("d"),
            result("d"),
            user("three"),
            answer(&[]),
            user("four"),
        ]);
        assert_eq!(
            points(&history),
            [(1, None, 0), (3, Some(2), 0), (7, Some(2), 1)]
        );
    }
}
