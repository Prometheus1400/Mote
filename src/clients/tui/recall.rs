//! The prompts Up, Down and Ctrl+R offer: those submitted in this run, then
//! those of the saved sessions. The composer walks them; reading the saved
//! ones belongs to `prompt_history`.

use std::collections::HashSet;

use crate::session::prompt_history::SavedPrompt;

/// Something submitted in this run.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Typed {
    text: String,
    at_ms: i64,
}

/// A prompt as offered to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offered<'a> {
    pub text: &'a str,
    pub source: Source<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source<'a> {
    /// Submitted in this run, at this Unix time in milliseconds.
    Typed(i64),
    Saved(&'a SavedPrompt),
}

/// A read of the saved prompts that somebody has to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Load {
    pub all_directories: bool,
    /// Replies from before the session changed are dropped.
    pub generation: u64,
}

/// The saved prompts of one scope.
#[derive(Clone, Debug, Default)]
enum Saved {
    #[default]
    Unread,
    Reading,
    Read(Vec<SavedPrompt>),
}

#[derive(Clone, Debug, Default)]
pub struct Prompts {
    /// Oldest first, each text once.
    typed: Vec<Typed>,
    /// This directory, then every directory.
    saved: [Saved; 2],
    requested: Vec<Load>,
    generation: u64,
}

impl Prompts {
    /// Remember something just submitted. It becomes the newest entry.
    pub fn record(&mut self, text: &str, at_ms: i64) {
        if text.trim().is_empty() {
            return;
        }
        self.typed.retain(|typed| typed.text != text);
        self.typed.push(Typed {
            text: text.to_string(),
            at_ms,
        });
    }

    /// The prompts of a scope, newest first, each text once. Saved ones are
    /// missing until they have been read.
    pub fn offered(&self, all_directories: bool) -> impl Iterator<Item = Offered<'_>> {
        let saved = match &self.saved[usize::from(all_directories)] {
            Saved::Read(saved) => saved.as_slice(),
            _ => &[],
        };
        let typed: HashSet<&str> = self.typed.iter().map(|typed| typed.text.as_str()).collect();
        let newest = self.typed.iter().rev().map(|typed| Offered {
            text: &typed.text,
            source: Source::Typed(typed.at_ms),
        });
        newest.chain(
            saved
                .iter()
                .filter(move |saved| !typed.contains(saved.text.as_str()))
                .map(|saved| Offered {
                    text: &saved.text,
                    source: Source::Saved(saved),
                }),
        )
    }

    /// Whether a reply to `load` is still wanted.
    pub fn is_current(&self, load: Load) -> bool {
        load.generation == self.generation
    }

    pub fn is_read(&self, all_directories: bool) -> bool {
        matches!(self.saved[usize::from(all_directories)], Saved::Read(_))
    }

    /// Ask for the saved prompts of a scope, unless they are read or asked
    /// for already.
    pub fn want(&mut self, all_directories: bool) {
        let saved = &mut self.saved[usize::from(all_directories)];
        if matches!(saved, Saved::Unread) {
            *saved = Saved::Reading;
            self.requested.push(Load {
                all_directories,
                generation: self.generation,
            });
        }
    }

    pub fn take_requests(&mut self) -> Vec<Load> {
        std::mem::take(&mut self.requested)
    }

    /// Store what a read found, or `None` when it failed so that a later key
    /// tries again. Returns whether the reply is still wanted.
    pub fn loaded(&mut self, load: Load, saved: Option<Vec<SavedPrompt>>) -> bool {
        if load.generation != self.generation {
            return false;
        }
        self.saved[usize::from(load.all_directories)] = saved.map_or(Saved::Unread, Saved::Read);
        true
    }

    /// The open session changed, and with it what is saved and which
    /// directory is current.
    pub fn forget_saved(&mut self) {
        self.saved = Default::default();
        self.requested.clear();
        self.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(text: &str) -> SavedPrompt {
        SavedPrompt {
            text: text.to_string(),
            session_used_at: None,
            directory: "/work".into(),
        }
    }

    fn texts(prompts: &Prompts) -> Vec<&str> {
        prompts.offered(false).map(|offered| offered.text).collect()
    }

    #[test]
    fn typed_prompts_come_first_and_no_text_is_offered_twice() {
        let mut prompts = Prompts::default();
        prompts.record("one", 1);
        prompts.record("two", 2);
        prompts.record("one", 3);
        prompts.record(" \n", 4);
        assert_eq!(texts(&prompts), ["one", "two"]);

        prompts.want(false);
        prompts.want(false);
        let loads = prompts.take_requests();
        assert_eq!(loads.len(), 1, "one read at a time");
        assert!(prompts.loaded(loads[0], Some(vec![saved("two"), saved("older")])));
        assert_eq!(texts(&prompts), ["one", "two", "older"]);
        assert!(prompts.offered(true).count() == 2, "scopes are separate");
    }

    #[test]
    fn a_failed_read_is_retried_and_a_stale_one_dropped() {
        let mut prompts = Prompts::default();
        prompts.want(false);
        let load = prompts.take_requests()[0];
        assert!(prompts.loaded(load, None));
        prompts.want(false);
        let load = prompts.take_requests()[0];
        prompts.forget_saved();
        assert!(!prompts.loaded(load, Some(vec![saved("gone")])));
        assert!(!prompts.is_read(false));
        assert!(texts(&prompts).is_empty());
    }
}
