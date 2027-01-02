//! Semantic terminal styling (Phase 8A foundation).
//!
//! Content carries semantic [`Token`]s and text attributes; a [`Palette`]
//! resolves them to concrete colors at the Rust sink boundary. No ANSI
//! escape sequences are stored in semantic values, and plain strings
//! remain accepted through compatibility projections. Layout primitives
//! here own wrapping, clipping, alignment, padding, separators and basic
//! borders so committed content and live frames share one
//! geometry.

use std::fmt;

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::link::Link;
use crate::sanitize::{sanitize_cow, sanitize_text};

/// The semantic roles Mote's UI accepts, each named once: the table gives the
/// string constant in [`tokens`] and the [`SemanticToken`] variant.
macro_rules! semantic_tokens {
    ($( $variant:ident => $constant:ident = $name:literal, )+) => {
        /// The name each semantic token uses in themes and UI configuration.
        pub mod tokens {
            $( pub const $constant: &str = $name; )+
        }

        /// A semantic colour role that Mote's UI configuration may name.
        ///
        /// A [`Token`] stays open because a theme may define its own name; this
        /// is the closed set the hook configurations are checked against.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum SemanticToken {
            $( $variant, )+
        }

        impl SemanticToken {
            /// Every token a Mote UI hook accepts.
            pub const ALL: &'static [SemanticToken] = &[$( SemanticToken::$variant, )+];

            /// The name a theme uses for it.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( SemanticToken::$variant => tokens::$constant, )+
                }
            }

            /// The token named `name`, or `None` when no hook accepts it.
            pub fn from_name(name: &str) -> Option<SemanticToken> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|token| token.as_str() == name)
            }
        }
    };
}

semantic_tokens! {
    TextPrimary => TEXT_PRIMARY = "text.primary",
    TextSecondary => TEXT_SECONDARY = "text.secondary",
    TextMuted => TEXT_MUTED = "text.muted",
    Accent => ACCENT = "accent",
    Success => SUCCESS = "success",
    Warning => WARNING = "warning",
    Error => ERROR = "error",
    ComposerBorder => COMPOSER_BORDER = "composer.border",
    ComposerPrompt => COMPOSER_PROMPT = "composer.prompt",
    ComposerPlaceholder => COMPOSER_PLACEHOLDER = "composer.placeholder",
    MessageUser => MESSAGE_USER = "message.user",
    MessageUserBackground => MESSAGE_USER_BACKGROUND = "message.userBackground",
    MessageAssistant => MESSAGE_ASSISTANT = "message.assistant",
    MessageThinking => MESSAGE_THINKING = "message.thinking",
    ToolName => TOOL_NAME = "tool.name",
    ToolArgument => TOOL_ARGUMENT = "tool.argument",
    ToolRunning => TOOL_RUNNING = "tool.running",
    ToolSuccess => TOOL_SUCCESS = "tool.success",
    ToolError => TOOL_ERROR = "tool.error",
    ToolRead => TOOL_READ = "tool.read",
    ToolShell => TOOL_SHELL = "tool.shell",
    ToolEdit => TOOL_EDIT = "tool.edit",
    ToolWrite => TOOL_WRITE = "tool.write",
    ToolCodeMode => TOOL_CODEMODE = "tool.codemode",
    ToolPendingBackground => TOOL_PENDING_BACKGROUND = "tool.pendingBackground",
    ToolSuccessBackground => TOOL_SUCCESS_BACKGROUND = "tool.successBackground",
    ToolErrorBackground => TOOL_ERROR_BACKGROUND = "tool.errorBackground",
    DiffAdded => DIFF_ADDED = "diff.added",
    DiffRemoved => DIFF_REMOVED = "diff.removed",
    DiffAddedBackground => DIFF_ADDED_BACKGROUND = "diff.addedBackground",
    DiffRemovedBackground => DIFF_REMOVED_BACKGROUND = "diff.removedBackground",
    DiffAddedEmphasis => DIFF_ADDED_EMPHASIS = "diff.addedEmphasis",
    DiffRemovedEmphasis => DIFF_REMOVED_EMPHASIS = "diff.removedEmphasis",
    MarkdownHeading => MARKDOWN_HEADING = "markdown.heading",
    MarkdownLink => MARKDOWN_LINK = "markdown.link",
    MarkdownCode => MARKDOWN_CODE = "markdown.code",
    MarkdownInlineCode => MARKDOWN_INLINE_CODE = "markdown.inlineCode",
    SyntaxKeyword => SYNTAX_KEYWORD = "syntax.keyword",
    SyntaxString => SYNTAX_STRING = "syntax.string",
    SyntaxComment => SYNTAX_COMMENT = "syntax.comment",
    SyntaxFunction => SYNTAX_FUNCTION = "syntax.function",
    SyntaxType => SYNTAX_TYPE = "syntax.type",
}

impl SemanticToken {
    /// Whether it names a background role rather than a foreground one.
    pub const fn is_background(self) -> bool {
        matches!(
            self,
            Self::MessageUserBackground
                | Self::ToolPendingBackground
                | Self::ToolSuccessBackground
                | Self::ToolErrorBackground
                | Self::DiffAddedBackground
                | Self::DiffRemovedBackground
                | Self::DiffAddedEmphasis
                | Self::DiffRemovedEmphasis
        )
    }
}

impl fmt::Display for SemanticToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl From<SemanticToken> for Token {
    fn from(token: SemanticToken) -> Token {
        Token::new(token.as_str())
    }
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
        let make_row = |content: Vec<Span>, background: Option<Token>| {
            let mut spans = Vec::new();
            if has_border {
                spans.push(Span::new(vertical.to_string(), border_token.clone()));
            }
            if pad_left > 0 {
                spans.push(Span::new(" ".repeat(pad_left), Token::default()));
            }
            spans.extend(content);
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
                fit_spans(&line, content_width)
            } else {
                Vec::new()
            };
            out.push(make_row(fitted, line.background.clone()));
            if let (Some(rule), true) = (&self.separator, index < last) {
                let fitted = if content_width > 0 {
                    fit_spans(&rule_line(rule, content_width), content_width)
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

/// Fit a line's sanitized text into exactly `width` cells, preserving
/// tokens/attributes/backgrounds, alignment and line padding.
fn fit_spans(line: &StyledLine, width: usize) -> Vec<Span> {
    let width = width.max(1);
    let fill = Span {
        background: line.background.clone(),
        ..Span::new("", Token::default())
    };
    let blank = StyledGlyph {
        text: " ",
        width: 1,
        style: &fill,
    };
    let joined = JoinedSpans::new(&line.spans);
    let mut slots = vec![Some(blank); width];
    let left = line.padding.left.min(width);
    let right = line.padding.right.min(width - left);
    let content_width = width - left - right;
    if content_width == 0 {
        return glyphs_to_spans(&slots.into_iter().flatten().collect::<Vec<_>>());
    }
    let glyphs = joined.glyphs();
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
    glyphs_to_spans(&slots.into_iter().flatten().collect::<Vec<_>>())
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

/// One grapheme of a line. It borrows its text and its style, so that laying
/// out a long line allocates a few times and not once or more for each of its
/// characters.
#[derive(Clone, Copy, Debug)]
struct StyledGlyph<'a> {
    text: &'a str,
    width: usize,
    /// The span that gives the style. Its text is not this glyph's.
    style: &'a Span,
}

/// The sanitized text of a line's spans in one piece, so that combining marks
/// and emoji sequences split across span boundaries stay whole.
struct JoinedSpans<'a> {
    text: String,
    /// Each span that has text, and where its part of `text` ends.
    spans: Vec<(usize, &'a Span)>,
}

impl<'a> JoinedSpans<'a> {
    fn new(spans: &'a [Span]) -> JoinedSpans<'a> {
        let mut text = String::with_capacity(spans.iter().map(|span| span.text.len()).sum());
        let mut ends = Vec::with_capacity(spans.len());
        for span in spans {
            let start = text.len();
            text.push_str(&sanitize_cow(&span.text));
            if text.len() > start {
                ends.push((text.len(), span));
            }
        }
        JoinedSpans { text, spans: ends }
    }

    /// The graphemes, each in the style of the span it starts in.
    fn glyphs(&self) -> Vec<StyledGlyph<'_>> {
        // There is at most one grapheme for each byte. The capacity is rounded
        // up because an open paragraph is wrapped again for each delta, a
        // little longer each time: the allocator reuses a freed block for a
        // request of the same size, and keeps one of each size otherwise.
        let mut glyphs = Vec::with_capacity(self.text.len().next_power_of_two());
        let mut span = 0usize;
        for (start, grapheme) in self.text.grapheme_indices(true) {
            while self.spans[span].0 <= start {
                span += 1;
            }
            glyphs.push(StyledGlyph {
                text: grapheme,
                width: UnicodeWidthStr::width(grapheme),
                style: self.spans[span].1,
            });
        }
        glyphs
    }
}

fn glyphs_to_spans(glyphs: &[StyledGlyph<'_>]) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for glyph in glyphs {
        match spans.last_mut() {
            Some(last)
                if last.token == glyph.style.token
                    && last.attributes == glyph.style.attributes
                    && last.background == glyph.style.background
                    && last.url == glyph.style.url =>
            {
                last.text.push_str(glyph.text);
            }
            _ => spans.push(Span {
                text: glyph.text.to_string(),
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
// wrapping). Modified for Mote's span/glyph model: no textwrap or url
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

fn glyph_is_breakable_space(glyph: &StyledGlyph<'_>) -> bool {
    !glyph.text.is_empty() && glyph.text.chars().all(is_breakable_space)
}

fn glyph_is_hangable_space(glyph: &StyledGlyph<'_>) -> bool {
    !glyph.text.is_empty() && glyph.text.chars().all(is_hangable_space)
}

fn glyph_ends_soft_word_break(glyph: &StyledGlyph<'_>) -> bool {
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

struct WrapBuffer<'a> {
    rows: Vec<Vec<StyledGlyph<'a>>>,
    current: Vec<StyledGlyph<'a>>,
    current_width: usize,
    line_limit: usize,
    max_rows: usize,
    has_text: bool,
}

fn flush_wrap_row(buffer: &mut WrapBuffer<'_>) {
    if !buffer.current.is_empty() && buffer.rows.len() < buffer.max_rows {
        buffer.rows.push(std::mem::take(&mut buffer.current));
    }
    buffer.current_width = 0;
    buffer.has_text = false;
}

fn place_wrap_segment<'a>(
    glyphs: &[StyledGlyph<'a>],
    buffer: &mut WrapBuffer<'a>,
    start: usize,
    end: usize,
    segment_width: usize,
) {
    if segment_width <= buffer.line_limit {
        if !buffer.current.is_empty() && buffer.current_width + segment_width > buffer.line_limit {
            flush_wrap_row(buffer);
            if buffer.rows.len() >= buffer.max_rows {
                return;
            }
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
        if buffer.rows.len() >= buffer.max_rows {
            return;
        }
    }
    for glyph in &glyphs[start..end] {
        if !buffer.current.is_empty() && buffer.current_width + glyph.width > buffer.line_limit {
            flush_wrap_row(buffer);
            if buffer.rows.len() >= buffer.max_rows {
                return;
            }
        }
        buffer.current.push(*glyph);
        buffer.current_width += glyph.width;
        buffer.has_text = true;
    }
}

fn place_overlong_word<'a>(
    glyphs: &[StyledGlyph<'a>],
    start: usize,
    end: usize,
    buffer: &mut WrapBuffer<'a>,
) {
    if !buffer.current.is_empty() && buffer.has_text {
        flush_wrap_row(buffer);
        if buffer.rows.len() >= buffer.max_rows {
            return;
        }
    }
    let mut position = start;
    while position < end {
        if buffer.current_width >= buffer.line_limit {
            flush_wrap_row(buffer);
            if buffer.rows.len() >= buffer.max_rows {
                return;
            }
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
            if buffer.rows.len() >= buffer.max_rows {
                return;
            }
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
            if buffer.rows.len() >= buffer.max_rows {
                return;
            }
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
    wrap_styled_line_capped(line, width, usize::MAX)
}

pub(crate) fn wrap_styled_line_capped(
    line: &StyledLine,
    width: usize,
    max_rows: usize,
) -> Vec<StyledLine> {
    if max_rows == 0 {
        return Vec::new();
    }
    let width = width.max(1);
    let joined = JoinedSpans::new(&line.spans);
    let glyphs = joined.glyphs();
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
        max_rows,
        has_text: false,
    };
    let mut index = 0usize;
    let mut word_text = String::new();

    while index < glyphs.len() && buffer.rows.len() < max_rows {
        let glyph = &glyphs[index];
        if glyph_is_breakable_space(glyph) {
            let hanging =
                buffer.has_text && glyph_is_hangable_space(glyph) && index + 1 < content_end;
            if !hanging
                && !buffer.current.is_empty()
                && buffer.current_width + glyph.width > line_limit
            {
                flush_wrap_row(&mut buffer);
                if buffer.rows.len() >= buffer.max_rows {
                    break;
                }
            }
            buffer.current.push(*glyph);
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
        word_text.clear();
        word_text.extend(glyphs[word_start..word_end].iter().map(|glyph| glyph.text));
        let is_url = is_url_like_token(&word_text);
        if is_url || word_width <= line_limit {
            place_wrap_segment(&glyphs, &mut buffer, word_start, word_end, word_width);
        } else {
            place_overlong_word(&glyphs, word_start, word_end, &mut buffer);
        }
        index = word_end;
    }

    if !buffer.current.is_empty() && buffer.rows.len() < max_rows {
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
    let joined = JoinedSpans::new(&line.spans);
    let glyphs = joined.glyphs();
    let mut resolved: Vec<(StyledGlyph<'_>, ResolvedStyle)> = glyphs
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
            cell.symbol = glyph.text.to_string();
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
    JoinedSpans::new(spans)
        .glyphs()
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
    let joined = JoinedSpans::new(spans);
    let glyphs = joined.glyphs();
    let total: usize = glyphs.iter().map(|glyph| glyph.width).sum();
    if total <= max_width {
        return glyphs_to_spans(&glyphs);
    }
    let (budget, marker) = if ellipsis {
        (max_width - 1, true)
    } else {
        (max_width, false)
    };
    let muted = Span::new("", Token::new(tokens::TEXT_MUTED));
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
        let style = kept.last().map_or(&muted, |glyph| glyph.style);
        kept.push(StyledGlyph {
            text: "…",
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
    fn capped_styled_wrap_is_an_exact_uncapped_prefix() {
        for (text, width) in [
            ("a ", 1),
            ("a bbbb", 2),
            ("abcdefgh", 3),
            ("https://example.com/a/very/long/path", 8),
            ("abc  ", 2),
        ] {
            let line = StyledLine::plain(text);
            let full = wrap_styled_line(&line, width);
            let full_plain: Vec<_> = full.iter().map(StyledLine::plain_text).collect();
            for cap in 0..=full.len() + 1 {
                let capped_plain: Vec<_> = wrap_styled_line_capped(&line, width, cap)
                    .iter()
                    .map(StyledLine::plain_text)
                    .collect();
                assert_eq!(
                    capped_plain,
                    full_plain.iter().take(cap).cloned().collect::<Vec<_>>(),
                    "text={text:?}, width={width}, cap={cap}"
                );
            }
        }
        let wrapped = wrap_styled_line_capped(&StyledLine::plain("a "), 1, 1);
        assert_eq!(wrapped.len(), 1, "constructed rows");
        assert_eq!(wrapped[0].plain_text(), "a");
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

    #[test]
    fn semantic_token_names_round_trip_and_are_unique() {
        let mut names = std::collections::BTreeSet::new();
        for token in SemanticToken::ALL {
            let name = token.as_str();
            assert!(names.insert(name), "duplicate semantic token {name}");
            assert_eq!(SemanticToken::from_name(name), Some(*token), "{name}");
            assert_eq!(token.to_string(), name);
            let suffix_says_background = name.ends_with("Background")
                || name.ends_with(".background")
                || name.ends_with("Emphasis")
                || name.ends_with(".emphasis");
            assert_eq!(token.is_background(), suffix_says_background, "{name}");
        }
        assert_eq!(SemanticToken::ALL.len(), 42);
        assert_eq!(SemanticToken::from_name("tool.unknown"), None);
    }

    #[test]
    fn semantic_tokens_include_tool_roles_and_diff_emphasis() {
        for token in [
            "tool.read",
            "tool.shell",
            "tool.edit",
            "tool.write",
            "tool.codemode",
            "diff.addedEmphasis",
            "diff.removedEmphasis",
            "markdown.inlineCode",
        ] {
            assert!(
                SemanticToken::from_name(token).is_some(),
                "{token} must be accepted"
            );
        }
    }
}
