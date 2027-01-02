//! Native visual language: the look Mote draws when no UI plugin supplies a
//! surface. Pure functions only: no I/O, no Lua, no clock. The specification
//! is `docs/design/visual-language.md`.

use std::collections::HashMap;

use crate::call_arguments::argument_block;
use crate::contracts::{AgentMessage, Call, MessageStatus, Outcome, PendingInput, PendingKind};
use crate::sanitize::sanitize_text;
use crate::terminal::frontend::composer::ComposerPresentation;
use crate::terminal::frontend::render::{apply_message_prefix, message_body_width};
use crate::terminal::frontend::spacing::DEFAULT_GAP;
use crate::terminal::frontend::styled::{
    Attributes, Padding, SemanticToken, Span, StyledLine, Token, display_width, tokens,
    truncate_spans, truncate_text, wrap_styled_line,
};
use crate::terminal::frontend::tool_presentation::{
    PresentationLimits, ToolChild, ToolHeaderContext, ToolInput, ToolKind, ToolPresentation,
    ToolState, diff_styled_lines, split_mcp_name,
};
use crate::terminal::frontend::ui_helpers::strip_ansi;

/// Placeholder shown in the default composer.
pub const COMPOSER_PLACEHOLDER: &str = "Write a message…";

const GLYPH_WAITING: &str = "·";
const GLYPH_DONE: &str = "•";
const GLYPH_FAILED: &str = "×";
/// Frames of the activity mote, cycled by the caller's frame counter.
/// Elapsed time is shown from one second on.
const ELAPSED_THRESHOLD_MS: u64 = 1_000;
/// Body rows are indented under the label when there is room for it.
const BODY_INDENT: usize = 3;
const BODY_INDENT_MIN_WIDTH: usize = 24;
/// Bands keep their vertical padding from this width on.
pub const BAND_VERTICAL_MIN_WIDTH: usize = 24;
/// Gutter before the glyph: column 0 is empty, the glyph sits at column 1.
const GUTTER: &str = " ";
/// Columns used by gutter, glyph and the space after it.
const HEADER_LEAD: usize = 3;
/// Collapsed body limits, from the specification's table.
const HEAD_DIFF_ROWS: usize = 12;
const HEAD_CODE_ROWS: usize = 8;
const TAIL_OUTPUT_ROWS: usize = 5;
const FAILURE_ROWS: usize = 8;
const HEAD_TEXT_ROWS: usize = 4;
/// Newest bytes of tool output considered for one body. Counts are taken
/// over this window, so very long output is announced from its tail.
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Most rows shown for a body when expanded; the newest rows are kept.
const MAX_EXPANDED_ROWS: usize = 500;
const EXPAND_HINT: &str = "(ctrl+o to expand)";

/// Rows for a run of adjacent calls, with the default gap. See
/// [`render_tool_group_with_gap`].
pub fn render_tool_group(
    calls: &[ToolPresentation],
    elapsed_ms: &HashMap<String, u64>,
    width: usize,
    expanded: bool,
) -> Vec<StyledLine> {
    render_tool_group_with_gap(calls, elapsed_ms, width, expanded, DEFAULT_GAP)
}

/// Rows for a run of adjacent calls. `gap` blank rows separate a call that
/// shows a body from its neighbours (the configured transcript gap); one-row
/// calls stack tightly. The result has no leading or trailing blank row.
/// `calls` must already carry any display hint (see
/// [`ToolPresentation::with_display`]).
pub fn render_tool_group_with_gap(
    calls: &[ToolPresentation],
    elapsed_ms: &HashMap<String, u64>,
    width: usize,
    expanded: bool,
    gap: usize,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut out = Vec::new();
    let mut previous_has_body: Option<bool> = None;
    for tool in calls {
        let block = render_call(tool, elapsed_ms, width, expanded);
        if let Some(previous) = previous_has_body
            && (previous || block.has_body)
        {
            out.extend((0..gap).map(|_| StyledLine::default()));
        }
        previous_has_body = Some(block.has_body);
        out.extend(block.rows);
    }
    out
}

/// Queued messages, one muted row each: steering as ` ↳ text`, follow-ups
/// as ` ↳ 1. text` (numbered from 1, the numbers `/remove-followup` takes).
/// A paused queue starts with a row saying how to run it.
pub fn queue_lines(pending: &[PendingInput], width: usize, gutter: usize) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut out = Vec::new();
    let indent = " ".repeat(gutter);
    if pending.iter().any(|item| item.is_held()) {
        let line = StyledLine::new(vec![Span::new(
            format!("{indent}paused · /resume-followups runs the queue"),
            Token::new(tokens::TEXT_MUTED),
        )]);
        out.extend(wrap_styled_line(&line, width));
    }
    let mut number = 0;
    for item in pending {
        let label = match item.kind {
            PendingKind::Steering => String::new(),
            PendingKind::FollowUp { .. } => {
                number += 1;
                format!("{number}. ")
            }
        };
        let line = StyledLine::new(vec![Span::new(
            format!("{indent}↳ {label}{}", clean_line(&item.shown())),
            Token::new(tokens::TEXT_MUTED),
        )]);
        out.extend(wrap_styled_line(&line, width));
    }
    out
}

/// Tinted band behind the user's messages: padding one column on each side
/// and one tinted row above and below. The marker is a single gutter space.
pub fn user_message_prefix() -> Vec<StyledLine> {
    vec![StyledLine {
        spans: vec![Span::new(" ", Token::default())],
        padding: Padding::new(1, 1, 1, 1),
        background: Some(Token::new(tokens::MESSAGE_USER_BACKGROUND)),
        ..StyledLine::default()
    }]
}

/// Default composer: the same band as user messages, no border and no
/// prompt glyph.
///
/// Below 24 columns the band loses its vertical padding.
pub fn default_composer_presentation(width: usize) -> ComposerPresentation {
    let vertical = if width < BAND_VERTICAL_MIN_WIDTH {
        0
    } else {
        1
    };
    ComposerPresentation {
        prompt: String::new(),
        placeholder: COMPOSER_PLACEHOLDER.to_string(),
        border: false,
        background: Some(SemanticToken::MessageUserBackground),
        padding: Padding::new(vertical, 1, vertical, 1),
        ..ComposerPresentation::default()
    }
}

/// Header row of one call without its body: live call rows and assistant
/// calls shown as a single row.
pub fn call_header(tool: &ToolPresentation, width: usize) -> StyledLine {
    let limits = PresentationLimits::default();
    let context = tool.header_context_with(&limits);
    header_row(tool, &context, None, false, width, &limits)
}

/// Header row of a call followed by its child calls, without a body.
pub fn call_header_rows(tool: &ToolPresentation, width: usize) -> Vec<StyledLine> {
    let mut rows = vec![call_header(tool, width)];
    rows.extend(
        tool.children
            .iter()
            .map(|child| child_row(child, width, false)),
    );
    rows
}

/// Rows for a recorded assistant call with no outcome yet.
pub fn call_rows(call: &Call, width: usize) -> Vec<StyledLine> {
    let tool = ToolPresentation::from_recorded(call, None);
    render_tool_group(&[tool], &HashMap::new(), width, false)
}

/// Rows for a recorded outcome whose call is not in the same record. The
/// record names no tool, so the call is labelled `tool`.
pub fn outcome_rows(outcome: &Outcome, width: usize) -> Vec<StyledLine> {
    let call = Call {
        id: outcome.id.clone(),
        name: "tool".to_string(),
        args: String::new(),
    };
    let tool = ToolPresentation::from_recorded(&call, Some(outcome));
    render_tool_group(&[tool], &HashMap::new(), width, false)
}

/// Singular or plural "line" for a cut count.
/// A plugin's message to the agent: a heading behind `prefix`, and what goes
/// with it muted below, so it reads as neither the user nor the answer.
pub fn agent_message_rows(
    message: &AgentMessage,
    width: usize,
    prefix: &[StyledLine],
    expanded: bool,
) -> Vec<StyledLine> {
    let parts = message.parts();
    let body_width = message_body_width(width, prefix);
    let token = match parts.status {
        MessageStatus::Failed => tokens::ERROR,
        MessageStatus::Info | MessageStatus::Success => tokens::TEXT_SECONDARY,
    };
    let mut rows = text_rows(parts.title, body_width, token, "");
    rows.extend(select(
        text_rows(&strip_ansi(parts.body), body_width, tokens::TEXT_MUTED, ""),
        match (expanded, parts.tail) {
            (true, _) => Keep::All,
            (false, true) => Keep::Tail(TAIL_OUTPUT_ROWS),
            (false, false) => Keep::Head(HEAD_TEXT_ROWS),
        },
    ));
    let rows = rows.into_iter().map(|row| clip(row, body_width)).collect();
    apply_message_prefix(prefix, rows, true)
}

fn line_word(count: usize) -> &'static str {
    if count == 1 { "line" } else { "lines" }
}

struct Block {
    rows: Vec<StyledLine>,
    has_body: bool,
}

fn render_call(
    tool: &ToolPresentation,
    elapsed_ms: &HashMap<String, u64>,
    width: usize,
    expanded: bool,
) -> Block {
    let limits = if expanded {
        PresentationLimits::expanded()
    } else {
        PresentationLimits::default()
    };
    let context = tool.header_context_with(&limits);
    // Expanded output of a finished call lists the arguments under the header,
    // which then leaves them out.
    let listed = expanded && tool.state.is_terminal() && tool.lists_arguments();
    let mut rows = vec![header_row(
        tool,
        &context,
        elapsed_ms.get(&tool.call_id).copied(),
        listed,
        width,
        &limits,
    )];
    rows.extend(
        tool.children
            .iter()
            .map(|child| child_row(child, width, expanded)),
    );
    let mut body = if listed {
        argument_rows(tool, width)
    } else {
        Vec::new()
    };
    let output = body_rows(tool, width, expanded);
    if !body.is_empty() && !output.is_empty() {
        body.push(StyledLine::new(Vec::new()));
    }
    body.extend(output);
    let has_body = !body.is_empty();
    rows.extend(body);
    Block { rows, has_body }
}

fn glyph_for(state: ToolState) -> (&'static str, Token) {
    match state {
        ToolState::Running => (GLYPH_WAITING, Token::new(tokens::TOOL_RUNNING)),
        ToolState::Succeeded => (GLYPH_DONE, Token::new(tokens::TOOL_SUCCESS)),
        ToolState::Failed | ToolState::Rejected => (GLYPH_FAILED, Token::new(tokens::TOOL_ERROR)),
        ToolState::Interrupted => (GLYPH_FAILED, Token::new(tokens::TEXT_MUTED)),
        ToolState::Unresolved => (GLYPH_WAITING, Token::new(tokens::TEXT_MUTED)),
    }
}

/// Header row: `glyph label argument rest  meta`. Rest is cut first, then the
/// argument keeps its file name, and the whole row is clipped only as a last
/// resort. Meta is never cut before rest. `arguments_below` says that the body
/// lists the arguments.
fn header_row(
    tool: &ToolPresentation,
    context: &ToolHeaderContext,
    elapsed_ms: Option<u64>,
    arguments_below: bool,
    width: usize,
    limits: &PresentationLimits,
) -> StyledLine {
    let verb = tool.described.as_ref().map(|it| clean_line(&it.verb));
    let label = if let Some(verb) = verb.filter(|verb| !verb.is_empty()) {
        // The verb stands in for the name, and native names are lower case.
        let mut letters = verb.chars();
        let first = letters.next().into_iter().flat_map(char::to_lowercase);
        first.chain(letters).collect()
    } else if tool.kind == ToolKind::Shell && tool.display.label.is_none() {
        "$".to_string()
    } else {
        clean_line(&context.label)
    };
    let mut argument = clean_line(&context.argument);
    if let ToolInput::Read {
        path: Some(_),
        range: Some(range),
    } = &tool.input
        && tool.described.is_none()
    {
        argument.push_str(&range_suffix(range.offset, range.limit));
    }
    let mut rest = if arguments_below {
        String::new()
    } else {
        clean_line(&tool.header_rest(limits))
    };
    if tool.described.is_some() && !rest.is_empty() {
        // The tool's own words: say where the subject ends.
        rest.insert_str(0, "· ");
    }
    let meta = meta_text(tool, context.exit.as_deref(), elapsed_ms);
    let (glyph, glyph_token) = glyph_for(tool.state);
    let budget = width.saturating_sub(HEADER_LEAD).max(1);
    let server = mcp_server_prefix(tool);
    let parts = fit_header(&label, &server, &argument, &rest, &meta, budget);

    let mut spans = vec![
        Span::new(GUTTER, Token::default()),
        Span::new(glyph, glyph_token),
        Span::new(" ", Token::default()),
    ];
    for (text, role) in parts {
        spans.push(match role {
            HeaderPart::Label => Span::new(text, Token::new(tokens::TEXT_PRIMARY))
                .with_attributes(Attributes::bold()),
            HeaderPart::Argument => Span::new(text, Token::new(tokens::TEXT_SECONDARY)),
            HeaderPart::Rest | HeaderPart::Meta | HeaderPart::Server => {
                Span::new(text, Token::new(tokens::TEXT_MUTED))
            }
            HeaderPart::Plain => Span::new(text, Token::new(tokens::TEXT_PRIMARY)),
        });
    }
    clip(StyledLine::new(spans), width)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderPart {
    Server,
    Label,
    Argument,
    Rest,
    Meta,
    Plain,
}

/// `github:` before an MCP tool's label, empty for every other call.
fn mcp_server_prefix(tool: &ToolPresentation) -> String {
    if tool.kind != ToolKind::Mcp {
        return String::new();
    }
    let server = match &tool.input {
        ToolInput::Mcp { server, .. } => Some(server.as_str()),
        _ => split_mcp_name(&tool.name).map(|(server, _)| server),
    };
    match server.map(clean_line) {
        Some(server) if !server.is_empty() => format!("{server}:"),
        _ => String::new(),
    }
}

fn fit_header(
    label: &str,
    server: &str,
    argument: &str,
    rest: &str,
    meta: &str,
    budget: usize,
) -> Vec<(String, HeaderPart)> {
    let meta_part = if meta.is_empty() {
        String::new()
    } else {
        format!("  {meta}")
    };
    let build = |argument: &str, rest: &str| -> Vec<(String, HeaderPart)> {
        let mut parts = Vec::new();
        if !server.is_empty() {
            parts.push((server.to_string(), HeaderPart::Server));
        }
        parts.push((label.to_string(), HeaderPart::Label));
        if !argument.is_empty() {
            parts.push((format!(" {argument}"), HeaderPart::Argument));
        }
        if !rest.is_empty() {
            parts.push((format!(" {rest}"), HeaderPart::Rest));
        }
        if !meta_part.is_empty() {
            parts.push((meta_part.clone(), HeaderPart::Meta));
        }
        parts
    };
    let fits = |parts: &[(String, HeaderPart)]| {
        parts
            .iter()
            .map(|(text, _)| display_width(text))
            .sum::<usize>()
            <= budget
    };
    let full = build(argument, rest);
    if fits(&full) {
        return full;
    }
    // With no argument, the rest is all that says what was called: cut it
    // rather than leave it out.
    if argument.is_empty() && !rest.is_empty() {
        let used = display_width(server) + display_width(label) + 1 + display_width(&meta_part);
        let avail = budget.saturating_sub(used);
        if avail >= 1 {
            let parts = build("", &truncate_text(rest, avail, true));
            if fits(&parts) {
                return parts;
            }
        }
    }
    let without_rest = build(argument, "");
    if fits(&without_rest) {
        return without_rest;
    }
    if !argument.is_empty() {
        let used = display_width(server) + display_width(label) + 1 + display_width(&meta_part);
        let avail = budget.saturating_sub(used);
        if avail >= 1 {
            let shortened = shorten_argument(argument, avail);
            let parts = build(&shortened, "");
            if fits(&parts) {
                return parts;
            }
        }
    }
    let plain = if argument.is_empty() {
        format!("{server}{label}{meta_part}")
    } else {
        format!("{server}{label} {argument}{meta_part}")
    };
    vec![(truncate_text(&plain, budget, true), HeaderPart::Plain)]
}

/// Shorten an argument to `avail` columns. A path keeps its file name.
fn shorten_argument(argument: &str, avail: usize) -> String {
    if display_width(argument) <= avail {
        return argument.to_string();
    }
    if let Some(index) = argument.rfind('/') {
        let base = &argument[index + 1..];
        let candidate = format!("…/{base}");
        if display_width(&candidate) <= avail {
            return candidate;
        }
        return truncate_text(base, avail, true);
    }
    truncate_text(argument, avail, true)
}

fn range_suffix(offset: Option<usize>, limit: Option<usize>) -> String {
    match (offset, limit) {
        (None, None) => String::new(),
        (offset, Some(limit)) => {
            let start = offset.unwrap_or(1);
            format!(":{start}-{}", start + limit.max(1) - 1)
        }
        (Some(offset), None) => format!(":{offset}-"),
    }
}

fn meta_text(tool: &ToolPresentation, exit: Option<&str>, elapsed_ms: Option<u64>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let ToolInput::Edit {
        diff: Some(diff), ..
    } = &tool.input
        && (tool.state == ToolState::Succeeded || diff.additions + diff.removals > 0)
    {
        parts.push(format!("+{} -{}", diff.additions, diff.removals));
    }
    if let Some(exit) = exit
        && exit != "exit 0"
    {
        parts.push(clean_line(exit));
    }
    match tool.state {
        ToolState::Rejected => parts.push("denied".to_string()),
        ToolState::Interrupted => parts.push("cancelled".to_string()),
        ToolState::Unresolved => parts.push("unresolved".to_string()),
        _ => {}
    }
    if let Some(ms) = elapsed_ms
        && ms >= ELAPSED_THRESHOLD_MS
    {
        parts.push(format_elapsed(ms));
    }
    parts.join(" · ")
}

fn format_elapsed(ms: u64) -> String {
    if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        format!("{}m{:02}s", ms / 60_000, (ms / 1_000) % 60)
    }
}

/// A child call: a one-row call indented under its parent.
/// One child call as a one-row call indented under its parent. Expanded
/// rows also show the child's record id, muted.
pub(crate) fn child_row(child: &ToolChild, width: usize, expanded: bool) -> StyledLine {
    let (glyph, glyph_token) = glyph_for(child.state);
    let name = match split_mcp_name(&child.name) {
        Some((_, tool)) => tool.to_string(),
        None => child.name.clone(),
    };
    let mut spans = vec![
        Span::new("   ", Token::default()),
        Span::new(glyph, glyph_token),
        Span::new(" ", Token::default()),
        Span::new(clean_line(&name), Token::new(tokens::TEXT_SECONDARY)),
    ];
    let meta = match child.state {
        ToolState::Failed => "failed",
        ToolState::Rejected => "denied",
        ToolState::Interrupted => "cancelled",
        ToolState::Unresolved => "unresolved",
        _ => "",
    };
    if expanded && !child.call_id.is_empty() {
        spans.push(Span::new(
            format!(" {}", clean_line(&child.call_id)),
            Token::new(tokens::TEXT_MUTED),
        ));
    }
    if !meta.is_empty() {
        spans.push(Span::new(
            format!("  {meta}"),
            Token::new(tokens::TEXT_MUTED),
        ));
    }
    clip(StyledLine::new(spans), width)
}

#[derive(Clone, Copy)]
enum Keep {
    /// Keep the first `n` rows, announcing the rest after them.
    Head(usize),
    /// Keep the last `n` rows, announcing the earlier ones before them.
    Tail(usize),
    All,
}

/// Body rows below a call. Empty while the call is still running and for
/// reads that succeeded.
fn body_rows(tool: &ToolPresentation, width: usize, expanded: bool) -> Vec<StyledLine> {
    if !tool.state.is_terminal() {
        return Vec::new();
    }
    let indent = body_indent(width);
    let body_width = width.saturating_sub(indent).max(1);
    let keep = |collapsed: usize| {
        if expanded {
            Keep::All
        } else {
            Keep::Head(collapsed)
        }
    };
    let failed = matches!(
        tool.state,
        ToolState::Failed | ToolState::Rejected | ToolState::Interrupted
    );
    let rows = if failed {
        let Some(text) = output_text(tool) else {
            return Vec::new();
        };
        let keep = if expanded {
            Keep::All
        } else if error_comes_first(tool) {
            Keep::Head(FAILURE_ROWS)
        } else {
            Keep::Tail(FAILURE_ROWS)
        };
        select(text_rows(&text, body_width, tokens::TOOL_ERROR, ""), keep)
    } else {
        match (&tool.kind, &tool.input) {
            (ToolKind::Read, _) if !expanded => return Vec::new(),
            (
                ToolKind::Edit,
                ToolInput::Edit {
                    diff: Some(diff), ..
                },
            ) => {
                if diff.rows.is_empty() {
                    return Vec::new();
                }
                let shown = if expanded {
                    diff.rows
                        .len()
                        .min(PresentationLimits::expanded().max_diff_rows)
                } else {
                    diff.rows.len().min(HEAD_DIFF_ROWS)
                };
                let mut rows = diff_styled_lines(&diff.rows[..shown], body_width);
                let hidden = diff.rows.len() - shown;
                if hidden > 0 {
                    // The expand hint names an action that only collapsed
                    // output needs; expanded output says why it stops.
                    let hint = if expanded {
                        "(replay limit)"
                    } else {
                        EXPAND_HINT
                    };
                    rows.push(note_row(
                        &format!("… {hidden} more {} {hint}", line_word(hidden)),
                        body_width,
                    ));
                }
                rows
            }
            (
                ToolKind::Write,
                ToolInput::Write {
                    content: Some(content),
                    ..
                },
            ) => select(
                text_rows(content, body_width, tokens::DIFF_ADDED, "+ "),
                keep(HEAD_CODE_ROWS),
            ),
            (ToolKind::CodeMode, ToolInput::CodeMode { code: Some(code) }) => select(
                text_rows(code, body_width, tokens::TEXT_SECONDARY, ""),
                keep(HEAD_CODE_ROWS),
            ),
            (ToolKind::Shell, _) => {
                let Some(text) = output_text(tool) else {
                    return Vec::new();
                };
                let keep = if expanded {
                    Keep::All
                } else {
                    Keep::Tail(TAIL_OUTPUT_ROWS)
                };
                select(text_rows(&text, body_width, tokens::TEXT_MUTED, ""), keep)
            }
            (
                ToolKind::Read
                | ToolKind::Edit
                | ToolKind::Write
                | ToolKind::CodeMode
                | ToolKind::Mcp
                | ToolKind::Generic,
                _,
            ) => {
                let Some(text) = output_text(tool) else {
                    return Vec::new();
                };
                select(
                    text_rows(&text, body_width, tokens::TEXT_MUTED, ""),
                    keep(HEAD_TEXT_ROWS),
                )
            }
        }
    };
    indented(rows, width)
}

/// The arguments of a finished call, one to a line, as expanded output.
fn argument_rows(tool: &ToolPresentation, width: usize) -> Vec<StyledLine> {
    let block = argument_block(&tool.raw_args);
    let body_width = width.saturating_sub(body_indent(width)).max(1);
    let rows = text_rows(
        head_bytes(&block, MAX_BODY_BYTES),
        body_width,
        tokens::TOOL_ARGUMENT,
        "",
    );
    indented(select(rows, Keep::All), width)
}

/// Body rows placed under their header.
fn indented(rows: Vec<StyledLine>, width: usize) -> Vec<StyledLine> {
    let indent = body_indent(width);
    rows.into_iter()
        .map(|mut row| {
            if indent > 0 {
                row.spans
                    .insert(0, Span::new(" ".repeat(indent), Token::default()));
            }
            clip(row, width)
        })
        .collect()
}

fn body_indent(width: usize) -> usize {
    if width >= BODY_INDENT_MIN_WIDTH {
        BODY_INDENT
    } else {
        0
    }
}

/// Recorded output of a finished call, with shell exit lines removed and
/// bounded to the expanded limit. Tail-biased bounding keeps the newest bytes
/// of very long shell output.
fn output_text(tool: &ToolPresentation) -> Option<String> {
    let result = tool.result.as_ref()?;
    let content = match &tool.input {
        ToolInput::Shell { .. } => {
            crate::terminal::frontend::tool_presentation::parse_shell_output(&result.content).0
        }
        _ => result.content.clone(),
    };
    let text = strip_ansi(&content);
    if text.trim().is_empty() {
        return None;
    }
    let kept = if error_comes_first(tool) {
        head_bytes(&text, MAX_BODY_BYTES)
    } else {
        tail_bytes(&text, MAX_BODY_BYTES)
    };
    Some(kept.to_string())
}

/// A script's failure starts with its error, before what it had printed, so
/// its start is what to keep. Other failures end with theirs.
fn error_comes_first(tool: &ToolPresentation) -> bool {
    tool.kind == ToolKind::CodeMode && tool.state == ToolState::Failed
}

fn head_bytes(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn tail_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// Wrapped rows for each line of `text`, with `prefix` on the first row of
/// every line. Escape sequences and control characters are removed.
fn text_rows(text: &str, width: usize, token: &str, prefix: &str) -> Vec<StyledLine> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = clean_line(line);
        let styled = StyledLine::new(vec![Span::new(
            format!("{prefix}{line}"),
            Token::new(token),
        )]);
        rows.extend(wrap_styled_line(&styled, width));
    }
    rows
}

fn select(rows: Vec<StyledLine>, keep: Keep) -> Vec<StyledLine> {
    let total = rows.len();
    match keep {
        Keep::All if total > MAX_EXPANDED_ROWS => {
            let hidden = total - MAX_EXPANDED_ROWS;
            let mut out = vec![note_row(
                &format!("… {hidden} earlier {} (replay limit)", line_word(hidden)),
                usize::MAX,
            )];
            out.extend(rows.into_iter().skip(hidden));
            out
        }
        Keep::All => rows,
        Keep::Head(n) if total > n => {
            let hidden = total - n;
            let mut out: Vec<StyledLine> = rows.into_iter().take(n).collect();
            out.push(note_row(
                &format!("… {hidden} more {} {EXPAND_HINT}", line_word(hidden)),
                usize::MAX,
            ));
            out
        }
        Keep::Tail(n) if total > n => {
            let hidden = total - n;
            let mut out = vec![note_row(
                &format!("… {hidden} earlier {} {EXPAND_HINT}", line_word(hidden)),
                usize::MAX,
            )];
            out.extend(rows.into_iter().skip(total - n));
            out
        }
        _ => rows,
    }
}

fn note_row(text: &str, width: usize) -> StyledLine {
    clip(
        StyledLine::new(vec![Span::new(text, Token::new(tokens::TEXT_MUTED))]),
        width,
    )
}

/// Strip terminal controls from one line of tool-supplied text.
fn clean_line(text: &str) -> String {
    sanitize_text(&strip_ansi(text).replace('\t', "    ")).replace('\n', " ")
}

fn clip(line: StyledLine, width: usize) -> StyledLine {
    let width = width.max(1);
    if display_width(&line.plain_text()) <= width {
        return line;
    }
    let spans = truncate_spans(&line.spans, width, true);
    StyledLine { spans, ..line }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Call, Outcome, Status};
    use crate::terminal::frontend::styled::to_plain_lines;
    use crate::terminal::frontend::tool_presentation::ToolPresentation as Tool;

    fn tool(name: &str, args: &str, outcome: Option<(&str, Status)>) -> Tool {
        let call = Call {
            id: format!("call-{name}"),
            name: name.to_string(),
            args: args.to_string(),
        };
        let outcome = outcome.map(|(content, status)| Outcome {
            id: call.id.clone(),
            content: content.to_string(),
            status,
            children: Vec::new(),
            images: Vec::new(),
        });
        Tool::from_recorded(&call, outcome.as_ref())
    }

    #[test]
    fn a_plugin_message_is_a_heading_with_muted_text_below() {
        let prefix = crate::terminal::frontend::render::agent_message_prefix();
        let mut message = AgentMessage {
            from: "watcher".into(),
            text: "build ended\n\n1\n2\n3\n4\n5".into(),
            display: None,
        };
        let rows = agent_message_rows(&message, 60, &prefix, false);
        assert_eq!(
            plain(&rows),
            [
                "◇ build ended",
                "  1",
                "  2",
                "  3",
                "  4",
                "  … 1 more line (ctrl+o to expand)"
            ]
        );
        assert_eq!(rows[0].spans[1].token.as_str(), tokens::TEXT_SECONDARY);
        message.display = Some(crate::contracts::MessageDisplay {
            title: Some("Build failed".into()),
            status: MessageStatus::Failed,
            body: Some("\u{1b}[31ma\u{1b}[0m\nb".into()),
            tail: true,
        });
        let rows = agent_message_rows(&message, 60, &prefix, false);
        assert_eq!(plain(&rows), ["◇ Build failed", "  a", "  b"]);
        assert_eq!(rows[0].spans[1].token.as_str(), tokens::ERROR);
    }

    fn plain(lines: &[StyledLine]) -> Vec<String> {
        to_plain_lines(lines)
    }

    /// The result of a script that wrote `lines` rows and then threw.
    fn thrown(lines: usize, width: usize) -> String {
        let output: Vec<String> = (1..=lines)
            .map(|n| format!("line {n} {}", "x".repeat(width)))
            .collect();
        format!(
            "codemode failed: script error: Error: boom\n    at <anonymous> (eval_script:2:5)\
             \n\nOutput before the error:\n{}",
            output.join("\n")
        )
    }

    #[test]
    fn a_failed_script_keeps_the_rows_that_say_why() {
        // The second case is past the size that a body keeps.
        for (lines, width) in [(12, 0), (3_000, 1_000)] {
            let content = thrown(lines, width);
            let script = tool(
                "codemode",
                r#"{"code":"throw new Error('boom')"}"#,
                Some((&content, Status::Failed)),
            );
            let text = plain(&render_tool_group(&[script], &HashMap::new(), 100, false));
            assert!(
                text.iter()
                    .any(|row| row.contains("script error: Error: boom")),
                "{lines} lines: {text:?}"
            );
            assert!(
                text.last().is_some_and(|row| row.contains("more lines")),
                "{lines} lines: {text:?}"
            );
        }
        // Other tools end with what went wrong.
        let content = thrown(12, 0);
        let other = tool("lookup", "{}", Some((&content, Status::Failed)));
        let text = plain(&render_tool_group(&[other], &HashMap::new(), 100, false));
        assert!(!text.iter().any(|row| row.contains("boom")), "{text:?}");
        assert!(text.iter().any(|row| row.contains("line 12")), "{text:?}");
    }

    #[test]
    fn read_success_is_one_row_at_width_100() {
        let read = tool(
            "read",
            r#"{"path":"src/client.rs","offset":1,"limit":80}"#,
            Some(("line one\nline two", Status::Succeeded)),
        );
        let rows = render_tool_group(&[read], &HashMap::new(), 100, false);
        assert_eq!(plain(&rows), vec![" • read src/client.rs:1-80".to_string()]);
    }

    #[test]
    fn running_call_shows_waiting_glyph_and_no_body() {
        let shell = tool("shell", r#"{"command":"cargo test"}"#, None);
        let rows = render_tool_group(&[shell], &HashMap::new(), 100, false);
        assert_eq!(plain(&rows), vec![" · $ cargo test".to_string()]);
    }

    #[test]
    fn shell_success_shows_tail_and_elapsed() {
        let shell = tool(
            "shell",
            r#"{"command":"cargo test retry"}"#,
            Some(("a\nb\nc\nd\ne\nf\ng\nexit status: 0", Status::Succeeded)),
        );
        let mut elapsed = HashMap::new();
        elapsed.insert("call-shell".to_string(), 2_400);
        let rows = render_tool_group(&[shell], &elapsed, 100, false);
        assert_eq!(
            plain(&rows),
            vec![
                " • $ cargo test retry  2.4s".to_string(),
                "   … 2 earlier lines (ctrl+o to expand)".to_string(),
                "   c".to_string(),
                "   d".to_string(),
                "   e".to_string(),
                "   f".to_string(),
                "   g".to_string(),
            ]
        );
    }

    #[test]
    fn expanded_call_output_is_capped_at_500_rows_and_the_cut_is_announced() {
        let output: String = (1..=1200).map(|line| format!("line {line}\n")).collect();
        let shell = tool(
            "shell",
            r#"{"command":"cat big.log"}"#,
            Some((output.as_str(), Status::Succeeded)),
        );
        let rows = plain(&render_tool_group(&[shell], &HashMap::new(), 100, true));
        let body = &rows[1..];
        assert!(body.len() <= MAX_EXPANDED_ROWS + 1, "rows={}", body.len());
        assert!(
            rows[1].contains("earlier") && rows[1].contains("(replay limit)"),
            "{rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("ctrl+o to expand")),
            "{rows:?}"
        );
        assert!(rows.last().unwrap().contains("line 1200"), "newest kept");
    }

    #[test]
    fn shell_failure_shows_exit_and_last_eight_rows() {
        let shell = tool(
            "shell",
            r#"{"command":"deploy env=staging"}"#,
            Some(("connection refused\nexit status: 7", Status::Failed)),
        );
        let rows = render_tool_group(&[shell], &HashMap::new(), 100, false);
        assert_eq!(
            plain(&rows),
            vec![
                " × $ deploy env=staging  exit 7".to_string(),
                "   connection refused".to_string(),
            ]
        );
    }

    #[test]
    fn edit_shows_counts_and_diff_body() {
        let edit = tool(
            "edit",
            r#"{"path":"src/client.rs","old":"    Duration::from_secs(1)","new":"    Duration::from_secs(1 << n.min(5))"}"#,
            Some(("ok", Status::Succeeded)),
        );
        let rows = render_tool_group(&[edit], &HashMap::new(), 100, false);
        let text = plain(&rows);
        assert_eq!(text[0], " • edit src/client.rs  +1 -1");
        assert!(text.len() >= 2, "{text:?}");
        let body: Vec<_> = rows
            .iter()
            .filter(|row| row.plain_text().contains("Duration::from_secs"))
            .collect();
        assert_eq!(body.len(), 2);
        for row in body {
            assert_eq!(display_width(&row.plain_text()), 100);
            assert!(row.spans[0].background.is_none());
            assert!(row.spans.last().unwrap().background.is_some());
            assert!(row.plain_text().ends_with(' '));
        }
    }

    #[test]
    fn mcp_call_shows_its_server_muted_before_the_label() {
        let mcp = tool(
            "github__issue_view",
            r#"{"repo":"acme/mote","number":42}"#,
            Some(("#42 retry storms", Status::Succeeded)),
        );
        let rows = render_tool_group(&[mcp], &HashMap::new(), 100, false);
        let text = plain(&rows);
        assert!(text[0].starts_with(" • github:issue_view "), "{text:?}");
        let server = rows[0]
            .spans
            .iter()
            .find(|span| span.text == "github:")
            .expect("server span");
        assert_eq!(server.token.as_str(), tokens::TEXT_MUTED, "server is muted");
    }

    #[test]
    fn denied_and_cancelled_are_named_in_meta() {
        let denied = tool(
            "write",
            r#"{"path":"a.txt","content":"x"}"#,
            Some(("no", Status::Rejected)),
        );
        let cancelled = tool("read", r#"{"path":"b.txt"}"#, Some(("", Status::Cancelled)));
        let rows = render_tool_group(&[denied, cancelled], &HashMap::new(), 100, false);
        let text = plain(&rows);
        assert_eq!(text[0], " × write a.txt  denied");
        assert!(
            text.iter().any(|row| row == " × read b.txt  cancelled"),
            "{text:?}"
        );
    }

    /// The mark is the one a running call has, so the words must tell them apart.
    #[test]
    fn an_unresolved_call_is_named_in_meta() {
        let stopped = tool(
            "shell",
            r#"{"command":"make"}"#,
            Some(("outcome unknown", Status::Unresolved)),
        );
        let rows = render_tool_group(&[stopped], &HashMap::new(), 100, false);
        assert_eq!(plain(&rows)[0], " · $ make  unresolved");
    }

    #[test]
    fn one_row_calls_stack_and_body_calls_get_air() {
        let read = tool("read", r#"{"path":"a"}"#, Some(("x", Status::Succeeded)));
        let read2 = tool("read", r#"{"path":"b"}"#, Some(("x", Status::Succeeded)));
        let shell = tool(
            "shell",
            r#"{"command":"ls"}"#,
            Some(("file", Status::Succeeded)),
        );
        let rows = render_tool_group(&[read, read2, shell], &HashMap::new(), 100, false);
        let text = plain(&rows);
        assert_eq!(text[0], " • read a");
        assert_eq!(text[1], " • read b");
        assert_eq!(text[2], "");
        assert_eq!(text[3], " • $ ls");
        assert!(text.last().is_some_and(|row| !row.is_empty()));
    }

    #[test]
    fn no_leading_or_trailing_blank_rows() {
        let shell = tool(
            "shell",
            r#"{"command":"ls"}"#,
            Some(("file", Status::Succeeded)),
        );
        let rows = render_tool_group(&[shell], &HashMap::new(), 100, false);
        assert!(!plain(&rows)[0].is_empty());
        assert!(!plain(&rows).last().unwrap().is_empty());
    }

    #[test]
    fn queue_rows() {
        let item = |kind, text: &str| PendingInput {
            id: 1,
            kind,
            text: text.to_string(),
            chips: Vec::new(),
        };
        let queued = queue_lines(
            &[
                item(PendingKind::Steering, "next"),
                item(PendingKind::FollowUp { held: false }, "first"),
                item(PendingKind::FollowUp { held: false }, "second"),
            ],
            100,
            1,
        );
        assert_eq!(
            plain(&queued),
            vec![
                " ↳ next".to_string(),
                " ↳ 1. first".to_string(),
                " ↳ 2. second".to_string(),
            ]
        );
        let held = queue_lines(
            &[item(PendingKind::FollowUp { held: true }, "later")],
            100,
            1,
        );
        assert_eq!(
            plain(&held),
            vec![
                " paused · /resume-followups runs the queue".to_string(),
                " ↳ 1. later".to_string(),
            ]
        );
    }

    #[test]
    fn default_prefix_is_tinted_band() {
        let prefix = user_message_prefix();
        assert_eq!(prefix.len(), 1);
        assert_eq!(
            prefix[0].background.as_ref().map(Token::as_str),
            Some(tokens::MESSAGE_USER_BACKGROUND)
        );
        assert_eq!(prefix[0].padding, Padding::new(1, 1, 1, 1));
    }

    #[test]
    fn default_composer_has_no_border_and_placeholder() {
        let composer = default_composer_presentation(40);
        assert!(!composer.border);
        assert_eq!(composer.placeholder, COMPOSER_PLACEHOLDER);
        assert_eq!(
            composer.background,
            Some(SemanticToken::MessageUserBackground)
        );
    }
}

#[cfg(test)]
mod matrix_tests {
    use super::*;
    use crate::contracts::{Call, ChildCallRecord, Outcome, Status};

    fn plain_trimmed(lines: &[StyledLine]) -> Vec<String> {
        crate::terminal::frontend::styled::to_plain_lines(lines)
            .into_iter()
            .map(|line| line.trim_end().to_string())
            .collect()
    }

    fn tool(id: &str, name: &str, args: &str, outcome: Option<&Outcome>) -> ToolPresentation {
        let call = Call {
            id: id.into(),
            name: name.into(),
            args: args.into(),
        };
        ToolPresentation::from_recorded(&call, outcome)
    }

    fn done(id: &str, status: Status, content: &str) -> Outcome {
        Outcome::new(id, status, content)
    }

    /// About 100 KB of shell output in 2,000 numbered lines.
    fn long_output() -> String {
        (1..=2_000)
            .map(|index| format!("line {index:05} {}\n", "x".repeat(40)))
            .collect()
    }

    fn nested_outcome() -> Outcome {
        let mut outcome = Outcome::new("n1", Status::Succeeded, "fanned out");
        outcome.children = vec![
            ChildCallRecord::new("k1", "grep", "n1", Status::Succeeded),
            ChildCallRecord::new("k2", "shell", "n1", Status::Failed),
        ];
        outcome
    }

    /// One case per kind named in the specification, with the glyph its
    /// state must show so that state is visible without colour.
    fn cases() -> Vec<(&'static str, &'static str, Vec<ToolPresentation>)> {
        vec![
            (
                "read",
                "•",
                vec![tool(
                    "c1",
                    "read",
                    r#"{"path":"src/client.rs","offset":1,"limit":80}"#,
                    Some(&done("c1", Status::Succeeded, "a\nb")),
                )],
            ),
            (
                "shell success",
                "•",
                vec![tool(
                    "c2",
                    "shell",
                    r#"{"command":"cargo test retry"}"#,
                    Some(&done(
                        "c2",
                        Status::Succeeded,
                        "a\nb\nc\nd\ne\nf\ng\nexit status: 0",
                    )),
                )],
            ),
            (
                "shell failure",
                "×",
                vec![tool(
                    "c3",
                    "shell",
                    r#"{"command":"deploy env=staging"}"#,
                    Some(&done(
                        "c3",
                        Status::Failed,
                        "connection refused\nexit status: 7",
                    )),
                )],
            ),
            (
                "edit",
                "•",
                vec![tool(
                    "c4",
                    "edit",
                    r#"{"path":"src/client.rs","old":"    Duration::from_secs(1)","new":"    Duration::from_secs(1 << n.min(5))"}"#,
                    Some(&done("c4", Status::Succeeded, "ok")),
                )],
            ),
            (
                "write",
                "•",
                vec![tool(
                    "c5",
                    "write",
                    r#"{"path":"notes.md","content":"alpha\nbeta"}"#,
                    Some(&done("c5", Status::Succeeded, "wrote 10 bytes")),
                )],
            ),
            (
                "unknown tool",
                "•",
                vec![tool(
                    "c6",
                    "deploy_plan",
                    r#"{"query":"retry","path":"src","nested":{"deep":[1,2,{"x":"y z"}]}}"#,
                    Some(&done("c6", Status::Succeeded, "planned\nsteps")),
                )],
            ),
            (
                "mcp tool",
                "•",
                vec![tool(
                    "c7",
                    "docs__search",
                    r#"{"q":"backoff"}"#,
                    Some(&done(
                        "c7",
                        Status::Succeeded,
                        "hit one\nhit two\nhit three\nhit four\nhit five",
                    )),
                )],
            ),
            (
                "running",
                "·",
                vec![tool("c8", "shell", r#"{"command":"cargo test"}"#, None)],
            ),
            (
                "cancelled",
                "×",
                vec![tool(
                    "c9",
                    "read",
                    r#"{"path":"b.txt"}"#,
                    Some(&done("c9", Status::Cancelled, "skipped")),
                )],
            ),
            (
                "denied",
                "×",
                vec![tool(
                    "c10",
                    "write",
                    r#"{"path":"a.txt","content":"x"}"#,
                    Some(&done("c10", Status::Rejected, "not allowed")),
                )],
            ),
            (
                "nested children",
                "•",
                vec![tool("n1", "fanout", "{}", Some(&nested_outcome()))],
            ),
            (
                "100 KB output",
                "•",
                vec![tool(
                    "c11",
                    "shell",
                    r#"{"command":"seq 2000"}"#,
                    Some(&done("c11", Status::Succeeded, &long_output())),
                )],
            ),
            (
                "escape sequences",
                "•",
                vec![tool(
                    "c12",
                    "shell",
                    r#"{"command":"ls --color"}"#,
                    Some(&done(
                        "c12",
                        Status::Succeeded,
                        "\u{1b}[31mred\u{1b}[0m file\n\u{1b}]0;title\u{7}\u{1b}[2Kdone\tline",
                    )),
                )],
            ),
        ]
    }

    #[test]
    fn every_kind_fits_every_width_in_both_modes_without_panicking() {
        for (name, _, tools) in cases() {
            for width in [20usize, 40, 100] {
                for expanded in [false, true] {
                    let rows = render_tool_group(&tools, &HashMap::new(), width, expanded);
                    assert!(!rows.is_empty(), "{name} at {width}: no rows");
                    for row in &rows {
                        let text = row.plain_text();
                        assert!(
                            display_width(&text) <= width,
                            "{name} at {width} expanded={expanded}: {text:?}"
                        );
                        assert!(
                            !text.contains('\u{1b}'),
                            "{name} at {width}: escape survived: {text:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn state_glyph_shows_without_colour_in_every_mode() {
        for (name, glyph, tools) in cases() {
            for width in [20usize, 40, 100] {
                for expanded in [false, true] {
                    let rows = render_tool_group(&tools, &HashMap::new(), width, expanded);
                    let first = rows[0].plain_text();
                    assert!(
                        first.starts_with(&format!(" {glyph} ")),
                        "{name} at {width} expanded={expanded}: {first:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn collapsed_rows_at_width_100_are_exact() {
        let expected: Vec<Vec<&str>> = vec![
            vec![" • read src/client.rs:1-80"],
            vec![
                " • $ cargo test retry",
                "   … 2 earlier lines (ctrl+o to expand)",
                "   c",
                "   d",
                "   e",
                "   f",
                "   g",
            ],
            vec![" × $ deploy env=staging  exit 7", "   connection refused"],
            vec![
                " • edit src/client.rs  +1 -1",
                "   1 -     Duration::from_secs(1)",
                "   1 +     Duration::from_secs(1 << n.min(5))",
            ],
            vec![" • write notes.md", "   + alpha", "   + beta"],
            vec![
                " • deploy_plan query=\"retry\" path=\"src\" nested={\"deep\":[1,2,{\"x\":\"y z\"}]}",
                "   planned",
                "   steps",
            ],
            vec![
                r#" • docs:search q="backoff""#,
                "   hit one",
                "   hit two",
                "   hit three",
                "   hit four",
                "   … 1 more line (ctrl+o to expand)",
            ],
            vec![" · $ cargo test"],
            vec![" × read b.txt  cancelled", "   skipped"],
            vec![" × write a.txt  denied", "   not allowed"],
            vec![
                " • fanout",
                "   • grep",
                "   × shell  failed",
                "   fanned out",
            ],
            vec![
                " • $ seq 2000",
                "   … 1995 earlier lines (ctrl+o to expand)",
                "   line 01996 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                "   line 01997 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                "   line 01998 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                "   line 01999 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                "   line 02000 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            ],
            vec![" • $ ls --color", "   red file", "   done    line"],
        ];
        let cases = cases();
        assert_eq!(cases.len(), expected.len());
        for ((name, _, tools), expected) in cases.into_iter().zip(expected) {
            let rows = render_tool_group(&tools, &HashMap::new(), 100, false);
            let text = plain_trimmed(&rows);
            assert_eq!(text, expected, "{name}");
        }
    }

    #[test]
    fn arguments_are_cut_to_fit_one_row_and_listed_when_expanded() {
        let call = tool(
            "t1",
            "ticket",
            r#"{"title":"the queue drops a message","body":"one\ntwo"}"#,
            Some(&done("t1", Status::Succeeded, "filed")),
        );
        let collapsed = render_tool_group(std::slice::from_ref(&call), &HashMap::new(), 40, false);
        assert_eq!(
            plain_trimmed(&collapsed),
            vec![r#" • ticket title="the queue drops a mess…"#, "   filed"]
        );
        let expanded = render_tool_group(&[call], &HashMap::new(), 40, true);
        assert_eq!(
            plain_trimmed(&expanded),
            vec![
                " • ticket",
                "   title: the queue drops a message",
                "   body: one",
                "     two",
                "",
                "   filed",
            ]
        );
    }

    #[test]
    fn expanded_read_shows_its_output_and_collapsed_read_does_not() {
        let read = tool(
            "r9",
            "read",
            r#"{"path":"src/a.rs"}"#,
            Some(&done("r9", Status::Succeeded, "alpha\nbeta")),
        );
        let collapsed = render_tool_group(std::slice::from_ref(&read), &HashMap::new(), 80, false);
        assert_eq!(
            collapsed
                .iter()
                .map(StyledLine::plain_text)
                .collect::<Vec<_>>(),
            vec![" • read src/a.rs"]
        );
        let expanded = render_tool_group(&[read], &HashMap::new(), 80, true);
        assert_eq!(
            expanded
                .iter()
                .map(StyledLine::plain_text)
                .collect::<Vec<_>>(),
            vec![" • read src/a.rs", "   alpha", "   beta"]
        );
    }

    #[test]
    fn bands_lose_vertical_padding_below_24_columns() {
        let prefix = user_message_prefix();
        let narrow = crate::terminal::frontend::render::render_user_message("hello", 20, &prefix);
        assert_eq!(
            narrow.len(),
            1,
            "no tinted rows below 24 columns: {narrow:?}"
        );
        let wide = crate::terminal::frontend::render::render_user_message("hello", 40, &prefix);
        assert_eq!(
            wide.len(),
            3,
            "tinted row above and below at 40 columns: {wide:?}"
        );
        assert_eq!(default_composer_presentation(20).padding.top, 0);
        assert_eq!(default_composer_presentation(20).padding.bottom, 0);
        assert_eq!(default_composer_presentation(40).padding.top, 1);
        assert_eq!(default_composer_presentation(40).padding.bottom, 1);
    }

    #[test]
    fn spec_example_renders_at_width_80() {
        let read = tool(
            "r1",
            "read",
            r#"{"path":"src/client.rs","offset":1,"limit":80}"#,
            Some(&done("r1", Status::Succeeded, "one\ntwo")),
        );
        let search = tool(
            "s1",
            "search",
            r#"{"query":"retry","path":"src"}"#,
            Some(&done("s1", Status::Succeeded, "3 hits")),
        );
        let edit = tool(
            "e1",
            "edit",
            r#"{"path":"src/client.rs","old":"    Duration::from_secs(1)","new":"    Duration::from_secs(1 << n.min(5))"}"#,
            Some(&done("e1", Status::Succeeded, "ok")),
        );
        let mut shell_output = String::new();
        for index in 1..=12 {
            shell_output.push_str(&format!("earlier {index}\n"));
        }
        shell_output.push_str("test retry::backs_off ... ok\n");
        shell_output.push_str("test result: ok. 3 passed; 0 failed; 0 ignored\n");
        shell_output.push_str("exit status: 0");
        let shell = tool(
            "h1",
            "shell",
            r#"{"command":"cargo test retry"}"#,
            Some(&done("h1", Status::Succeeded, &shell_output)),
        );
        let deploy = tool(
            "d1",
            "shell",
            r#"{"command":"deploy env=staging"}"#,
            Some(&done(
                "d1",
                Status::Failed,
                "connection refused\nexit status: 1",
            )),
        );
        let elapsed: HashMap<String, u64> = [("h1".to_string(), 2_400), ("d1".to_string(), 1_100)]
            .into_iter()
            .collect();
        let rows = render_tool_group(&[read, search, edit, shell, deploy], &elapsed, 80, false);
        let text = plain_trimmed(&rows);
        assert_eq!(
            text,
            vec![
                " • read src/client.rs:1-80",
                "",
                r#" • search query="retry" path="src""#,
                "   3 hits",
                "",
                " • edit src/client.rs  +1 -1",
                "   1 -     Duration::from_secs(1)",
                "   1 +     Duration::from_secs(1 << n.min(5))",
                "",
                " • $ cargo test retry  2.4s",
                "   … 9 earlier lines (ctrl+o to expand)",
                "   earlier 10",
                "   earlier 11",
                "   earlier 12",
                "   test retry::backs_off ... ok",
                "   test result: ok. 3 passed; 0 failed; 0 ignored",
                "",
                " × $ deploy env=staging  exit 1 · 1.1s",
                "   connection refused",
            ]
        );
    }
}
