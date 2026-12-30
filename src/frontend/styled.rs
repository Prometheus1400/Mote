//! Semantic terminal styling (Phase 8A foundation).
//!
//! Content carries semantic [`Token`]s and text attributes; a [`Palette`]
//! resolves them to concrete colors at the Rust sink boundary. No ANSI
//! escape sequences are stored in semantic values, and plain strings
//! remain accepted through compatibility projections. Layout primitives
//! here own wrapping, clipping, alignment, padding, separators and basic
//! borders so committed content and live frames share one
//! geometry.

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::link::Link;

/// Initial semantic tokens (theme selection is Phase 8B's job).
pub mod tokens {
    pub const TEXT_PRIMARY: &str = "text.primary";
    pub const TEXT_SECONDARY: &str = "text.secondary";
    pub const TEXT_MUTED: &str = "text.muted";
    pub const ACCENT: &str = "accent";
    pub const SUCCESS: &str = "success";
    pub const WARNING: &str = "warning";
    pub const ERROR: &str = "error";
    pub const COMPOSER_BORDER: &str = "composer.border";
    pub const COMPOSER_PROMPT: &str = "composer.prompt";
    pub const COMPOSER_PLACEHOLDER: &str = "composer.placeholder";
    pub const MESSAGE_USER: &str = "message.user";
    pub const MESSAGE_ASSISTANT: &str = "message.assistant";
    pub const MESSAGE_THINKING: &str = "message.thinking";
    pub const TOOL_NAME: &str = "tool.name";
    pub const TOOL_ARGUMENT: &str = "tool.argument";
    pub const TOOL_RUNNING: &str = "tool.running";
    pub const TOOL_SUCCESS: &str = "tool.success";
    pub const TOOL_ERROR: &str = "tool.error";
    pub const TOOL_READ: &str = "tool.read";
    pub const TOOL_SHELL: &str = "tool.shell";
    pub const TOOL_EDIT: &str = "tool.edit";
    pub const TOOL_WRITE: &str = "tool.write";
    pub const TOOL_CODEMODE: &str = "tool.codemode";
    pub const DIFF_ADDED: &str = "diff.added";
    pub const DIFF_REMOVED: &str = "diff.removed";
    pub const DIFF_ADDED_BACKGROUND: &str = "diff.addedBackground";
    pub const DIFF_REMOVED_BACKGROUND: &str = "diff.removedBackground";
    pub const DIFF_ADDED_EMPHASIS: &str = "diff.addedEmphasis";
    pub const DIFF_REMOVED_EMPHASIS: &str = "diff.removedEmphasis";
    pub const MARKDOWN_HEADING: &str = "markdown.heading";
    pub const MARKDOWN_LINK: &str = "markdown.link";
    pub const MARKDOWN_CODE: &str = "markdown.code";
    pub const MARKDOWN_INLINE_CODE: &str = "markdown.inlineCode";
    pub const SYNTAX_KEYWORD: &str = "syntax.keyword";
    pub const SYNTAX_STRING: &str = "syntax.string";
    pub const SYNTAX_COMMENT: &str = "syntax.comment";
    pub const SYNTAX_FUNCTION: &str = "syntax.function";
    pub const SYNTAX_TYPE: &str = "syntax.type";
}

/// A semantic role token. Unknown/custom tokens are preserved for themes
/// and resolve through the active palette; they never contain terminal
/// control sequences of their own.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Token(String);

impl Token {
    pub fn new(token: impl Into<String>) -> Token {
        Token(token.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for Token {
    fn default() -> Token {
        Token::new(tokens::TEXT_PRIMARY)
    }
}

impl From<&str> for Token {
    fn from(value: &str) -> Token {
        Token::new(value)
    }
}

impl From<String> for Token {
    fn from(value: String) -> Token {
        Token::new(value)
    }
}

impl fmt::Display for Token {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The terminal cursor's shape on a cell marked as the caret. The writer shows
/// the cursor there between frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Caret {
    /// The user's own shape.
    #[default]
    Default,
    /// A steady block.
    Block,
    /// A blinking bar.
    Bar,
}

/// Text attributes independent of color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Attributes {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    /// Swap foreground and background. Only Rust sets it.
    pub reverse: bool,
    /// Where the cursor is. It does not change how the cell looks. Only Rust
    /// sets it: serde and the Lua parsers never do, so no text or plugin can.
    #[serde(skip)]
    pub caret: Option<Caret>,
}

impl Attributes {
    pub const NONE: Attributes = Attributes {
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        reverse: false,
        caret: None,
    };

    pub const fn bold() -> Attributes {
        Attributes {
            bold: true,
            ..Attributes::NONE
        }
    }

    pub const fn dim() -> Attributes {
        Attributes {
            dim: true,
            ..Attributes::NONE
        }
    }

    pub const fn italic() -> Attributes {
        Attributes {
            italic: true,
            ..Attributes::NONE
        }
    }

    pub const fn underline() -> Attributes {
        Attributes {
            underline: true,
            ..Attributes::NONE
        }
    }

    pub const fn reverse() -> Attributes {
        Attributes {
            reverse: true,
            ..Attributes::NONE
        }
    }

    pub const fn caret(caret: Caret) -> Attributes {
        Attributes {
            caret: Some(caret),
            ..Attributes::NONE
        }
    }

    pub const fn merge(self, other: Attributes) -> Attributes {
        Attributes {
            bold: self.bold || other.bold,
            dim: self.dim || other.dim,
            italic: self.italic || other.italic,
            underline: self.underline || other.underline,
            reverse: self.reverse || other.reverse,
            caret: match self.caret {
                Some(caret) => Some(caret),
                None => other.caret,
            },
        }
    }
}

/// A terminal color resolved by a theme/palette.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Color {
    /// Terminal default (reset to the user's configured color).
    #[default]
    Default,
    /// 256-color palette index.
    Indexed(u8),
    /// 24-bit truecolor.
    Rgb(u8, u8, u8),
}

/// Concrete presentation after palette resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ResolvedStyle {
    pub foreground: Color,
    pub background: Color,
    pub attributes: Attributes,
}

/// Narrow theme boundary: semantic tokens resolve to concrete styles at
/// the sink. Phase 8B implements this over user themes; 8A supplies
/// [`DefaultPalette`] (terminal defaults, no attributes).
pub trait Palette: Send + Sync {
    fn resolve(&self, token: &Token) -> ResolvedStyle;
}

/// Neutral palette: every token uses the terminal's default colors.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultPalette;

impl Palette for DefaultPalette {
    fn resolve(&self, token: &Token) -> ResolvedStyle {
        ResolvedStyle {
            attributes: if token.as_str() == tokens::MESSAGE_THINKING {
                Attributes::dim()
            } else {
                Attributes::default()
            },
            ..ResolvedStyle::default()
        }
    }
}

/// Horizontal alignment within the line's content box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
}

/// Line/block padding in cells. Line layout uses `left`/`right`; blocks
/// additionally apply `top`/`bottom`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Padding {
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
    pub left: usize,
}

impl Padding {
    pub const fn new(top: usize, right: usize, bottom: usize, left: usize) -> Padding {
        Padding {
            top,
            right,
            bottom,
            left,
        }
    }

    pub const fn horizontal(left: usize, right: usize) -> Padding {
        Padding {
            top: 0,
            right,
            bottom: 0,
            left,
        }
    }
}

/// One styled text run. `text` is plain text (no ANSI); controls are
/// sanitized before reaching a terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Span {
    pub text: String,
    pub token: Token,
    pub attributes: Attributes,
    /// Optional background semantic token (e.g. `diff.addedBackground`).
    pub background: Option<Token>,
    /// Where the text leads when the terminal opens it.
    pub url: Option<Link>,
}

impl Default for Span {
    fn default() -> Span {
        Span::new(String::new(), Token::default())
    }
}

impl Span {
    pub fn new(text: impl Into<String>, token: Token) -> Span {
        Span {
            text: text.into(),
            token,
            attributes: Attributes::NONE,
            background: None,
            url: None,
        }
    }

    pub fn plain(text: impl Into<String>) -> Span {
        Span::new(text, Token::default())
    }

    pub fn with_attributes(mut self, attributes: Attributes) -> Span {
        self.attributes = attributes;
        self
    }

    pub fn with_background(mut self, token: impl Into<Token>) -> Span {
        self.background = Some(token.into());
        self
    }

    pub fn with_url(mut self, url: Link) -> Span {
        self.url = Some(url);
        self
    }
}

/// One logical display line composed of styled spans.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StyledLine {
    pub spans: Vec<Span>,
    pub alignment: Alignment,
    pub padding: Padding,
    /// Optional background token filling padding and alignment gaps.
    pub background: Option<Token>,
}

impl StyledLine {
    pub fn new(spans: Vec<Span>) -> StyledLine {
        StyledLine {
            spans,
            ..StyledLine::default()
        }
    }

    pub fn plain(text: impl Into<String>) -> StyledLine {
        StyledLine::new(vec![Span::plain(text)])
    }

    pub fn from_spans(spans: impl IntoIterator<Item = Span>) -> StyledLine {
        StyledLine::new(spans.into_iter().collect())
    }

    pub fn with_alignment(mut self, alignment: Alignment) -> StyledLine {
        self.alignment = alignment;
        self
    }

    pub fn with_padding(mut self, padding: Padding) -> StyledLine {
        self.padding = padding;
        self
    }

    pub fn with_background(mut self, token: impl Into<Token>) -> StyledLine {
        self.background = Some(token.into());
        self
    }

    /// Plain compatibility projection (sanitized span text without
    /// terminal layout). Sinks still perform real layout for styled
    /// output.
    pub fn plain_text(&self) -> String {
        let mut text = String::new();
        for span in &self.spans {
            text.push_str(&sanitize_cow(&span.text));
        }
        text
    }
}

/// Horizontal separator glyph + semantic token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub token: Token,
    pub glyph: char,
}

impl Default for Rule {
    fn default() -> Rule {
        Rule {
            token: Token::new(tokens::TEXT_MUTED),
            glyph: '─',
        }
    }
}

impl Rule {
    pub fn new(token: impl Into<Token>, glyph: char) -> Rule {
        Rule {
            token: token.into(),
            glyph,
        }
    }
}

/// Basic border shapes for [`StyledBlock`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorderKind {
    #[default]
    Single,
    Double,
    Rounded,
    Ascii,
}

/// Border shape + semantic token.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Border {
    pub kind: BorderKind,
    pub token: Token,
}

/// A stacked block with padding, a basic border and optional horizontal
/// separators between content lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StyledBlock {
    pub lines: Vec<StyledLine>,
    pub padding: Padding,
    pub border: Option<Border>,
    pub separator: Option<Rule>,
}

impl StyledBlock {
    /// Lay out content and decorations to `width` cells, wrapping each
    /// styled line while preserving span styles.
    pub fn layout(&self, width: usize) -> Vec<StyledLine> {
        let width = width.max(1);
        let has_border = self.border.is_some() && width >= 2;
        let frame_width = if has_border { 2 } else { 0 };
        let inner_width = width.saturating_sub(frame_width);
        let border_token = self
            .border
            .as_ref()
            .map(|border| border.token.clone())
            .unwrap_or_default();
        let (tl, tr, bl, br, horizontal, vertical) = match self
            .border
            .as_ref()
            .map(|border| border.kind)
            .unwrap_or_default()
        {
            BorderKind::Single => ('┌', '┐', '└', '┘', '─', '│'),
            BorderKind::Double => ('╔', '╗', '╚', '╝', '═', '║'),
            BorderKind::Rounded => ('╭', '╮', '╰', '╯', '─', '│'),
            BorderKind::Ascii => ('+', '+', '+', '+', '-', '|'),
        };
        let border_row = |left: char, middle: char, right: char| {
            let mut glyphs = String::new();
            if width == 1 {
                glyphs.push(middle);
            } else {
                glyphs.push(left);
                glyphs.extend(std::iter::repeat_n(middle, width - 2));
                glyphs.push(right);
            }
            StyledLine::new(vec![Span::new(glyphs, border_token.clone())])
        };
        let pad_left = self.padding.left.min(inner_width);
        let pad_right = self.padding.right.min(inner_width.saturating_sub(pad_left));
        let content_width = inner_width.saturating_sub(pad_left + pad_right);
        let blank_row = || {
            let mut spans = Vec::new();
            if has_border {
                spans.push(Span::new(vertical.to_string(), border_token.clone()));
                if inner_width > 0 {
                    spans.push(Span::new(" ".repeat(inner_width), Token::default()));
                }
                spans.push(Span::new(vertical.to_string(), border_token.clone()));
            } else {
                spans.push(Span::new(" ".repeat(width), Token::default()));
            }
            StyledLine::new(spans)
        };
        let mut out = Vec::new();
        if has_border {
            out.push(border_row(tl, horizontal, tr));
        }
        for _ in 0..self.padding.top {
            out.push(blank_row());
        }
        let content_lines: Vec<StyledLine> = if content_width == 0 {
            self.lines.iter().map(|_| StyledLine::plain("")).collect()
        } else {
            self.lines
                .iter()
                .flat_map(|line| wrap_styled_line(line, content_width))
                .collect()
        };
        let last = content_lines.len().saturating_sub(1);
        let make_row = |content_glyphs: Vec<StyledGlyph>, background: Option<Token>| {
            let mut spans = Vec::new();
            if has_border {
                spans.push(Span::new(vertical.to_string(), border_token.clone()));
            }
            if pad_left > 0 {
                spans.push(Span::new(" ".repeat(pad_left), Token::default()));
            }
            spans.extend(glyphs_to_spans(&content_glyphs));
            if pad_right > 0 {
                spans.push(Span::new(" ".repeat(pad_right), Token::default()));
            }
            if has_border {
                spans.push(Span::new(vertical.to_string(), border_token.clone()));
            }
            StyledLine {
                spans,
                alignment: Alignment::Left,
                padding: Padding::default(),
                background,
            }
        };
        for (index, line) in content_lines.into_iter().enumerate() {
            let fitted = if content_width > 0 {
                fit_glyphs(&line, content_width)
            } else {
                Vec::new()
            };
            out.push(make_row(fitted, line.background.clone()));
            if let (Some(rule), true) = (&self.separator, index < last) {
                let fitted = if content_width > 0 {
                    fit_glyphs(&rule_line(rule, content_width), content_width)
                } else {
                    Vec::new()
                };
                out.push(make_row(fitted, None));
            }
        }
        for _ in 0..self.padding.bottom {
            out.push(blank_row());
        }
        if has_border {
            out.push(border_row(bl, horizontal, br));
        }
        out
    }
}

/// Fit a line's sanitized glyphs into exactly `width` cells, preserving
/// tokens/attributes/backgrounds, alignment and line padding.
fn fit_glyphs(line: &StyledLine, width: usize) -> Vec<StyledGlyph> {
    let width = width.max(1);
    let blank = || StyledGlyph {
        text: " ".to_string(),
        width: 1,
        style: GlyphStyle {
            token: Token::default(),
            attributes: Attributes::NONE,
            background: line.background.clone(),
            url: None,
        },
    };
    let mut slots: Vec<Option<StyledGlyph>> = (0..width).map(|_| Some(blank())).collect();
    let left = line.padding.left.min(width);
    let right = line.padding.right.min(width - left);
    let content_width = width - left - right;
    if content_width == 0 {
        return slots.into_iter().flatten().collect();
    }
    let glyphs = flattened_glyphs(line);
    let mut kept = Vec::new();
    let mut used = 0usize;
    for glyph in glyphs {
        if used + glyph.width > content_width {
            break;
        }
        used += glyph.width;
        kept.push(glyph);
    }
    let offset = left
        + match line.alignment {
            Alignment::Left => 0,
            Alignment::Center => content_width.saturating_sub(used) / 2,
            Alignment::Right => content_width.saturating_sub(used),
        };
    let mut column = offset;
    for glyph in kept {
        let glyph_width = glyph.width.max(1);
        if column + glyph_width > left + content_width {
            break;
        }
        let mut glyph = glyph;
        glyph.width = glyph_width;
        if let Some(slot) = slots.get_mut(column) {
            *slot = Some(glyph);
        }
        for extra in 1..glyph_width {
            if let Some(slot) = slots.get_mut(column + extra) {
                *slot = None;
            }
        }
        column += glyph_width;
    }
    slots.into_iter().flatten().collect()
}

/// The text of `lines` with `‸` before the cell that holds the caret, so that a
/// test asserts on both.
#[cfg(test)]
pub(crate) fn plain_with_caret(lines: &[StyledLine]) -> Vec<String> {
    let marked = |line: &StyledLine| {
        let mut line = line.clone();
        let caret = |span: &Span| span.attributes.caret.is_some();
        if let Some(at) = line.spans.iter().position(caret) {
            line.spans.insert(at, Span::plain("‸"));
        }
        line.plain_text()
    };
    lines.iter().map(marked).collect()
}

/// Make the last character of the last line a blank cell that holds the caret.
/// A prompt is wrapped with a character there, so that the caret has a row.
pub(crate) fn mark_trailing_caret(lines: &mut [StyledLine]) {
    let Some(spans) = lines.last_mut().map(|line| &mut line.spans) else {
        return;
    };
    let Some(last) = spans.last_mut() else {
        return;
    };
    if last.text.pop().is_some() {
        let caret =
            Span::new(" ", last.token.clone()).with_attributes(Attributes::caret(Caret::Default));
        spans.push(caret);
    }
}

/// A full-width horizontal rule line.
pub fn rule_line(rule: &Rule, width: usize) -> StyledLine {
    let glyph = if rule.glyph.is_control() {
        '─'
    } else {
        rule.glyph
    };
    let glyph_width = display_width(&glyph.to_string()).max(1);
    let repeats = (width.max(1) / glyph_width).max(1);
    StyledLine::new(vec![Span::new(
        glyph.to_string().repeat(repeats),
        rule.token.clone(),
    )])
}

/// Terminal cells produced by resolving and laying out one styled line.
/// One entry per column; a wide grapheme's continuation cell has an
/// empty `symbol`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypedCell {
    pub symbol: String,
    pub style: ResolvedStyle,
    pub link: Option<Link>,
}

pub struct TypedLine {
    pub cells: Vec<TypedCell>,
}

impl TypedLine {
    pub fn new(cells: Vec<TypedCell>) -> TypedLine {
        TypedLine { cells }
    }

    pub fn text(&self) -> String {
        self.cells.iter().map(|cell| cell.symbol.as_str()).collect()
    }
}

impl From<Vec<TypedCell>> for TypedLine {
    fn from(cells: Vec<TypedCell>) -> TypedLine {
        TypedLine { cells }
    }
}

impl IntoIterator for TypedLine {
    type Item = TypedCell;
    type IntoIter = std::vec::IntoIter<TypedCell>;

    fn into_iter(self) -> Self::IntoIter {
        self.cells.into_iter()
    }
}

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

/// Width in terminal columns of `text` (plain, unsanitized input has the
/// same width as its sanitized projection for ordinary text).
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(sanitize_cow(text).as_ref())
}

/// Project plain strings to default-token styled lines (compatibility
/// seam for legacy callers/extensions).
pub fn from_plain_lines(lines: &[String]) -> Vec<StyledLine> {
    lines
        .iter()
        .map(|line| StyledLine::plain(line.clone()))
        .collect()
}

/// Project styled lines to sanitized plain text for legacy sinks/tests.
pub fn to_plain_lines(lines: &[StyledLine]) -> Vec<String> {
    lines.iter().map(StyledLine::plain_text).collect()
}

/// Return styled lines with every span's terminal controls replaced by
/// spaces. Used at capture boundaries so non-terminal sinks are safe too.
pub fn sanitize_styled_lines(lines: &[StyledLine]) -> Vec<StyledLine> {
    lines
        .iter()
        .map(|line| StyledLine {
            spans: line
                .spans
                .iter()
                .map(|span| Span {
                    text: sanitize_text(&span.text),
                    ..span.clone()
                })
                .collect(),
            ..line.clone()
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GlyphStyle {
    token: Token,
    attributes: Attributes,
    background: Option<Token>,
    url: Option<Link>,
}

#[derive(Clone, Debug)]
struct StyledGlyph {
    text: String,
    width: usize,
    style: GlyphStyle,
}

fn flattened_glyphs(line: &StyledLine) -> Vec<StyledGlyph> {
    // Concatenate sanitized span text, remembering the style of each
    // char's span. Grapheme segmentation runs over the concatenation so
    // combining marks / emoji sequences split across span boundaries
    // stay whole; the first char's style owns the grapheme.
    let mut combined = String::new();
    let mut char_styles: Vec<GlyphStyle> = Vec::new();
    for span in &line.spans {
        let clean = sanitize_cow(&span.text);
        for ch in clean.chars() {
            combined.push(ch);
            char_styles.push(GlyphStyle {
                token: span.token.clone(),
                attributes: span.attributes,
                background: span.background.clone(),
                url: span.url.clone(),
            });
        }
    }
    let mut glyphs = Vec::new();
    let mut char_index = 0usize;
    for grapheme in combined.graphemes(true) {
        let char_count = grapheme.chars().count();
        let style = char_styles
            .get(char_index)
            .cloned()
            .unwrap_or_else(|| GlyphStyle {
                token: Token::default(),
                attributes: Attributes::NONE,
                background: None,
                url: None,
            });
        char_index += char_count;
        glyphs.push(StyledGlyph {
            text: grapheme.to_string(),
            width: UnicodeWidthStr::width(grapheme),
            style,
        });
    }
    glyphs
}

fn glyphs_to_spans(glyphs: &[StyledGlyph]) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for glyph in glyphs {
        match spans.last_mut() {
            Some(last)
                if last.token == glyph.style.token
                    && last.attributes == glyph.style.attributes
                    && last.background == glyph.style.background
                    && last.url == glyph.style.url =>
            {
                last.text.push_str(&glyph.text);
            }
            _ => spans.push(Span {
                text: glyph.text.clone(),
                token: glyph.style.token.clone(),
                attributes: glyph.style.attributes,
                background: glyph.style.background.clone(),
                url: glyph.style.url.clone(),
            }),
        }
    }
    spans
}

// Wrapping heuristics adapted from OpenAI Codex commit
// 16dc7ef1e1e334790a685683969d64c4190d66e7 (see
// third_party/codex/LICENSE and third_party/codex/NOTICE):
// `codex-rs/tui/src/bottom_pane/textarea/wrapping.rs` (breakable/hangable
// whitespace, preserved indentation and trailing spaces) and
// `codex-rs/tui/src/wrapping.rs` (URL recognition and word-boundary
// wrapping). Modified for Mote's owned span/glyph model: no textwrap or url
// dependency, styles stay attached to graphemes across span boundaries, and
// overlong tokens hard-break only when they cannot fit an entire row.
fn is_breakable_space(ch: char) -> bool {
    ch.is_whitespace() && !matches!(ch, '\u{a0}' | '\u{2007}' | '\u{202f}')
}

fn is_hangable_space(ch: char) -> bool {
    is_breakable_space(ch)
        && !matches!(
            ch,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
}

fn glyph_is_breakable_space(glyph: &StyledGlyph) -> bool {
    !glyph.text.is_empty() && glyph.text.chars().all(is_breakable_space)
}

fn glyph_is_hangable_space(glyph: &StyledGlyph) -> bool {
    !glyph.text.is_empty() && glyph.text.chars().all(is_hangable_space)
}

fn glyph_ends_soft_word_break(glyph: &StyledGlyph) -> bool {
    glyph
        .text
        .chars()
        .next_back()
        .is_some_and(|ch| matches!(ch, '-' | '/' | '\u{2014}'))
}

fn trim_url_token(token: &str) -> &str {
    token.trim_matches(|ch: char| {
        matches!(
            ch,
            '(' | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | ','
                | '.'
                | ';'
                | ':'
                | '!'
                | '\''
                | '"'
        )
    })
}

fn has_valid_scheme_prefix(token: &str) -> bool {
    let Some((scheme, rest)) = token.split_once("://") else {
        return false;
    };
    if scheme.is_empty() || rest.is_empty() {
        return false;
    }
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

fn split_host_port_and_trailer(token: &str) -> (&str, bool) {
    if let Some(index) = token.find(['/', '?', '#']) {
        (&token[..index], true)
    } else {
        (token, false)
    }
}

fn split_host_and_port(host_port: &str) -> (&str, Option<&str>) {
    if host_port.starts_with('[') {
        return (host_port, None);
    }
    if let Some((host, port)) = host_port.rsplit_once(':')
        && !host.is_empty()
        && !port.is_empty()
        && port.chars().all(|ch| ch.is_ascii_digit())
    {
        return (host, Some(port));
    }
    (host_port, None)
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.len() <= 5
        && port.chars().all(|ch| ch.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

fn is_ipv4(host: &str) -> bool {
    let mut count = 0usize;
    for part in host.split('.') {
        count += 1;
        if part.is_empty() || part.parse::<u8>().is_err() {
            return false;
        }
    }
    count == 4
}

fn is_tld(label: &str) -> bool {
    (2..=63).contains(&label.len()) && label.chars().all(|ch| ch.is_ascii_alphabetic())
}

fn is_domain_label(label: &str) -> bool {
    if label.is_empty() || label.len() > 63 {
        return false;
    }
    let mut chars = label.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let Some(last) = label.chars().next_back() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && last.is_ascii_alphanumeric()
        && label
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
}

fn is_domain_name(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if !host.contains('.') {
        return false;
    }
    let mut labels = host.split('.');
    let Some(tld) = labels.next_back() else {
        return false;
    };
    is_tld(tld) && labels.all(is_domain_label)
}

fn is_bare_url_like(token: &str) -> bool {
    let (host_port, has_trailer) = split_host_port_and_trailer(token);
    if host_port.is_empty() {
        return false;
    }
    if !has_trailer && !host_port.to_ascii_lowercase().starts_with("www.") {
        return false;
    }
    let (host, port) = split_host_and_port(host_port);
    if host.is_empty() || port.is_some_and(|port| !is_valid_port(port)) {
        return false;
    }
    host.eq_ignore_ascii_case("localhost") || is_ipv4(host) || is_domain_name(host)
}

fn is_url_like_token(raw_token: &str) -> bool {
    let token = trim_url_token(raw_token);
    !token.is_empty() && (has_valid_scheme_prefix(token) || is_bare_url_like(token))
}

struct WrapBuffer {
    rows: Vec<Vec<StyledGlyph>>,
    current: Vec<StyledGlyph>,
    current_width: usize,
    line_limit: usize,
    has_text: bool,
}

fn flush_wrap_row(buffer: &mut WrapBuffer) {
    if !buffer.current.is_empty() {
        buffer.rows.push(std::mem::take(&mut buffer.current));
    }
    buffer.current_width = 0;
    buffer.has_text = false;
}

fn place_wrap_segment(
    glyphs: &[StyledGlyph],
    buffer: &mut WrapBuffer,
    start: usize,
    end: usize,
    segment_width: usize,
) {
    if segment_width <= buffer.line_limit {
        if !buffer.current.is_empty() && buffer.current_width + segment_width > buffer.line_limit {
            flush_wrap_row(buffer);
        }
        buffer.current.extend_from_slice(&glyphs[start..end]);
        buffer.current_width += segment_width;
        buffer.has_text = true;
        return;
    }

    // Overlong segment: start a fresh row after existing text, but let a
    // leading indentation run fill its remaining columns first.
    if !buffer.current.is_empty() && buffer.has_text {
        flush_wrap_row(buffer);
    }
    for glyph in &glyphs[start..end] {
        if !buffer.current.is_empty() && buffer.current_width + glyph.width > buffer.line_limit {
            flush_wrap_row(buffer);
        }
        buffer.current.push(glyph.clone());
        buffer.current_width += glyph.width;
        buffer.has_text = true;
    }
}

fn place_overlong_word(glyphs: &[StyledGlyph], start: usize, end: usize, buffer: &mut WrapBuffer) {
    if !buffer.current.is_empty() && buffer.has_text {
        flush_wrap_row(buffer);
    }
    let mut position = start;
    while position < end {
        if buffer.current_width >= buffer.line_limit {
            flush_wrap_row(buffer);
        }
        let mut fit_end = position;
        let mut fit_width = 0usize;
        let mut last_soft: Option<(usize, usize)> = None;
        while fit_end < end {
            let glyph_width = glyphs[fit_end].width;
            let used = buffer.current_width + fit_width;
            if used > 0 && used + glyph_width > buffer.line_limit {
                break;
            }
            fit_width += glyph_width;
            fit_end += 1;
            if glyph_ends_soft_word_break(&glyphs[fit_end - 1]) {
                last_soft = Some((fit_end, fit_width));
            }
            if buffer.current_width + fit_width >= buffer.line_limit {
                break;
            }
        }
        if fit_end == position {
            flush_wrap_row(buffer);
            continue;
        }
        let at_end = fit_end == end;
        let break_at = if at_end {
            end
        } else {
            match last_soft {
                Some((soft_end, soft_width))
                    if buffer.current_width + soft_width >= buffer.line_limit / 2 =>
                {
                    soft_end
                }
                _ => fit_end,
            }
        };
        let break_width = if break_at == fit_end {
            fit_width
        } else {
            glyphs[position..break_at]
                .iter()
                .map(|glyph| glyph.width)
                .sum()
        };
        buffer
            .current
            .extend_from_slice(&glyphs[position..break_at]);
        buffer.current_width += break_width;
        buffer.has_text = true;
        position = break_at;
        if position < end {
            flush_wrap_row(buffer);
        }
    }
}

/// Wrap a styled line to `width` columns, preserving span tokens,
/// attributes, backgrounds, alignment and padding. Horizontal padding is
/// part of `width`, so the wrapped content box is `width - left - right`.
/// Breakable whitespace and indentation stay in the glyph stream (no spaces
/// are synthesized, dropped or restyled); interior breakable spaces may hang
/// past the content edge like the Codex composer wrapper and are clipped by
/// [`layout_styled_line`] at draw time. URLs stay intact when they fit a row;
/// grapheme clusters and wide characters are never split. Traversal is linear
/// in the number of spans and graphemes.
pub fn wrap_styled_line(line: &StyledLine, width: usize) -> Vec<StyledLine> {
    let width = width.max(1);
    let glyphs = flattened_glyphs(line);
    if glyphs.is_empty() {
        return vec![StyledLine {
            spans: Vec::new(),
            alignment: line.alignment,
            padding: line.padding,
            background: line.background.clone(),
        }];
    }

    let horizontal_padding = line.padding.left.saturating_add(line.padding.right);
    let line_limit = width.saturating_sub(horizontal_padding).max(1);
    let content_end = glyphs
        .iter()
        .rposition(|glyph| !glyph_is_hangable_space(glyph))
        .map_or(0, |index| index + 1);

    let mut buffer = WrapBuffer {
        rows: Vec::new(),
        current: Vec::new(),
        current_width: 0,
        line_limit,
        has_text: false,
    };
    let mut index = 0usize;

    while index < glyphs.len() {
        let glyph = &glyphs[index];
        if glyph_is_breakable_space(glyph) {
            let hanging =
                buffer.has_text && glyph_is_hangable_space(glyph) && index + 1 < content_end;
            if !hanging
                && !buffer.current.is_empty()
                && buffer.current_width + glyph.width > line_limit
            {
                flush_wrap_row(&mut buffer);
            }
            buffer.current.push(glyph.clone());
            buffer.current_width += glyph.width;
            index += 1;
            continue;
        }

        let word_start = index;
        let mut word_end = word_start + 1;
        let mut word_width = glyph.width;
        while word_end < glyphs.len() && !glyph_is_breakable_space(&glyphs[word_end]) {
            word_width += glyphs[word_end].width;
            word_end += 1;
        }
        let word_text: String = glyphs[word_start..word_end]
            .iter()
            .map(|glyph| glyph.text.as_str())
            .collect();
        let is_url = is_url_like_token(&word_text);
        if is_url || word_width <= line_limit {
            place_wrap_segment(&glyphs, &mut buffer, word_start, word_end, word_width);
        } else {
            place_overlong_word(&glyphs, word_start, word_end, &mut buffer);
        }
        index = word_end;
    }

    if !buffer.current.is_empty() {
        buffer.rows.push(buffer.current);
    }
    if buffer.rows.is_empty() {
        buffer.rows.push(Vec::new());
    }
    buffer
        .rows
        .into_iter()
        .map(|glyphs| StyledLine {
            spans: glyphs_to_spans(&glyphs),
            alignment: line.alignment,
            padding: line.padding,
            background: line.background.clone(),
        })
        .collect()
}

/// Resolve and lay out one styled line to `width` terminal cells:
/// sanitize, apply padding, align, clip wide graphemes at the boundary,
/// and fill remaining cells with the line background (if any).
pub fn layout_styled_line(line: &StyledLine, width: usize, palette: &dyn Palette) -> TypedLine {
    let width = width.max(1);
    let line_bg = line
        .background
        .as_ref()
        .map(|token| palette.resolve(token).background);
    let fill_style = ResolvedStyle {
        foreground: Color::Default,
        background: line_bg.unwrap_or_default(),
        attributes: Attributes::NONE,
    };
    let mut cells: Vec<TypedCell> = (0..width)
        .map(|_| TypedCell {
            symbol: " ".to_string(),
            style: fill_style,
            link: None,
        })
        .collect();
    let left = line.padding.left.min(width);
    let right = line.padding.right.min(width - left);
    let content_start = left;
    let content_width = width - left - right;
    if content_width == 0 {
        return TypedLine::new(cells);
    }
    let glyphs = flattened_glyphs(line);
    let mut resolved: Vec<(StyledGlyph, ResolvedStyle)> = glyphs
        .into_iter()
        .map(|glyph| {
            let mut style = palette.resolve(&glyph.style.token);
            if let Some((r, g, b)) = super::graphics::color_of(glyph.style.token.as_str()) {
                style.foreground = Color::Rgb(r, g, b);
            }
            style.attributes = style.attributes.merge(glyph.style.attributes);
            if let Some(token) = glyph.style.background.as_ref().or(line.background.as_ref()) {
                style.background = palette.resolve(token).background;
            }
            (glyph, style)
        })
        .collect();
    let mut used = 0usize;
    let mut kept = Vec::new();
    for (glyph, style) in resolved.drain(..) {
        if used + glyph.width > content_width {
            if glyph.width > content_width && kept.is_empty() {
                // A single glyph wider than the content box is clipped
                // rather than partially emitted.
                break;
            }
            break;
        }
        used += glyph.width;
        kept.push((glyph, style));
    }
    let offset = match line.alignment {
        Alignment::Left => 0,
        Alignment::Center => content_width.saturating_sub(used) / 2,
        Alignment::Right => content_width.saturating_sub(used),
    };
    let mut column = content_start + offset;
    for (glyph, style) in kept {
        let w = glyph.width.max(1);
        if column + w > content_start + content_width {
            break;
        }
        if let Some(cell) = cells.get_mut(column) {
            cell.symbol = glyph.text;
            cell.style = style;
            cell.link = glyph.style.url.clone();
        }
        for extra in 1..w {
            if let Some(cell) = cells.get_mut(column + extra) {
                cell.symbol.clear();
                cell.style = style;
                cell.link = glyph.style.url.clone();
            }
        }
        column += w;
    }
    TypedLine::new(cells)
}

/// Layout a frame of styled lines at `width`.
pub fn layout_styled_lines(
    lines: &[StyledLine],
    width: usize,
    palette: &dyn Palette,
) -> Vec<TypedLine> {
    lines
        .iter()
        .map(|line| layout_styled_line(line, width, palette))
        .collect()
}

/// Display width of styled spans, segmented into graphemes across span
/// boundaries after terminal controls are sanitized.
pub fn spans_width(spans: &[Span]) -> usize {
    flattened_glyphs(&StyledLine::new(spans.to_vec()))
        .iter()
        .map(|glyph| glyph.width)
        .sum()
}

/// Sanitize and truncate plain text to at most `max_width` terminal cells.
/// Wide graphemes and combining clusters are never split. With `ellipsis`,
/// an overflowing value reserves one cell for `…`.
pub fn truncate_text(text: &str, max_width: usize, ellipsis: bool) -> String {
    if max_width == 0 {
        return String::new();
    }
    let spans = truncate_spans(&[Span::plain(text)], max_width, ellipsis);
    spans.into_iter().map(|span| span.text).collect()
}

/// Sanitize and clip styled spans to `max_width` cells using grapheme
/// boundaries. The ellipsis inherits the last kept style, or `text.muted`
/// when no glyph fit.
pub fn truncate_spans(spans: &[Span], max_width: usize, ellipsis: bool) -> Vec<Span> {
    if max_width == 0 {
        return Vec::new();
    }
    let glyphs = flattened_glyphs(&StyledLine::new(spans.to_vec()));
    let total: usize = glyphs.iter().map(|glyph| glyph.width).sum();
    if total <= max_width {
        return glyphs_to_spans(&glyphs);
    }
    let (budget, marker) = if ellipsis {
        (max_width - 1, true)
    } else {
        (max_width, false)
    };
    let mut kept = Vec::new();
    let mut used = 0usize;
    for glyph in glyphs {
        if used + glyph.width > budget {
            break;
        }
        used += glyph.width;
        kept.push(glyph);
    }
    if marker {
        let style = kept
            .last()
            .map(|glyph| glyph.style.clone())
            .unwrap_or(GlyphStyle {
                token: Token::new(tokens::TEXT_MUTED),
                attributes: Attributes::NONE,
                background: None,
                url: None,
            });
        kept.push(StyledGlyph {
            text: "…".to_string(),
            width: 1,
            style,
        });
    }
    glyphs_to_spans(&kept)
}

/// Pad styled spans with spaces to `width` cells. Already-wide values are
/// returned unchanged.
pub fn pad_spans(
    spans: &[Span],
    width: usize,
    token: &Token,
    background: Option<&Token>,
) -> Vec<Span> {
    let mut out = spans.to_vec();
    let used = spans_width(spans);
    if used < width {
        let mut fill = Span::new(" ".repeat(width - used), token.clone());
        fill.background = background.cloned();
        out.push(fill);
    }
    out
}

/// Lay out `left` and an optional right-aligned `right` within `width`.
/// When the right side fits with at least `min_left` cells remaining, the
/// left is clipped to make room, padded, and separated by `gap`; otherwise
/// the right is omitted and the left is clipped to the full width.
pub fn fit_spans_right(
    left: &[Span],
    right: Option<&[Span]>,
    width: usize,
    min_left: usize,
    gap: usize,
    fill_token: &Token,
    gap_token: &Token,
) -> Vec<Span> {
    if let Some(right) = right.filter(|spans| !spans.is_empty()) {
        let right_width = spans_width(right);
        if width >= right_width.saturating_add(gap) {
            let room = width - right_width - gap;
            if room >= min_left {
                let mut out = truncate_spans(left, room, true);
                out = pad_spans(&out, room, fill_token, None);
                out.push(Span::new(" ".repeat(gap), gap_token.clone()));
                out.extend(right.iter().cloned());
                return truncate_spans(&out, width, true);
            }
        }
    }
    truncate_spans(left, width, true)
}

/// Visual choices for [`format_diff_rows_styled`]. Defaults match Mote's
/// theme tokens and gutter glyphs; callers can override each from Lua.
#[derive(Clone, Debug)]
pub struct DiffRowStyle {
    pub open_gutter: String,
    pub close_gutter: String,
    pub gutter_token: Token,
    pub context_token: Token,
    pub added_token: Token,
    pub removed_token: Token,
    pub added_background: Option<Token>,
    pub removed_background: Option<Token>,
    pub added_emphasis: Option<Token>,
    pub removed_emphasis: Option<Token>,
    pub number_width: Option<usize>,
}

impl Default for DiffRowStyle {
    fn default() -> Self {
        Self {
            open_gutter: "│ ".to_string(),
            close_gutter: "╰ ".to_string(),
            gutter_token: Token::new(tokens::TEXT_MUTED),
            context_token: Token::new(tokens::TEXT_MUTED),
            added_token: Token::new(tokens::DIFF_ADDED),
            removed_token: Token::new(tokens::DIFF_REMOVED),
            added_background: Some(Token::new(tokens::DIFF_ADDED_BACKGROUND)),
            removed_background: Some(Token::new(tokens::DIFF_REMOVED_BACKGROUND)),
            added_emphasis: Some(Token::new(tokens::DIFF_ADDED_EMPHASIS)),
            removed_emphasis: Some(Token::new(tokens::DIFF_REMOVED_EMPHASIS)),
            number_width: None,
        }
    }
}

/// Input row for the public styled diff-row formatter.
#[derive(Clone, Debug)]
pub struct DiffRowFormat {
    pub number: usize,
    pub sign: char,
    pub spans: Vec<Span>,
    pub changed: Vec<bool>,
}

/// Format diff rows with aligned line numbers, gutters, add/remove
/// backgrounds, and changed-span emphasis. `final_closes` puts the closing
/// gutter on the last row. Tabs expand to `tab_width` spaces before layout.
pub fn format_diff_rows(
    rows: &[DiffRowFormat],
    width: usize,
    final_closes: bool,
    tab_width: usize,
) -> Vec<Vec<Span>> {
    format_diff_rows_styled(
        rows,
        width,
        final_closes,
        tab_width,
        &DiffRowStyle::default(),
    )
}

/// Format diff rows using caller-supplied gutter strings, tokens, backgrounds,
/// emphasis tokens, and minimum line-number width.
pub fn format_diff_rows_styled(
    rows: &[DiffRowFormat],
    width: usize,
    final_closes: bool,
    tab_width: usize,
    style: &DiffRowStyle,
) -> Vec<Vec<Span>> {
    if rows.is_empty() || width == 0 {
        return Vec::new();
    }
    let number_width = style
        .number_width
        .unwrap_or(0)
        .max(
            rows.iter()
                .map(|row| row.number.to_string().len())
                .max()
                .unwrap_or(1),
        )
        .max(1);
    let tabs = " ".repeat(tab_width.min(32));
    let expanded = |span: &Span| Span {
        text: span.text.replace('\t', &tabs),
        ..span.clone()
    };
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let sign = if matches!(row.sign, '+' | '-' | ' ') {
                row.sign
            } else {
                ' '
            };
            let closed = final_closes && index + 1 == rows.len();
            let gutter = Span::new(
                if closed {
                    style.close_gutter.as_str()
                } else {
                    style.open_gutter.as_str()
                },
                style.gutter_token.clone(),
            );
            let pad_number = format!("{:>number_width$}", row.number);
            if sign == ' ' {
                let mut out = vec![
                    gutter,
                    Span::new(pad_number, style.context_token.clone())
                        .with_attributes(Attributes::dim()),
                    Span::new("   ", style.context_token.clone()),
                ];
                out.extend(row.spans.iter().map(&expanded));
                return truncate_spans(&out, width, true);
            }
            let added = sign == '+';
            let fg = if added {
                style.added_token.clone()
            } else {
                style.removed_token.clone()
            };
            let background = if added {
                style.added_background.clone()
            } else {
                style.removed_background.clone()
            };
            let emphasis = if added {
                style.added_emphasis.clone()
            } else {
                style.removed_emphasis.clone()
            };
            let mut out = vec![gutter];
            let mut number = Span::new(pad_number, fg.clone()).with_attributes(Attributes::bold());
            if let Some(background) = &background {
                number.background = Some(background.clone());
            }
            out.push(number);
            let sign_text = sign.to_string();
            for (text, attributes) in [
                (" ", Attributes::NONE),
                (sign_text.as_str(), Attributes::bold()),
                (" ", Attributes::NONE),
            ] {
                let mut cell = Span::new(text, fg.clone()).with_attributes(attributes);
                if let Some(background) = &background {
                    cell.background = Some(background.clone());
                }
                out.push(cell);
            }
            for (span_index, span) in row.spans.iter().enumerate() {
                let mut span = expanded(span);
                if row.changed.get(span_index).copied().unwrap_or(false) {
                    if let Some(emphasis) = &emphasis {
                        span.background = Some(emphasis.clone());
                    } else {
                        span.background = background.clone();
                    }
                } else {
                    span.background = background.clone();
                }
                out.push(span);
            }
            truncate_spans(&out, width, true)
        })
        .collect()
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

    #[test]
    fn clips_graphemes_across_span_boundaries_and_preserves_first_style() {
        let spans = vec![
            Span::new("e", Token::new(tokens::ACCENT)),
            Span::new("\u{0301}界x", Token::new(tokens::ERROR)),
        ];
        assert_eq!(spans_width(&spans), 4);
        let clipped = truncate_spans(&spans, 2, false);
        assert_eq!(
            clipped
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>(),
            "e\u{0301}"
        );
        assert_eq!(clipped[0].token.as_str(), tokens::ACCENT);
    }

    #[test]
    fn empty_diff_rows_and_right_alignment_are_bounded() {
        assert!(format_diff_rows(&[], 20, false, 2).is_empty());
        let fitted = fit_spans_right(
            &[Span::plain("left")],
            Some(&[Span::plain("R")]),
            10,
            4,
            2,
            &Token::new(tokens::TEXT_MUTED),
            &Token::new(tokens::ACCENT),
        );
        assert_eq!(spans_width(&fitted), 10);
        assert_eq!(
            fitted
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>(),
            "left     R"
        );
    }

    #[test]
    fn wraps_multispan_text_preserving_styles() {
        let line = StyledLine::new(vec![
            Span::new("hello ", Token::new(tokens::MESSAGE_USER)),
            Span::new("world!", Token::new(tokens::ACCENT)),
        ]);
        let wrapped = wrap_styled_line(&line, 7);
        let plain: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(plain, vec!["hello ", "world!"]);
        assert_eq!(wrapped[0].spans[0].token.as_str(), tokens::MESSAGE_USER);
        assert_eq!(wrapped[1].spans[0].token.as_str(), tokens::ACCENT);
    }

    #[test]
    fn preserves_indentation_repeated_spaces_and_space_styles() {
        let indent_style = Attributes::bold();
        let line = StyledLine::new(vec![
            Span::new("    ", Token::new(tokens::ACCENT))
                .with_attributes(indent_style)
                .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND)),
            Span::new("a", Token::new(tokens::TEXT_PRIMARY)),
        ]);
        let wrapped = wrap_styled_line(&line, 4);
        let plain: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(plain, vec!["    ", "a"]);
        assert_eq!(wrapped[0].spans, line.spans[..1].to_vec());
        assert_eq!(wrapped[1].spans[0].token.as_str(), tokens::TEXT_PRIMARY);

        let trailing_space_style = Attributes::italic();
        let trailing = StyledLine::new(vec![
            Span::new("abad", Token::new(tokens::TEXT_PRIMARY)),
            Span::new("  ", Token::new(tokens::TEXT_MUTED)).with_attributes(trailing_space_style),
        ]);
        let wrapped = wrap_styled_line(&trailing, 4);
        let plain: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(plain, vec!["abad", "  "]);
        assert_eq!(wrapped[1].spans[0].token.as_str(), tokens::TEXT_MUTED);
        assert_eq!(wrapped[1].spans[0].attributes, trailing_space_style);
    }

    #[test]
    fn hangs_interior_breakable_spaces_but_not_nonbreaking_spaces() {
        let line = StyledLine::new(vec![Span::new(
            "abad\u{2003}abcde",
            Token::new(tokens::TEXT_PRIMARY),
        )]);
        let wrapped = wrap_styled_line(&line, 4);
        let plain: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(plain, vec!["abad\u{2003}", "abcd", "e"]);

        let narrow = StyledLine::new(vec![Span::new(
            "abcd\u{a0}x y",
            Token::new(tokens::TEXT_PRIMARY),
        )]);
        let wrapped = wrap_styled_line(&narrow, 4);
        let plain: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(plain, vec!["abcd", "\u{a0}x y"]);
    }

    #[test]
    fn keeps_urls_intact_and_breaks_after_soft_word_boundaries() {
        let url = "https://example.com/path";
        let line = StyledLine::new(vec![
            Span::new("see ", Token::new(tokens::TEXT_PRIMARY)),
            Span::new(url, Token::new(tokens::ACCENT)).with_attributes(Attributes::bold()),
            Span::new(
                " and keep strikethrough intact while wrapping prose",
                Token::new(tokens::TEXT_SECONDARY),
            ),
        ]);
        let wrapped = wrap_styled_line(&line, 36);
        let rows: Vec<String> = wrapped
            .iter()
            .map(|row| row.plain_text().trim_end_matches(' ').to_string())
            .collect();
        assert_eq!(
            rows,
            vec![
                "see https://example.com/path and",
                "keep strikethrough intact while",
                "wrapping prose"
            ]
        );
        assert!(
            wrapped[0]
                .spans
                .iter()
                .any(|span| span.text == url && span.token.as_str() == tokens::ACCENT)
        );

        let soft = StyledLine::new(vec![Span::new(
            "a foo-barbaz",
            Token::new(tokens::TEXT_PRIMARY),
        )]);
        let rows: Vec<String> = wrap_styled_line(&soft, 10)
            .iter()
            .map(|line| line.plain_text().trim_end_matches(' ').to_string())
            .collect();
        assert_eq!(rows, vec!["a", "foo-barbaz"]);
    }

    #[test]
    fn keeps_fitting_words_intact_and_fills_rows_for_overlong_words() {
        let line = StyledLine::new(vec![Span::new(
            "open /login PgUp/PgDn",
            Token::new(tokens::TEXT_PRIMARY),
        )]);
        let rows: Vec<String> = wrap_styled_line(&line, 10)
            .iter()
            .map(|line| line.plain_text().trim_end_matches(' ').to_string())
            .collect();
        assert_eq!(rows, vec!["open", "/login", "PgUp/PgDn"]);

        let long = format!("L80-{}", "c".repeat(76));
        let line = StyledLine::new(vec![Span::new(long, Token::new(tokens::TEXT_PRIMARY))]);
        let rows: Vec<String> = wrap_styled_line(&line, 78)
            .iter()
            .map(StyledLine::plain_text)
            .collect();
        assert_eq!(
            rows,
            vec![format!("L80-{}", "c".repeat(74)), "cc".to_string()]
        );
    }

    #[test]
    fn overlong_words_respect_odd_widths_for_wide_and_mixed_glyphs() {
        let cjk = StyledLine::new(vec![Span::new(
            "中中中中",
            Token::new(tokens::TEXT_PRIMARY),
        )]);
        let rows: Vec<String> = wrap_styled_line(&cjk, 3)
            .iter()
            .map(StyledLine::plain_text)
            .collect();
        assert_eq!(rows, vec!["中", "中", "中", "中"]);

        let mixed = StyledLine::new(vec![Span::new(
            "abcdef中a",
            Token::new(tokens::TEXT_PRIMARY),
        )]);
        let rows: Vec<String> = wrap_styled_line(&mixed, 3)
            .iter()
            .map(StyledLine::plain_text)
            .collect();
        assert_eq!(rows, vec!["abc", "def", "中a"]);
        assert_eq!(rows.concat(), "abcdef中a");
    }

    #[test]
    fn wrapping_respects_horizontal_padding_without_clipping_content() {
        let line = StyledLine::from_spans([Span::new("abcde", Token::new(tokens::TEXT_PRIMARY))])
            .with_padding(Padding::horizontal(1, 1));
        let wrapped = wrap_styled_line(&line, 7);
        let rows: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(rows, vec!["abcde"]);
        let cells = layout_styled_line(&wrapped[0], 7, &DefaultPalette);
        assert_eq!(cells.text(), " abcde ");

        let wrapped = wrap_styled_line(&line, 6);
        let sections: Vec<(String, String)> = wrapped
            .iter()
            .map(|row| {
                let cells = layout_styled_line(row, 6, &DefaultPalette);
                (row.plain_text(), cells.text())
            })
            .collect();
        assert_eq!(
            sections,
            vec![
                ("abcd".to_string(), " abcd ".to_string()),
                ("e".to_string(), " e    ".to_string()),
            ]
        );
    }

    #[test]
    fn wrapping_many_spans_preserves_all_text_and_styles() {
        let spans: Vec<Span> = (0..512)
            .map(|index| {
                let token = if index % 2 == 0 {
                    tokens::TEXT_PRIMARY
                } else {
                    tokens::ACCENT
                };
                Span::new(format!("w{index} "), Token::new(token))
            })
            .collect();
        let expected: String = spans.iter().map(|span| span.text.as_str()).collect();
        let line = StyledLine::new(spans);
        let wrapped = wrap_styled_line(&line, 17);
        assert!(wrapped.len() > 10);
        let joined: String = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(joined, expected);
        for row in &wrapped {
            for span in &row.spans {
                assert!(
                    span.token.as_str() == tokens::TEXT_PRIMARY
                        || span.token.as_str() == tokens::ACCENT
                );
            }
        }
    }

    #[test]
    fn keeps_combining_grapheme_across_span_boundaries() {
        let line = StyledLine::new(vec![
            Span::new("e", Token::new(tokens::TEXT_PRIMARY)),
            Span::new("\u{0301}x", Token::new(tokens::ACCENT)),
        ]);
        let wrapped = wrap_styled_line(&line, 1);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(wrapped[0].plain_text(), "e\u{0301}");
        assert_eq!(wrapped[0].spans[0].token.as_str(), tokens::TEXT_PRIMARY);
        assert_eq!(wrapped[1].plain_text(), "x");
    }

    #[test]
    fn layout_aligns_pads_fills_and_clips_wide_glyph() {
        let line = StyledLine::from_spans([Span::new("ab", Token::new(tokens::ACCENT))])
            .with_alignment(Alignment::Right)
            .with_padding(Padding::horizontal(1, 1));
        let cells = layout_styled_line(&line, 6, &DefaultPalette);
        assert_eq!(cells.text(), "   ab ");
        let wide = StyledLine::new(vec![Span::new("中x", Token::new(tokens::ACCENT))]);
        let clipped = layout_styled_line(&wide, 1, &DefaultPalette);
        assert_eq!(clipped.text(), " ");
    }

    #[test]
    fn block_draws_border_separator_and_padding() {
        let block = StyledBlock {
            lines: vec![StyledLine::plain("one"), StyledLine::plain("two")],
            padding: Padding::new(1, 1, 1, 1),
            border: Some(Border {
                kind: BorderKind::Ascii,
                token: Token::new(tokens::COMPOSER_BORDER),
            }),
            separator: Some(Rule::new(tokens::TEXT_MUTED, '-')),
        };
        let lines = block.layout(8);
        let text: Vec<String> = lines.iter().map(StyledLine::plain_text).collect();
        assert_eq!(text[2], "| one  |");
        assert_eq!(text[3], "| ---- |");
        assert_eq!(text[4], "| two  |");
        assert_eq!(text[5], "|      |");
        assert_eq!(text[6], "+------+");
    }
}
