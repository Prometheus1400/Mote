//! Text from a model, a tool or a plugin, made safe to show or to hand on as
//! one line. The terminal draws through here, and so does what plugins hear
//! without a terminal.

use std::borrow::Cow;

/// Replace terminal control characters (C0, DEL, C1) with spaces so no
/// content can issue raw terminal commands. Whole escape sequences (CSI,
/// OSC, DCS, APC, PM, SOS and their C1 forms) are removed; an unterminated
/// sequence loses only its introducer. Bidirectional overrides and isolates
/// are shown as U+FFFD so they cannot reorder what the user reads. Combining
/// and emoji format characters (e.g. ZWJ) are preserved.
///
/// This is the only sanitising step on the display path: every styled row
/// reaches the terminal through `sanitize_text` or `sanitize_cow`, so no
/// caller can bypass it. The stored and model-facing text is never changed.
pub fn sanitize_text(text: &str) -> String {
    sanitize_cow(text).into_owned()
}

/// Allocation-free form of [`sanitize_text`]: borrows `text` when nothing
/// needs to change, which is the common case for ordinary rows.
pub fn sanitize_cow(text: &str) -> Cow<'_, str> {
    if !text.chars().any(needs_sanitizing) {
        return Cow::Borrowed(text);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut scanner = EscapeScanner {
        chars: &chars,
        osc_absent_from: usize::MAX,
        st_absent_from: usize::MAX,
        map_controls: true,
    };
    scanner.run(&mut out);
    Cow::Owned(out)
}

/// Remove escape sequences only: controls, bidi overrides and every other
/// character are kept as they are. Used by `strip_ansi` so its callers get
/// the same sequence handling as the display path.
pub fn strip_escape_sequences(text: &str) -> Cow<'_, str> {
    if !text.chars().any(is_escape_introducer) {
        return Cow::Borrowed(text);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut scanner = EscapeScanner {
        chars: &chars,
        osc_absent_from: usize::MAX,
        st_absent_from: usize::MAX,
        map_controls: false,
    };
    scanner.run(&mut out);
    Cow::Owned(out)
}

fn is_escape_introducer(ch: char) -> bool {
    matches!(
        ch,
        '\u{1b}' | '\u{90}' | '\u{98}' | '\u{9b}' | '\u{9d}' | '\u{9e}' | '\u{9f}'
    )
}

fn needs_sanitizing(ch: char) -> bool {
    ch.is_control() || is_bidi_control(ch)
}

fn is_bidi_control(ch: char) -> bool {
    matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Linear-time escape-sequence remover. The `*_absent_from` memos record the
/// earliest position from which a terminator was searched for and not found.
/// The scan only moves forward, so later searches answer without rescanning.
struct EscapeScanner<'a> {
    chars: &'a [char],
    osc_absent_from: usize,
    /// When false, only escape sequences are removed; other characters pass.
    map_controls: bool,
    st_absent_from: usize,
}

impl EscapeScanner<'_> {
    fn run(&mut self, out: &mut String) {
        let n = self.chars.len();
        let mut i = 0;
        while i < n {
            let ch = self.chars[i];
            i = match ch {
                '\u{1b}' => self.seven_bit(i),
                '\u{9b}' => self.csi_body(i + 1).unwrap_or(i + 1),
                '\u{9d}' => self.osc_body(i + 1).unwrap_or(i + 1),
                '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
                    self.string_body(i + 1).unwrap_or(i + 1)
                }
                _ if self.map_controls && is_bidi_control(ch) => {
                    out.push('\u{FFFD}');
                    i + 1
                }
                _ if self.map_controls && ch.is_control() => {
                    out.push(' ');
                    i + 1
                }
                _ => {
                    out.push(ch);
                    i + 1
                }
            };
        }
    }

    /// Handles an ESC at `i` and returns the index to resume from. An
    /// unterminated sequence drops only its introducer.
    fn seven_bit(&mut self, i: usize) -> usize {
        match self.chars.get(i + 1).copied() {
            Some('[') => self.csi_body(i + 2).unwrap_or(i + 2),
            Some(']') => self.osc_body(i + 2).unwrap_or(i + 2),
            Some('P' | 'X' | '^' | '_') => self.string_body(i + 2).unwrap_or(i + 2),
            Some(c) if ('\u{20}'..='\u{2f}').contains(&c) => {
                // nF escape: intermediates followed by one final byte.
                let mut j = i + 1;
                while j < self.chars.len() && ('\u{20}'..='\u{2f}').contains(&self.chars[j]) {
                    j += 1;
                }
                match self.chars.get(j) {
                    Some(&f) if ('\u{30}'..='\u{7e}').contains(&f) => j + 1,
                    _ => i + 1,
                }
            }
            Some(c) if ('\u{30}'..='\u{7e}').contains(&c) => i + 2,
            // Lone or malformed ESC: drop only the introducer.
            _ => i + 1,
        }
    }

    /// CSI parameters and intermediates, then a final byte. Returns the index
    /// after the sequence, or None when it is malformed or unterminated.
    fn csi_body(&self, start: usize) -> Option<usize> {
        let mut j = start;
        while j < self.chars.len() {
            let c = self.chars[j];
            if ('\u{40}'..='\u{7e}').contains(&c) {
                return Some(j + 1);
            }
            if !('\u{20}'..='\u{3f}').contains(&c) {
                return None;
            }
            j += 1;
        }
        None
    }

    /// OSC body, ended by BEL or ST.
    fn osc_body(&mut self, start: usize) -> Option<usize> {
        if start >= self.osc_absent_from {
            return None;
        }
        let found = self.find_terminator(start, true);
        if found.is_none() {
            self.osc_absent_from = self.osc_absent_from.min(start);
        }
        found
    }

    /// DCS, APC, PM and SOS bodies, ended by ST only.
    fn string_body(&mut self, start: usize) -> Option<usize> {
        if start >= self.st_absent_from {
            return None;
        }
        let found = self.find_terminator(start, false);
        if found.is_none() {
            self.st_absent_from = self.st_absent_from.min(start);
        }
        found
    }

    fn find_terminator(&self, start: usize, bel: bool) -> Option<usize> {
        let mut j = start;
        while j < self.chars.len() {
            match self.chars[j] {
                '\u{07}' if bel => return Some(j + 1),
                '\u{9c}' => return Some(j + 1),
                '\u{1b}' if self.chars.get(j + 1) == Some(&'\\') => return Some(j + 2),
                _ => {}
            }
            j += 1;
        }
        None
    }
}

/// `text` sanitised and cut to `max_bytes`, ending in `…` when cut.
pub(crate) fn truncate_inline(text: &str, max_bytes: usize) -> String {
    let clean = sanitize_text(text);
    if clean.len() <= max_bytes {
        return clean;
    }
    if max_bytes == 0 {
        return String::new();
    }
    let mut end = max_bytes.saturating_sub('…'.len_utf8());
    while end > 0 && !clean.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = clean[..end].to_string();
    bounded.push('…');
    bounded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_controls_but_keeps_combining_and_emoji_joiner() {
        let clean = sanitize_text("\x1b[31mred\x07\n\tok\u{0301}👩\u{200d}💻\u{009b}2J");
        assert!(!clean.chars().any(char::is_control));
        assert!(clean.contains('\u{0301}'));
        assert!(clean.contains('\u{200d}'));
        assert!(clean.contains("red"));
    }
}
