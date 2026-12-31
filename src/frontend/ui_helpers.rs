//! Layout helpers behind `mote.ui`, for any plugin that draws rows.
use crate::sanitize::strip_escape_sequences;
use crate::terminal::frontend::styled::{Span, Token, spans_width, tokens, truncate_spans};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, Default)]
pub struct RowSpec {
    pub prefix: Vec<Span>,
    pub content: Vec<Span>,
    pub path: Option<String>,
    pub suffix: Vec<Span>,
    pub right: Vec<Span>,
    pub min_left: usize,
    pub gap: usize,
    pub content_gap: usize,
}

/// Parse the shared Lua/JSON row specification used by both APIs.
pub fn parse_row_spec(value: &Value) -> RowSpec {
    let parse = |key: &str| {
        value
            .get(key)
            .map(crate::terminal::frontend::views::parse_spans_input)
            .transpose()
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let content_value = value.get("content");
    let path = content_value
        .filter(|v| v.get("type").and_then(Value::as_str) == Some("path"))
        .and_then(|v| v.get("path"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    RowSpec {
        prefix: parse("prefix"),
        content: if path.is_some() {
            Vec::new()
        } else {
            parse("content")
        },
        path,
        suffix: parse("suffix"),
        right: parse("right"),
        min_left: bounded_width(value.get("min_left"), 10),
        gap: bounded_width(value.get("gap"), 2),
        content_gap: bounded_width(value.get("content_gap"), 2),
    }
}

fn bounded_width(value: Option<&Value>, default: usize) -> usize {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map_or(default.min(u16::MAX as usize), |n| {
            if n <= 0.0 {
                0
            } else {
                (n.floor() as usize).min(u16::MAX as usize)
            }
        })
}

/// Assemble a single header row, reserving the right side only when the left
/// prefix and required minimum can still fit.
pub fn row(spec: &RowSpec, width: usize) -> Vec<Span> {
    let mut prefix = spec.prefix.clone();
    let fixed = spans_width(&prefix).saturating_add(spans_width(&spec.suffix));
    let right_width = spans_width(&spec.right);
    let left_room = width
        .checked_sub(right_width.saturating_add(spec.gap))
        .filter(|room| !spec.right.is_empty() && *room >= spec.min_left.max(fixed));
    let content_room = left_room
        .unwrap_or(width)
        .saturating_sub(fixed.saturating_add(spec.content_gap));
    let content = spec
        .path
        .as_deref()
        .map(|path| styled_path(path, content_room))
        .unwrap_or_else(|| spec.content.clone());
    let clipped = truncate_spans(&content, content_room, true);
    if !clipped.is_empty() {
        prefix.push(Span::new(
            " ".repeat(spec.content_gap),
            Token::new(tokens::TEXT_PRIMARY),
        ));
        prefix.extend(clipped);
    }
    prefix.extend(spec.suffix.iter().cloned());
    if left_room.is_some() {
        return crate::terminal::frontend::styled::fit_spans_right(
            &prefix,
            Some(&spec.right),
            width,
            spec.min_left,
            spec.gap,
            &Token::new(tokens::TEXT_PRIMARY),
            &Token::new(tokens::TEXT_MUTED),
        );
    }
    truncate_spans(&prefix, width, true)
}

fn styled_path(path: &str, room: usize) -> Vec<Span> {
    let path = path.trim().trim_start_matches("./");
    if path.is_empty() || room == 0 {
        return vec![];
    }
    if path == "." {
        return vec![Span::new(".", Token::new(tokens::TEXT_PRIMARY))];
    }
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let full = if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    };
    if UnicodeWidthStr::width(full.as_str()) <= room {
        return path_spans(dir, name);
    }
    let segments: Vec<_> = dir.split('/').filter(|s| !s.is_empty()).collect();
    let mut chosen = String::new();
    for segment in segments.iter().rev() {
        chosen = if chosen.is_empty() {
            (*segment).to_string()
        } else {
            format!("{segment}/{chosen}")
        };
        let prefix = format!("…/{chosen}/");
        if UnicodeWidthStr::width(format!("{prefix}{name}").as_str()) <= room {
            return vec![
                Span::new(prefix, Token::new(tokens::TEXT_MUTED)),
                Span::new(name, Token::new(tokens::TEXT_PRIMARY)),
            ];
        }
    }
    let marker = "…/";
    let marker_width = UnicodeWidthStr::width(marker);
    if room <= marker_width {
        return Vec::new();
    }
    let mut spans = vec![Span::new(marker, Token::new(tokens::TEXT_MUTED))];
    spans.extend(truncate_spans(
        &[Span::new(name, Token::new(tokens::TEXT_PRIMARY))],
        room - marker_width,
        true,
    ));
    spans
}

fn path_spans(dir: &str, name: &str) -> Vec<Span> {
    let mut result = Vec::new();
    if !dir.is_empty() {
        result.push(Span::new(format!("{dir}/"), Token::new(tokens::TEXT_MUTED)));
    }
    result.push(Span::new(name, Token::new(tokens::TEXT_PRIMARY)));
    result
}

/// Remove terminal escape sequences without removing newlines. Carriage
/// returns are dropped. Uses the same sequence rules as the display path.
pub fn strip_ansi(text: &str) -> String {
    strip_escape_sequences(text).replace('\r', "")
}

/// Split spans at line boundaries, preserving style and expanding tabs.
pub fn split_span_lines(spans: &[Span], tab_width: usize) -> Vec<Vec<Span>> {
    let mut rows = vec![Vec::new()];
    for span in spans {
        for (index, part) in span.text.replace('\r', "").split('\n').enumerate() {
            if index > 0 {
                rows.push(Vec::new());
            }
            let text = part.replace('\t', &" ".repeat(tab_width));
            if !text.is_empty() {
                rows.last_mut().unwrap().push(Span {
                    text,
                    ..span.clone()
                });
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_ansi_but_keeps_line_breaks() {
        assert_eq!(
            strip_ansi("\x1b[31mred\x1b[0m\n\x1b]0;title\x07next"),
            "red\nnext"
        );
    }
    #[test]
    fn strips_lone_and_unknown_escapes_without_splitting_utf8() {
        assert_eq!(strip_ansi("a\x1b界\x1b"), "a界");
    }
    #[test]
    fn path_overflow_keeps_filename_and_styles_directory() {
        let spans = styled_path("src/very/deep/file.rs", 12);
        assert_eq!(spans.last().unwrap().text, "file.rs");
        assert_eq!(spans[0].token.as_str(), "text.muted");
    }
    #[test]
    fn split_preserves_styles_and_empty_lines() {
        let rows = split_span_lines(&[Span::new("a\n\tb", Token::new("x"))], 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][0].text, "  b");
    }
    #[test]
    fn right_too_wide_with_zero_minimum_does_not_underflow() {
        let result = row(
            &RowSpec {
                right: vec![Span::plain("long")],
                min_left: 0,
                ..Default::default()
            },
            2,
        );
        assert!(spans_width(&result) <= 2);
    }
}
