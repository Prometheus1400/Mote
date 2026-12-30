//! Lazily loaded syntax highlighting mapped onto semantic tokens.
//!
//! Only the syntect parser and default syntax set are used; no theme,
//! ANSI or terminal escape data enters the renderer. Scope mapping and
//! line-state handling adapt the streaming idea from Codex's
//! `render/highlight_streaming.rs` (commit `16dc7ef1e1e334790a685683969d64c4190d66e7`),
//! rewritten for Mote's parser-state API and semantic spans.

use std::borrow::Cow;
use std::sync::OnceLock;

use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::{MarkdownStyle, TextStyle};
use crate::sanitize::sanitize_text;
use crate::terminal::frontend::styled::{Span, Token, tokens};

/// Default syntax definitions are decoded on first use, never at startup.
fn syntax_set() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn find_syntax(language: Option<&str>) -> Option<&'static SyntaxReference> {
    let language = language?.trim();
    let token = language
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .next()
        .filter(|token| !token.is_empty())?;
    if token.eq_ignore_ascii_case("text")
        || token.eq_ignore_ascii_case("plaintext")
        || token.eq_ignore_ascii_case("plain")
    {
        return None;
    }
    syntax_set().find_syntax_by_token(token)
}

/// Parser state retained across lines of one code block.
#[derive(Clone)]
pub(crate) struct CodeHighlighter {
    syntax: Option<&'static SyntaxReference>,
    parse: Option<ParseState>,
    scopes: ScopeStack,
    failed: bool,
    diff: bool,
}

impl CodeHighlighter {
    pub(crate) fn new(language: Option<&str>) -> CodeHighlighter {
        let language = language
            .map(str::trim)
            .and_then(|value| {
                value
                    .split(|ch: char| ch.is_whitespace() || ch == ',')
                    .next()
            })
            .filter(|token| !token.is_empty());
        let diff = language.is_some_and(|token| {
            token.eq_ignore_ascii_case("diff") || token.eq_ignore_ascii_case("patch")
        });
        let syntax = if diff { None } else { find_syntax(language) };
        let parse = syntax.map(ParseState::new);
        CodeHighlighter {
            syntax,
            parse,
            scopes: ScopeStack::new(),
            failed: false,
            diff,
        }
    }

    /// Highlight one logical source line. `line` may end in `\n`; the line
    /// terminator is fed to the parser for state but not emitted.
    pub(crate) fn highlight_line(&mut self, line: &str, style: &MarkdownStyle) -> Vec<Span> {
        let had_newline = line.ends_with('\n');
        let raw = line.strip_suffix('\n').unwrap_or(line);
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let mut content = expand_tabs(raw);
        if self.diff {
            return diff_spans(&content, style);
        }
        if self.failed || self.syntax.is_none() || self.parse.is_none() {
            return plain_spans(&content, style);
        }
        let content_end = content.len();
        let parser_storage;
        let parser_line = if matches!(content, Cow::Owned(_)) {
            if had_newline {
                content.to_mut().push('\n');
            }
            content.as_ref()
        } else if had_newline && !line.ends_with("\r\n") {
            line
        } else if had_newline {
            parser_storage = format!("{content}\n");
            parser_storage.as_str()
        } else {
            content.as_ref()
        };
        let syntax_set = syntax_set();
        let ops = match self
            .parse
            .as_mut()
            .unwrap()
            .parse_line(parser_line, syntax_set)
        {
            Ok(ops) => ops,
            Err(_) => {
                self.failed = true;
                return plain_spans(&content[..content_end], style);
            }
        };
        let mut spans: Vec<Span> = Vec::new();
        let mut cursor = 0usize;
        let mut current = scope_style(&self.scopes, style).clone();
        for (offset, op) in ops {
            let emit_end = offset.min(content_end);
            if emit_end > cursor {
                let text = &content[cursor..emit_end];
                push_span(&mut spans, text, &current);
            }
            // Apply every operation, including ones at the line terminator,
            // so the next line starts with the correct scope stack.
            if self.scopes.apply(&op).is_ok() {
                current = scope_style(&self.scopes, style).clone();
            }
            cursor = cursor.max(offset.min(content_end));
        }
        if cursor < content_end {
            push_span(&mut spans, &content[cursor..content_end], &current);
        }
        if spans.is_empty() {
            spans.push(span_from_style("", &style.code_block));
        }
        spans
    }
}

const TAB_WIDTH: usize = 4;

fn expand_tabs(text: &str) -> Cow<'_, str> {
    if !text.contains('\t') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut column = 0usize;
    for grapheme in text.graphemes(true) {
        if grapheme == "\t" {
            let spaces = TAB_WIDTH - column % TAB_WIDTH;
            for _ in 0..spaces {
                out.push(' ');
            }
            column += spaces;
        } else {
            out.push_str(grapheme);
            if matches!(grapheme, "\n" | "\r" | "\r\n") {
                column = 0;
            } else if grapheme.chars().any(char::is_control) {
                column += UnicodeWidthStr::width(sanitize_text(grapheme).as_str());
            } else {
                column += UnicodeWidthStr::width(grapheme);
            }
        }
    }
    Cow::Owned(out)
}

fn diff_spans(content: &str, style: &MarkdownStyle) -> Vec<Span> {
    let marker = content.chars().next();
    let highlight = match marker {
        Some('+') => Some((tokens::DIFF_ADDED, tokens::DIFF_ADDED_BACKGROUND)),
        Some('-') => Some((tokens::DIFF_REMOVED, tokens::DIFF_REMOVED_BACKGROUND)),
        _ => None,
    };
    let Some((text_token, background_token)) = highlight else {
        return plain_spans(content, style);
    };
    vec![Span {
        text: content.to_string(),
        token: Token::new(text_token),
        attributes: style.code_block.attributes,
        background: Some(Token::new(background_token)),
        url: None,
    }]
}

fn plain_spans(text: &str, style: &MarkdownStyle) -> Vec<Span> {
    vec![span_from_style(text, &style.code_block)]
}

fn span_from_style(text: &str, style: &TextStyle) -> Span {
    Span {
        text: text.to_string(),
        token: style.token.clone(),
        attributes: style.attributes,
        background: style.background.clone(),
        url: None,
    }
}

fn push_span(spans: &mut Vec<Span>, text: &str, style: &TextStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.token == style.token
        && last.attributes == style.attributes
        && last.background == style.background
    {
        last.text.push_str(text);
        return;
    }
    spans.push(span_from_style(text, style));
}

fn scope_style<'a>(scopes: &ScopeStack, style: &'a MarkdownStyle) -> &'a TextStyle {
    for scope in scopes.scopes.iter().rev() {
        let name = scope.build_string();
        if name == "comment" || name.starts_with("comment.") {
            return &style.syntax_comment;
        }
        if name == "string" || name.starts_with("string.") {
            return &style.syntax_string;
        }
        if name == "keyword"
            || name.starts_with("keyword.")
            || name == "storage"
            || name.starts_with("storage.")
            || name == "operator"
            || name.starts_with("operator.")
        {
            return &style.syntax_keyword;
        }
        if name.starts_with("entity.name.function")
            || name.starts_with("support.function")
            || name.starts_with("variable.function")
        {
            return &style.syntax_function;
        }
        if name.starts_with("entity.name.type")
            || name.starts_with("entity.name.class")
            || name.starts_with("entity.name.struct")
            || name.starts_with("entity.other.inherited-class")
            || name.starts_with("support.type")
            || name.starts_with("support.class")
        {
            return &style.syntax_type;
        }
    }
    &style.code_block
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_expansion_borrows_tab_free_text_and_counts_grapheme_width() {
        assert!(matches!(
            expand_tabs("plain code"),
            Cow::Borrowed("plain code")
        ));
        let family = "👨‍👩‍👧‍👦";
        let with_tab = format!("{family}\tx");
        assert_eq!(
            expand_tabs(&with_tab).as_ref(),
            format!("{family}  x"),
            "ZWJ emoji family occupies two columns before the tab stop"
        );
        assert_eq!(expand_tabs("ab\tx").as_ref(), "ab  x");
        assert_eq!(expand_tabs("abcd\tx").as_ref(), "abcd    x");
    }
}
