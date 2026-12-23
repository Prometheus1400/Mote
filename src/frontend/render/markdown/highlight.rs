//! Lazily loaded syntax highlighting mapped onto semantic tokens.
//!
//! Only the syntect parser and default syntax set are used; no theme,
//! ANSI or terminal escape data enters the renderer. Scope mapping and
//! line-state handling adapt the streaming idea from Codex's
//! `render/highlight_streaming.rs` (commit `16dc7ef1e1e334790a685683969d64c4190d66e7`),
//! rewritten for Mote's parser-state API and semantic spans.

use std::sync::OnceLock;

use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use super::{MarkdownStyle, TextStyle};
use crate::terminal::frontend::styled::Span;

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
}

impl CodeHighlighter {
    pub(crate) fn new(language: Option<&str>) -> CodeHighlighter {
        let syntax = find_syntax(language);
        let parse = syntax.map(ParseState::new);
        CodeHighlighter {
            syntax,
            parse,
            scopes: ScopeStack::new(),
            failed: false,
        }
    }

    /// Highlight one logical source line. `line` may end in `\n`; the line
    /// terminator is fed to the parser for state but not emitted.
    pub(crate) fn highlight_line(&mut self, line: &str, style: &MarkdownStyle) -> Vec<Span> {
        let content = line.strip_suffix('\n').unwrap_or(line);
        let content = content.strip_suffix('\r').unwrap_or(content);
        if self.failed || self.syntax.is_none() || self.parse.is_none() {
            return plain_spans(content, style);
        }
        let normalized;
        let parser_line = if line.ends_with("\r\n") {
            normalized = format!("{content}\n");
            normalized.as_str()
        } else {
            line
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
                return plain_spans(content, style);
            }
        };
        let content_end = content.len();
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

fn plain_spans(text: &str, style: &MarkdownStyle) -> Vec<Span> {
    vec![span_from_style(text, &style.code_block)]
}

fn span_from_style(text: &str, style: &TextStyle) -> Span {
    Span {
        text: text.to_string(),
        token: style.token.clone(),
        attributes: style.attributes,
        background: style.background.clone(),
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
