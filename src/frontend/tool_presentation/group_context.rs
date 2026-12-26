//! Structured group context for the public `tool_group` UI hook.
//!
//! The projection stays bounded and contains only facts already parsed from
//! recorded calls and outcomes. Full arguments and results remain in
//! [`super::ToolPresentation`].

use serde::Serialize;
use serde_json::Value;

use super::{
    DiffLineKind, DiffRow, PresentationLimits, TAB_REPLACEMENT, ToolHeaderContext, ToolInput,
    ToolKind, ToolPresentation, ToolState, ToolSummaryDetail,
};
use crate::terminal::frontend::render::markdown::MarkdownStyle;
use crate::terminal::frontend::render::markdown::highlight::CodeHighlighter;
use crate::terminal::frontend::styled::{Span, strip_escape_sequences, tokens};

const FIELD_TEXT_LIMIT: usize = 512;
/// Most child records one group call carries to a preset.
const MAX_GROUP_CHILDREN: usize = 20;
/// Most rows of the recorded output's end one group call carries, so a
/// preset can show a tail when the bounded head is cut.
const OUTPUT_TAIL_ROWS: usize = 16;
const ELLIPSIS: &str = "…";

#[derive(Debug, Serialize)]
struct GroupSpan {
    text: String,
    token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    changed: Option<bool>,
}

#[derive(Debug, Serialize)]
struct GroupDiffRow {
    number: usize,
    sign: char,
    spans: Vec<GroupSpan>,
}

/// Bounded structured context for one recorded tool call in a tool group.
pub(super) fn tool_detail_context(tool: &ToolPresentation, width: usize) -> Value {
    let args = serde_json::from_str::<Value>(&tool.raw_args).unwrap_or(Value::Null);
    let input = match &tool.input {
        ToolInput::Read { path, range } => {
            serde_json::json!({"path": path, "offset": range.and_then(|range| range.offset), "limit": range.and_then(|range| range.limit)})
        }
        ToolInput::Edit { path, diff } => {
            serde_json::json!({"path": path, "diff": diff.as_ref().map(|diff| diff.rows.iter().map(|row| serde_json::json!({"number": row.new_line.or(row.old_line).unwrap_or(0), "sign": row.sign.to_string(), "text": row.text})).collect::<Vec<_>>()).unwrap_or_default()})
        }
        ToolInput::Write { path, content } => serde_json::json!({"path": path, "content": content}),
        ToolInput::Shell { command } => serde_json::json!({"command": command}),
        ToolInput::CodeMode { code } => serde_json::json!({"code": code}),
        ToolInput::Mcp {
            server,
            tool,
            arguments,
        } => serde_json::json!({"server": server, "tool": tool, "arguments": arguments}),
        ToolInput::Generic { arguments } => serde_json::json!({"arguments": arguments}),
    };
    serde_json::json!({
        "name": tool.name,
        "call_id": tool.call_id,
        "kind": kind_name(tool.kind),
        "status": tool.state.style_status(),
        "width": width.max(1),
        "raw_args": tool.raw_args,
        "args": args,
        "input": input,
        "result": tool.result.as_ref().map(|result| serde_json::json!({"content": result.content})),
        "children": tool.children.iter().map(|child| serde_json::json!({
            "call_id": child.call_id, "name": child.name, "parent": child.parent,
            "kind": kind_name(child.kind), "status": child.state.style_status()
        })).collect::<Vec<_>>(),
    })
}

/// Display context for one tool row. Every string is stripped of escape
/// sequences so no preset sees them; the stored record is untouched.
pub(super) fn group_call_context(tool: &ToolPresentation, limits: &PresentationLimits) -> Value {
    let mut context = group_call_context_raw(tool, limits);
    strip_escape_strings(&mut context);
    context
}

fn strip_escape_strings(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let std::borrow::Cow::Owned(clean) = strip_escape_sequences(text) {
                *text = clean;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_escape_strings),
        Value::Object(map) => map.values_mut().for_each(strip_escape_strings),
        _ => {}
    }
}

fn group_call_context_raw(tool: &ToolPresentation, limits: &PresentationLimits) -> Value {
    let summary = tool.summary_with(limits);
    let field_limit = FIELD_TEXT_LIMIT.max(limits.max_argument_bytes);

    let path = match &tool.input {
        ToolInput::Read { path, .. }
        | ToolInput::Edit { path, .. }
        | ToolInput::Write { path, .. } => path.as_deref(),
        _ => None,
    }
    .map(bounded_path)
    .unwrap_or_default();

    let (command, code) = match &tool.input {
        ToolInput::Shell { command } => (
            truncate_field(command.as_deref().unwrap_or(""), field_limit),
            String::new(),
        ),
        ToolInput::CodeMode { code } => (
            String::new(),
            truncate_field(code.as_deref().unwrap_or(""), field_limit),
        ),
        _ => (String::new(), String::new()),
    };
    // Display context only: escape sequences never reach Lua or the highlighter.
    let command = strip_escape_sequences(&command).into_owned();
    let code = strip_escape_sequences(&code).into_owned();
    let command_spans = highlight_code(&command, "bash");
    let code_spans = highlight_code(&code, "javascript");

    let (bounded_output, recorded_omitted_bytes) = match &summary.detail {
        ToolSummaryDetail::Shell {
            output,
            recorded_omitted_bytes,
            ..
        } => (output, *recorded_omitted_bytes),
        ToolSummaryDetail::Read { result, .. }
        | ToolSummaryDetail::Edit { result, .. }
        | ToolSummaryDetail::Write { result, .. }
        | ToolSummaryDetail::CodeMode { result, .. }
        | ToolSummaryDetail::Mcp { result, .. }
        | ToolSummaryDetail::Generic { result } => (result, None),
    };
    let output = bounded_output
        .as_ref()
        .map(|bounded| bounded.text.clone())
        .unwrap_or_default();
    let exact_output_counts = recorded_omitted_bytes.is_none();
    let output_line_count = if exact_output_counts {
        Some(
            bounded_output
                .as_ref()
                .map(|bounded| bounded.line_count)
                .unwrap_or(0),
        )
    } else {
        None
    };
    let output_nonempty_line_count = if exact_output_counts {
        Some(
            bounded_output
                .as_ref()
                .map(|bounded| bounded.nonempty_line_count)
                .unwrap_or(0),
        )
    } else {
        None
    };
    // Exact totals of the whole body, so a preset can count what it cuts
    // even though the carried head is bounded. Trailing blank rows are not
    // counted, matching what `kit.output_rows` keeps.
    let body = match (&tool.input, &tool.result) {
        (ToolInput::Shell { .. }, Some(result)) => {
            crate::terminal::frontend::tool_presentation::parse_shell_output(&result.content).0
        }
        (_, Some(result)) => result.content.clone(),
        (_, None) => String::new(),
    };
    let mut body_rows: Vec<&str> = body.lines().collect();
    while body_rows.last().is_some_and(|row| row.is_empty()) {
        body_rows.pop();
    }
    let output_lines = body_rows.len();
    let output_tail: Vec<&str> = body_rows
        .iter()
        .rev()
        .take(OUTPUT_TAIL_ROWS)
        .rev()
        .copied()
        .collect();
    let output_total_bytes = bounded_output
        .as_ref()
        .map(|bounded| bounded.total_bytes)
        .unwrap_or(0);
    let output_omitted_bytes = bounded_output
        .as_ref()
        .map(|bounded| bounded.omitted_bytes)
        .unwrap_or(0);
    let output_truncated = bounded_output
        .as_ref()
        .is_some_and(|bounded| bounded.truncated)
        || recorded_omitted_bytes.is_some();

    let code_lines = match &tool.input {
        ToolInput::CodeMode { code: Some(code) } => line_count(code),
        _ => 0,
    };
    let (added, removed, more, diff) = match &summary.detail {
        ToolSummaryDetail::Edit {
            path,
            additions,
            removals,
            rows,
            omitted_diff_rows,
            ..
        } => (
            *additions,
            *removals,
            *omitted_diff_rows,
            highlight_diff_rows(path.as_deref(), rows),
        ),
        _ => match &tool.input {
            ToolInput::Write { path, content } => {
                let content = content.as_deref();
                let added = content.map(line_count).unwrap_or(0);
                let rows = content
                    .map(|content| write_diff_rows(path.as_deref(), content, limits.max_diff_rows))
                    .unwrap_or_default();
                (added, 0, added.saturating_sub(rows.len()), rows)
            }
            _ => (0, 0, 0, Vec::new()),
        },
    };

    let diff_rows = diff.len() + more;
    let children_count = tool.children.len();
    let children_failed = tool
        .children
        .iter()
        .filter(|child| matches!(child.state, ToolState::Failed | ToolState::Rejected))
        .count();
    // Bounded child records (name and status only); the counts above stay
    // exact even when more children than this are recorded.
    let children: Vec<Value> = tool
        .children
        .iter()
        .take(MAX_GROUP_CHILDREN)
        .map(|child| {
            serde_json::json!({
                "name": truncate_field(&child.name, FIELD_TEXT_LIMIT),
                "status": child.state.style_status(),
            })
        })
        .collect();

    let ToolHeaderContext {
        name,
        label,
        status,
        argument,
        summary,
        exit,
        nested,
    } = tool.header_context_with(limits);

    // What the collapsed body should show, so a preset can lay out a tool it
    // has never heard of without switching on the name.
    let body = if !diff.is_empty() {
        "diff"
    } else if !code.is_empty() {
        "code"
    } else if !output.is_empty() {
        "text"
    } else {
        "none"
    };
    let arguments = match tool.kind {
        ToolKind::Generic | ToolKind::Mcp => tool.display_arguments(limits.max_argument_bytes).rest,
        _ => String::new(),
    };
    let server = match &tool.input {
        ToolInput::Mcp { server, .. } => server.as_str(),
        _ => "",
    };

    let mut context = serde_json::json!({
        "name": name,
        "label": label,
        "server": server,
        "arguments": arguments,
        "body": body,
        "status": status,
        "argument": argument,
        "summary": summary,
        "nested": nested,
        "kind": kind_name(tool.kind),
        "path": path,
        "command": command,
        "code": code,
        "output": output,
        "output_line_count": output_line_count,
        "output_lines": output_lines,
        "output_tail": output_tail,
        "output_nonempty_line_count": output_nonempty_line_count,
        "output_total_bytes": output_total_bytes,
        "output_omitted_bytes": output_omitted_bytes,
        "output_recorded_omitted_bytes": recorded_omitted_bytes.unwrap_or(0),
        "output_truncated": output_truncated,
        "children_count": children_count,
        "children_failed": children_failed,
        "children": children,
        "added": added,
        "removed": removed,
        "more": more,
        "diff_rows": diff_rows,
        "diff": diff,
        "code_lines": code_lines,
        "command_spans": command_spans,
        "code_spans": code_spans,
    });
    if let Some(exit) = exit
        && let Some(object) = context.as_object_mut()
    {
        object.insert("exit".to_string(), Value::String(exit));
    }
    context
}

fn kind_name(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Write => "write",
        ToolKind::Shell => "shell",
        ToolKind::CodeMode => "codemode",
        ToolKind::Mcp => "mcp",
        ToolKind::Generic => "generic",
    }
}

fn line_count(text: &str) -> usize {
    text.lines().count()
}

fn bounded_path(path: &str) -> String {
    if path.len() <= FIELD_TEXT_LIMIT {
        return path.to_string();
    }
    let budget = FIELD_TEXT_LIMIT.saturating_sub(ELLIPSIS.len());
    let mut start = path.len().saturating_sub(budget);
    while start < path.len() && !path.is_char_boundary(start) {
        start += 1;
    }
    let mut bounded = String::with_capacity(ELLIPSIS.len() + path.len().saturating_sub(start));
    bounded.push_str(ELLIPSIS);
    bounded.push_str(&path[start..]);
    bounded
}

fn truncate_field(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let budget = max_bytes.saturating_sub(ELLIPSIS.len());
    if budget == 0 {
        return String::new();
    }
    let mut end = budget;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = String::with_capacity(end + ELLIPSIS.len());
    bounded.push_str(&text[..end]);
    bounded.push_str(ELLIPSIS);
    bounded
}

fn file_extension(path: &str) -> Option<&str> {
    let name = path.rsplit(|ch| ch == '/' || ch == '\\').next()?;
    let (_, extension) = name.rsplit_once('.')?;
    (!extension.is_empty()).then_some(extension)
}

fn highlight_code(text: &str, language: &str) -> Vec<GroupSpan> {
    if text.is_empty() {
        return Vec::new();
    }
    let style = MarkdownStyle::default();
    let mut highlighter = CodeHighlighter::new(Some(language));
    let mut spans = Vec::new();
    for segment in text.split_inclusive('\n') {
        for span in highlighter.highlight_line(segment, &style) {
            push_group_span(&mut spans, &span.text, span.token.as_str(), None);
        }
        let ending = if segment.ends_with("\r\n") {
            Some("\r\n")
        } else if segment.ends_with('\n') {
            Some("\n")
        } else {
            None
        };
        if let Some(ending) = ending {
            push_group_span(&mut spans, ending, tokens::MARKDOWN_CODE, None);
        }
    }
    spans
}

fn write_diff_rows(path: Option<&str>, content: &str, limit: usize) -> Vec<GroupDiffRow> {
    if limit == 0 {
        return Vec::new();
    }
    let style = MarkdownStyle::default();
    let mut highlighter = CodeHighlighter::new(path.and_then(file_extension));
    content
        .lines()
        .take(limit)
        .enumerate()
        .map(|(index, line)| {
            let bounded = truncate_field(line, FIELD_TEXT_LIMIT);
            let text = bounded.replace('\t', TAB_REPLACEMENT);
            let spans = highlight_to_group_spans(highlighter.highlight_line(&text, &style), &[]);
            GroupDiffRow {
                number: index + 1,
                sign: '+',
                spans,
            }
        })
        .collect()
}

fn highlight_diff_rows(path: Option<&str>, rows: &[DiffRow]) -> Vec<GroupDiffRow> {
    let style = MarkdownStyle::default();
    let language = path.and_then(file_extension);
    let mut old_highlighter = CodeHighlighter::new(language);
    let mut new_highlighter = CodeHighlighter::new(language);
    let texts: Vec<String> = rows
        .iter()
        .map(|row| truncate_field(&row.text, FIELD_TEXT_LIMIT))
        .collect();
    let mut changed = vec![Vec::new(); rows.len()];
    mark_inline_changes(rows, &texts, &mut changed);
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let text = &texts[index];
            let highlighted = match row.kind {
                DiffLineKind::Context => {
                    let _ = old_highlighter.highlight_line(text, &style);
                    new_highlighter.highlight_line(text, &style)
                }
                DiffLineKind::Removal => old_highlighter.highlight_line(text, &style),
                DiffLineKind::Addition => new_highlighter.highlight_line(text, &style),
            };
            let spans = highlight_to_group_spans(highlighted, &changed[index]);
            GroupDiffRow {
                number: row.new_line.or(row.old_line).unwrap_or(0),
                sign: row.sign,
                spans,
            }
        })
        .collect()
}

fn mark_inline_changes(rows: &[DiffRow], texts: &[String], changed: &mut [Vec<(usize, usize)>]) {
    let mut index = 0;
    while index < rows.len() {
        if rows[index].kind == DiffLineKind::Context {
            index += 1;
            continue;
        }
        let start = index;
        while index < rows.len() && rows[index].kind != DiffLineKind::Context {
            index += 1;
        }
        let mut removals = Vec::new();
        let mut additions = Vec::new();
        for row_index in start..index {
            match rows[row_index].kind {
                DiffLineKind::Removal => removals.push(row_index),
                DiffLineKind::Addition => additions.push(row_index),
                DiffLineKind::Context => {}
            }
        }
        for (removal, addition) in removals.into_iter().zip(additions) {
            let (old_ranges, new_ranges) = inline_changed_ranges(&texts[removal], &texts[addition]);
            changed[removal] = old_ranges;
            changed[addition] = new_ranges;
        }
    }
}

fn inline_changed_ranges(old: &str, new: &str) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
    let mut prefix = 0;
    for (old_char, new_char) in old.chars().zip(new.chars()) {
        if old_char != new_char {
            break;
        }
        prefix += old_char.len_utf8();
    }
    let old_rest = &old[prefix..];
    let new_rest = &new[prefix..];
    let mut suffix = 0;
    for (old_char, new_char) in old_rest.chars().rev().zip(new_rest.chars().rev()) {
        if old_char != new_char {
            break;
        }
        suffix += old_char.len_utf8();
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    (
        if old_end > prefix {
            vec![(prefix, old_end)]
        } else {
            Vec::new()
        },
        if new_end > prefix {
            vec![(prefix, new_end)]
        } else {
            Vec::new()
        },
    )
}

fn highlight_to_group_spans(spans: Vec<Span>, changed: &[(usize, usize)]) -> Vec<GroupSpan> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for span in spans {
        let span_start = offset;
        let span_end = offset + span.text.len();
        offset = span_end;
        let token = span.token.as_str();
        if changed.is_empty() {
            push_group_span(&mut out, &span.text, token, None);
            continue;
        }
        let mut cursor = span_start;
        for &(range_start, range_end) in changed {
            if range_end <= span_start || range_start >= span_end {
                continue;
            }
            let start = range_start.max(span_start).max(cursor);
            let end = range_end.min(span_end);
            if end <= cursor {
                continue;
            }
            if start > cursor {
                push_group_span(
                    &mut out,
                    &span.text[cursor - span_start..start - span_start],
                    token,
                    None,
                );
            }
            push_group_span(
                &mut out,
                &span.text[start - span_start..end - span_start],
                token,
                Some(true),
            );
            cursor = end;
        }
        if cursor < span_end {
            push_group_span(
                &mut out,
                &span.text[cursor - span_start..span_end - span_start],
                token,
                None,
            );
        }
    }
    out
}

fn push_group_span(spans: &mut Vec<GroupSpan>, text: &str, token: &str, changed: Option<bool>) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.token == token
        && last.changed == changed
    {
        last.text.push_str(text);
        return;
    }
    spans.push(GroupSpan {
        text: text.to_string(),
        token: token.to_string(),
        changed,
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::contracts::{Call, ChildCallRecord, Outcome, Status};

    fn presentation(call: Call, outcome: Option<Outcome>) -> ToolPresentation {
        ToolPresentation::from_recorded(&call, outcome.as_ref())
    }

    fn call(name: &str, args: Value) -> Call {
        Call {
            id: "call-1".to_string(),
            name: name.to_string(),
            args: args.to_string(),
        }
    }

    #[test]
    fn group_context_includes_header_fields_and_always_present_fields() {
        let tool = presentation(
            call("read", json!({"path": "src/lib.rs"})),
            Some(Outcome::new(
                "call-1",
                Status::Succeeded,
                "one\ntwo\nthree\n",
            )),
        );
        let context = group_call_context(&tool, &PresentationLimits::default());
        let header = serde_json::to_value(tool.header_context()).expect("header serializes");
        let object = context.as_object().expect("context object");
        for key in ["name", "status", "argument", "summary", "nested"] {
            assert_eq!(object.get(key), header.get(key), "field {key}");
        }
        assert!(!object.contains_key("exit"));
        assert_eq!(object["kind"], "read");
        assert_eq!(object["path"], "src/lib.rs");
        assert_eq!(object["command"], "");
        assert_eq!(object["code"], "");
        assert_eq!(object["output"], "one\ntwo\nthree\n");
        assert_eq!(object["children_count"], 0);
        assert_eq!(object["children_failed"], 0);
        assert_eq!(object["added"], 0);
        assert_eq!(object["removed"], 0);
        assert_eq!(object["more"], 0);
        assert_eq!(object["diff"], json!([]));
        assert_eq!(object["command_spans"], json!([]));
        assert_eq!(object["code_spans"], json!([]));
    }

    #[test]
    fn group_context_bounds_path_preserving_basename_and_tokenizes_command() {
        let long_path = format!("{}/{}", "very/long/".repeat(80), "script.sh");
        assert!(long_path.len() > 512);
        let read = presentation(
            call("read", json!({"path": long_path})),
            Some(Outcome::new("call-1", Status::Succeeded, "contents")),
        );
        let read_context = group_call_context(&read, &PresentationLimits::default());
        let path = read_context["path"].as_str().unwrap();
        assert!(path.len() <= 512);
        assert!(path.ends_with("/script.sh"));
        assert!(path.starts_with('…'));

        let command = format!("echo {} && echo done", "x".repeat(600));
        let mut outcome = Outcome::new("call-1", Status::Succeeded, "ok\nexit status: 0");
        outcome.children = vec![
            ChildCallRecord::new("c1", "grep", "call-1", Status::Succeeded),
            ChildCallRecord::new("c2", "grep", "call-1", Status::Failed),
            ChildCallRecord::new("c3", "grep", "call-1", Status::Rejected),
        ];
        let shell = presentation(call("shell", json!({"command": command})), Some(outcome));
        let context = group_call_context(&shell, &PresentationLimits::default());
        assert_eq!(context["exit"], "exit 0");
        assert_eq!(context["output"], "ok");
        assert_eq!(context["children_count"], 3);
        assert_eq!(context["children_failed"], 2);
        let displayed = context["command"].as_str().unwrap();
        assert!(displayed.len() <= 512);
        assert!(displayed.ends_with('…'));
        let spans = context["command_spans"].as_array().unwrap();
        assert!(spans.iter().any(|span| span["token"] == "syntax.function"));
        let joined: String = spans
            .iter()
            .map(|span| span["text"].as_str().unwrap())
            .collect();
        assert_eq!(joined, displayed);
    }

    #[test]
    fn group_context_highlights_multiline_code_mode_and_preserves_newlines() {
        let code = "function add(a, b) {\n  return a + b;\n}\n";
        let tool = presentation(
            call("codemode", json!({"code": code})),
            Some(Outcome::new("call-1", Status::Succeeded, "result")),
        );
        let context = group_call_context(&tool, &PresentationLimits::default());
        assert_eq!(context["kind"], "codemode");
        assert_eq!(context["code"], code);
        let joined: String = context["code_spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|span| span["text"].as_str().unwrap())
            .collect();
        assert_eq!(joined, code);
        let tokens: Vec<&str> = context["code_spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|span| span["token"].as_str().unwrap())
            .collect();
        assert!(tokens.contains(&"syntax.keyword"));
        assert!(tokens.contains(&tokens::MARKDOWN_CODE));
    }

    #[test]
    fn group_context_edit_diff_uses_relative_numbers_inline_changes_and_highlighting() {
        let old = "fn one() {}\nfn two() {}\nfn three() {}\n";
        let new = "fn one() {}\nfn two(x: u8) {}\nfn three() {}\n";
        let tool = presentation(
            call(
                "edit",
                json!({"path": "src/lib.rs", "old": old, "new": new}),
            ),
            Some(Outcome::new("call-1", Status::Succeeded, "ok")),
        );
        let context = group_call_context(&tool, &PresentationLimits::default());
        assert_eq!(context["kind"], "edit");
        assert_eq!(context["path"], "src/lib.rs");
        assert_eq!(context["added"], 1);
        assert_eq!(context["removed"], 1);
        assert_eq!(context["more"], 0);
        let rows = context["diff"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["sign"], " ");
        assert_eq!(rows[0]["number"], 1);
        assert_eq!(rows[2]["sign"], "+");
        assert_eq!(rows[2]["number"], 2);
        let removed = rows[1]["spans"].as_array().unwrap();
        assert!(removed.iter().all(|span| span.get("changed").is_none()));
        let added = rows[2]["spans"].as_array().unwrap();
        let changed: String = added
            .iter()
            .filter(|span| span.get("changed") == Some(&Value::Bool(true)))
            .map(|span| span["text"].as_str().unwrap())
            .collect();
        assert_eq!(changed, "x: u8");
        assert_eq!(rows[2]["spans"][0]["token"], "syntax.keyword");
        assert!(
            rows[3]["spans"]
                .as_array()
                .unwrap()
                .iter()
                .all(|span| span.get("changed").is_none())
        );
    }

    #[test]
    fn group_context_write_emits_bounded_added_rows_without_inline_changes() {
        let content = (1..=30)
            .map(|line| format!("let value_{line} = {line};"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let tool = presentation(
            call("write", json!({"path": "src/model.rs", "content": content})),
            Some(Outcome::new("call-1", Status::Succeeded, "wrote file")),
        );
        let context = group_call_context(&tool, &PresentationLimits::default());
        assert_eq!(context["kind"], "write");
        assert_eq!(context["added"], 30);
        assert_eq!(context["removed"], 0);
        assert_eq!(context["more"], 14);
        assert_eq!(context["output"], "wrote file");
        let rows = context["diff"].as_array().unwrap();
        assert_eq!(rows.len(), 16);
        assert_eq!(rows[0]["number"], 1);
        assert_eq!(rows[0]["sign"], "+");
        assert_eq!(rows[15]["number"], 16);
        assert!(
            rows[0]["spans"]
                .as_array()
                .unwrap()
                .iter()
                .any(|span| span["token"] == "syntax.keyword")
        );
        assert!(rows.iter().all(|row| {
            row["spans"]
                .as_array()
                .unwrap()
                .iter()
                .all(|span| span.get("changed").is_none())
        }));
    }

    #[test]
    fn group_context_bounds_single_huge_preview_line() {
        let huge = format!("let value = {};", "x".repeat(5_000));
        let write = presentation(
            call("write", json!({"path": "src/model.rs", "content": huge})),
            Some(Outcome::new("call-1", Status::Succeeded, "wrote file")),
        );
        let write_context = group_call_context(&write, &PresentationLimits::default());
        assert_eq!(write_context["added"], 1);
        let write_rows = write_context["diff"].as_array().unwrap();
        assert_eq!(write_rows.len(), 1);
        let write_text: String = write_rows[0]["spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|span| span["text"].as_str().unwrap())
            .collect();
        assert!(write_text.len() <= FIELD_TEXT_LIMIT);
        assert!(write_text.ends_with('…'));

        let edit = presentation(
            call(
                "edit",
                json!({
                    "path": "src/model.rs",
                    "old": "let value = 1;",
                    "new": huge,
                }),
            ),
            Some(Outcome::new("call-1", Status::Succeeded, "ok")),
        );
        let edit_context = group_call_context(&edit, &PresentationLimits::default());
        let edit_rows = edit_context["diff"].as_array().unwrap();
        let edit_text: String = edit_rows
            .iter()
            .filter(|row| row["sign"] == "+")
            .flat_map(|row| row["spans"].as_array().unwrap())
            .map(|span| span["text"].as_str().unwrap())
            .collect();
        assert!(edit_text.len() <= FIELD_TEXT_LIMIT);
        assert!(edit_text.ends_with('…'));
    }

    #[test]
    fn output_total_and_tail_come_from_the_whole_body_not_the_bounded_head() {
        let mut body = String::new();
        for line in 1..=30 {
            body.push_str(&format!("line {line:02} {}\n", "x".repeat(40)));
        }
        let shell = presentation(
            call("shell", json!({"command": "seq 30"})),
            Some(Outcome::new(
                "call-1",
                Status::Succeeded,
                &format!("{body}exit status: 0"),
            )),
        );
        let context = group_call_context(&shell, &PresentationLimits::default());
        assert_eq!(context["output_truncated"], true, "the head is bounded");
        assert_eq!(context["output_lines"], 30, "exact total of the body");
        let tail = context["output_tail"].as_array().expect("tail rows");
        assert_eq!(tail.len(), OUTPUT_TAIL_ROWS);
        assert!(
            tail[tail.len() - 1]
                .as_str()
                .unwrap()
                .starts_with("line 30 ")
        );
        assert!(tail[0].as_str().unwrap().starts_with("line 15 "));
        assert!(context["output"].as_str().unwrap().starts_with("line 01 "));
    }

    #[test]
    fn code_and_diff_totals_count_rows_that_are_cut_from_the_context() {
        let code: String = (1..=40)
            .map(|line| format!("let v{line} = {line};\n"))
            .collect();
        let run = presentation(
            call("codemode", json!({"code": code})),
            Some(Outcome::new("call-1", Status::Succeeded, "ok")),
        );
        let run_context = group_call_context(&run, &PresentationLimits::default());
        assert_eq!(run_context["code_lines"], 40);

        let write_body: String = (1..=25).map(|line| format!("row {line}\n")).collect();
        let write = presentation(
            call(
                "write",
                json!({"path": "notes/a.md", "content": write_body}),
            ),
            Some(Outcome::new("call-1", Status::Succeeded, "ok")),
        );
        let write_context = group_call_context(&write, &PresentationLimits::default());
        assert_eq!(write_context["diff_rows"], 25);
        assert_eq!(write_context["diff"].as_array().unwrap().len(), 16);
    }
}
