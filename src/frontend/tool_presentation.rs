//! Phase 8F tool presentation helpers.
//!
//! These helpers are pure projections of recorded assistant calls and
//! tool outcomes paired by call ID. They never read files, execute tools,
//! resolve UI hooks, or alter dispatches/history. Structured summaries and
//! detailed views leave labels and composition to `tools` UI callbacks; the
//! bounded [`ToolHeaderContext`] is the deliberately narrow display-only
//! input for a `tools` UI hook.
//!
//! Diff rendering behavior and several tests are adapted from OpenAI
//! Codex `codex-rs/tui/src/diff_render.rs` at commit
//! `16dc7ef1e1e334790a685683969d64c4190d66e7` (Apache-2.0; see
//! `third_party/codex/LICENSE` and `third_party/codex/NOTICE`). Local
//! changes: no Ratatui, syntect or diffy dependency; semantic Mote tokens
//! replace concrete colors; native edit arguments are diffed directly;
//! rendering is represented as plain structured rows for Lua.

mod arguments;
mod group_context;

use anyhow::Context as _;
use arguments::complete_arguments;
use group_context::group_call_context;
use std::collections::HashMap;

use super::native;
use super::spacing::{DEFAULT_GAP, is_unpainted_blank};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::call_arguments::argument_line;
use crate::contracts::{
    AgentMessage, Call, Entry, Image, Outcome, Pos, Record, Reply, Status, ToolPreview,
};
use crate::extensions::host::{DisplayKind, Loaded, ToolDisplay, UiComponent};
use crate::sanitize::{strip_escape_sequences, truncate_inline};
use crate::terminal::frontend::render::markdown::MarkdownStyle;
use crate::terminal::frontend::render::{MessagePrefixes, render_record_styled_with_style};
use crate::terminal::frontend::styled::{
    Span, StyledLine, Token, pad_spans, tokens, wrap_styled_line,
};
use crate::terminal::frontend::ui_helpers::strip_ansi;
use crate::terminal::frontend::views::{parse_ui_lines, parse_ui_lines_bounded};

/// Tab replacement used when presenting code rows, matching the visible
/// tab width used by Codex's diff renderer.
pub const TAB_REPLACEMENT: &str = "    ";
/// Display width of a tab in presented code rows.
pub const TAB_WIDTH: usize = TAB_REPLACEMENT.len();

/// Default limits for a compact presentation summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentationLimits {
    pub max_output_bytes: usize,
    pub max_diff_rows: usize,
    pub max_argument_bytes: usize,
    pub max_summary_bytes: usize,
}

impl Default for PresentationLimits {
    fn default() -> PresentationLimits {
        PresentationLimits {
            max_output_bytes: 512,
            max_diff_rows: 16,
            max_argument_bytes: 96,
            max_summary_bytes: 160,
        }
    }
}

impl PresentationLimits {
    /// Limits for the expanded transcript: enough for real output while a
    /// single call still cannot fill the whole replay budget.
    pub fn expanded() -> PresentationLimits {
        PresentationLimits {
            max_output_bytes: 64 * 1024,
            max_diff_rows: 2000,
            max_argument_bytes: 4 * 1024,
            max_summary_bytes: 160,
        }
    }
}

/// Tool categories derived from the recorded call name, or declared by the
/// tool's display hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolKind {
    Read,
    Edit,
    Write,
    Shell,
    CodeMode,
    Mcp,
    Generic,
}

impl ToolKind {
    pub fn from_name(name: &str) -> ToolKind {
        match name {
            "read" => ToolKind::Read,
            "edit" => ToolKind::Edit,
            "write" => ToolKind::Write,
            "shell" => ToolKind::Shell,
            "codemode" => ToolKind::CodeMode,
            _ if split_mcp_name(name).is_some() => ToolKind::Mcp,
            _ => ToolKind::Generic,
        }
    }
}

impl ToolKind {
    /// The name Lua sees.
    fn name(self) -> &'static str {
        match self {
            ToolKind::Read => "read",
            ToolKind::Edit => "edit",
            ToolKind::Write => "write",
            ToolKind::Shell => "shell",
            ToolKind::CodeMode => "codemode",
            ToolKind::Mcp => "mcp",
            ToolKind::Generic => "generic",
        }
    }

    fn from_display(kind: DisplayKind) -> ToolKind {
        match kind {
            DisplayKind::Read => ToolKind::Read,
            DisplayKind::Edit => ToolKind::Edit,
            DisplayKind::Write => ToolKind::Write,
            DisplayKind::Shell => ToolKind::Shell,
            DisplayKind::CodeMode => ToolKind::CodeMode,
        }
    }
}

/// Split an MCP qualified name at the first `__`, preserving the full
/// recorded name in the presentation. Both halves must be non-empty.
pub fn split_mcp_name(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
}

/// Recorded call lifecycle, derived from an outcome status when present.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolState {
    Running,
    Succeeded,
    Failed,
    Rejected,
    Interrupted,
    Unresolved,
}

impl ToolState {
    pub fn from_status(status: &Status) -> ToolState {
        match status {
            Status::Succeeded => ToolState::Succeeded,
            Status::Failed => ToolState::Failed,
            Status::Rejected => ToolState::Rejected,
            Status::Cancelled => ToolState::Interrupted,
            Status::Unresolved => ToolState::Unresolved,
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, ToolState::Running)
    }

    pub fn text_token(self) -> Token {
        Token::new(match self {
            ToolState::Running => tokens::TOOL_RUNNING,
            ToolState::Succeeded => tokens::TOOL_SUCCESS,
            ToolState::Failed | ToolState::Rejected => tokens::TOOL_ERROR,
            ToolState::Interrupted | ToolState::Unresolved => tokens::TEXT_MUTED,
        })
    }

    /// Status vocabulary shared with the `tools` UI hook.
    pub fn style_status(self) -> &'static str {
        match self {
            ToolState::Running => "running",
            ToolState::Succeeded => "success",
            ToolState::Failed | ToolState::Rejected => "error",
            ToolState::Interrupted => "interrupted",
            ToolState::Unresolved => "unresolved",
        }
    }
}

/// Optional requested read window recorded in the call arguments. These
/// values are copied from recorded arguments only; no defaults or file
/// arithmetic are invented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadRange {
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

/// Parsed recorded call arguments. Unknown or malformed arguments remain
/// visible in `ToolPresentation::raw_args`.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolInput {
    Read {
        path: Option<String>,
        range: Option<ReadRange>,
    },
    Edit {
        path: Option<String>,
        diff: Option<EditDiff>,
    },
    Write {
        path: Option<String>,
        content: Option<String>,
    },
    Shell {
        command: Option<String>,
    },
    CodeMode {
        code: Option<String>,
    },
    Mcp {
        server: String,
        tool: String,
        arguments: Option<Value>,
    },
    Generic {
        arguments: Option<Value>,
    },
}

impl ToolInput {
    /// Whether the recorded arguments carried what this kind presents.
    fn is_complete(&self) -> bool {
        match self {
            ToolInput::Read { path, .. } => path.is_some(),
            ToolInput::Edit { path, diff } => path.is_some() && diff.is_some(),
            ToolInput::Write { path, content } => path.is_some() && content.is_some(),
            ToolInput::Shell { command } => command.is_some(),
            ToolInput::CodeMode { code } => code.is_some(),
            ToolInput::Mcp { arguments, .. } | ToolInput::Generic { arguments } => {
                arguments.is_some()
            }
        }
    }
}

/// Exit status parsed from the recorded final `exit status:` line of a
/// shell outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellExit {
    Code(i32),
    Signal(i32),
    Unknown,
}

/// Specialized recorded outcome details.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolResultDetail {
    Read {
        /// Count of lines in the recorded successful result. Failed reads
        /// report error text, not a file line count.
        line_count: Option<usize>,
    },
    Edit,
    Write,
    Shell {
        exit: Option<ShellExit>,
        /// No duration is persisted in recorded contracts; always absent
        /// rather than estimated.
        duration_ms: Option<u64>,
        /// Sum of `[truncated N bytes]` markers already present in the
        /// recorded output because the shell tool bounded it.
        recorded_omitted_bytes: Option<usize>,
    },
    CodeMode,
    Mcp,
    Generic,
}

/// Recorded outcome with full content for expanded detail and parsed
/// fields for compact presentation.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub content: String,
    /// The images the model was given with `content`.
    pub images: Vec<Image>,
    pub detail: ToolResultDetail,
}

/// Identity of one nested call recorded on a parent outcome. Args and
/// output were never persisted for children, so only recorded identity
/// and status are exposed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolChild {
    pub call_id: String,
    pub name: String,
    pub parent: String,
    pub kind: ToolKind,
    pub state: ToolState,
}

/// Full recorded tool presentation for detailed history views and custom
/// renderers. It contains complete recorded arguments/outcome content and
/// never live file reads or derived durations.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolPresentation {
    pub call_id: String,
    pub name: String,
    pub kind: ToolKind,
    pub state: ToolState,
    pub raw_args: String,
    pub input: ToolInput,
    pub result: Option<ToolResult>,
    pub children: Vec<ToolChild>,
    /// Hint the tool or the user registered for this name, if any.
    pub display: ToolDisplay,
    /// What the tool says this call does, if it said anything.
    pub described: Option<ToolDescription>,
}

/// A call in the tool's own words, from the `describe` function of its
/// display hint. It replaces the arguments wherever a call is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolDescription {
    /// Such as "Started". Stands in for the tool's name in most looks. Empty
    /// for a cancelled or unresolved call, whose state says more.
    pub verb: String,
    /// What the call acts on.
    pub subject: String,
    /// Anything else worth a place in the same row.
    pub detail: String,
}

/// Most bytes of a call's output handed to `describe`.
const MAX_DESCRIBE_OUTPUT_BYTES: usize = 16 * 1024;

/// A call as every renderer should show it: with the tool's display hint and
/// description applied. When collapsed, the tool may also replace the output
/// by something shorter. Expanded, the recorded output always stays.
pub(crate) async fn present(
    loaded: &Loaded,
    tool: &ToolPresentation,
    expanded: bool,
) -> ToolPresentation {
    let mut tool = tool.with_display(loaded.tool_display(&tool.name));
    let Some(describe) = tool.display.describe.clone() else {
        return tool;
    };
    // Arguments the model has not finished writing describe nothing yet.
    let Ok(args @ Value::Object(_)) = serde_json::from_str::<Value>(&tool.raw_args) else {
        return tool;
    };
    let output = tool.result.as_ref().map(|result| {
        let text = strip_escape_sequences(&result.content);
        let mut end = text.len().min(MAX_DESCRIBE_OUTPUT_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].to_string()
    });
    let mut context = serde_json::json!({
        "name": tool.name,
        "args": args,
        "status": tool.state.style_status(),
    });
    if let Some(output) = output {
        context["output"] = Value::String(output);
    }
    let answer = loaded
        .invoke_ui_component(&describe, vec![context], None)
        .await
        .map_err(|error| anyhow::anyhow!("failed: {error:?}"))
        .and_then(|value| parse_description(&value));
    match answer {
        Ok(None) => {}
        Ok(Some((mut description, body))) => {
            if !matches!(
                tool.state,
                ToolState::Running | ToolState::Succeeded | ToolState::Failed | ToolState::Rejected
            ) {
                description.verb.clear();
            }
            tool.described = Some(description);
            if let (Some(body), Some(result), false) = (body, &mut tool.result, expanded) {
                result.content = body;
            }
        }
        Err(problem) => {
            loaded.report_diagnostic(
                describe.owner(),
                format!("display.describe of tool {} {problem:#}", tool.name),
            );
        }
    }
    tool
}

/// `{ verb, subject, detail, body }`, all optional. `body = false` shows none.
fn parse_description(value: &Value) -> anyhow::Result<Option<(ToolDescription, Option<String>)>> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(fields) = value.as_object() else {
        anyhow::bail!("must return a table or nil");
    };
    if let Some(unknown) = fields
        .keys()
        .find(|key| !["verb", "subject", "detail", "body"].contains(&key.as_str()))
    {
        anyhow::bail!(
            "returned the unknown field {unknown}; it may return verb, subject, detail and body"
        );
    }
    let text = |name: &str| match fields.get(name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(strip_escape_sequences(text).into_owned()),
        Some(_) => Err(anyhow::anyhow!("must return a string as {name}")),
    };
    let description = ToolDescription {
        verb: text("verb")?,
        subject: text("subject")?,
        detail: text("detail")?,
    };
    let body = match fields.get("body") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(false)) => Some(String::new()),
        Some(Value::String(text)) => Some(strip_escape_sequences(text).into_owned()),
        Some(_) => anyhow::bail!("must return a string or false as body"),
    };
    Ok(Some((description, body)))
}

impl ToolPresentation {
    /// Apply the display hint registered for this tool. A declared kind is
    /// used only when the recorded arguments fit it, so a wrong hint never
    /// hides what was called.
    pub fn with_display(&self, display: Option<ToolDisplay>) -> ToolPresentation {
        let mut tool = self.clone();
        let Some(display) = display else {
            return tool;
        };
        if let Some(kind) = display.kind.map(ToolKind::from_display)
            && kind != tool.kind
        {
            let input = parse_input(&tool.name, kind, &tool.raw_args);
            if input.is_complete() {
                tool.kind = kind;
                tool.input = input;
                if let Some(result) = &mut tool.result {
                    result.detail = parse_result(kind, tool.state, &result.content);
                }
            }
        }
        tool.display = display;
        tool
    }

    /// Name to show for this call: the declared label, the MCP tool without
    /// its server prefix, or the registered name.
    pub fn label(&self) -> &str {
        match (&self.display.label, &self.input) {
            (Some(label), _) => label,
            (None, ToolInput::Mcp { tool, .. }) => tool,
            (None, _) => &self.name,
        }
    }

    /// The argument a call of a known kind is about. `None` means the call
    /// shows all of its arguments.
    fn known_argument(&self) -> Option<&str> {
        match &self.input {
            ToolInput::Read { path, .. }
            | ToolInput::Edit { path, .. }
            | ToolInput::Write { path, .. } => path.as_deref(),
            ToolInput::Shell { command } => command.as_deref(),
            // The code itself is the presentation; no argument names it.
            ToolInput::CodeMode { code } => code.as_ref().map(|_| ""),
            ToolInput::Generic { .. } | ToolInput::Mcp { .. } => None,
        }
    }

    /// Whether expanded output lists the arguments one by one.
    pub(crate) fn lists_arguments(&self) -> bool {
        self.described.is_none() && self.known_argument().is_none()
    }

    /// Pair one recorded assistant call with the outcome recorded for the
    /// same call ID. `None` means the outcome had not been recorded.
    pub fn from_recorded(call: &Call, outcome: Option<&Outcome>) -> ToolPresentation {
        let kind = ToolKind::from_name(&call.name);
        let input = parse_input(&call.name, kind, &call.args);
        let state = outcome
            .map(|outcome| ToolState::from_status(&outcome.status))
            .unwrap_or(ToolState::Running);
        let result = outcome.map(|outcome| ToolResult {
            content: outcome.content.clone(),
            images: outcome.images.clone(),
            detail: parse_result(kind, state, &outcome.content),
        });
        let children = outcome
            .map(|outcome| {
                outcome
                    .children
                    .iter()
                    .map(|child| ToolChild {
                        call_id: child.id.clone(),
                        name: child.name.clone(),
                        parent: child.parent.clone(),
                        kind: ToolKind::from_name(&child.name),
                        state: ToolState::from_status(&child.status),
                    })
                    .collect()
            })
            .unwrap_or_default();
        ToolPresentation {
            call_id: call.id.clone(),
            name: call.name.clone(),
            kind,
            state,
            raw_args: call.args.clone(),
            input,
            result,
            children,
            display: ToolDisplay::default(),
            described: None,
        }
    }

    /// What follows the label and the argument in a row: the tool's own
    /// words, or all the arguments when none is known to say what the call is
    /// about.
    pub fn header_rest(&self, limits: &PresentationLimits) -> String {
        match &self.described {
            Some(described) => truncate_inline(&described.detail, limits.max_argument_bytes),
            None if self.lists_arguments() => {
                argument_line(&self.raw_args, limits.max_argument_bytes)
            }
            None => String::new(),
        }
    }

    /// A call the model is still writing, with the arguments that are complete.
    pub fn from_preview(preview: &ToolPreview) -> ToolPresentation {
        let call = Call {
            id: String::new(),
            name: preview.name.clone(),
            args: complete_arguments(&preview.args),
        };
        ToolPresentation::from_recorded(&call, None)
    }

    /// Bounded structure for compact summaries. Full recorded details
    /// remain in `self`.
    pub fn summary(&self) -> ToolSummary {
        self.summary_with(&PresentationLimits::default())
    }

    pub fn summary_with(&self, limits: &PresentationLimits) -> ToolSummary {
        let result_excerpt = || {
            let result = self.result.as_ref()?;
            Some(bound_text(&result.content, limits.max_output_bytes))
        };
        let detail = match self.kind {
            ToolKind::Read => {
                let (path, range) = match &self.input {
                    ToolInput::Read { path, range } => (path.clone(), *range),
                    _ => (None, None),
                };
                let line_count = match &self.result {
                    Some(ToolResult {
                        detail: ToolResultDetail::Read { line_count },
                        ..
                    }) => *line_count,
                    _ => None,
                };
                ToolSummaryDetail::Read {
                    path,
                    range,
                    line_count,
                    result: result_excerpt(),
                }
            }
            ToolKind::Edit => {
                let (path, diff) = match &self.input {
                    ToolInput::Edit { path, diff, .. } => (path.clone(), diff.as_ref()),
                    _ => (None, None),
                };
                let additions = diff.map_or(0, |diff| diff.additions);
                let removals = diff.map_or(0, |diff| diff.removals);
                let exact = diff.is_none_or(|diff| diff.exact);
                let all_rows = diff.map(|diff| diff.rows.as_slice()).unwrap_or(&[]);
                let (rows, omitted_diff_rows) = summary_diff_window(all_rows, limits.max_diff_rows);
                ToolSummaryDetail::Edit {
                    path,
                    additions,
                    removals,
                    exact,
                    rows,
                    omitted_diff_rows,
                    result: result_excerpt(),
                }
            }
            ToolKind::Write => {
                let (path, content) = match &self.input {
                    ToolInput::Write { path, content } => (path.clone(), content.as_deref()),
                    _ => (None, None),
                };
                ToolSummaryDetail::Write {
                    path,
                    line_count: content.map(line_count),
                    byte_len: content.map(str::len),
                    result: result_excerpt(),
                }
            }
            ToolKind::Shell => {
                let command = match &self.input {
                    ToolInput::Shell { command } => command.clone(),
                    _ => None,
                };
                let (exit, output, recorded_omitted_bytes, duration_ms) = match &self.result {
                    Some(ToolResult {
                        content,
                        detail:
                            ToolResultDetail::Shell {
                                exit,
                                duration_ms,
                                recorded_omitted_bytes,
                            },
                        ..
                    }) => {
                        let (body, _) = parse_shell_output(content);
                        (
                            *exit,
                            Some(bound_text(&body, limits.max_output_bytes)),
                            *recorded_omitted_bytes,
                            *duration_ms,
                        )
                    }
                    _ => (None, None, None, None),
                };
                ToolSummaryDetail::Shell {
                    command,
                    exit,
                    duration_ms,
                    output,
                    recorded_omitted_bytes,
                }
            }
            ToolKind::CodeMode => {
                let code = match &self.input {
                    ToolInput::CodeMode { code } => code.as_deref(),
                    _ => None,
                };
                ToolSummaryDetail::CodeMode {
                    code_lines: code.map(line_count),
                    code_bytes: code.map(str::len),
                    result: result_excerpt(),
                }
            }
            ToolKind::Mcp => {
                let (server, tool) = split_mcp_name(&self.name)
                    .map(|(server, tool)| (server.to_string(), tool.to_string()))
                    .unwrap_or_default();
                ToolSummaryDetail::Mcp {
                    server,
                    tool,
                    result: result_excerpt(),
                }
            }
            ToolKind::Generic => ToolSummaryDetail::Generic {
                result: result_excerpt(),
            },
        };
        ToolSummary {
            call_id: self.call_id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            state: self.state,
            nested: !self.children.is_empty(),
            children: self.children.clone(),
            detail,
        }
    }

    /// Narrow display-only context for the `tools` UI callback. It
    /// contains `{name, label, kind, server, status, verb, argument, arguments,
    /// summary, nested}` plus an optional
    /// formatted `exit` for shell outcomes when an exit line was recorded:
    /// bounded, single-line display strings and booleans, never raw
    /// arguments, raw results or structured tool data.
    pub fn header_context(&self) -> ToolHeaderContext {
        self.header_context_with(&PresentationLimits::default())
    }

    pub fn header_context_with(&self, limits: &PresentationLimits) -> ToolHeaderContext {
        let summary = self.summary_with(limits);
        let argument = self.header_argument(limits);
        let summary_text = match &self.described {
            Some(described) => truncate_inline(&described.detail, limits.max_argument_bytes),
            None => summary.header_summary(limits),
        };
        let exit = match summary.detail {
            ToolSummaryDetail::Shell {
                exit: Some(exit), ..
            } => Some(format_shell_exit(exit)),
            _ => None,
        };
        ToolHeaderContext {
            name: truncate_inline(&self.name, limits.max_argument_bytes),
            label: truncate_inline(self.label(), limits.max_argument_bytes),
            kind: self.kind.name().to_string(),
            server: match &self.input {
                ToolInput::Mcp { server, .. } => truncate_inline(server, limits.max_argument_bytes),
                _ => String::new(),
            },
            status: self.state.style_status().to_string(),
            verb: self
                .described
                .as_ref()
                .map_or_else(String::new, |described| {
                    truncate_inline(&described.verb, limits.max_argument_bytes)
                }),
            argument,
            arguments: self.header_rest(limits),
            summary: summary_text,
            exit,
            nested: !self.children.is_empty(),
        }
    }

    fn header_argument(&self, limits: &PresentationLimits) -> String {
        let text = match &self.described {
            Some(described) => described.subject.as_str(),
            None => self.known_argument().unwrap_or_default(),
        };
        truncate_inline(text, limits.max_argument_bytes)
    }
}

/// Result of pairing recorded calls and outcomes by call ID.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordedTools {
    /// Calls in recorded order, each paired with an outcome of the same
    /// ID when one exists.
    pub tools: Vec<ToolPresentation>,
    /// Outcomes whose call ID had no recorded assistant call.
    pub orphan_outcomes: Vec<Outcome>,
}

/// Pair all recorded assistant calls with tool outcomes by call ID.
/// Ordering follows call records, preserving identity independently of
/// how outcomes are grouped or when nested/interrupted outcomes arrive.
pub fn pair_recorded_tools(records: &[Record]) -> RecordedTools {
    let mut segments: Vec<(Vec<Call>, Vec<Outcome>)> = vec![(Vec::new(), Vec::new())];
    for record in records {
        match &record.entry {
            Entry::User(_) | Entry::Message(_) => segments.push((Vec::new(), Vec::new())),
            Entry::Assistant(reply) => {
                segments
                    .last_mut()
                    .expect("one segment always exists")
                    .0
                    .extend(reply.calls.iter().cloned());
            }
            Entry::Tool(outcome) => {
                segments
                    .last_mut()
                    .expect("one segment always exists")
                    .1
                    .push(outcome.clone());
            }
            Entry::Extension(_) => {}
        }
    }
    let mut tools = Vec::new();
    let mut orphan_outcomes = Vec::new();
    for (calls, mut outcomes) in segments {
        for call in &calls {
            if let Some(index) = outcomes.iter().position(|outcome| outcome.id == call.id) {
                let outcome = outcomes.remove(index);
                tools.push(ToolPresentation::from_recorded(call, Some(&outcome)));
            } else {
                tools.push(ToolPresentation::from_recorded(call, None));
            }
        }
        // Leftovers stay in recorded outcome order rather than being
        // reordered by ID.
        orphan_outcomes.extend(outcomes);
    }
    RecordedTools {
        tools,
        orphan_outcomes,
    }
}

/// Compact tool summary with bounded content. Full recorded details are
/// exposed by [`ToolPresentation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSummary {
    pub call_id: String,
    pub name: String,
    pub kind: ToolKind,
    pub state: ToolState,
    pub nested: bool,
    pub children: Vec<ToolChild>,
    pub detail: ToolSummaryDetail,
}

impl ToolSummary {
    fn header_summary(&self, limits: &PresentationLimits) -> String {
        let text = match &self.detail {
            ToolSummaryDetail::Read {
                range, line_count, ..
            } => {
                let mut parts = Vec::new();
                if let Some(range) = range {
                    if let Some(offset) = range.offset {
                        parts.push(format!("offset {offset}"));
                    }
                    if let Some(limit) = range.limit {
                        parts.push(format!("limit {limit}"));
                    }
                }
                if let Some(line_count) = line_count {
                    parts.push(format!("{line_count} lines"));
                }
                parts.join(" · ")
            }
            ToolSummaryDetail::Edit {
                additions,
                removals,
                ..
            } => {
                if self.state == ToolState::Succeeded || *additions > 0 || *removals > 0 {
                    format!("+{additions} -{removals}")
                } else {
                    String::new()
                }
            }
            ToolSummaryDetail::Write {
                line_count,
                byte_len,
                ..
            } => match (line_count, byte_len) {
                (Some(lines), Some(bytes)) => format!("{lines} lines · {bytes} bytes"),
                (None, Some(bytes)) => format!("{bytes} bytes"),
                (Some(lines), None) => format!("{lines} lines"),
                (None, None) => String::new(),
            },
            ToolSummaryDetail::Shell {
                exit,
                output,
                recorded_omitted_bytes,
                ..
            } => {
                let exit_text = exit.map(format_shell_exit).unwrap_or_default();
                let output_text = output
                    .as_ref()
                    .map(|output| first_nonempty_line(&output.text))
                    .unwrap_or("");
                match (exit_text.is_empty(), output_text.is_empty()) {
                    (true, true) => String::new(),
                    (false, true) => exit_text,
                    (true, false) => output_text.to_string(),
                    (false, false) => {
                        let truncated = output.as_ref().is_some_and(|output| output.truncated)
                            || recorded_omitted_bytes.is_some();
                        if truncated {
                            format!("{exit_text} · {output_text}…")
                        } else {
                            format!("{exit_text} · {output_text}")
                        }
                    }
                }
            }
            ToolSummaryDetail::CodeMode {
                code_lines,
                code_bytes,
                ..
            } => match (code_lines, code_bytes) {
                (Some(lines), Some(bytes)) => {
                    format!(
                        "{lines} lines · {bytes} bytes · {} calls",
                        self.children.len()
                    )
                }
                _ => format!("{} calls", self.children.len()),
            },
            ToolSummaryDetail::Mcp { result, .. } | ToolSummaryDetail::Generic { result } => result
                .as_ref()
                .map(|result| first_nonempty_line(&result.text).to_string())
                .unwrap_or_default(),
        };
        truncate_inline(&text, limits.max_summary_bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolSummaryDetail {
    Read {
        path: Option<String>,
        range: Option<ReadRange>,
        line_count: Option<usize>,
        result: Option<BoundedText>,
    },
    Edit {
        path: Option<String>,
        additions: usize,
        removals: usize,
        exact: bool,
        rows: Vec<DiffRow>,
        omitted_diff_rows: usize,
        result: Option<BoundedText>,
    },
    Write {
        path: Option<String>,
        line_count: Option<usize>,
        byte_len: Option<usize>,
        result: Option<BoundedText>,
    },
    Shell {
        command: Option<String>,
        exit: Option<ShellExit>,
        duration_ms: Option<u64>,
        output: Option<BoundedText>,
        recorded_omitted_bytes: Option<usize>,
    },
    CodeMode {
        code_lines: Option<usize>,
        code_bytes: Option<usize>,
        result: Option<BoundedText>,
    },
    Mcp {
        server: String,
        tool: String,
        result: Option<BoundedText>,
    },
    Generic {
        result: Option<BoundedText>,
    },
}

/// A bounded excerpt with explicit truncation accounting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedText {
    pub text: String,
    pub total_bytes: usize,
    pub omitted_bytes: usize,
    pub truncated: bool,
    pub line_count: usize,
    pub nonempty_line_count: usize,
}

/// Display-only fields passed to a `tools` UI callback.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ToolHeaderContext {
    pub name: String,
    /// Name to show: a declared label or the tool without its MCP server.
    #[serde(default)]
    pub label: String,
    /// The declared kind when it fits the arguments, else what the name says.
    pub kind: String,
    /// MCP server; empty for every other tool.
    pub server: String,
    pub status: String,
    /// What the call does, when its tool describes it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verb: String,
    pub argument: String,
    /// All the arguments as `key=<JSON>`, when none is known to say what the
    /// call is about. The tool's detail when it describes the call.
    #[serde(default)]
    pub arguments: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<String>,
    pub nested: bool,
}

fn format_shell_exit(exit: ShellExit) -> String {
    match exit {
        ShellExit::Code(code) => format!("exit {code}"),
        ShellExit::Signal(signal) => format!("signal {signal}"),
        ShellExit::Unknown => "exit unknown".to_string(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiffLineKind {
    Context,
    Addition,
    Removal,
}

impl DiffLineKind {
    pub fn gutter_sign(self) -> char {
        match self {
            DiffLineKind::Context => ' ',
            DiffLineKind::Addition => '+',
            DiffLineKind::Removal => '-',
        }
    }

    pub fn text_token(self) -> Token {
        Token::new(match self {
            DiffLineKind::Context => tokens::TEXT_PRIMARY,
            DiffLineKind::Addition => tokens::DIFF_ADDED,
            DiffLineKind::Removal => tokens::DIFF_REMOVED,
        })
    }

    pub fn background_token(self) -> Option<Token> {
        match self {
            DiffLineKind::Context => None,
            DiffLineKind::Addition => Some(Token::new(tokens::DIFF_ADDED_BACKGROUND)),
            DiffLineKind::Removal => Some(Token::new(tokens::DIFF_REMOVED_BACKGROUND)),
        }
    }
}

/// One structured inline-diff row. `old_line` and `new_line` are 1-based
/// positions relative to the recorded old/new snippets, never absolute
/// file line numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: DiffLineKind,
    pub sign: char,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
    pub text_token: Token,
    pub background_token: Option<Token>,
}

impl DiffRow {
    fn new(
        kind: DiffLineKind,
        old_line: Option<usize>,
        new_line: Option<usize>,
        text: &str,
    ) -> DiffRow {
        DiffRow {
            kind,
            sign: kind.gutter_sign(),
            old_line,
            new_line,
            text: text.replace('\t', TAB_REPLACEMENT),
            text_token: kind.text_token(),
            background_token: kind.background_token(),
        }
    }
}

/// Structured edit diff derived from recorded old/new arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditDiff {
    pub additions: usize,
    pub removals: usize,
    /// False only when an exceptionally large middle section used the
    /// bounded remove-all/add-all fallback instead of exact LCS matching.
    pub exact: bool,
    pub rows: Vec<DiffRow>,
}

/// Longest common subsequence line diff between recorded old/new text.
/// Common prefix/suffix lines are always kept exact as context.
pub fn line_diff(old: &str, new: &str) -> EditDiff {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    let mut ops: Vec<DiffOp<'_>> = Vec::new();
    for line in &old_lines[..prefix] {
        ops.push(DiffOp::Equal(line));
    }
    let exact = if old_mid.len().saturating_add(new_mid.len()) <= 1200 {
        ops.extend(myers_ops(old_mid, new_mid));
        true
    } else {
        for line in old_mid {
            ops.push(DiffOp::Remove(line));
        }
        for line in new_mid {
            ops.push(DiffOp::Add(line));
        }
        false
    };
    for line in &old_lines[old_lines.len() - suffix..] {
        ops.push(DiffOp::Equal(line));
    }

    let mut rows = Vec::with_capacity(ops.len());
    let mut additions = 0;
    let mut removals = 0;
    let mut old_ln = 0;
    let mut new_ln = 0;
    for op in ops {
        match op {
            DiffOp::Equal(line) => {
                old_ln += 1;
                new_ln += 1;
                rows.push(DiffRow::new(
                    DiffLineKind::Context,
                    Some(old_ln),
                    Some(new_ln),
                    display_diff_line(line),
                ));
            }
            DiffOp::Add(line) => {
                additions += 1;
                new_ln += 1;
                rows.push(DiffRow::new(
                    DiffLineKind::Addition,
                    None,
                    Some(new_ln),
                    display_diff_line(line),
                ));
            }
            DiffOp::Remove(line) => {
                removals += 1;
                old_ln += 1;
                rows.push(DiffRow::new(
                    DiffLineKind::Removal,
                    Some(old_ln),
                    None,
                    display_diff_line(line),
                ));
            }
        }
    }
    if additions == 0 && removals == 0 && old != new && !rows.is_empty() {
        let last = rows.pop().expect("checked non-empty");
        rows.push(DiffRow::new(
            DiffLineKind::Removal,
            last.old_line,
            None,
            &last.text,
        ));
        rows.push(DiffRow::new(
            DiffLineKind::Addition,
            None,
            last.new_line,
            &last.text,
        ));
        additions = 1;
        removals = 1;
    }
    EditDiff {
        additions,
        removals,
        exact,
        rows,
    }
}

enum DiffOp<'a> {
    Equal(&'a str),
    Add(&'a str),
    Remove(&'a str),
}

fn myers_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffOp<'a>> {
    let n = old.len();
    let m = new.len();
    let max = n + m;
    if max == 0 {
        return Vec::new();
    }
    let offset = max as isize;
    let mut v = vec![0usize; 2 * max + 1];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut done_at = None;
    for d in 0..=max {
        trace.push(v.clone());
        let d_isize = d as isize;
        for k in (-d_isize..=d_isize).step_by(2) {
            let idx = (k + offset) as usize;
            let mut x = if k == -d_isize || (k != d_isize && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && old[x] == new[y] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                done_at = Some(d);
                break;
            }
        }
        if done_at.is_some() {
            break;
        }
    }
    let Some(done_at) = done_at else {
        return old
            .iter()
            .map(|line| DiffOp::Remove(line))
            .chain(new.iter().map(|line| DiffOp::Add(line)))
            .collect();
    };
    let mut x = n;
    let mut y = m;
    let mut ops = Vec::new();
    for d in (0..=done_at).rev() {
        if d == 0 {
            while x > 0 && y > 0 {
                x -= 1;
                y -= 1;
                ops.push(DiffOp::Equal(old[x]));
            }
            break;
        }
        let v = &trace[d];
        let d_isize = d as isize;
        let k = x as isize - y as isize;
        let prev_k = if k == -d_isize
            || (k != d_isize && v[(k - 1 + offset) as usize] < v[(k + 1 + offset) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[(prev_k + offset) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(DiffOp::Equal(old[x]));
        }
        if x == prev_x {
            y -= 1;
            ops.push(DiffOp::Add(new[y]));
        } else {
            x -= 1;
            ops.push(DiffOp::Remove(old[x]));
        }
    }
    ops.reverse();
    ops
}

/// Display width of digits for the largest relative diff line number.
/// Adapted from Codex's `line_number_width`.
pub fn line_number_width(max_line_number: usize) -> usize {
    if max_line_number == 0 {
        1
    } else {
        max_line_number.to_string().len()
    }
}

fn parse_input(name: &str, kind: ToolKind, args: &str) -> ToolInput {
    let parsed: Option<Value> = serde_json::from_str(args).ok();
    let object = parsed.as_ref().and_then(Value::as_object);
    match kind {
        ToolKind::Read => {
            let path = object.and_then(|object| string_field(object, "path"));
            let offset = object
                .and_then(|object| object.get("offset"))
                .and_then(Value::as_u64)
                .and_then(|value| usize::try_from(value).ok());
            let limit = object
                .and_then(|object| object.get("limit"))
                .and_then(Value::as_u64)
                .and_then(|value| usize::try_from(value).ok());
            let range =
                (offset.is_some() || limit.is_some()).then_some(ReadRange { offset, limit });
            ToolInput::Read { path, range }
        }
        ToolKind::Edit => {
            let path = object.and_then(|object| string_field(object, "path"));
            let diff = object
                .and_then(|object| string_field(object, "old"))
                .zip(object.and_then(|object| string_field(object, "new")))
                .map(|(old, new)| line_diff(&old, &new));
            ToolInput::Edit { path, diff }
        }
        ToolKind::Write => ToolInput::Write {
            path: object.and_then(|object| string_field(object, "path")),
            content: object.and_then(|object| string_field(object, "content")),
        },
        ToolKind::Shell => ToolInput::Shell {
            command: object.and_then(|object| string_field(object, "command")),
        },
        ToolKind::CodeMode => ToolInput::CodeMode {
            code: object.and_then(|object| string_field(object, "code")),
        },
        ToolKind::Mcp => {
            let (server, tool) = split_mcp_name(name).unwrap_or(("", ""));
            ToolInput::Mcp {
                server: server.to_string(),
                tool: tool.to_string(),
                arguments: parsed.filter(Value::is_object),
            }
        }
        ToolKind::Generic => ToolInput::Generic {
            arguments: parsed.filter(Value::is_object),
        },
    }
}

fn string_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn parse_result(kind: ToolKind, state: ToolState, content: &str) -> ToolResultDetail {
    match kind {
        ToolKind::Read => ToolResultDetail::Read {
            line_count: (state == ToolState::Succeeded).then(|| line_count(content)),
        },
        ToolKind::Edit => ToolResultDetail::Edit,
        ToolKind::Write => ToolResultDetail::Write,
        ToolKind::Shell => {
            let (_, exit) = parse_shell_output(content);
            ToolResultDetail::Shell {
                exit,
                duration_ms: None,
                recorded_omitted_bytes: recorded_omitted_bytes(content),
            }
        }
        ToolKind::CodeMode => ToolResultDetail::CodeMode,
        ToolKind::Mcp => ToolResultDetail::Mcp,
        ToolKind::Generic => ToolResultDetail::Generic,
    }
}

pub(crate) fn parse_shell_output(content: &str) -> (String, Option<ShellExit>) {
    let (body, exit) = match content.rsplit_once('\n') {
        Some((body, last)) => match parse_exit_line(last) {
            Some(exit) => (body, Some(exit)),
            None => (content, None),
        },
        None => match parse_exit_line(content) {
            Some(exit) => ("", Some(exit)),
            None => (content, None),
        },
    };
    (body.to_string(), exit)
}

fn parse_exit_line(line: &str) -> Option<ShellExit> {
    let text = line.strip_prefix("exit status: ")?;
    if text == "unknown" {
        return Some(ShellExit::Unknown);
    }
    if let Some(signal) = text.strip_prefix("signal ") {
        return signal.parse::<i32>().ok().map(ShellExit::Signal);
    }
    text.parse::<i32>().ok().map(ShellExit::Code)
}

fn recorded_omitted_bytes(content: &str) -> Option<usize> {
    const PREFIX: &str = "[truncated ";
    const SUFFIX: &str = " bytes]";
    let mut total = 0usize;
    let mut found = false;
    let mut rest = content;
    while let Some(start) = rest.find(PREFIX) {
        let after = &rest[start + PREFIX.len()..];
        let Some(end) = after.find(SUFFIX) else {
            break;
        };
        if let Ok(bytes) = after[..end].parse::<usize>() {
            total = total.saturating_add(bytes);
            found = true;
        }
        rest = &after[end + SUFFIX.len()..];
    }
    found.then_some(total)
}

fn line_count(text: &str) -> usize {
    text.lines().count()
}

fn bound_text(text: &str, max_bytes: usize) -> BoundedText {
    let total_bytes = text.len();
    let line_count = text.lines().count();
    let nonempty_line_count = text.lines().filter(|line| !line.trim().is_empty()).count();
    if total_bytes <= max_bytes {
        return BoundedText {
            text: text.to_string(),
            total_bytes,
            omitted_bytes: 0,
            truncated: false,
            line_count,
            nonempty_line_count,
        };
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    BoundedText {
        text: text[..end].to_string(),
        total_bytes,
        omitted_bytes: total_bytes - end,
        truncated: true,
        line_count,
        nonempty_line_count,
    }
}

fn first_nonempty_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
}

fn display_diff_line(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn summary_diff_window(rows: &[DiffRow], limit: usize) -> (Vec<DiffRow>, usize) {
    if limit == 0 {
        return (Vec::new(), rows.len());
    }
    if rows.len() <= limit {
        return (rows.to_vec(), 0);
    }
    let first_change = rows
        .iter()
        .position(|row| row.kind != DiffLineKind::Context)
        .unwrap_or(0);
    let mut start = first_change.saturating_sub(limit / 2);
    if start + limit > rows.len() {
        start = rows.len() - limit;
    }
    (rows[start..start + limit].to_vec(), rows.len() - limit)
}

/// Detail level for a rendered recorded tool. The compact summary keeps the
/// same bounded structures exposed to UI callbacks; full detail keeps
/// every recorded argument/output and every diff row (bounded per call).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolDetailLevel {
    Summary,
    Full,
}

/// Render structured inline-diff rows with relative line-number gutters,
/// signs and semantic row backgrounds. Line numbers are positions within the
/// recorded old/new snippets, never absolute file lines.
pub fn diff_styled_lines(rows: &[DiffRow], width: usize) -> Vec<StyledLine> {
    let width = width.max(1);
    let max_line = rows
        .iter()
        .filter_map(|row| row.new_line.or(row.old_line))
        .max()
        .unwrap_or(0);
    let number_width = line_number_width(max_line);
    // Number, a space, the sign, and one space before the text.
    let gutter_width = number_width + 3;
    let body_width = width.saturating_sub(gutter_width).max(1);
    let mut out = Vec::new();
    for row in rows {
        let number = row.new_line.or(row.old_line).unwrap_or(0);
        let first_prefix = format!("{number:>number_width$} {} ", row.sign);
        let continuation = " ".repeat(gutter_width);
        let styled = |text: String| {
            let mut span = Span::new(text, row.text_token.clone());
            span.background = row.background_token.clone();
            span
        };
        // The background belongs to the diff's spans, not the line, so any
        // indent added before the first column stays plain. Added and removed
        // rows fill to the right edge from their line number.
        let body = StyledLine::new(vec![styled(row.text.clone())]);
        for (index, chunk) in wrap_styled_line(&body, body_width).into_iter().enumerate() {
            let prefix = if index == 0 {
                first_prefix.clone()
            } else {
                continuation.clone()
            };
            let mut spans = vec![styled(prefix)];
            spans.extend(chunk.spans);
            let mut line = StyledLine::new(spans);
            if let Some(background) = &row.background_token {
                line.spans = pad_spans(&line.spans, width, &row.text_token, Some(background));
            }
            out.push(line);
        }
    }
    out
}

fn styled_content_lines(
    text: &str,
    token: &str,
    prefix: Option<&str>,
    width: usize,
) -> Vec<StyledLine> {
    if text.is_empty() {
        return Vec::new();
    }
    let token = Token::new(token);
    let mut out = Vec::new();
    for content in text.lines() {
        let text = match prefix {
            Some(prefix) => format!("{prefix}{content}"),
            None => content.to_string(),
        };
        let line = StyledLine::new(vec![Span::new(text, token.clone())]);
        out.extend(wrap_styled_line(&line, width.max(1)));
    }
    out
}

fn append_bounded_lines(out: &mut Vec<StyledLine>, bounded: &BoundedText, width: usize) {
    out.extend(styled_content_lines(
        &bounded.text,
        tokens::TEXT_MUTED,
        None,
        width,
    ));
    if bounded.truncated {
        out.extend(styled_content_lines(
            &format!("[truncated {} bytes]", bounded.omitted_bytes),
            tokens::TEXT_MUTED,
            None,
            width,
        ));
    }
}

fn append_child_lines(out: &mut Vec<StyledLine>, children: &[ToolChild], width: usize) {
    // Detail views are expanded: child rows carry their record ids.
    for child in children {
        out.push(super::native::child_row(child, width, true));
    }
}

/// Render structured detail rows for one recorded tool. All labels produced
/// by a UI callback live in the header; these rows are the Rust-owned
/// parsed/structured data (diff gutters/backgrounds, bounded output, full
/// recorded content, child identities) and follow the same semantic tokens.
pub fn presentation_detail_lines(
    tool: &ToolPresentation,
    level: ToolDetailLevel,
    width: usize,
    limits: &PresentationLimits,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut out = Vec::new();
    match level {
        ToolDetailLevel::Summary => {
            let summary = tool.summary_with(limits);
            match summary.detail {
                ToolSummaryDetail::Edit {
                    rows,
                    omitted_diff_rows,
                    result,
                    ..
                } => {
                    out.extend(diff_styled_lines(&rows, width));
                    if omitted_diff_rows > 0 {
                        out.extend(styled_content_lines(
                            &format!("[truncated {omitted_diff_rows} diff rows]"),
                            tokens::TEXT_MUTED,
                            None,
                            width,
                        ));
                    }
                    if let Some(result) = result.as_ref() {
                        append_bounded_lines(&mut out, result, width);
                    }
                }
                ToolSummaryDetail::Shell { output, .. } => {
                    if let Some(output) = output.as_ref() {
                        append_bounded_lines(&mut out, output, width);
                    }
                }
                ToolSummaryDetail::Read { result, .. }
                | ToolSummaryDetail::Write { result, .. }
                | ToolSummaryDetail::CodeMode { result, .. }
                | ToolSummaryDetail::Mcp { result, .. }
                | ToolSummaryDetail::Generic { result } => {
                    if let Some(result) = result.as_ref() {
                        append_bounded_lines(&mut out, result, width);
                    }
                }
            }
        }
        ToolDetailLevel::Full => match tool.kind {
            ToolKind::Edit => {
                if let ToolInput::Edit {
                    diff: Some(diff), ..
                } = &tool.input
                {
                    out.extend(diff_styled_lines(&diff.rows, width));
                }
                if let Some(result) = tool.result.as_ref() {
                    out.extend(styled_content_lines(
                        &result.content,
                        tokens::TEXT_MUTED,
                        None,
                        width,
                    ));
                }
            }
            ToolKind::Read | ToolKind::Shell => {
                if let Some(result) = tool.result.as_ref() {
                    out.extend(styled_content_lines(
                        &result.content,
                        tokens::TEXT_MUTED,
                        None,
                        width,
                    ));
                }
            }
            ToolKind::Write => {
                if let ToolInput::Write {
                    content: Some(content),
                    ..
                } = &tool.input
                {
                    out.extend(styled_content_lines(
                        content,
                        tokens::DIFF_ADDED,
                        Some("+"),
                        width,
                    ));
                }
                if let Some(result) = tool.result.as_ref() {
                    out.extend(styled_content_lines(
                        &result.content,
                        tokens::TEXT_MUTED,
                        None,
                        width,
                    ));
                }
            }
            ToolKind::CodeMode => {
                if let ToolInput::CodeMode { code: Some(code) } = &tool.input {
                    out.extend(styled_content_lines(code, tokens::TEXT_MUTED, None, width));
                }
                if let Some(result) = tool.result.as_ref() {
                    out.extend(styled_content_lines(
                        &result.content,
                        tokens::TEXT_MUTED,
                        None,
                        width,
                    ));
                }
            }
            ToolKind::Mcp | ToolKind::Generic => {
                if !tool.raw_args.is_empty() {
                    out.extend(styled_content_lines(
                        &tool.raw_args,
                        tokens::TOOL_ARGUMENT,
                        None,
                        width,
                    ));
                }
                if let Some(result) = tool.result.as_ref() {
                    out.extend(styled_content_lines(
                        &result.content,
                        tokens::TEXT_MUTED,
                        None,
                        width,
                    ));
                }
            }
        },
    }
    append_child_lines(&mut out, &tool.children, width);
    out
}

fn fallback_header(tool: &ToolPresentation, context: &ToolHeaderContext) -> StyledLine {
    let name = match context.verb.is_empty() {
        true => &context.label,
        false => &context.verb,
    };
    let mut spans = vec![Span::new(name.clone(), tool.state.text_token())];
    if !context.argument.is_empty() {
        spans.push(Span::new(" ", Token::new(tokens::TEXT_MUTED)));
        spans.push(Span::new(
            context.argument.clone(),
            Token::new(tokens::TOOL_ARGUMENT),
        ));
    }
    // A described call has one text as both.
    if !context.arguments.is_empty() && context.arguments != context.summary {
        spans.push(Span::new(
            format!(" {}", context.arguments),
            Token::new(tokens::TEXT_MUTED),
        ));
    }
    if !context.summary.is_empty() {
        spans.push(Span::new(" · ", Token::new(tokens::TEXT_MUTED)));
        spans.push(Span::new(
            context.summary.clone(),
            Token::new(tokens::TEXT_MUTED),
        ));
    }
    StyledLine::new(spans)
}

struct CachedHeader {
    context: ToolHeaderContext,
    /// `None` after a failure, which was reported once.
    lines: Option<Vec<StyledLine>>,
}

fn header_decoration(lines: &[StyledLine]) -> HeaderDecoration {
    let mut decoration = HeaderDecoration::default();
    for line in lines {
        decoration.left = decoration.left.max(line.padding.left);
        decoration.right = decoration.right.max(line.padding.right);
        decoration.top = decoration.top.max(line.padding.top);
        decoration.bottom = decoration.bottom.max(line.padding.bottom);
        if decoration.background.is_none() {
            decoration.background = line.background.clone();
        }
    }
    decoration
}

#[derive(Default)]
struct HeaderDecoration {
    background: Option<Token>,
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

impl HeaderDecoration {
    fn blank_line(&self) -> StyledLine {
        let mut line = StyledLine::default();
        line.background = self.background.clone();
        line
    }

    fn detail_line(&self, mut line: StyledLine, width: usize) -> StyledLine {
        let (left, right) = fit_horizontal_padding(
            line.padding.left.saturating_add(self.left),
            line.padding.right.saturating_add(self.right),
            width,
        );
        line.padding.left = left;
        line.padding.right = right;
        if line.background.is_none() {
            line.background = self.background.clone();
        }
        line
    }
}

fn fit_horizontal_padding(left: usize, right: usize, width: usize) -> (usize, usize) {
    let budget = width.saturating_sub(width.min(2));
    let left = left.min(budget);
    let right = right.min(budget - left);
    (left, right)
}

const MAX_TOOL_GROUP_LINES: usize = 1000;
const MAX_TOOL_GROUP_TEXT_BYTES: usize = 256 * 1024;
/// Columns a preset may use to indent custom detail lines when expanded.
const EXPANDED_DETAIL_INSET: usize = 4;
const MAX_TOOL_DETAIL_LINES: usize = 10_000;
const MAX_TOOL_DETAIL_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// Whether a `tools` UI hook is registered. Without one, the native look
/// draws tool groups and the per-call hook path is skipped.
pub(crate) fn tools_hook_registered(loaded: &Loaded) -> bool {
    loaded
        .ui_component(crate::extensions::host::UiSurface::Tools)
        .is_some()
}

/// What the `tool_group` hook gave for one group.
pub(crate) enum GroupRows {
    Drawn(Vec<StyledLine>),
    /// It returned `nil`, which asks for the native look.
    Native,
    /// There is no hook, or it failed. The `tools` hook is next.
    Failed,
}

pub(crate) async fn render_timed_tool_group(
    loaded: &Loaded,
    calls: &[&ToolPresentation],
    width: usize,
    elapsed_ms: &HashMap<String, u64>,
    expanded: bool,
) -> GroupRows {
    let Some(component) = loaded.ui_component(crate::extensions::host::UiSurface::ToolGroup) else {
        return GroupRows::Failed;
    };
    let width = width.max(1);
    let limits = if expanded {
        PresentationLimits::expanded()
    } else {
        PresentationLimits::default()
    };
    let mut call_contexts = Vec::with_capacity(calls.len());
    for tool in calls {
        let tool = present(loaded, tool, expanded).await;
        let mut context = group_call_context(&tool, &limits);
        if let Some(object) = context.as_object_mut() {
            if let Some(elapsed) = elapsed_ms.get(&tool.call_id) {
                object.insert("elapsed_ms".to_string(), serde_json::json!(*elapsed));
            }
            if expanded {
                let inset = width.saturating_sub(EXPANDED_DETAIL_INSET).max(1);
                if let Some((value, _)) = custom_detail(loaded, &tool, inset).await {
                    object.insert("detail".to_string(), value);
                }
            }
        }
        call_contexts.push(context);
    }
    let context = serde_json::json!({
        "width": width,
        "expanded": expanded,
        "calls": call_contexts,
    });
    drawn_rows(
        loaded,
        &component,
        "tool_group",
        vec![context],
        width,
        expanded,
    )
    .await
}

/// Ask `component` for the rows of the UI surface `name`. A failure is
/// reported to its owner.
async fn drawn_rows(
    loaded: &Loaded,
    component: &UiComponent,
    name: &str,
    args: Vec<Value>,
    width: usize,
    expanded: bool,
) -> GroupRows {
    let (max_lines, max_bytes) = if expanded {
        (MAX_TOOL_DETAIL_LINES, MAX_TOOL_DETAIL_TEXT_BYTES)
    } else {
        (MAX_TOOL_GROUP_LINES, MAX_TOOL_GROUP_TEXT_BYTES)
    };
    let value = match loaded.invoke_ui_component(component, args, None).await {
        Ok(value) => value,
        Err(error) => {
            loaded.report_diagnostic(
                component.owner(),
                format!("ui.{name} callback failed: {error:?}"),
            );
            return GroupRows::Failed;
        }
    };
    if value.is_null() {
        return GroupRows::Native;
    }
    let parsed = match parse_ui_lines_bounded(&value, max_lines, max_bytes) {
        Ok(parsed) => parsed,
        Err(error) => {
            loaded.report_diagnostic(
                component.owner(),
                format!("ui.{name} callback returned invalid data: {error:#}"),
            );
            return GroupRows::Failed;
        }
    };
    if parsed.total_lines > max_lines || parsed.text_bytes > max_bytes {
        loaded.report_diagnostic(
            component.owner(),
            format!(
                "ui.{name} callback returned oversized output: {} lines, {} bytes",
                parsed.total_lines, parsed.text_bytes
            ),
        );
        return GroupRows::Failed;
    }
    GroupRows::Drawn(
        parsed
            .lines
            .iter()
            .flat_map(|line| wrap_styled_line(line, width))
            .collect(),
    )
}

/// A plugin's message to the agent, drawn by the `agent_message` hook or in the
/// native look.
pub(crate) async fn render_agent_message(
    loaded: &Loaded,
    message: &AgentMessage,
    width: usize,
    expanded: bool,
    prefixes: &MessagePrefixes,
) -> Vec<StyledLine> {
    let width = width.max(1);
    if let Some(component) = loaded.ui_component(crate::extensions::host::UiSurface::AgentMessage) {
        let parts = message.parts();
        let shown = serde_json::json!({
            "from": message.from,
            "text": message.text,
            "title": parts.title,
            "status": parts.status,
            "body": strip_ansi(parts.body),
            "tail": parts.tail,
        });
        let context = serde_json::json!({ "width": width, "expanded": expanded });
        let args = vec![shown, context];
        let drawn = drawn_rows(loaded, &component, "agent_message", args, width, expanded).await;
        if let GroupRows::Drawn(rows) = drawn {
            return rows;
        }
    }
    native::agent_message_rows(message, width, &prefixes.message, expanded)
}

pub(crate) async fn render_tool_group(
    loaded: &Loaded,
    calls: &[&ToolPresentation],
    width: usize,
    expanded: bool,
) -> GroupRows {
    render_timed_tool_group(loaded, calls, width, &HashMap::new(), expanded).await
}

#[derive(Default)]
pub(crate) struct ToolStyleCache {
    source: Option<(usize, u64, u64)>,
    component: Option<UiComponent>,
    headers: HashMap<String, CachedHeader>,
}

impl ToolStyleCache {
    fn ensure_source(&mut self, loaded: &Loaded) {
        let source = (
            loaded as *const Loaded as usize,
            loaded.host.generation(),
            loaded.ui_revision(),
        );
        if self.source.as_ref() == Some(&source) {
            return;
        }
        self.source = Some(source);
        self.headers.clear();
        self.component = loaded.ui_component(crate::extensions::host::UiSurface::Tools);
    }

    pub(crate) fn source_changed(&mut self, loaded: &Loaded) -> bool {
        let previous = self.source;
        self.ensure_source(loaded);
        self.source != previous
    }

    #[cfg(test)]
    pub(crate) fn cached_headers(&self) -> usize {
        self.headers.len()
    }

    pub(crate) fn discard_calls<I, S>(&mut self, call_ids: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for call_id in call_ids {
            self.headers.remove(call_id.as_ref());
        }
    }

    async fn header_lines(&mut self, loaded: &Loaded, tool: &ToolPresentation) -> Vec<StyledLine> {
        self.ensure_source(loaded);
        let context = tool.header_context();
        if let Some(cached) = self.headers.get(&tool.call_id)
            && cached.context == context
        {
            return cached
                .lines
                .clone()
                .unwrap_or_else(|| vec![fallback_header(tool, &context)]);
        }
        let Some(component) = self.component.clone() else {
            return vec![fallback_header(tool, &context)];
        };
        let result = match serde_json::to_value(&context) {
            Err(error) => Err(anyhow::anyhow!(
                "ui.tools context could not be encoded: {error}"
            )),
            Ok(value) => match loaded
                .invoke_ui_component(&component, vec![value], None)
                .await
            {
                // `nil` asks for the native look.
                Ok(value) if value.is_null() => Ok(vec![fallback_header(tool, &context)]),
                Ok(value) => {
                    parse_ui_lines(&value).context("ui.tools callback returned invalid data")
                }
                Err(error) => Err(anyhow::anyhow!("ui.tools callback failed: {error:?}")),
            },
        };
        if let Err(error) = &result {
            loaded.report_diagnostic(component.owner(), format!("{error:#}"));
            self.headers.insert(
                tool.call_id.clone(),
                CachedHeader {
                    context: context.clone(),
                    lines: None,
                },
            );
            return vec![fallback_header(tool, &context)];
        }
        let lines = result.expect("checked error above");
        self.headers.insert(
            tool.call_id.clone(),
            CachedHeader {
                context,
                lines: Some(lines.clone()),
            },
        );
        lines
    }

    pub(crate) async fn render_tool(
        &mut self,
        loaded: &Loaded,
        tool: &ToolPresentation,
        level: ToolDetailLevel,
        width: usize,
        limits: &PresentationLimits,
    ) -> Vec<StyledLine> {
        self.render_tool_mode(loaded, tool, level, width, limits, false)
            .await
    }

    pub(crate) async fn render_tool_mode(
        &mut self,
        loaded: &Loaded,
        tool: &ToolPresentation,
        level: ToolDetailLevel,
        width: usize,
        limits: &PresentationLimits,
        raw: bool,
    ) -> Vec<StyledLine> {
        let width = width.max(1);
        let shown = match raw {
            true => tool.clone(),
            false => present(loaded, tool, level == ToolDetailLevel::Full).await,
        };
        let tool = &shown;
        let header = if raw {
            let context = tool.header_context();
            vec![fallback_header(tool, &context)]
        } else {
            self.header_lines(loaded, tool).await
        };
        let mut decoration = header_decoration(&header);
        decoration.top = decoration.top.min(1);
        decoration.bottom = decoration.bottom.min(1);
        let (left, right) = fit_horizontal_padding(decoration.left, decoration.right, width);
        decoration.left = left;
        decoration.right = right;
        let mut out = Vec::new();
        if level == ToolDetailLevel::Full {
            out.extend((0..decoration.top).map(|_| decoration.blank_line()));
        }
        for mut line in header {
            let (left, right) =
                fit_horizontal_padding(line.padding.left, line.padding.right, width);
            line.padding.left = left;
            line.padding.right = right;
            out.extend(wrap_styled_line(&line, width));
        }
        let inset = decoration.left.saturating_add(decoration.right);
        let detail_width = width.saturating_sub(inset).max(1);
        let body = if raw {
            raw_detail_lines(tool, detail_width)
        } else if level == ToolDetailLevel::Full {
            self.custom_detail_lines(loaded, tool, detail_width)
                .await
                .unwrap_or_else(|| presentation_detail_lines(tool, level, detail_width, limits))
        } else {
            presentation_detail_lines(tool, level, detail_width, limits)
        };
        out.extend(
            body.into_iter()
                .map(|line| decoration.detail_line(line, width)),
        );
        if level == ToolDetailLevel::Full {
            out.extend((0..decoration.bottom).map(|_| decoration.blank_line()));
        }
        out
    }

    async fn custom_detail_lines(
        &self,
        loaded: &Loaded,
        tool: &ToolPresentation,
        width: usize,
    ) -> Option<Vec<StyledLine>> {
        let (_, lines) = custom_detail(loaded, tool, width).await?;
        let mut body: Vec<StyledLine> = lines
            .iter()
            .flat_map(|line| wrap_styled_line(line, width.max(1)))
            .collect();
        append_child_lines(&mut body, &tool.children, width.max(1));
        Some(body)
    }
}

/// What the `register_tool_images` callbacks draw under each of `tools` whose
/// result has images. Whatever drew the calls, these rows go below them.
pub(crate) async fn tool_image_rows(
    loaded: &Loaded,
    tools: &[&ToolPresentation],
    width: usize,
    expanded: bool,
) -> Vec<StyledLine> {
    let callbacks = loaded.tool_images();
    let mut out = Vec::new();
    if callbacks.is_empty() {
        return out;
    }
    let Some(root) = loaded.image_store_root() else {
        return out;
    };
    let store = crate::images::ImageStore::new(&root);
    for tool in tools {
        let Some(result) = &tool.result else { continue };
        let images: Vec<Value> = result
            .images
            .iter()
            .filter_map(|image| {
                Some(serde_json::json!({
                    "path": store.path(&image.sha256)?,
                    "media_type": image.media_type,
                    "width": image.width,
                    "height": image.height,
                }))
            })
            .collect();
        if images.is_empty() {
            continue;
        }
        let context = serde_json::json!({
            "name": tool.name,
            "call_id": tool.call_id,
            "status": tool.state.style_status(),
            "args": serde_json::from_str::<Value>(&tool.raw_args).unwrap_or(Value::Null),
            "width": width.max(1),
            "images": images,
        });
        for callback in &callbacks {
            let component = UiComponent::Callback {
                owner: callback.owner.clone(),
                export: callback.export.clone(),
            };
            let args = vec![context.clone()];
            let drawn = drawn_rows(loaded, &component, "tool_images", args, width, expanded).await;
            if let GroupRows::Drawn(rows) = drawn {
                out.extend(rows);
            }
        }
    }
    out
}

/// First registered detail renderer that returns usable lines, as both the
/// Lua value and its parsed form. A failing or malformed renderer is
/// reported and the next one is tried.
async fn custom_detail(
    loaded: &Loaded,
    tool: &ToolPresentation,
    width: usize,
) -> Option<(Value, Vec<StyledLine>)> {
    let components = loaded.tool_detail_components(&tool.name);
    if components.is_empty() {
        return None;
    }
    let context = group_context::tool_detail_context(tool, width);
    for component in components {
        let result = loaded
            .invoke_ui_component(&component, vec![context.clone()], None)
            .await;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                loaded.report_diagnostic(
                    component.owner(),
                    format!("ui.tool_detail callback failed: {error:?}"),
                );
                continue;
            }
        };
        if value.is_null() {
            continue;
        }
        let parsed =
            match parse_ui_lines_bounded(&value, MAX_TOOL_DETAIL_LINES, MAX_TOOL_DETAIL_TEXT_BYTES)
            {
                Ok(parsed) => parsed,
                Err(error) => {
                    loaded.report_diagnostic(
                        component.owner(),
                        format!("ui.tool_detail callback returned invalid data: {error:#}"),
                    );
                    continue;
                }
            };
        if parsed.total_lines > MAX_TOOL_DETAIL_LINES
            || parsed.text_bytes > MAX_TOOL_DETAIL_TEXT_BYTES
        {
            loaded.report_diagnostic(
                component.owner(),
                format!(
                    "ui.tool_detail callback returned oversized output: {} lines, {} bytes",
                    parsed.total_lines, parsed.text_bytes
                ),
            );
            continue;
        }
        return Some((value, parsed.lines));
    }
    None
}

fn raw_detail_lines(tool: &ToolPresentation, width: usize) -> Vec<StyledLine> {
    let mut out = Vec::new();
    out.extend(styled_content_lines(
        "Recorded arguments:",
        tokens::TEXT_MUTED,
        None,
        width,
    ));
    out.extend(styled_content_lines(
        &tool.raw_args,
        tokens::TOOL_ARGUMENT,
        None,
        width,
    ));
    if let Ok(args) = serde_json::from_str::<Value>(&tool.raw_args) {
        out.extend(styled_content_lines(
            "Parsed arguments:",
            tokens::TEXT_MUTED,
            None,
            width,
        ));
        let pretty = serde_json::to_string_pretty(&args).unwrap_or_else(|_| args.to_string());
        out.extend(styled_content_lines(
            &pretty,
            tokens::TOOL_ARGUMENT,
            None,
            width,
        ));
    }
    out.extend(styled_content_lines(
        "Recorded result:",
        tokens::TEXT_MUTED,
        None,
        width,
    ));
    match tool.result.as_ref() {
        Some(result) => out.extend(styled_content_lines(
            &result.content,
            tokens::TEXT_MUTED,
            None,
            width,
        )),
        None => out.extend(styled_content_lines(
            "(no recorded result)",
            tokens::TEXT_MUTED,
            None,
            width,
        )),
    }
    append_child_lines(&mut out, &tool.children, width);
    out
}

/// Rows for one recorded history entry, in recorded position order.
/// `rows` is empty when a tool outcome was folded into its call's rows.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolHistoryRecordRows {
    pub pos: Pos,
    pub rows: Vec<StyledLine>,
}

/// Where a page drew a group of calls, and where that group ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DrawnGroup {
    /// The record whose rows hold the group.
    pub at: Pos,
    /// The position that ended it, or `None` if nothing on the page did.
    until: Option<Pos>,
}

impl DrawnGroup {
    /// Whether something printed after the record at `pos`, while the group
    /// was still collecting calls, belongs above it.
    pub(crate) fn open_at(&self, pos: Pos) -> bool {
        self.at <= pos && self.until.is_none_or(|until| pos < until)
    }
}

/// The rows of one page, and the groups drawn in them.
pub(crate) struct GroupedPage {
    pub rows: Vec<ToolHistoryRecordRows>,
    pub groups: Vec<DrawnGroup>,
}

fn assistant_text_record(record: &Record, reply: &Reply) -> Option<Record> {
    if reply.calls.is_empty() {
        return None;
    }
    Some(Record {
        pos: record.pos,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: reply.text.clone(),
            calls: Vec::new(),
            usage: reply.usage.clone(),
            metadata: reply.metadata.clone(),
        }),
    })
}

pub(crate) fn render_record_without_calls(
    record: &Record,
    width: usize,
    style: &MarkdownStyle,
    prefixes: &MessagePrefixes,
) -> Vec<StyledLine> {
    match &record.entry {
        Entry::Assistant(reply) => match assistant_text_record(record, reply) {
            Some(text_only) => render_record_styled_with_style(&text_only, width, style, prefixes),
            None => render_record_styled_with_style(record, width, style, prefixes),
        },
        _ => render_record_styled_with_style(record, width, style, prefixes),
    }
}

fn orphan_outcome_rows(
    outcome: &Outcome,
    width: usize,
    _limits: Option<&PresentationLimits>,
) -> Vec<StyledLine> {
    // The record names no call, so the native look labels it `tool`.
    super::native::outcome_rows(outcome, width)
}

struct PagePairing {
    call_outcomes: HashMap<(usize, usize), usize>,
    consumed_outcomes: Vec<bool>,
}

fn pair_page_records(records: &[Record]) -> PagePairing {
    let mut call_outcomes = HashMap::new();
    let mut consumed_outcomes = vec![false; records.len()];
    let mut segment_start = 0;
    for index in 0..=records.len() {
        let is_boundary = index == records.len()
            || matches!(
                records.get(index).map(|record| &record.entry),
                Some(Entry::User(_) | Entry::Message(_))
            );
        if !is_boundary {
            continue;
        }
        if index > segment_start {
            let mut outcomes_by_id: HashMap<&str, std::collections::VecDeque<usize>> =
                HashMap::new();
            for (outcome_index, record) in records[segment_start..index]
                .iter()
                .enumerate()
                .map(|(offset, record)| (segment_start + offset, record))
            {
                if let Entry::Tool(outcome) = &record.entry {
                    outcomes_by_id
                        .entry(outcome.id.as_str())
                        .or_default()
                        .push_back(outcome_index);
                }
            }
            for (call_index, record) in records[segment_start..index]
                .iter()
                .enumerate()
                .map(|(offset, record)| (segment_start + offset, record))
            {
                if let Entry::Assistant(reply) = &record.entry {
                    for (call_position, call) in reply.calls.iter().enumerate() {
                        let paired = outcomes_by_id
                            .get_mut(call.id.as_str())
                            .and_then(|queue| queue.pop_front());
                        if let Some(outcome_index) = paired {
                            call_outcomes.insert((call_index, call_position), outcome_index);
                            consumed_outcomes[outcome_index] = true;
                        }
                    }
                }
            }
        }
        segment_start = index.saturating_add(1);
    }
    PagePairing {
        call_outcomes,
        consumed_outcomes,
    }
}

/// Full detailed recorded-history rendering, yielded per recorded position.
/// Calls and outcomes pair by call ID within their recorded turn (never
/// across a `User` record), calls render at their assistant record position,
/// and folded outcomes leave that record's rows empty. Orphan outcomes stay
/// visible at their own recorded position instead of being sorted by ID.
/// The caller can render whichever page is current and flatten the rows into
/// this function never retains earlier pages.
async fn render_tool_history_page(
    cache: &mut ToolStyleCache,
    loaded: &Loaded,
    records: &[Record],
    width: usize,
    markdown_style: &MarkdownStyle,
    prefixes: &MessagePrefixes,
) -> Vec<ToolHistoryRecordRows> {
    let width = width.max(1);
    let limits = PresentationLimits::default();
    let pairing = pair_page_records(records);
    let mut blocks = Vec::with_capacity(records.len());
    for (record_index, record) in records.iter().enumerate() {
        let mut rows = Vec::new();
        match &record.entry {
            Entry::Assistant(reply) => {
                rows.extend(render_record_without_calls(
                    record,
                    width,
                    markdown_style,
                    prefixes,
                ));
                // Prose and the calls after it are two blocks: one gap row.
                if !reply.calls.is_empty()
                    && rows.last().is_some_and(|line| !is_unpainted_blank(line))
                {
                    rows.push(StyledLine::default());
                }
                for (call_position, call) in reply.calls.iter().enumerate() {
                    let outcome = pairing
                        .call_outcomes
                        .get(&(record_index, call_position))
                        .and_then(|outcome_index| match &records[*outcome_index].entry {
                            Entry::Tool(outcome) => Some(outcome),
                            _ => None,
                        });
                    let tool = ToolPresentation::from_recorded(call, outcome);
                    rows.extend(
                        cache
                            .render_tool_mode(
                                loaded,
                                &tool,
                                ToolDetailLevel::Full,
                                width,
                                &limits,
                                false,
                            )
                            .await,
                    );
                }
            }
            Entry::Tool(outcome) if !pairing.consumed_outcomes[record_index] => {
                rows.extend(orphan_outcome_rows(outcome, width, None));
            }
            Entry::Tool(_) => {}
            Entry::User(_) | Entry::Message(_) | Entry::Extension(_) => {
                rows.extend(render_record_without_calls(
                    record,
                    width,
                    markdown_style,
                    prefixes,
                ));
            }
        }
        blocks.push(ToolHistoryRecordRows {
            pos: record.pos,
            rows,
        });
    }
    blocks
}

/// Full-detail rows for the supplied records in recorded position order.
/// The caller owns the records and any re-render cache.
pub async fn render_tool_history_styled(
    loaded: &Loaded,
    records: &[Record],
    width: usize,
    markdown_style: &MarkdownStyle,
    prefixes: &MessagePrefixes,
) -> Vec<ToolHistoryRecordRows> {
    let mut headers = ToolStyleCache::default();
    render_tool_history_page(
        &mut headers,
        loaded,
        records,
        width,
        markdown_style,
        prefixes,
    )
    .await
}

/// Streaming catch-up state for bounded tool summaries at outcome
/// positions. Calls survive page boundaries inside a turn so a later page's
/// outcome can render the recorded arguments; a `User` record ends the turn
/// and flushes unresolved calls before the new message. Callers cache the
/// returned page rows and only invoke this when a new catch-up page arrives.
pub struct ToolHistorySummaryState {
    pending_calls: Vec<PendingCall>,
    style: ToolStyleCache,
    preserve_headers: bool,
    /// Blank rows inside a native group, from the configured transcript gap.
    gap: usize,
    /// Full tool detail (Ctrl+O): groups render expanded and `tool_group`
    /// callbacks receive `expanded = true`.
    expanded: bool,
    thinking_visible: bool,
}

struct PendingCall {
    call: Call,
    call_pos: Pos,
    outcome: Option<Outcome>,
    outcome_pos: Option<Pos>,
}

impl Default for ToolHistorySummaryState {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolHistorySummaryState {
    pub fn new() -> ToolHistorySummaryState {
        ToolHistorySummaryState {
            pending_calls: Vec::new(),
            style: ToolStyleCache::default(),
            preserve_headers: false,
            gap: DEFAULT_GAP,
            expanded: false,
            thinking_visible: false,
        }
    }

    pub(crate) fn set_thinking_visible(&mut self, visible: bool) {
        self.thinking_visible = visible;
    }

    /// Render groups expanded (full detail) instead of collapsed.
    pub fn with_expanded(mut self, expanded: bool) -> ToolHistorySummaryState {
        self.expanded = expanded;
        self
    }

    /// Use the configured transcript gap for native group rows.
    pub fn with_gap(mut self, gap: usize) -> ToolHistorySummaryState {
        self.gap = gap;
        self
    }

    pub fn set_gap(&mut self, gap: usize) {
        self.gap = gap;
    }

    /// Keep rendered header rows cached across redraws of the same bounded
    /// replay window, so refilling older pages does not repeat tool hooks.
    pub(crate) fn preserve_header_cache(&mut self) {
        self.preserve_headers = true;
    }

    async fn render_call_summary(
        &mut self,
        loaded: &Loaded,
        call: &Call,
        outcome: Option<&Outcome>,
        width: usize,
        limits: &PresentationLimits,
    ) -> Vec<StyledLine> {
        let tool = ToolPresentation::from_recorded(call, outcome);
        let rows = self
            .style
            .render_tool(loaded, &tool, ToolDetailLevel::Summary, width, limits)
            .await;
        if !self.preserve_headers {
            self.style.discard_calls([call.id.as_str()]);
        }
        rows
    }

    async fn render_call_group(
        &mut self,
        loaded: &Loaded,
        entries: &[PendingCall],
        width: usize,
        limits: &PresentationLimits,
    ) -> Vec<StyledLine> {
        let mut rows = self.render_call_block(loaded, entries, width, limits).await;
        let tools: Vec<ToolPresentation> = entries
            .iter()
            .map(|entry| ToolPresentation::from_recorded(&entry.call, entry.outcome.as_ref()))
            .collect();
        let tools: Vec<&ToolPresentation> = tools.iter().collect();
        rows.extend(tool_image_rows(loaded, &tools, width, self.expanded).await);
        rows
    }

    /// The calls themselves, as the look draws them.
    async fn render_call_block(
        &mut self,
        loaded: &Loaded,
        entries: &[PendingCall],
        width: usize,
        limits: &PresentationLimits,
    ) -> Vec<StyledLine> {
        if entries.is_empty() {
            return Vec::new();
        }
        let tools: Vec<ToolPresentation> = entries
            .iter()
            .map(|entry| ToolPresentation::from_recorded(&entry.call, entry.outcome.as_ref()))
            .collect();
        // Expanded calls with a registered detail renderer show that
        // renderer's full detail (UI override, then tool owner, then Rust).
        if self.expanded
            && tools
                .iter()
                .any(|tool| !loaded.tool_detail_components(&tool.name).is_empty())
        {
            let mut rows = Vec::new();
            for tool in &tools {
                rows.extend(
                    self.style
                        .render_tool_mode(loaded, tool, ToolDetailLevel::Full, width, limits, false)
                        .await,
                );
            }
            return rows;
        }
        let refs: Vec<&ToolPresentation> = tools.iter().collect();
        let drawn = render_tool_group(loaded, &refs, width, self.expanded).await;
        if let GroupRows::Drawn(rows) = drawn {
            return rows;
        }
        if matches!(drawn, GroupRows::Native) || !tools_hook_registered(loaded) {
            let mut presentations = Vec::with_capacity(tools.len());
            for tool in &tools {
                presentations.push(present(loaded, tool, self.expanded).await);
            }
            return native::render_tool_group_with_gap(
                &presentations,
                &HashMap::new(),
                width,
                self.expanded,
                self.gap,
            );
        }
        let mut rows = Vec::new();
        for entry in entries {
            rows.extend(
                self.render_call_summary(
                    loaded,
                    &entry.call,
                    entry.outcome.as_ref(),
                    width,
                    limits,
                )
                .await,
            );
        }
        rows
    }

    async fn append_group(
        &mut self,
        loaded: &Loaded,
        page: &mut GroupedPage,
        pos_index: &HashMap<Pos, usize>,
        floor: usize,
        fallback_index: usize,
        until: Option<Pos>,
        width: usize,
        limits: &PresentationLimits,
        entries: Vec<PendingCall>,
    ) {
        if entries.is_empty() {
            return;
        }
        let anchor = entries
            .iter()
            .find_map(|entry| {
                pos_index
                    .get(&entry.call_pos)
                    .copied()
                    .filter(|index| *index >= floor)
            })
            .or_else(|| {
                entries.iter().find_map(|entry| {
                    entry
                        .outcome_pos
                        .and_then(|pos| pos_index.get(&pos).copied())
                        .filter(|index| *index >= floor)
                })
            })
            .unwrap_or(fallback_index);
        let rows = self
            .render_call_group(loaded, &entries, width, limits)
            .await;
        page.groups.push(DrawnGroup {
            at: page.rows[anchor].pos,
            until,
        });
        page.rows[anchor].rows.extend(rows);
    }

    async fn flush_pending_group(
        &mut self,
        loaded: &Loaded,
        page: &mut GroupedPage,
        pos_index: &HashMap<Pos, usize>,
        floor: usize,
        fallback_index: usize,
        until: Option<Pos>,
        width: usize,
        limits: &PresentationLimits,
    ) {
        let pending = std::mem::take(&mut self.pending_calls);
        self.append_group(
            loaded,
            page,
            pos_index,
            floor,
            fallback_index,
            until,
            width,
            limits,
            pending,
        )
        .await;
    }

    async fn flush_completed_group(
        &mut self,
        loaded: &Loaded,
        page: &mut GroupedPage,
        pos_index: &HashMap<Pos, usize>,
        floor: usize,
        fallback_index: usize,
        until: Option<Pos>,
        width: usize,
        limits: &PresentationLimits,
    ) {
        if !self
            .pending_calls
            .iter()
            .any(|entry| entry.outcome.is_some())
        {
            return;
        }
        let pending = std::mem::take(&mut self.pending_calls);
        let mut completed = Vec::new();
        let mut unresolved = Vec::new();
        for entry in pending {
            if entry.outcome.is_some() {
                completed.push(entry);
            } else {
                unresolved.push(entry);
            }
        }
        self.pending_calls = unresolved;
        self.append_group(
            loaded,
            page,
            pos_index,
            floor,
            fallback_index,
            until,
            width,
            limits,
            completed,
        )
        .await;
    }

    /// Render one catch-up page. Assistant prose renders independently at
    /// its record; consecutive tool calls and their recorded outcomes render
    /// together through `tool_group`, falling back to bounded per-call
    /// summaries. Break positions split groups where a notice or stream is
    /// interleaved between records.
    pub(crate) async fn render_page_styled_with_breaks(
        &mut self,
        loaded: &Loaded,
        records: &[Record],
        width: usize,
        markdown_style: &MarkdownStyle,
        prefixes: &MessagePrefixes,
        breaks: &[Pos],
        end_until: Option<Pos>,
    ) -> GroupedPage {
        let width = width.max(1);
        let limits = PresentationLimits::default();
        let mut page = GroupedPage {
            rows: records
                .iter()
                .map(|record| ToolHistoryRecordRows {
                    pos: record.pos,
                    rows: Vec::new(),
                })
                .collect(),
            groups: Vec::new(),
        };
        let pos_index: HashMap<Pos, usize> = records
            .iter()
            .enumerate()
            .map(|(index, record)| (record.pos, index))
            .collect();
        let mut floor = 0usize;
        for (index, record) in records.iter().enumerate() {
            let split_before_record = (index > 0)
                .then(|| {
                    breaks
                        .iter()
                        .copied()
                        .filter(|at| *at > records[index - 1].pos && *at < record.pos)
                        .min()
                })
                .flatten();
            if let Some(split) = split_before_record {
                self.flush_completed_group(
                    loaded,
                    &mut page,
                    &pos_index,
                    floor,
                    index,
                    Some(split),
                    width,
                    &limits,
                )
                .await;
                floor = index;
            }
            match &record.entry {
                Entry::Assistant(reply) => {
                    if !reply.text.trim().is_empty()
                        || (self.thinking_visible && !reply.thinking.trim().is_empty())
                    {
                        self.flush_pending_group(
                            loaded,
                            &mut page,
                            &pos_index,
                            floor,
                            index,
                            Some(record.pos),
                            width,
                            &limits,
                        )
                        .await;
                        floor = index;
                    }
                    page.rows[index].rows.extend(render_record_without_calls(
                        record,
                        width,
                        markdown_style,
                        prefixes,
                    ));
                    self.pending_calls
                        .extend(reply.calls.iter().cloned().map(|call| PendingCall {
                            call,
                            call_pos: record.pos,
                            outcome: None,
                            outcome_pos: None,
                        }));
                }
                Entry::Tool(outcome) => {
                    if let Some(entry) = self
                        .pending_calls
                        .iter_mut()
                        .find(|entry| entry.outcome.is_none() && entry.call.id == outcome.id)
                    {
                        entry.outcome = Some(outcome.clone());
                        entry.outcome_pos = Some(record.pos);
                    } else {
                        self.flush_pending_group(
                            loaded,
                            &mut page,
                            &pos_index,
                            floor,
                            index,
                            Some(record.pos),
                            width,
                            &limits,
                        )
                        .await;
                        floor = index.saturating_add(1);
                        page.rows[index].rows.extend(orphan_outcome_rows(
                            outcome,
                            width,
                            Some(&limits),
                        ));
                    }
                }
                Entry::User(_) | Entry::Message(_) => {
                    self.flush_completed_group(
                        loaded,
                        &mut page,
                        &pos_index,
                        floor,
                        index,
                        Some(record.pos),
                        width,
                        &limits,
                    )
                    .await;
                    self.flush_pending_group(
                        loaded,
                        &mut page,
                        &pos_index,
                        index,
                        index,
                        Some(record.pos),
                        width,
                        &limits,
                    )
                    .await;
                    let rows = match &record.entry {
                        Entry::Message(message) => {
                            render_agent_message(loaded, message, width, self.expanded, prefixes)
                                .await
                        }
                        _ => render_record_without_calls(record, width, markdown_style, prefixes),
                    };
                    page.rows[index].rows.extend(rows);
                    floor = index.saturating_add(1);
                }
                // Extension state renders no rows and does not end the group.
                Entry::Extension(_) => {}
            }
            if breaks.contains(&record.pos) {
                self.flush_completed_group(
                    loaded,
                    &mut page,
                    &pos_index,
                    floor,
                    index,
                    Some(record.pos),
                    width,
                    &limits,
                )
                .await;
                floor = index.saturating_add(1);
            }
        }
        if !records.is_empty() {
            self.flush_completed_group(
                loaded,
                &mut page,
                &pos_index,
                floor,
                records.len().saturating_sub(1),
                end_until,
                width,
                &limits,
            )
            .await;
        }
        page
    }

    pub async fn render_page_styled(
        &mut self,
        loaded: &Loaded,
        records: &[Record],
        width: usize,
        markdown_style: &MarkdownStyle,
        prefixes: &MessagePrefixes,
    ) -> Vec<ToolHistoryRecordRows> {
        self.render_page_styled_with_breaks(
            loaded,
            records,
            width,
            markdown_style,
            prefixes,
            &[],
            None,
        )
        .await
        .rows
    }

    /// Take calls that have not received a recorded outcome yet. Active
    /// turns transfer these into the live tracker; inactive turns flush
    /// them through [`Self::finish_styled`] after buffered records.
    pub(crate) fn drain_pending_calls(&mut self) -> Vec<Call> {
        std::mem::take(&mut self.pending_calls)
            .into_iter()
            .filter(|entry| entry.outcome.is_none())
            .map(|entry| entry.call)
            .collect()
    }

    /// Flush calls that never received a recorded outcome at the end of
    /// catch-up. Returns rows for the caller to append after the last page.
    pub async fn finish_styled(&mut self, loaded: &Loaded, width: usize) -> Vec<StyledLine> {
        let width = width.max(1);
        let limits = PresentationLimits::default();
        let pending = std::mem::take(&mut self.pending_calls);
        self.render_call_group(loaded, &pending, width, &limits)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::host;
    use serde_json::json;

    fn recorded_call(id: &str, name: &str, args: serde_json::Value) -> Call {
        Call {
            id: id.to_string(),
            name: name.to_string(),
            args: args.to_string(),
        }
    }

    fn recorded_record(pos: Pos, entry: Entry) -> Record {
        Record { pos, entry }
    }

    fn assistant_calls(pos: Pos, calls: Vec<Call>) -> Record {
        recorded_record(
            pos,
            Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: String::new(),
                calls,
                usage: None,
                metadata: None,
            }),
        )
    }

    fn outcome_record(pos: Pos, id: &str, content: &str) -> Record {
        recorded_record(
            pos,
            Entry::Tool(Outcome::new(id, Status::Succeeded, content)),
        )
    }

    fn row_text(blocks: &[ToolHistoryRecordRows], pos: Pos) -> String {
        blocks
            .iter()
            .find(|block| block.pos == pos)
            .unwrap_or_else(|| panic!("missing block at position {pos}: {blocks:?}"))
            .rows
            .iter()
            .map(StyledLine::plain_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn notice_break_flushes_only_completed_calls_and_anchors_late_outcome_after_break() {
        let loaded = host::load_with_home(None, Vec::<(String, String)>::new(), None)
            .await
            .expect("plain host load");
        let records = vec![
            assistant_calls(
                1,
                vec![
                    recorded_call(
                        "completed-call",
                        "read",
                        json!({"path": "before-notice.rs"}),
                    ),
                    recorded_call("pending-call", "read", json!({"path": "after-notice.rs"})),
                ],
            ),
            outcome_record(2, "completed-call", "completed-result"),
            outcome_record(3, "pending-call", "pending-result"),
        ];
        let mut state = ToolHistorySummaryState::new();
        let page = state
            .render_page_styled_with_breaks(
                &loaded,
                &records,
                80,
                &MarkdownStyle::default(),
                &MessagePrefixes::default(),
                &[2],
                None,
            )
            .await;
        let blocks = page.rows;

        let at_request = row_text(&blocks, 1);
        let at_break = row_text(&blocks, 2);
        let after_break = row_text(&blocks, 3);
        assert!(at_request.contains("before-notice.rs"), "{at_request:?}");
        assert!(
            at_request.contains(" • read"),
            "completed pair renders before the notice: {at_request:?}"
        );
        assert!(
            !at_request.contains("after-notice.rs"),
            "unresolved call must wait for its outcome after the notice: {at_request:?}"
        );
        assert!(
            at_break.is_empty(),
            "outcome folded into a group must not duplicate rows at the break: {at_break:?}"
        );
        assert!(after_break.contains("after-notice.rs"), "{after_break:?}");
        assert!(
            after_break.contains(" • read"),
            "settled call anchors after the break: {after_break:?}"
        );
        assert!(
            !after_break.contains("before-notice.rs"),
            "completed group keeps its earlier placement: {after_break:?}"
        );

        let all = blocks
            .iter()
            .flat_map(|block| block.rows.iter())
            .map(StyledLine::plain_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(all.matches("before-notice.rs").count(), 1, "{all:?}");
        assert_eq!(all.matches("after-notice.rs").count(), 1, "{all:?}");
        assert_eq!(
            all.matches(" • read before-notice.rs").count(),
            1,
            "{all:?}"
        );
        assert_eq!(all.matches(" • read after-notice.rs").count(), 1, "{all:?}");
        assert!(!all.contains("completed-call"), "orphan outcome: {all:?}");
        assert!(!all.contains("pending-call"), "orphan outcome: {all:?}");
    }

    #[tokio::test]
    async fn tool_group_limits_report_full_counts_and_validate_after_overflow() {
        let rows_source = format!(
            "return {{ setup = function() mote.ui.register_tool_group(function() local rows = {{}} for i = 1, {} do rows[i] = 'x' end return rows end) end }}",
            MAX_TOOL_GROUP_LINES + 1
        );
        let bytes_source = format!(
            "return {{ setup = function() mote.ui.register_tool_group(function() return {{ spans = {{{{ text = string.rep('x', {}) }}}} }} end) end }}",
            MAX_TOOL_GROUP_TEXT_BYTES + 1
        );
        let invalid_source = format!(
            "return {{ setup = function() mote.ui.register_tool_group(function() local rows = {{}} for i = 1, {} do rows[i] = 'x' end rows[#rows + 1] = {{ spans = {{{{ token = 'accent' }}}} }} return rows end) end }}",
            MAX_TOOL_GROUP_LINES + 1
        );

        for (source, expected) in [
            (
                rows_source,
                format!(
                    "ui.tool_group callback returned oversized output: {} lines, {} bytes",
                    MAX_TOOL_GROUP_LINES + 1,
                    MAX_TOOL_GROUP_LINES + 1
                ),
            ),
            (
                bytes_source,
                format!(
                    "ui.tool_group callback returned oversized output: 1 lines, {} bytes",
                    MAX_TOOL_GROUP_TEXT_BYTES + 1
                ),
            ),
            (
                invalid_source,
                "ui.tool_group callback returned invalid data: styled line span 0 needs text or a string".to_string(),
            ),
        ] {
            let loaded = host::load_with_home(
                None,
                vec![("test.bounded-tool-rows".to_string(), source)],
                None,
            )
            .await
            .unwrap();
            assert!(matches!(
                render_tool_group(&loaded, &[], 80, false).await,
                GroupRows::Failed
            ));
            let diagnostics = loaded.live_diagnostics();
            assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
            assert!(diagnostics[0].message.contains(&expected), "{diagnostics:?}");
        }
    }

    #[tokio::test]
    async fn tool_detail_validates_past_overflow_before_falling_back() {
        let source = format!(
            "return {{ setup = function() mote.ui.register_tool_detail('read', function() local rows = {{}} for i = 1, {} do rows[i] = 'x' end rows[#rows + 1] = {{ spans = {{{{ token = 'accent' }}}} }} return rows end) end }}",
            MAX_TOOL_DETAIL_LINES + 1
        );
        let loaded = host::load_with_home(
            None,
            vec![("test.bounded-tool-detail".to_string(), source)],
            None,
        )
        .await
        .unwrap();
        let tool = ToolPresentation::from_recorded(
            &recorded_call("read", "read", json!({"path":"src/main.rs"})),
            None,
        );

        assert!(custom_detail(&loaded, &tool, 80).await.is_none());
        let diagnostics = loaded.live_diagnostics();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(diagnostics[0].message.contains(
            "ui.tool_detail callback returned invalid data: styled line span 0 needs text or a string"
        ));
    }

    /// Hooks that return nil leave the calls to the native look, folded and
    /// in full, with no diagnostic.
    #[tokio::test]
    async fn tool_hooks_that_return_nil_leave_calls_to_the_native_look() {
        let hooks = "return { setup = function()
            mote.ui.register_tool_group(function() return nil end)
            mote.ui.register_tools(function() return nil end)
        end }";
        let records = vec![
            assistant_calls(
                1,
                vec![
                    recorded_call("a", "read", json!({"path": "one.rs"})),
                    recorded_call("b", "shell", json!({"command": "make check"})),
                ],
            ),
            outcome_record(2, "a", "first"),
            outcome_record(3, "b", "second"),
        ];
        for expanded in [false, true] {
            let mut drawn = Vec::new();
            for specs in [vec![], vec![("test.nil".to_string(), hooks.to_string())]] {
                let loaded = host::load_with_home(None, specs, None).await.unwrap();
                let mut state = ToolHistorySummaryState::new().with_expanded(expanded);
                let blocks = state
                    .render_page_styled(
                        &loaded,
                        &records,
                        80,
                        &MarkdownStyle::default(),
                        &MessagePrefixes::default(),
                    )
                    .await;
                assert!(loaded.live_diagnostics().is_empty());
                drawn.push(blocks.into_iter().map(|b| b.rows).collect::<Vec<_>>());
            }
            assert!(
                drawn[0]
                    .iter()
                    .flatten()
                    .any(|row| row.plain_text().contains("make check"))
            );
            assert_eq!(drawn[0], drawn[1], "expanded: {expanded}");
        }
    }

    #[tokio::test]
    async fn user_boundary_flushes_unresolved_calls_before_user_text_without_moving_completed_groups()
     {
        let loaded = host::load_with_home(None, Vec::<(String, String)>::new(), None)
            .await
            .expect("plain host load");
        let records = vec![
            assistant_calls(
                1,
                vec![
                    recorded_call("completed-call", "read", json!({"path": "before-user.rs"})),
                    recorded_call("unresolved-call", "shell", json!({"command": "make check"})),
                ],
            ),
            outcome_record(2, "completed-call", "completed-result"),
            recorded_record(3, Entry::User("fresh user turn".into())),
        ];
        let mut state = ToolHistorySummaryState::new();
        let blocks = state
            .render_page_styled(
                &loaded,
                &records,
                80,
                &MarkdownStyle::default(),
                &MessagePrefixes::default(),
            )
            .await;

        let at_request = row_text(&blocks, 1);
        assert!(at_request.contains("before-user.rs"), "{at_request:?}");
        assert!(
            at_request.contains(" • read"),
            "completed group stays at its request position: {at_request:?}"
        );
        assert!(
            !at_request.contains("make check"),
            "unresolved call must not retroactively flush at the previous assistant position: {at_request:?}"
        );

        let user_rows = blocks
            .iter()
            .find(|block| block.pos == 3)
            .expect("user block")
            .rows
            .iter()
            .map(StyledLine::plain_text)
            .collect::<Vec<_>>();
        let unresolved_index = user_rows
            .iter()
            .position(|row| row.contains("make check"))
            .unwrap_or_else(|| panic!("unresolved call missing at user boundary: {user_rows:?}"));
        let user_index = user_rows
            .iter()
            .position(|row| row.contains("fresh user turn"))
            .unwrap_or_else(|| panic!("missing user message: {user_rows:?}"));
        assert!(
            unresolved_index < user_index,
            "unresolved call renders before the user message: {user_rows:?}"
        );

        let all = blocks
            .iter()
            .flat_map(|block| block.rows.iter())
            .map(StyledLine::plain_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(all.matches("before-user.rs").count(), 1, "{all:?}");
        assert_eq!(all.matches(" • read").count(), 1, "{all:?}");
        assert_eq!(all.matches("make check").count(), 1, "{all:?}");
        assert_eq!(all.matches("fresh user turn").count(), 1, "{all:?}");
        assert!(!all.contains("completed-call"), "orphan outcome: {all:?}");
        assert!(!all.contains("unresolved-call"), "orphan outcome: {all:?}");
    }
}
