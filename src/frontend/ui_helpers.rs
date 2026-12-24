//! Rust-backed layout helpers used by the bundled Lua UI preset.
use crate::terminal::frontend::styled::{Span, Token, spans_width, truncate_spans};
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

fn exact_count(value: Option<&Value>, default: usize) -> usize {
    if let Some(count) = value.and_then(Value::as_u64) {
        return usize::try_from(count).unwrap_or(usize::MAX);
    }
    if let Some(count) = value.and_then(Value::as_i64) {
        return usize::try_from(count).unwrap_or(0);
    }
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map_or(default, |n| {
            if n <= 0.0 {
                0
            } else if n >= usize::MAX as f64 {
                usize::MAX
            } else {
                n.floor() as usize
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
            Token::new("text.primary"),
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
            &Token::new("text.primary"),
            &Token::new("text.muted"),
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
        return vec![Span::new(".", Token::new("text.primary"))];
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
                Span::new(prefix, Token::new("text.muted")),
                Span::new(name, Token::new("text.primary")),
            ];
        }
    }
    let marker = "…/";
    let marker_width = UnicodeWidthStr::width(marker);
    if room <= marker_width {
        return Vec::new();
    }
    let mut spans = vec![Span::new(marker, Token::new("text.muted"))];
    spans.extend(truncate_spans(
        &[Span::new(name, Token::new("text.primary"))],
        room - marker_width,
        true,
    ));
    spans
}

fn path_spans(dir: &str, name: &str) -> Vec<Span> {
    let mut result = Vec::new();
    if !dir.is_empty() {
        result.push(Span::new(format!("{dir}/"), Token::new("text.muted")));
    }
    result.push(Span::new(name, Token::new("text.primary")));
    result
}

fn rail_line(spans: Vec<Span>, gutter: &str, token: &Token, width: usize) -> Vec<Span> {
    let gutter_width = crate::terminal::frontend::styled::display_width(gutter);
    let line = if gutter_width > width {
        truncate_spans(&[Span::new(gutter, token.clone())], width, false)
    } else {
        let mut line = vec![Span::new(gutter, token.clone())];
        line.extend(truncate_spans(&spans, width - gutter_width, true));
        line
    };
    line
}

/// Convert the public preview payload into unpadded display lines.
pub fn preview(spec: &Value, width: usize) -> Vec<Vec<Span>> {
    let bodies = spec
        .get("body")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tab_width = bounded_width(spec.get("tab_width"), 2).min(32);
    let gutter = spec.get("gutter").and_then(Value::as_str).unwrap_or("│ ");
    let final_gutter = spec
        .get("final_gutter")
        .and_then(Value::as_str)
        .unwrap_or("╰ ");
    let gutter_token = Token::new(
        spec.get("gutter_token")
            .and_then(Value::as_str)
            .unwrap_or("text.muted"),
    );

    // Parse code inputs once; the selected inline command belongs to one body only.
    let code_rows: Vec<Vec<Vec<Span>>> = bodies
        .iter()
        .map(|body| {
            if body.get("type").and_then(Value::as_str) != Some("code") {
                return Vec::new();
            }
            let spans = body
                .get("spans")
                .and_then(|v| crate::terminal::frontend::views::parse_spans_input(v).ok())
                .unwrap_or_default();
            let rows = split_span_lines(&spans, tab_width);
            if body.get("first_line").and_then(Value::as_str) == Some("inline") {
                rows
            } else {
                rows.into_iter()
                    .filter(|r| r.iter().any(|s| !s.text.trim().is_empty()))
                    .collect()
            }
        })
        .collect();
    let show_omitted = spec
        .get("show_omitted")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut inline_body = None;
    let mut header_spec = spec.get("header").map(parse_row_spec);
    if let Some(header) = &mut header_spec {
        for (index, body) in bodies.iter().enumerate() {
            let max = exact_count(body.get("max_rows"), usize::MAX);
            if body.get("type").and_then(Value::as_str) != Some("code")
                || body.get("first_line").and_then(Value::as_str) != Some("inline")
                || max == 0
            {
                continue;
            }
            if let Some(first) = code_rows[index]
                .first()
                .filter(|r| r.iter().any(|s| !s.text.trim().is_empty()))
            {
                if !header.content.is_empty() {
                    header
                        .content
                        .push(Span::new(" ", Token::new("text.primary")));
                }
                header.content.extend(first.clone());
                if show_omitted
                    && max == 1
                    && code_rows[index]
                        .iter()
                        .skip(1)
                        .any(|r| r.iter().any(|s| !s.text.trim().is_empty()))
                {
                    header.content.push(
                        Span::new(" …", Token::new("text.muted"))
                            .with_attributes(crate::terminal::frontend::styled::Attributes::dim()),
                    );
                }
                inline_body = Some(index);
                break;
            }
        }
    }

    let last_visible_body = bodies.iter().enumerate().rev().find_map(|(index, body)| {
        let visible = match body.get("type").and_then(Value::as_str) {
            Some("code") => {
                let skip = usize::from(inline_body == Some(index));
                let max = exact_count(body.get("max_rows"), usize::MAX);
                let shown = code_rows[index]
                    .len()
                    .saturating_sub(skip)
                    .min(max.saturating_sub(skip));
                let hidden = code_rows[index].len().saturating_sub(skip) > shown;
                shown > 0
                    || (show_omitted
                        && hidden
                        && body.get("first_line").and_then(Value::as_str) != Some("inline"))
            }
            Some("text") => {
                let clean = strip_ansi(body.get("text").and_then(Value::as_str).unwrap_or(""));
                let rows = if clean.trim().is_empty() {
                    0
                } else {
                    clean.trim_end().split('\n').count()
                };
                let max = exact_count(body.get("max_rows"), usize::MAX);
                let truncated = body.get("truncated").and_then(Value::as_bool) == Some(true);
                rows.min(max) > 0
                    || (show_omitted && truncated)
                    || (show_omitted
                        && !truncated
                        && body.get("overflow").and_then(Value::as_str) != Some("head")
                        && rows > max)
            }
            Some("diff") => {
                let rows = body
                    .get("rows")
                    .and_then(|v| crate::terminal::frontend::views::parse_diff_row_formats(v).ok())
                    .unwrap_or_default();
                let shown = rows
                    .len()
                    .min(exact_count(body.get("max_rows"), usize::MAX));
                shown > 0 || (show_omitted && exact_count(body.get("omitted_rows"), 0) > 0)
            }
            _ => false,
        };
        visible.then_some(index)
    });

    let mut output = Vec::new();
    if let Some(header) = &header_spec {
        output.push(row(header, width));
    }
    for (index, body) in bodies.iter().enumerate() {
        match body.get("type").and_then(Value::as_str).unwrap_or("") {
            "diff" => {
                let rows = body
                    .get("rows")
                    .and_then(|v| crate::terminal::frontend::views::parse_diff_row_formats(v).ok())
                    .unwrap_or_default();
                let max = exact_count(body.get("max_rows"), usize::MAX);
                let omitted = exact_count(body.get("omitted_rows"), 0)
                    .saturating_add(rows.len().saturating_sub(max));
                let mut style = crate::terminal::frontend::styled::DiffRowStyle::default();
                style.open_gutter = gutter.to_owned();
                style.close_gutter = final_gutter.to_owned();
                style.gutter_token = gutter_token.clone();
                output.extend(crate::terminal::frontend::styled::format_diff_rows_styled(
                    &rows[..rows.len().min(max)],
                    width,
                    (omitted == 0 || !show_omitted) && last_visible_body == Some(index),
                    tab_width,
                    &style,
                ));
                if omitted > 0 && show_omitted {
                    output.push(rail_line(
                        vec![
                            Span::new(format!("… +{omitted} more lines"), Token::new("text.muted"))
                                .with_attributes(
                                    crate::terminal::frontend::styled::Attributes::dim(),
                                ),
                        ],
                        if width
                            <= crate::terminal::frontend::styled::display_width(final_gutter) + 1
                        {
                            final_gutter.trim_end()
                        } else {
                            final_gutter
                        },
                        &gutter_token,
                        width,
                    ));
                }
            }
            "code" => {
                let rows = &code_rows[index];
                let command = body.get("first_line").and_then(Value::as_str) == Some("inline");
                let max = exact_count(body.get("max_rows"), usize::MAX);
                let skip = usize::from(inline_body == Some(index));
                let limit = max.saturating_sub(skip);
                let visible: Vec<_> = rows.iter().skip(skip).take(limit).cloned().collect();
                let hidden = rows
                    .len()
                    .saturating_sub(skip)
                    .saturating_sub(visible.len());
                let mut entries = visible;
                if hidden > 0 && command && show_omitted {
                    if let Some(last) = entries.last_mut() {
                        last.push(
                            Span::new(" …", Token::new("text.muted")).with_attributes(
                                crate::terminal::frontend::styled::Attributes::dim(),
                            ),
                        );
                    }
                } else if hidden > 0 && show_omitted {
                    entries.push(vec![
                        Span::new(format!("… +{hidden} more lines"), Token::new("text.muted"))
                            .with_attributes(crate::terminal::frontend::styled::Attributes::dim()),
                    ]);
                }
                for (i, line) in entries.iter().cloned().enumerate() {
                    // Command continuations stay open; codemode closes its final row.
                    let close =
                        !command && last_visible_body == Some(index) && i + 1 == entries.len();
                    output.push(rail_line(
                        line,
                        if close { final_gutter } else { gutter },
                        &gutter_token,
                        width,
                    ));
                }
            }
            "text" => {
                let text = body.get("text").and_then(Value::as_str).unwrap_or("");
                let clean = strip_ansi(text);
                let rows: Vec<_> = if clean.is_empty() {
                    Vec::new()
                } else {
                    clean.trim_end().split('\n').collect()
                };
                let truncated = body.get("truncated").and_then(Value::as_bool) == Some(true);
                if clean.trim().is_empty() && !truncated {
                    continue;
                }
                let max = exact_count(body.get("max_rows"), usize::MAX);
                let token = Token::new(
                    body.get("token")
                        .and_then(Value::as_str)
                        .unwrap_or("text.muted"),
                );
                let overflow = body
                    .get("overflow")
                    .and_then(Value::as_str)
                    .unwrap_or("tail");
                let take = rows.len().min(max);
                let selected: Vec<_> = if truncated || overflow == "head" {
                    rows.iter().take(take).copied().collect()
                } else {
                    rows.iter()
                        .skip(rows.len().saturating_sub(take))
                        .copied()
                        .collect()
                };
                let hidden = rows.len().saturating_sub(selected.len());
                let mut entries = Vec::new();
                if show_omitted && !truncated && overflow != "head" && hidden > 0 {
                    entries.push(vec![
                        Span::new(
                            format!("… {hidden} earlier lines"),
                            Token::new("text.muted"),
                        )
                        .with_attributes(crate::terminal::frontend::styled::Attributes::dim()),
                    ]);
                }
                for line in &selected {
                    entries.push(vec![Span::new(
                        line.replace('\t', &" ".repeat(tab_width)),
                        token.clone(),
                    )]);
                }
                if truncated && show_omitted {
                    let mut markers = Vec::new();
                    let total = exact_count(body.get("total_lines"), rows.len());
                    if total > selected.len() {
                        markers.push(format!("+{} more lines", total - selected.len()));
                    }
                    for (key, suffix) in [
                        ("omitted_bytes", "more bytes"),
                        ("recorded_omitted_bytes", "bytes omitted by tool"),
                    ] {
                        let n = exact_count(body.get(key), 0);
                        if n > 0 {
                            let marker = if key == "omitted_bytes" {
                                format!("+{n} {suffix}")
                            } else {
                                format!("{n} {suffix}")
                            };
                            markers.push(marker);
                        }
                    }
                    if markers.is_empty() {
                        markers.push("output truncated".into());
                    }
                    entries.push(vec![
                        Span::new(
                            format!("… {}", markers.join(" · ")),
                            Token::new("text.muted"),
                        )
                        .with_attributes(crate::terminal::frontend::styled::Attributes::dim()),
                    ]);
                }
                let entry_count = entries.len();
                for (entry_index, entry) in entries.into_iter().enumerate() {
                    let close = last_visible_body == Some(index) && entry_index + 1 == entry_count;
                    output.push(rail_line(
                        entry,
                        if close { final_gutter } else { gutter },
                        &gutter_token,
                        width,
                    ));
                }
            }
            _ => {}
        }
    }
    output
}

/// Remove terminal CSI/OSC and other escape sequences without removing newlines.
pub fn strip_ansi(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if i + 1 == bytes.len() {
                i += 1;
                continue;
            }
            match bytes[i + 1] {
                b'[' => {
                    i += 2;
                    while i < bytes.len() {
                        let b = bytes[i];
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                }
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 7 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => i += 1,
            }
        } else {
            let ch = text[i..].chars().next().expect("valid UTF-8 boundary");
            if ch != '\r' {
                out.push(ch);
            }
            i += ch.len_utf8();
        }
    }
    out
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
    #[test]
    fn omitted_counts_are_not_width_limited_and_custom_rails_apply() {
        let spec = serde_json::json!({"gutter":"| ","final_gutter":"+ ","gutter_token":"warning","body":[{"type":"text","text":"","truncated":true,"total_lines":70000,"omitted_bytes":80000,"recorded_omitted_bytes":90000,"max_rows":0}]});
        let lines = preview(&spec, 100);
        let line = &lines[0];
        assert_eq!(line[0].text, "+ ");
        assert!(line.iter().any(|s| s.text.contains("70000 more lines")));
        assert!(line.iter().any(|s| s.text.contains("80000 more bytes")));
        assert!(
            line.iter()
                .any(|s| s.text.contains("90000 bytes omitted by tool"))
        );
    }
    #[test]
    fn inline_is_per_body_and_preserves_blank_command_rows() {
        let spec = serde_json::json!({"header":{"prefix":[{"text":"run"}]},"body":[{"type":"code","first_line":"inline","max_rows":0,"spans":[{"text":"first\nsecond"}]},{"type":"code","first_line":"inline","max_rows":2,"spans":[{"text":"\nsecond"}]}]});
        let lines = preview(&spec, 80);
        assert_eq!(
            lines[0].iter().map(|s| s.text.as_str()).collect::<String>(),
            "run"
        );
        assert!(lines.iter().any(|l| l.iter().any(|s| s.text == "second")));
    }
    #[test]
    fn output_earlier_line_notice_has_a_rail_and_trailing_empty_text_does_not_steal_close() {
        let spec = serde_json::json!({"body":[{"type":"text","text":"a\nb","max_rows":1},{"type":"text","text":""}]});
        let lines = preview(&spec, 80);
        assert_eq!(lines[0][0].text, "│ ");
        assert_eq!(lines[1][0].text, "╰ ");
    }
    #[test]
    fn narrow_omitted_row_keeps_ellipsis_after_final_gutter() {
        let line = rail_line(
            vec![Span::plain("… +7 more lines")],
            "╰ ",
            &Token::new("text.muted"),
            3,
        );
        assert_eq!(
            line.iter().map(|s| s.text.as_str()).collect::<String>(),
            "╰ …"
        );
    }

    #[test]
    fn show_omitted_hides_text_notices_and_final_gutter_closes_visible_content() {
        let hidden = preview(
            &serde_json::json!({
                "show_omitted": false,
                "body": [{"type":"text", "text":"a\\nb\\nc", "max_rows":1, "truncated":true, "total_lines":9, "omitted_bytes":4}]
            }),
            80,
        );
        assert_eq!(hidden.len(), 1);
        assert!(!hidden[0].iter().any(|span| span.text.contains("more")));
        assert_eq!(hidden[0][0].text, "╰ ");

        let lines = preview(
            &serde_json::json!({
                "gutter":"│ ", "final_gutter":"╵", "body":[
                    {"type":"code", "first_line":"inline", "spans":[{"text":"cmd\\nnext"}], "max_rows":2},
                    {"type":"diff", "rows":[{"number":1,"sign":"+","spans":[{"text":"x"}]}]}
                ]
            }),
            3,
        );
        assert!(lines.iter().any(|line| line[0].text == "│ "));
        assert!(lines.iter().any(|line| line[0].text == "╵"));
        assert!(lines.iter().all(|line| spans_width(line) <= 3));
    }

    #[test]
    fn shell_keeps_last_tail_output_and_never_truncates_its_gutter() {
        let spec = serde_json::json!({"body":[{"type":"code","first_line":"inline","max_rows":2,"spans":[{"text":"run\ncontinue"}]},{"type":"text","text":"one\ntwo\nthree\nfour\nfive\nsix\n","max_rows":5,"overflow":"tail"}]});
        let wide = preview(&spec, 80);
        assert!(
            wide.iter()
                .any(|line| line.iter().map(|s| s.text.as_str()).collect::<String>() == "╰ six")
        );
        let narrow = preview(&serde_json::json!({"body":[{"type":"text","text":"x"}]}), 3);
        assert_eq!(narrow[0][0].text, "╰ ");
        assert!(
            preview(&serde_json::json!({"body":[{"type":"text","text":"x"}]}), 0)
                .iter()
                .all(|line| line.is_empty())
        );
        assert!(
            crate::terminal::frontend::styled::spans_width(
                &preview(&serde_json::json!({"body":[{"type":"text","text":"x"}]}), 1)[0]
            ) <= 1
        );
    }
}
