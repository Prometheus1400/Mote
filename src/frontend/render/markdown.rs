//! Markdown and syntax rendering for streaming assistant replies.
//!
//! Parsing and layout live in Rust; spans carry semantic [`Token`]s and
//! text attributes so themes resolve colors at the sink. The streaming
//! path follows [Decision 0047]: complete top-level blocks are rendered
//! once and committed, while the open block (or a conservative
//! holdback such as a list, quote, table or partial code fence) stays
//! live. Completed code-fence lines may commit incrementally while the
//! highlighter retains its parser state.
//!
//! The block scanner and pipe-table heuristics adapt ideas from Codex
//! (`openai/codex`, commit `16dc7ef1e1e334790a685683969d64c4190d66e7`,
//! `codex-rs/tui/src/table_detect.rs` and
//! `codex-rs/tui/src/streaming/code_fence.rs`, Apache-2.0); layout and
//! semantic output are Mote's own.

pub(crate) mod highlight;
mod render;
mod stream;

use crate::terminal::frontend::styled::{Attributes, Token, tokens};

pub use render::{render, render_with_stats};
pub use stream::{MarkdownStream, StreamUpdate};

/// Semantic and attribute treatment of one Markdown role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextStyle {
    pub token: Token,
    pub attributes: Attributes,
    pub background: Option<Token>,
}

impl TextStyle {
    pub fn new(token: impl Into<Token>) -> TextStyle {
        TextStyle {
            token: token.into(),
            attributes: Attributes::NONE,
            background: None,
        }
    }

    pub fn with_attributes(mut self, attributes: Attributes) -> TextStyle {
        self.attributes = attributes;
        self
    }

    pub fn with_background(mut self, token: impl Into<Token>) -> TextStyle {
        self.background = Some(token.into());
        self
    }

    pub fn merged_attributes(&self, extra: Attributes) -> Attributes {
        self.attributes.merge(extra)
    }
}

/// Semantic token/attribute choices for Markdown and syntax highlighting.
///
/// Colors are deliberately absent: a palette resolves the tokens later,
/// so switching themes changes live frames without reparsing committed
/// blocks or resetting a stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownStyle {
    pub body: TextStyle,
    pub heading: TextStyle,
    pub strong: Attributes,
    pub emphasis: Attributes,
    pub strikethrough: Attributes,
    pub inline_code: TextStyle,
    pub code_block: TextStyle,
    pub link: TextStyle,
    pub link_destination: TextStyle,
    pub block_quote: TextStyle,
    /// Prefix glyphs for headings (repeated by heading level).
    pub heading_marker: String,
    /// Prefix glyph for block quotes (followed by a space).
    pub quote_marker: String,
    /// Marker glyph for unordered list items (followed by a space).
    pub list_bullet: String,
    pub list_marker: TextStyle,
    pub table_border: TextStyle,
    pub rule: TextStyle,
    pub syntax_keyword: TextStyle,
    pub syntax_string: TextStyle,
    pub syntax_comment: TextStyle,
    pub syntax_function: TextStyle,
    pub syntax_type: TextStyle,
    /// Leading spaces before each code line.
    pub code_indent: usize,
}

impl Default for MarkdownStyle {
    fn default() -> MarkdownStyle {
        MarkdownStyle {
            body: TextStyle::new(tokens::MESSAGE_ASSISTANT),
            heading: TextStyle::new(tokens::MARKDOWN_HEADING).with_attributes(Attributes::bold()),
            strong: Attributes::bold(),
            emphasis: Attributes::italic(),
            strikethrough: Attributes::dim(),
            inline_code: TextStyle::new(tokens::MARKDOWN_INLINE_CODE),
            code_block: TextStyle::new(tokens::MARKDOWN_CODE),
            link: TextStyle::new(tokens::MARKDOWN_LINK).with_attributes(Attributes::underline()),
            link_destination: TextStyle::new(tokens::TEXT_MUTED),
            block_quote: TextStyle::new(tokens::TEXT_SECONDARY),
            heading_marker: "#".to_string(),
            quote_marker: "│".to_string(),
            list_bullet: "•".to_string(),
            list_marker: TextStyle::new(tokens::TEXT_MUTED),
            table_border: TextStyle::new(tokens::TEXT_MUTED),
            rule: TextStyle::new(tokens::TEXT_MUTED),
            syntax_keyword: TextStyle::new(tokens::SYNTAX_KEYWORD),
            syntax_string: TextStyle::new(tokens::SYNTAX_STRING),
            syntax_comment: TextStyle::new(tokens::SYNTAX_COMMENT),
            syntax_function: TextStyle::new(tokens::SYNTAX_FUNCTION),
            syntax_type: TextStyle::new(tokens::SYNTAX_TYPE),
            code_indent: 2,
        }
    }
}

/// Parser work accumulated by a render or stream, used by regression
/// checks to keep committed blocks from being reparsed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkStats {
    /// Block/source slices parsed for committed output.
    pub parser_calls: usize,
    pub parser_bytes: usize,
    /// Parses for the unfinished live tail (repeated as the tail grows).
    pub live_parser_calls: usize,
    pub live_parser_bytes: usize,
}

impl WorkStats {
    pub fn total_parser_bytes(&self) -> usize {
        self.parser_bytes + self.live_parser_bytes
    }
}

/// Render a complete Markdown document for the transcript viewer or
/// another independent surface.
pub fn render_markdown(
    source: &str,
    width: usize,
    style: &MarkdownStyle,
) -> Vec<crate::terminal::frontend::styled::StyledLine> {
    render(source, width, style)
}

/// Render a complete Markdown document with parser-work accounting.
pub fn render_markdown_with_stats(
    source: &str,
    width: usize,
    style: &MarkdownStyle,
) -> (
    Vec<crate::terminal::frontend::styled::StyledLine>,
    WorkStats,
) {
    render_with_stats(source, width, style)
}

fn nonempty_token(value: &serde_json::Value, label: &str) -> Result<Token, String> {
    let token = value
        .as_str()
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| format!("{label} must be a non-empty token string"))?;
    Ok(Token::new(token))
}

fn parse_attributes_value(
    value: &serde_json::Value,
    default: Attributes,
    label: &str,
) -> Result<Attributes, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{label} must be an object"))?;
    let mut attributes = default;
    for (key, field) in [
        ("bold", &mut attributes.bold),
        ("dim", &mut attributes.dim),
        ("italic", &mut attributes.italic),
        ("underline", &mut attributes.underline),
    ] {
        if let Some(value) = object.get(key) {
            *field = value
                .as_bool()
                .ok_or_else(|| format!("{label}.{key} must be a boolean"))?;
        }
    }
    Ok(attributes)
}

fn parse_role_style(
    value: &serde_json::Value,
    default: &TextStyle,
    label: &str,
) -> Result<TextStyle, String> {
    match value {
        serde_json::Value::String(token) => Ok(TextStyle {
            token: nonempty_token(&serde_json::Value::String(token.clone()), label)?,
            attributes: default.attributes,
            background: default.background.clone(),
        }),
        serde_json::Value::Object(object) => {
            let token = match object.get("token") {
                Some(value) => nonempty_token(value, &format!("{label}.token"))?,
                None => default.token.clone(),
            };
            let attributes = match object.get("attributes") {
                Some(value) => parse_attributes_value(
                    value,
                    default.attributes,
                    &format!("{label}.attributes"),
                )?,
                None => default.attributes,
            };
            let background = match object.get("background") {
                Some(serde_json::Value::Null) => None,
                Some(value) => Some(nonempty_token(value, &format!("{label}.background"))?),
                None => default.background.clone(),
            };
            Ok(TextStyle {
                token,
                attributes,
                background,
            })
        }
        _ => Err(format!("{label} must be a style object or token string")),
    }
}

fn parse_marker_glyph(value: &serde_json::Value, label: &str) -> Result<String, String> {
    let glyph = value
        .as_str()
        .ok_or_else(|| format!("{label} must be a string"))?;
    if glyph.is_empty() || glyph.contains(['\n', '\r']) {
        return Err(format!("{label} must be a non-empty single-line glyph"));
    }
    Ok(glyph.to_string())
}

fn parse_syntax_styles(
    value: &serde_json::Value,
    style: &mut MarkdownStyle,
    label: &str,
) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{label} must be an object"))?;
    for (key, target) in [
        ("keyword", &mut style.syntax_keyword),
        ("string", &mut style.syntax_string),
        ("comment", &mut style.syntax_comment),
        ("function", &mut style.syntax_function),
        ("type", &mut style.syntax_type),
    ] {
        if let Some(value) = object.get(key) {
            *target = parse_role_style(value, target, &format!("{label}.{key}"))?;
        }
    }
    Ok(())
}

/// Parse the display-only `markdown` UI hook choice object.
///
/// The input carries semantic tokens/attributes only (no colors or ANSI).
/// Missing fields keep the readable semantic defaults; malformed typed
/// fields are reported so the caller can retain the fallback and surface a
/// style diagnostic. Unknown future keys are ignored.
pub fn parse_style_choices(value: &serde_json::Value) -> Result<MarkdownStyle, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "markdown UI component must be an object".to_string())?;
    let mut style = MarkdownStyle::default();
    for (key, target) in [
        ("body", &mut style.body),
        ("heading", &mut style.heading),
        ("inline_code", &mut style.inline_code),
        ("code_block", &mut style.code_block),
        ("link", &mut style.link),
        ("link_destination", &mut style.link_destination),
        ("block_quote", &mut style.block_quote),
        ("list_marker", &mut style.list_marker),
        ("table_border", &mut style.table_border),
        ("rule", &mut style.rule),
    ] {
        if let Some(value) = object.get(key) {
            *target = parse_role_style(value, target, key)?;
        }
    }
    for (key, target) in [
        ("strong", &mut style.strong),
        ("emphasis", &mut style.emphasis),
        ("strikethrough", &mut style.strikethrough),
    ] {
        if let Some(value) = object.get(key) {
            let nested = value
                .as_object()
                .and_then(|object| object.get("attributes"))
                .unwrap_or(value);
            *target = parse_attributes_value(nested, *target, key)?;
        }
    }
    if let Some(value) = object.get("syntax") {
        parse_syntax_styles(value, &mut style, "syntax")?;
    }
    for (key, target) in [
        ("heading_marker", &mut style.heading_marker),
        ("quote_marker", &mut style.quote_marker),
        ("list_bullet", &mut style.list_bullet),
    ] {
        if let Some(value) = object.get(key) {
            *target = parse_marker_glyph(value, key)?;
        }
    }
    if let Some(value) = object.get("code_indent") {
        let indent = value
            .as_u64()
            .ok_or_else(|| "code_indent must be a non-negative integer".to_string())?;
        if indent > 32 {
            return Err("code_indent must be at most 32".to_string());
        }
        style.code_indent = indent as usize;
    }
    Ok(style)
}
