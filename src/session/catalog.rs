//! Finding a saved session again: what a list row says, how a session is
//! looked up by ID or name, and how new IDs are made. Reading the store
//! belongs to `clients::local`; drawing belongs to `clients::tui`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::contracts::{SessionDescriptor, SessionId};

/// Longest name or preview kept, in characters.
pub const LABEL_MAX_CHARS: usize = 200;

/// One saved session, as offered to the user.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRow {
    pub descriptor: SessionDescriptor,
    /// The first prompt a fork added after its fork point.
    pub branch: Option<String>,
    /// The session open now.
    pub current: bool,
    /// The working directory no longer exists, so it cannot be opened.
    pub missing_directory: bool,
}

impl SessionRow {
    /// The name, else the prompt a fork added, else the first prompt, else
    /// the ID.
    pub fn label(&self) -> &str {
        self.descriptor
            .title
            .as_deref()
            .or(self.branch.as_deref())
            .or(self.descriptor.preview.as_deref())
            .unwrap_or(&self.descriptor.id)
    }
}

/// What a typed ID or name refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionMatch {
    One(SessionId),
    /// Several sessions share the name; the user has to choose.
    Many,
    None,
}

/// An exact ID wins; otherwise an exact name.
pub fn find_session(rows: &[SessionRow], query: &str) -> SessionMatch {
    if rows.iter().any(|row| row.descriptor.id == query) {
        return SessionMatch::One(query.to_string());
    }
    let mut named = rows
        .iter()
        .filter(|row| row.descriptor.title.as_deref() == Some(query));
    match (named.next(), named.next()) {
        (Some(row), None) => SessionMatch::One(row.descriptor.id.clone()),
        (Some(_), Some(_)) => SessionMatch::Many,
        (None, _) => SessionMatch::None,
    }
}

/// One line of at most [`LABEL_MAX_CHARS`]: control characters and runs of
/// whitespace become single spaces. `None` when nothing is left.
pub fn clean_label(text: &str) -> Option<String> {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().take(LABEL_MAX_CHARS).collect();
    let line = line.trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

/// The first line of a prompt that says something.
pub fn first_line(text: &str) -> Option<String> {
    text.lines().find_map(clean_label)
}

/// Newest use first; sessions without times come last, in store order.
pub fn sort_newest_first(rows: &mut [SessionRow]) {
    rows.sort_by_key(|row| std::cmp::Reverse(row.descriptor.updated_at));
}

/// `s-<pid>-<seconds>`, with a counter from the second ID on, so two sessions
/// made in the same second by one process differ.
pub fn generated_session_id() -> SessionId {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let base = format!("s-{}-{}", std::process::id(), now_ms() / 1000);
    match MADE.fetch_add(1, Ordering::Relaxed) {
        0 => base,
        made => format!("{base}-{}", made + 1),
    }
}

/// Unix time in milliseconds, as the stores record it.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// How long ago `then` was, in words.
pub fn age(now: i64, then: i64) -> String {
    let minutes = (now - then).max(0) / 60_000;
    let (count, unit) = match minutes {
        0 => return "just now".to_string(),
        1..=59 => (minutes, "minute"),
        60..=1439 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, title: Option<&str>, updated_at: Option<i64>) -> SessionRow {
        SessionRow {
            descriptor: SessionDescriptor {
                id: id.to_string(),
                title: title.map(str::to_string),
                updated_at,
                ..SessionDescriptor::default()
            },
            branch: None,
            current: false,
            missing_directory: false,
        }
    }

    #[test]
    fn an_exact_id_beats_a_name_and_shared_names_are_ambiguous() {
        let rows = [
            row("a", Some("b"), None),
            row("b", Some("parser"), None),
            row("c", Some("parser"), None),
        ];
        assert_eq!(find_session(&rows, "b"), SessionMatch::One("b".into()));
        assert_eq!(find_session(&rows, "parser"), SessionMatch::Many);
        assert_eq!(find_session(&rows, "pars"), SessionMatch::None);
        assert_eq!(
            find_session(&rows[..1], "b"),
            SessionMatch::One("a".into()),
            "a name is used when no ID matches"
        );
    }

    #[test]
    fn labels_are_one_clean_bounded_line() {
        assert_eq!(
            first_line("\n  \n fix\tthe \u{1b}[31mparser \nmore"),
            Some("fix the [31mparser".to_string())
        );
        assert_eq!(first_line(" \n\t"), None);
        assert_eq!(
            clean_label(&"é".repeat(300)).unwrap().chars().count(),
            LABEL_MAX_CHARS
        );
    }

    #[test]
    fn untimed_sessions_sort_last_in_store_order() {
        let mut rows = [
            row("x", None, None),
            row("old", None, Some(1)),
            row("y", None, None),
            row("new", None, Some(2)),
        ];
        sort_newest_first(&mut rows);
        let ids: Vec<&str> = rows.iter().map(|row| row.descriptor.id.as_str()).collect();
        assert_eq!(ids, ["new", "old", "x", "y"]);
    }

    #[test]
    fn ids_made_together_differ() {
        assert_ne!(generated_session_id(), generated_session_id());
    }

    #[test]
    fn ages_read_naturally() {
        const MINUTE: i64 = 60_000;
        assert_eq!(age(MINUTE - 1, 0), "just now");
        assert_eq!(
            age(0, MINUTE),
            "just now",
            "a clock set back is not negative"
        );
        assert_eq!(age(MINUTE, 0), "1 minute ago");
        assert_eq!(age(150 * MINUTE, 0), "2 hours ago");
        assert_eq!(age(1440 * MINUTE, 0), "1 day ago");
    }
}
