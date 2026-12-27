//! Larger content that stands in the draft as one character.
//!
//! The draft stays a plain string. Each element is one private-use character
//! in it, so the cursor, deletion, undo, Ctrl+Y and an editor plugin's own
//! registers all treat it as a unit without knowing about it. The composer
//! draws a label in its place, and submitting puts the content back.
//!
//! Elements are kept for as long as the composer, because undo and an
//! editor's registers can bring a character back at any time.
//!
//! An element is a large paste or an attached image. A paste is sent as its
//! text. An image is sent beside the message, which refers to it by number.

use std::sync::Arc;

use super::external_editor::split_command;
use crate::attachments::{self, MAX_IMAGES};
use crate::contracts::{Image, UserInput};

/// The last 4,094 private-use characters. Icon fonts use lower ones.
const FIRST: u32 = 0x10_F000;
const LAST: u32 = 0x10_FFFD;

/// A longer paste, by either measure, becomes an element.
pub const PASTE_LINES: usize = 10;
pub const PASTE_CHARS: usize = 1_000;

pub fn is_element_char(c: char) -> bool {
    (FIRST..=LAST).contains(&(c as u32))
}

#[derive(Clone, Debug)]
enum Content {
    Paste(Arc<str>),
    Image(Box<Image>),
}

#[derive(Clone, Debug, Default)]
pub(super) struct Elements {
    /// The element at index `n` is the character `FIRST + n`.
    contents: Vec<Content>,
    /// Why pasted images were not attached, until they are reported.
    refused: Vec<String>,
}

/// How an image is referred to in text, by its number in the message.
fn image_reference(number: usize) -> String {
    format!("[Image #{number}]")
}

impl Elements {
    fn get(&self, c: char) -> Option<&Content> {
        let index = (c as u32).checked_sub(FIRST)?;
        self.contents.get(index as usize)
    }

    fn char_at(index: usize) -> Option<char> {
        char::from_u32(FIRST + index as u32).filter(|c| is_element_char(*c))
    }

    /// The element for `content`, reusing the one it already has. `None` once
    /// the characters have run out.
    fn add(&mut self, content: Content) -> Option<char> {
        let known = self
            .contents
            .iter()
            .position(|known| match (known, &content) {
                (Content::Paste(a), Content::Paste(b)) => a == b,
                (Content::Image(a), Content::Image(b)) => a == b,
                _ => false,
            });
        let index = known.unwrap_or(self.contents.len());
        let element = Self::char_at(index)?;
        match known {
            // The newer copy may still hold its bytes.
            Some(index) => self.contents[index] = content,
            None => self.contents.push(content),
        }
        Some(element)
    }

    fn add_paste(&mut self, text: &str) -> String {
        match self.add(Content::Paste(text.into())) {
            Some(element) => element.to_string(),
            None => text.to_string(),
        }
    }

    /// The images of `draft`, in the order they first stand.
    fn images_in<'a>(&'a self, draft: &str) -> Vec<(char, &'a Image)> {
        let mut images: Vec<(char, &Image)> = Vec::new();
        for c in draft.chars().filter(|c| is_element_char(*c)) {
            if let Some(Content::Image(image)) = self.get(c)
                && !images.iter().any(|(known, _)| *known == c)
            {
                images.push((c, image));
            }
        }
        images
    }

    /// What a paste into `draft` puts there: the text, or an element for it.
    /// Text that already has one of these characters is always an element, so
    /// it can never be mistaken for another.
    pub fn paste(&mut self, draft: &str, text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if takes_images(draft)
            && let Some(images) = self.paste_images(draft, &text)
        {
            return images;
        }
        if text.lines().count() > PASTE_LINES
            || text.chars().count() > PASTE_CHARS
            || text.contains(is_element_char)
        {
            return self.add_paste(&text);
        }
        text
    }

    /// Elements for the image files `text` names, or `None` to paste it as
    /// text.
    fn paste_images(&mut self, draft: &str, text: &str) -> Option<String> {
        let paths = attachments::pasted_images(text, split_command)?;
        let mut out = String::new();
        for path in paths {
            let image = attachments::read(&path);
            match image.and_then(|image| self.attach(&format!("{draft}{out}"), image)) {
                Ok(element) => out.push(element),
                Err(reason) => {
                    self.refused.push(reason);
                    return None;
                }
            }
        }
        Some(out)
    }

    /// An element for one more image in `draft`.
    pub fn attach(&mut self, draft: &str, image: Image) -> Result<char, String> {
        let attached = self.images_in(draft);
        if attached.len() >= MAX_IMAGES && !attached.iter().any(|(_, known)| **known == image) {
            return Err(format!("a message takes at most {MAX_IMAGES} images"));
        }
        self.add(Content::Image(Box::new(image)))
            .ok_or_else(|| "too many pastes and images".to_string())
    }

    pub fn take_refused(&mut self) -> Vec<String> {
        std::mem::take(&mut self.refused)
    }

    /// The draft as it is sent: every paste in its place, and each image
    /// referred to by number and listed.
    pub fn expand(&self, draft: &str) -> UserInput {
        let images = self.images_in(draft);
        let mut text = String::with_capacity(draft.len());
        for c in draft.chars() {
            match self.get(c) {
                Some(Content::Paste(paste)) => text.push_str(paste),
                Some(Content::Image(_)) => {
                    let index = images.iter().position(|(known, _)| *known == c);
                    text.push_str(&image_reference(index.map_or(0, |index| index + 1)));
                }
                None => text.push(c),
            }
        }
        UserInput {
            text,
            images: images.into_iter().map(|(_, image)| image.clone()).collect(),
        }
    }

    fn pastes<'a>(&'a self) -> impl Iterator<Item = (char, Arc<str>)> + 'a {
        self.contents
            .iter()
            .enumerate()
            .filter_map(|(index, content)| match content {
                Content::Paste(paste) => Some((Self::char_at(index)?, paste.clone())),
                Content::Image(_) => None,
            })
    }

    /// The reverse of [`Elements::expand`] for the text of `draft` edited
    /// elsewhere: a paste or image reference of `draft` that is still there
    /// unchanged becomes its element again.
    pub fn collapse_edited(&mut self, draft: &str, text: &str) -> String {
        let mut known: Vec<(char, Arc<str>)> = self
            .pastes()
            .filter(|(element, _)| draft.contains(*element))
            .collect();
        for (number, (element, _)) in (1..).zip(self.images_in(draft)) {
            known.push((element, image_reference(number).into()));
        }
        self.collapse(text, known)
    }

    /// `input`, sent from this composer and handed back, as a draft.
    pub fn restore(&mut self, input: &UserInput) -> String {
        let mut known: Vec<(char, Arc<str>)> = self.pastes().collect();
        let mut images = Vec::new();
        for (number, image) in (1..).zip(&input.images) {
            if let Some(element) = self.add(Content::Image(Box::new(image.clone()))) {
                known.push((element, image_reference(number).into()));
                images.push(element);
            }
        }
        let mut draft = self.collapse(&input.text, known);
        // An image whose reference is gone is still attached.
        for element in images {
            if !draft.contains(element) {
                draft.push(element);
            }
        }
        draft
    }

    fn collapse(&mut self, text: &str, mut known: Vec<(char, Arc<str>)>) -> String {
        // One character of its own is handled below.
        known.retain(|(_, content)| content.chars().nth(1).is_some());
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
                out.push_str(&self.add_paste(next.encode_utf8(&mut [0; 4])));
            } else {
                out.push(next);
            }
            rest = &rest[next.len_utf8()..];
        }
        out
    }

    /// The labels of the elements in `draft`, numbered in order.
    pub fn labels(&self, draft: &str) -> Labels {
        let mut labels: Vec<(char, String)> = Vec::new();
        let (mut pastes, mut images) = (0, 0);
        for c in draft.chars().filter(|c| is_element_char(*c)) {
            if labels.iter().any(|(known, _)| *known == c) {
                continue;
            }
            let label = match self.get(c) {
                Some(Content::Paste(text)) => {
                    pastes += 1;
                    let lines = text.lines().count();
                    let size = if lines > 1 {
                        format!("{lines} lines")
                    } else {
                        let count = text.chars().count();
                        format!("{count} character{}", if count == 1 { "" } else { "s" })
                    };
                    format!("[Pasted text #{pastes}, {size}]")
                }
                Some(Content::Image(image)) => {
                    images += 1;
                    let name = image
                        .name
                        .as_deref()
                        .map(|name| format!("{} ", name.escape_debug()))
                        .unwrap_or_default();
                    format!("[Image #{images} {name}{}×{}]", image.width, image.height)
                }
                None => continue,
            };
            labels.push((c, label));
        }
        Labels(labels)
    }
}

/// A dragged path is left as text in a command, which may want the path.
/// The two commands that send a message take images.
fn takes_images(draft: &str) -> bool {
    !draft.starts_with('/')
        || ["/steer ", "/followup ", "/follow-up "]
            .iter()
            .any(|command| draft.starts_with(command))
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
        composer.paste(paste);
        let after = composer.cursor();
        typed(&mut composer, " cd");
        composer.set_cursor(after);
        composer
    }

    #[test]
    fn large_paste_becomes_one_character_and_is_sent_in_full() {
        for small in [lines(PASTE_LINES), "x".repeat(PASTE_CHARS)] {
            let mut composer = Composer::new();
            composer.paste(&small);
            assert_eq!(composer.draft(), small);
        }
        for large in [lines(PASTE_LINES + 1), "é".repeat(PASTE_CHARS + 1)] {
            let composer = around(&large);
            assert_eq!(composer.char_len(), 7);
            assert_eq!(composer.expanded_draft(), format!("ab {large} cd"));
        }
    }

    #[test]
    fn line_endings_are_normalised_and_a_final_newline_is_kept() {
        let paste = "a\r\nb\r".repeat(PASTE_LINES);
        let mut composer = Composer::new();
        composer.paste(&paste);
        assert_eq!(composer.char_len(), 1);
        assert_eq!(composer.take_draft(), "a\nb\n".repeat(PASTE_LINES));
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
    fn labels_count_lines_or_characters_in_the_order_they_stand() {
        let mut composer = Composer::new();
        composer.paste(&"y".repeat(PASTE_CHARS + 1));
        composer.set_cursor(0);
        composer.paste(&lines(20));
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
        composer.paste(&lines(20));
        let first = composer.draft().to_string();
        composer.paste(&first);
        assert_eq!(composer.expanded_draft(), format!("{}{first}", lines(20)));
    }

    #[test]
    fn an_external_editor_gets_the_text_and_keeps_unchanged_pastes_collapsed() {
        let paste = lines(20);
        let mut composer = around(&paste);
        let collapsed = composer.draft().to_string();
        let expanded = composer.expanded_draft();
        assert!(!composer.replace_draft(&expanded));
        assert_eq!(composer.draft(), collapsed);

        composer.replace_draft(&format!("see {paste}"));
        assert_eq!(composer.char_len(), 5);

        // An edited paste is ordinary text from then on.
        composer.replace_draft(&paste.replace("line 7\n", "line seven\n"));
        assert_eq!(composer.draft(), composer.expanded_draft());
    }

    #[test]
    fn an_external_editor_only_collapses_pastes_the_draft_holds() {
        let paste = lines(20);
        let mut composer = around(&paste);
        key(&mut composer, "ctrl+w");
        composer.replace_draft(&paste);
        assert_eq!(composer.draft(), paste);
    }
}
