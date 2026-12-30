//! Larger content that stands in the draft as one character.
//!
//! The draft stays a plain string. Each element is one private-use character
//! in it, so the cursor, deletion, undo, Ctrl+Y and an editor plugin's own
//! registers all treat it as a unit without knowing about it. The composer
//! draws a label in its place, and submitting puts the content back.
//!
//! A plugin's paste handler decides which pastes become one and what their
//! labels say. Without one, a paste goes into the draft as it is.
//!
//! Elements are kept for as long as the composer, because undo and an
//! editor's registers can bring a character back at any time.

use crate::contracts::{Chip, UserText};
use anyhow::Context as _;
use serde_json::Value;
use std::sync::Arc;

/// The last 4,094 private-use characters. Icon fonts use lower ones.
const FIRST: u32 = 0x10_F000;
const LAST: u32 = 0x10_FFFD;

pub fn is_element_char(c: char) -> bool {
    (FIRST..=LAST).contains(&(c as u32))
}

/// What a plugin's paste handler has the label of an element say.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Named {
    label: String,
    detail: Option<String>,
    /// How the chip is written, `[{label} #{n}, {detail}]` when `None`.
    format: Option<String>,
    /// Whether the sent message is shown with the chip too.
    keep_chip: bool,
}

impl Named {
    /// The chip of the `number`th element with this label.
    fn chip(&self, number: usize) -> String {
        let detail = self.detail.as_deref().unwrap_or_default();
        let Some(format) = &self.format else {
            let comma = if detail.is_empty() { "" } else { ", " };
            return format!("[{} #{number}{comma}{detail}]", self.label);
        };
        // One pass, so that a `{n}` in a file name stays one.
        let mut out = String::new();
        let mut rest = format.as_str();
        while let Some(at) = rest.find('{') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            let filled = [
                ("{label}", self.label.clone()),
                ("{n}", number.to_string()),
                ("{detail}", detail.to_string()),
            ];
            match filled.iter().find(|(name, _)| rest.starts_with(name)) {
                Some((name, value)) => {
                    out.push_str(value);
                    rest = &rest[name.len()..];
                }
                None => {
                    out.push('{');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }
}

#[derive(Clone, Debug)]
struct Element {
    content: Arc<str>,
    /// `None` for text that holds the characters elements use.
    named: Option<Named>,
}

/// One part of what a paste handler makes of a paste.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Element {
        content: Option<String>,
        named: Named,
    },
}

/// A paste handler's answer.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Pasted(Vec<Piece>);

impl Pasted {
    /// `None` when the handler leaves the paste to the next one. `false` has
    /// the text inserted as it is.
    pub fn from_json(value: &Value) -> anyhow::Result<Option<Pasted>> {
        match value {
            Value::Null => Ok(None),
            // `false` is no pieces: the paste itself, as text.
            Value::Bool(false) => Ok(Some(Pasted(Vec::new()))),
            Value::Object(fields) if fields.is_empty() => Ok(None),
            Value::Object(_) => Ok(Some(Pasted(vec![piece(value)?]))),
            Value::Array(pieces) if pieces.is_empty() => Ok(None),
            Value::Array(pieces) => Ok(Some(Pasted(
                pieces.iter().map(piece).collect::<anyhow::Result<_>>()?,
            ))),
            _ => anyhow::bail!("return nil, false, an element or a list of them"),
        }
    }
}

fn piece(value: &Value) -> anyhow::Result<Piece> {
    if let Value::String(text) = value {
        return Ok(Piece::Text(text.clone()));
    }
    let fields = value
        .as_object()
        .context("a piece is a text or an element")?;
    if let Some(name) = fields
        .keys()
        .find(|name| !["label", "detail", "format", "keep_chip", "text"].contains(&name.as_str()))
    {
        anyhow::bail!("an element has no field `{name}`");
    }
    let string = |name: &str| match fields.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => anyhow::bail!("`{name}` is a text"),
    };
    // A label is drawn in the composer, so it is one line of plain text.
    let shown = |text: String| one_line(&text);
    let label = string("label")?
        .map(shown)
        .filter(|label| !label.is_empty())
        .context("an element needs a `label`")?;
    Ok(Piece::Element {
        content: string("text")?,
        named: Named {
            label,
            detail: string("detail")?.map(shown).filter(|text| !text.is_empty()),
            format: string("format")?.map(shown).filter(|text| !text.is_empty()),
            keep_chip: match fields.get("keep_chip") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(keep)) => *keep,
                Some(_) => anyhow::bail!("`keep_chip` is true or false"),
            },
        },
    })
}

fn one_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn lines_of(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[derive(Clone, Debug, Default)]
pub(super) struct Elements {
    /// The element at index `n` is the character `FIRST + n`.
    all: Vec<Element>,
}

impl Elements {
    fn get(&self, c: char) -> Option<&Element> {
        let index = (c as u32).checked_sub(FIRST)?;
        self.all.get(index as usize)
    }

    /// `content` as one character, or unchanged once they have run out.
    fn add(&mut self, content: &str, named: Option<Named>) -> String {
        let known = self
            .all
            .iter()
            .position(|known| *known.content == *content && known.named == named);
        let index = known.unwrap_or(self.all.len());
        match char::from_u32(FIRST + index as u32).filter(|c| is_element_char(*c)) {
            Some(c) => {
                if known.is_none() {
                    self.all.push(Element {
                        content: content.into(),
                        named,
                    });
                }
                c.to_string()
            }
            None => content.to_string(),
        }
    }

    /// Text that stands in the draft as it is. Text that already has one of
    /// these characters is always an element, so it can never be mistaken for
    /// another.
    fn literal(&mut self, text: &str) -> String {
        if text.contains(is_element_char) {
            return self.add(text, None);
        }
        text.to_string()
    }

    /// What a paste puts in the draft without a handler.
    pub fn paste(&mut self, text: &str) -> String {
        self.literal(&lines_of(text))
    }

    /// What a paste puts in the draft when a handler answered for it.
    pub fn pasted(&mut self, text: &str, answer: Pasted) -> String {
        let text = lines_of(text);
        if answer.0.is_empty() {
            return self.literal(&text);
        }
        let mut out = String::new();
        for piece in answer.0 {
            out.push_str(&match piece {
                Piece::Text(piece) => self.literal(&lines_of(&piece)),
                Piece::Element { content, named } => {
                    let content = content.map_or_else(|| text.clone(), |own| lines_of(&own));
                    self.add(&content, Some(named))
                }
            });
        }
        out
    }

    /// The draft with every element's content in its place.
    pub fn expand(&self, draft: &str) -> String {
        let mut out = String::with_capacity(draft.len());
        for c in draft.chars() {
            match self.get(c) {
                Some(element) => out.push_str(&element.content),
                None => out.push(c),
            }
        }
        out
    }

    /// The draft as the message it sends: expanded, with a chip for each
    /// element that stays one.
    pub fn message(&self, draft: &str) -> UserText {
        let labels = self.labels(draft);
        let mut out = UserText::default();
        for c in draft.chars() {
            let Some(element) = self.get(c) else {
                out.text.push(c);
                continue;
            };
            if element.named.as_ref().is_some_and(|named| named.keep_chip) {
                out.chips.push(Chip {
                    at: out.text.len(),
                    len: element.content.len(),
                    label: labels.show(c.encode_utf8(&mut [0; 4])),
                });
            }
            out.text.push_str(&element.content);
        }
        out
    }

    /// The reverse of [`Elements::expand`], for text that comes back from the
    /// session or an external editor: a paste that `among` accepts and that
    /// is still there unchanged becomes its element again.
    pub fn collapse(&mut self, text: &str, among: impl Fn(char) -> bool) -> String {
        let mut known: Vec<(char, Arc<str>)> = self
            .all
            .iter()
            .zip(FIRST..)
            .filter_map(|(element, code)| Some((char::from_u32(code)?, element.content.clone())))
            // One character of its own is handled below.
            .filter(|(element, content)| content.chars().nth(1).is_some() && among(*element))
            .collect();
        known.sort_by_key(|(_, content)| std::cmp::Reverse(content.len()));
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(next) = rest.chars().next() {
            let found = known
                .iter()
                .find(|(_, content)| rest.starts_with(&**content));
            if let Some((element, content)) = found {
                out.push(*element);
                rest = &rest[content.len()..];
                continue;
            }
            if is_element_char(next) {
                out.push_str(&self.add(next.encode_utf8(&mut [0; 4]), None));
            } else {
                out.push(next);
            }
            rest = &rest[next.len_utf8()..];
        }
        out
    }

    /// The labels of the elements in `draft`. Those with the same name are
    /// numbered in order.
    pub fn labels(&self, draft: &str) -> Labels {
        let mut labels = Vec::new();
        let mut numbers: Vec<(String, usize)> = Vec::new();
        for c in draft.chars().filter(|c| is_element_char(*c)) {
            if let Some(element) = self.get(c)
                && !labels.iter().any(|(known, _)| *known == c)
            {
                let named = element.named.clone().unwrap_or_else(|| Named {
                    label: "Pasted text".to_string(),
                    detail: None,
                    format: None,
                    keep_chip: false,
                });
                let number = match numbers.iter_mut().find(|(known, _)| *known == named.label) {
                    Some((_, number)) => {
                        *number += 1;
                        *number
                    }
                    None => {
                        numbers.push((named.label.clone(), 1));
                        1
                    }
                };
                labels.push((c, named.chip(number)));
            }
        }
        Labels(labels)
    }
}

/// How each element of one draft is written on screen. Elements are numbered
/// in the order they stand, so deleting one renumbers those after it.
#[derive(Clone, Debug, Default)]
pub(super) struct Labels(Vec<(char, String)>);

impl Labels {
    /// The label for a grapheme that holds an element, at most `width` cells
    /// wide so that it fits a row. `None` for ordinary text.
    pub fn of(&self, grapheme: &str, width: usize) -> Option<String> {
        if self.0.is_empty() || !grapheme.contains(is_element_char) {
            return None;
        }
        let label = self.show(grapheme);
        (label != grapheme).then(|| super::styled::truncate_text(&label, width.max(1), true))
    }

    /// `text` with labels in place of elements.
    pub fn show(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match self.0.iter().find(|(known, _)| *known == c) {
                Some((_, label)) => out.push_str(label),
                None => out.push(c),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::composer::{Composer, KeyStroke};
    use super::*;

    /// Collapse `text` as a paste handler does, labelled with its lines.
    fn collapse_paste(composer: &mut Composer, text: &str) {
        let size = match text.lines().count() {
            0 | 1 => format!("{} characters", text.chars().count()),
            lines => format!("{lines} lines"),
        };
        let answer = serde_json::json!({ "label": "Pasted text", "detail": size });
        composer.paste_answered(text, &answer);
    }

    fn lines(count: usize) -> String {
        (1..=count)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn key(composer: &mut Composer, name: &str) {
        composer.apply_default_key(&KeyStroke::named(name, None));
    }

    fn typed(composer: &mut Composer, text: &str) {
        for c in text.chars() {
            composer.apply_default_key(&KeyStroke::character(c));
        }
    }

    /// `ab [paste] cd` with the cursor just after the paste.
    fn around(paste: &str) -> Composer {
        let mut composer = Composer::new();
        typed(&mut composer, "ab ");
        collapse_paste(&mut composer, paste);
        let after = composer.cursor();
        typed(&mut composer, " cd");
        composer.set_cursor(after);
        composer
    }

    #[test]
    fn without_a_handler_a_paste_goes_in_as_it_is() {
        let mut composer = Composer::new();
        composer.paste(&"a\r\nb\r".repeat(100));
        assert_eq!(composer.draft(), "a\nb\n".repeat(100));
    }

    #[test]
    fn an_element_is_one_character_and_is_sent_in_full() {
        let large = lines(20);
        let mut composer = Composer::new();
        collapse_paste(&mut composer, &large);
        assert_eq!(composer.draft().chars().count(), 1);
        assert_eq!(composer.take_draft(), large);
    }

    #[test]
    fn a_format_writes_the_whole_chip() {
        let answer = serde_json::json!({
            "label": "Paste", "detail": "{n}", "format": "{label} {n}: {detail} {other"
        });
        let mut composer = Composer::new();
        composer.paste_answered("text", &answer);
        assert_eq!(
            composer.labels().show(composer.draft()),
            "Paste 1: {n} {other"
        );
    }

    #[test]
    fn line_endings_are_normalised_and_a_final_newline_is_kept() {
        let paste = "a\r\nb\r".repeat(10);
        let mut composer = Composer::new();
        collapse_paste(&mut composer, &paste);
        assert_eq!(composer.char_len(), 1);
        assert_eq!(composer.take_draft(), "a\nb\n".repeat(10));
    }

    #[test]
    fn a_message_marks_the_elements_that_stay_chips() {
        let kept = serde_json::json!({ "label": "Image", "text": "/a.png", "keep_chip": true });
        let expanded = serde_json::json!({ "label": "Paste" });
        let mut composer = Composer::new();
        composer.paste_answered("path", &kept);
        composer.paste_answered("a\nlog", &expanded);
        let other = serde_json::json!({ "label": "Image", "text": "/b.png", "keep_chip": true });
        composer.paste_answered("path", &other);
        let message = composer.message();
        assert_eq!(message.text, composer.expanded_draft());
        assert_eq!(message.shown(), "[Image #1]a\nlog[Image #2]");
    }

    #[test]
    fn a_label_from_a_plugin_is_one_line_of_plain_text() {
        let answer = serde_json::json!({ "label": "Im\u{1b}[31mage\n", "detail": "a\tb" });
        let answer = Pasted::from_json(&answer).unwrap().unwrap();
        let mut elements = Elements::default();
        let draft = elements.pasted("path", answer);
        assert_eq!(elements.labels(&draft).show(&draft), "[Im[31mage #1, ab]");
        assert_eq!(elements.expand(&draft), "path");
    }

    #[test]
    fn every_deletion_removes_the_whole_paste_and_undo_restores_it() {
        let paste = lines(20);
        // From just after the paste, and from just before it.
        for (name, at) in [
            ("backspace", 4),
            ("ctrl+w", 4),
            ("ctrl+u", 4),
            ("delete", 3),
            ("ctrl+d", 3),
            ("alt+d", 3),
            ("ctrl+k", 3),
        ] {
            let mut composer = around(&paste);
            composer.set_cursor(at);
            key(&mut composer, name);
            assert!(
                !composer.draft().contains(is_element_char),
                "{name} left the paste"
            );
            key(&mut composer, "ctrl+-");
            assert_eq!(
                composer.expanded_draft(),
                format!("ab {paste} cd"),
                "{name}"
            );
        }
    }

    #[test]
    fn a_deleted_paste_comes_back_with_yank_and_redo() {
        let paste = lines(20);
        let mut composer = around(&paste);
        key(&mut composer, "ctrl+w");
        composer.set_cursor(composer.char_len());
        key(&mut composer, "ctrl+y");
        assert!(composer.expanded_draft().ends_with(&paste));
        composer.undo();
        composer.redo();
        assert!(composer.expanded_draft().ends_with(&paste));
    }

    #[test]
    fn the_cursor_steps_over_a_paste() {
        let mut composer = around(&lines(20));
        key(&mut composer, "left");
        assert_eq!(composer.cursor(), 3);
        key(&mut composer, "right");
        assert_eq!(composer.cursor(), 4);
        composer.set_cursor(0);
        key(&mut composer, "alt+f");
        key(&mut composer, "alt+f");
        assert_eq!(composer.cursor(), 4, "a paste is a word of its own");
    }

    #[test]
    fn elements_with_one_label_are_numbered_in_the_order_they_stand() {
        let mut composer = Composer::new();
        collapse_paste(&mut composer, &"y".repeat(1001));
        composer.set_cursor(0);
        collapse_paste(&mut composer, &lines(20));
        assert_eq!(
            composer.labels().show(composer.draft()),
            "[Pasted text #1, 20 lines][Pasted text #2, 1001 characters]"
        );
        key(&mut composer, "backspace");
        assert_eq!(
            composer.labels().show(composer.draft()),
            "[Pasted text #1, 1001 characters]"
        );
    }

    #[test]
    fn typed_labels_are_ordinary_text() {
        let mut composer = Composer::new();
        typed(&mut composer, "[Pasted text #1, 20 lines]");
        assert_eq!(composer.expanded_draft(), composer.draft());
    }

    #[test]
    fn a_paste_holding_the_reserved_characters_is_not_mistaken_for_another() {
        let mut composer = Composer::new();
        collapse_paste(&mut composer, &lines(20));
        let first = composer.draft().to_string();
        collapse_paste(&mut composer, &first);
        assert_eq!(composer.expanded_draft(), format!("{}{first}", lines(20)));
    }

    #[test]
    fn an_external_editor_gets_the_text_and_keeps_unchanged_pastes_collapsed() {
        let paste = lines(20);
        let mut composer = around(&paste);
        let collapsed = composer.draft().to_string();
        let expanded = composer.expanded_draft();
        assert!(!composer.replace_edited(&expanded));
        assert_eq!(composer.draft(), collapsed);

        composer.replace_edited(&format!("see {paste}"));
        assert_eq!(composer.char_len(), 5);

        // An edited paste is ordinary text from then on.
        composer.replace_edited(&paste.replace("line 7\n", "line seven\n"));
        assert_eq!(composer.draft(), composer.expanded_draft());
    }

    #[test]
    fn a_recalled_prompt_has_its_paste_collapsed_and_the_draft_comes_back() {
        let paste = lines(20);
        let mut composer = around(&paste);
        let sent = composer.take_draft();
        composer.prompts_mut().record(&sent, 1);
        collapse_paste(&mut composer, &lines(30));
        let draft = composer.draft().to_string();
        key(&mut composer, "up");
        assert_eq!(composer.char_len(), 7, "{}", composer.draft());
        assert_eq!(composer.expanded_draft(), sent);
        key(&mut composer, "down");
        assert_eq!(composer.draft(), draft);

        // The prompt that is the draft already is passed over.
        composer.replace_draft(&sent);
        assert_eq!(composer.char_len(), 7);
        key(&mut composer, "up");
        key(&mut composer, "down");
        assert_eq!(composer.expanded_draft(), sent);
    }

    #[test]
    fn an_external_editor_only_collapses_pastes_the_draft_holds() {
        let paste = lines(20);
        let mut composer = around(&paste);
        key(&mut composer, "ctrl+w");
        composer.replace_edited(&paste);
        assert_eq!(composer.draft(), paste);
    }
}
