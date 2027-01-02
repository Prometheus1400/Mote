//! Where a span's text leads, and the OSC 8 escape that tells the terminal.
//!
//! Only Mote writes the escape. Escape sequences in span text are removed, so
//! a [`Link`] is the one way to a hyperlink, and it can only hold a URL that
//! cannot end the sequence early.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

const SCHEMES: [&str; 3] = ["http://", "https://", "mailto:"];
const MAX_BYTES: usize = 2048;

/// Ends the open link. Terminals without OSC 8 ignore it.
pub(crate) const CLOSE: &[u8] = b"\x1b]8;;\x1b\\";

/// A URL that Mote can put in an escape sequence.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Link(Arc<str>);

impl Link {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Start the link: what is written until the next `open` or [`CLOSE`]
    /// leads there. Cells with the same URL share an id, so the terminal shows
    /// a label that wraps, or is redrawn in parts, as one link.
    fn open<W: Write>(&self, out: &mut W) -> io::Result<()> {
        let mut id = DefaultHasher::new();
        self.0.hash(&mut id);
        write!(out, "\x1b]8;id={:016x};{}\x1b\\", id.finish(), self.0)
    }

    pub(super) fn validate(url: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            url.len() <= MAX_BYTES,
            "a url can be at most {MAX_BYTES} bytes"
        );
        anyhow::ensure!(
            url.bytes().all(|byte| byte.is_ascii_graphic()),
            "a url can hold only printable ASCII without spaces; percent-encode the rest"
        );
        let leads_somewhere = SCHEMES.iter().any(|scheme| {
            url.get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
                && url.len() > scheme.len()
        });
        anyhow::ensure!(
            leads_somewhere,
            "a url must start with http://, https:// or mailto:"
        );
        Ok(())
    }
}

impl TryFrom<String> for Link {
    type Error = anyhow::Error;

    fn try_from(url: String) -> anyhow::Result<Link> {
        Self::validate(&url)?;
        Ok(Link(url.into()))
    }
}

impl From<Link> for String {
    fn from(link: Link) -> String {
        link.0.as_ref().to_owned()
    }
}

/// The link open in the terminal while cells are written.
#[derive(Default)]
pub(crate) struct OpenLink<'a>(Option<&'a Link>);

impl<'a> OpenLink<'a> {
    /// Make `link` the open one before writing a cell that leads there.
    pub(crate) fn set<W: Write>(&mut self, out: &mut W, link: Option<&'a Link>) -> io::Result<()> {
        if self.0 == link {
            return Ok(());
        }
        match link {
            Some(link) => link.open(out)?,
            None => out.write_all(CLOSE)?,
        }
        self.0 = link;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(url: &str) -> anyhow::Result<Link> {
        Link::try_from(url.to_string())
    }

    #[test]
    fn takes_web_and_mail_urls() {
        for url in [
            "http://example.com",
            "HTTPS://example.com/a;b?c=%20#d",
            "mailto:someone@example.com",
        ] {
            assert_eq!(link(url).expect(url).as_str(), url);
        }
    }

    #[test]
    fn refuses_what_could_leave_the_sequence_or_open_something_else() {
        for url in [
            "",
            "https://",
            "example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://example.com/a b",
            "https://example.com/\x1b\\\x1b]0;title\x07",
            "https://example.com/\x07",
            "https://example.com/\u{9c}",
            "https://example.com/é",
        ] {
            assert!(link(url).is_err(), "{url:?}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_BYTES));
        assert!(link(&long).is_err());
    }

    #[test]
    fn writes_each_change_of_link_once() {
        let first = link("https://example.com/1").unwrap();
        let second = link("https://example.com/2").unwrap();
        let mut out = Vec::new();
        let mut open = OpenLink::default();
        for next in [None, Some(&first), Some(&first), Some(&second), None, None] {
            open.set(&mut out, next).unwrap();
        }
        let out = String::from_utf8(out).unwrap();
        assert_eq!(out.matches("\x1b]8;id=").count(), 2, "{out:?}");
        assert_eq!(out.matches("\x1b]8;;\x1b\\").count(), 1, "{out:?}");
        assert!(out.ends_with("\x1b]8;;\x1b\\"), "{out:?}");
    }
}
