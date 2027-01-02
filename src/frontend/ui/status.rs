//! Parsing and rendering for the structured program-status footer.

use anyhow::Context as _;

use super::super::session_port::EffortDisplay;
use super::super::styled::{Alignment, SemanticToken, Span, StyledLine, Token, tokens};
use super::super::views::parse_ui_lines;
use crate::context_usage::{FILLING_PERCENT, NEARLY_FULL_PERCENT, percent, short_count};
use crate::sanitize::sanitize_text;

/// Display-only facts available to the structured status/footer renderer.
/// These never include prompt, reply or pending-input text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusDisplay {
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub context_window: Option<u64>,
    pub context_used: Option<u64>,
    pub context_unknown: Option<&'static str>,
    pub active: bool,
    pub phase: String,
    pub elapsed_millis: u64,
    pub queued_count: usize,
    pub effort: EffortDisplay,
}

/// One field selected by a UI hook for the footer. Rust owns its formatting and
/// availability; Lua chooses the field list, order, labels and semantic tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusField {
    Cwd,
    Branch,
    Provider,
    Model,
    Context,
    Elapsed,
    Queued,
    Phase,
    /// Effort badge beside the model: `medium`, `medium · next high`, ...
    Effort,
    EffortRequested,
    EffortEffective,
    EffortNext,
}

impl StatusField {
    /// Canonical wire spellings. The default footer order is intentionally
    /// configured separately by `StatusPresentation::default`.
    pub const NAMES: [(&'static str, StatusField); 12] = [
        ("cwd", StatusField::Cwd),
        ("branch", StatusField::Branch),
        ("provider", StatusField::Provider),
        ("model", StatusField::Model),
        ("context", StatusField::Context),
        ("elapsed", StatusField::Elapsed),
        ("queued", StatusField::Queued),
        ("phase", StatusField::Phase),
        ("effort", StatusField::Effort),
        ("effort_requested", StatusField::EffortRequested),
        ("effort_effective", StatusField::EffortEffective),
        ("effort_next", StatusField::EffortNext),
    ];

    pub fn as_str(self) -> &'static str {
        Self::NAMES
            .iter()
            .find_map(|(name, field)| (*field == self).then_some(*name))
            .expect("every status field has a wire name")
    }

    pub fn parse(value: &str) -> Option<StatusField> {
        Self::NAMES
            .iter()
            .find_map(|(name, field)| (*name == value).then_some(*field))
    }

    fn default_token(self) -> SemanticToken {
        match self {
            StatusField::Cwd => SemanticToken::TextSecondary,
            StatusField::Branch => SemanticToken::Accent,
            StatusField::Provider => SemanticToken::TextMuted,
            StatusField::Model => SemanticToken::TextSecondary,
            StatusField::Context => SemanticToken::TextMuted,
            StatusField::Elapsed => SemanticToken::Accent,
            StatusField::Queued => SemanticToken::Warning,
            StatusField::Phase => SemanticToken::TextSecondary,
            StatusField::Effort
            | StatusField::EffortRequested
            | StatusField::EffortEffective
            | StatusField::EffortNext => SemanticToken::Accent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    pub field: StatusField,
    pub token: SemanticToken,
    pub label: String,
}

impl StatusItem {
    pub(super) fn new(field: StatusField) -> StatusItem {
        StatusItem {
            field,
            token: field.default_token(),
            label: if field == StatusField::Branch {
                "on ".to_string()
            } else {
                String::new()
            },
        }
    }
}

/// Structured footer presentation returned by a `status` UI hook.
/// The legacy styled-line return remains supported for full replacements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusPresentation {
    pub separator: String,
    pub left: Vec<StatusItem>,
    pub right: Vec<StatusItem>,
}

impl Default for StatusPresentation {
    fn default() -> StatusPresentation {
        StatusPresentation {
            separator: " · ".to_string(),
            left: vec![
                StatusItem::new(StatusField::Cwd),
                StatusItem::new(StatusField::Branch),
            ],
            right: vec![
                StatusItem::new(StatusField::Provider),
                StatusItem::new(StatusField::Model),
                StatusItem::new(StatusField::Effort),
                StatusItem::new(StatusField::Context),
                StatusItem::new(StatusField::Elapsed),
                StatusItem::new(StatusField::Queued),
            ],
        }
    }
}

impl StatusPresentation {
    pub fn from_json(value: &serde_json::Value) -> anyhow::Result<StatusPresentation> {
        let object = value
            .as_object()
            .context("status presentation must be an object")?;
        let mut config = StatusPresentation::default();
        if let Some(layout) = object.get("layout") {
            let layout = layout
                .as_str()
                .context("status field 'layout' must be a string")?;
            if layout != "split" {
                anyhow::bail!("status layout '{layout}' is not supported (expected 'split')");
            }
        }
        if let Some(separator) = object.get("separator") {
            config.separator = separator
                .as_str()
                .context("status field 'separator' must be a string")?
                .to_string();
        }
        if let Some(left) = object.get("left") {
            config.left = parse_status_items(left, "left")?;
        }
        if let Some(right) = object.get("right") {
            config.right = parse_status_items(right, "right")?;
        }
        if let Some(tokens) = object.get("tokens") {
            let tokens = tokens
                .as_object()
                .context("status field 'tokens' must be an object")?;
            for (name, value) in tokens {
                let field = StatusField::parse(name)
                    .with_context(|| format!("status unknown field '{name}'"))?;
                let token = value
                    .as_str()
                    .with_context(|| format!("status token '{name}' must be a string"))?;
                let token = SemanticToken::from_name(token).ok_or_else(|| {
                    anyhow::anyhow!("status token '{name}' references unknown token '{token}'")
                })?;
                for item in config
                    .left
                    .iter_mut()
                    .chain(config.right.iter_mut())
                    .filter(|item| item.field == field)
                {
                    item.token = token;
                }
            }
        }
        if let Some(labels) = object.get("labels") {
            let labels = labels
                .as_object()
                .context("status field 'labels' must be an object")?;
            for (name, value) in labels {
                let field = StatusField::parse(name)
                    .with_context(|| format!("status unknown field '{name}'"))?;
                let label = value
                    .as_str()
                    .with_context(|| format!("status label '{name}' must be a string"))?;
                for item in config
                    .left
                    .iter_mut()
                    .chain(config.right.iter_mut())
                    .filter(|item| item.field == field)
                {
                    item.label = label.to_string();
                }
            }
        }
        Ok(config)
    }
}

fn parse_status_items(value: &serde_json::Value, side: &str) -> anyhow::Result<Vec<StatusItem>> {
    let items = value
        .as_array()
        .with_context(|| format!("status field '{side}' must be an array"))?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let mut parsed = match item {
            serde_json::Value::String(name) => {
                let field = StatusField::parse(name).with_context(|| {
                    format!("status {side}[{index}] has unknown field '{name}'")
                })?;
                StatusItem::new(field)
            }
            serde_json::Value::Object(fields) => {
                let name = fields
                    .get("field")
                    .and_then(|value| value.as_str())
                    .with_context(|| format!("status {side}[{index}] needs string 'field'"))?;
                let field = StatusField::parse(name).with_context(|| {
                    format!("status {side}[{index}] has unknown field '{name}'")
                })?;
                let mut item = StatusItem::new(field);
                if let Some(label) = fields.get("label") {
                    item.label = label
                        .as_str()
                        .with_context(|| format!("status {side}[{index}] label must be a string"))?
                        .to_string();
                }
                if let Some(token) = fields.get("token") {
                    let token = token.as_str().with_context(|| {
                        format!("status {side}[{index}] token must be a string")
                    })?;
                    let token = SemanticToken::from_name(token).ok_or_else(|| {
                        anyhow::anyhow!("status {side}[{index}] references unknown token '{token}'")
                    })?;
                    item.token = token;
                }
                item
            }
            _ => {
                anyhow::bail!("status {side}[{index}] must be a field name or object");
            }
        };
        if parsed.label.is_empty() && parsed.field == StatusField::Branch {
            parsed.label = "on ".to_string();
        }
        out.push(parsed);
    }
    Ok(out)
}

/// Parse the `status` hook result: structured footer choices or legacy
/// styled lines. An empty table stays a no-op legacy result.
pub fn parse_status_style(value: &serde_json::Value) -> anyhow::Result<StatusStyle> {
    let structured = value.as_object().is_some_and(|object| {
        ["layout", "separator", "left", "right", "tokens", "labels"]
            .iter()
            .any(|key| object.contains_key(*key))
    });
    if structured {
        StatusPresentation::from_json(value).map(StatusStyle::Structured)
    } else {
        parse_ui_lines(value).map(StatusStyle::Legacy)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusStyle {
    Structured(StatusPresentation),
    Legacy(Vec<StyledLine>),
}

fn format_elapsed(elapsed_millis: u64) -> String {
    let millis = elapsed_millis;
    if millis < 60_000 {
        format!("{}.{}s", millis / 1000, (millis % 1000) / 100)
    } else {
        let seconds = millis / 1000;
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

fn context_percent(display: &StatusDisplay) -> Option<u64> {
    percent(display.context_used?, display.context_window?)
}

fn context_text(display: &StatusDisplay) -> Option<String> {
    if let Some(percent) = context_percent(display) {
        // Colour alone would not say that it is nearly full.
        let hint = if percent >= NEARLY_FULL_PERCENT {
            " · /compact"
        } else {
            ""
        };
        return Some(format!("{percent}% context{hint}"));
    }
    match display.context_unknown {
        Some("compacted") => return Some("context compacted".to_string()),
        Some(_) => return Some("context unknown".to_string()),
        None => {}
    }
    match (display.context_window, display.context_used) {
        (_, Some(used)) => Some(format!("{} used", short_count(used))),
        (Some(window), None) if window > 0 => Some(format!("{} window", short_count(window))),
        _ => None,
    }
}

/// The token of one status item. The context field warns as it fills, unless
/// the look chose its own colour for it.
fn status_token(item: &StatusItem, display: &StatusDisplay) -> SemanticToken {
    if item.field == StatusField::Context && item.token == item.field.default_token() {
        match context_percent(display) {
            Some(percent) if percent >= NEARLY_FULL_PERCENT => return SemanticToken::Error,
            Some(percent) if percent >= FILLING_PERCENT => return SemanticToken::Warning,
            _ => {}
        }
    }
    item.token
}

fn status_field_text(field: StatusField, display: &StatusDisplay) -> Option<String> {
    match field {
        StatusField::Cwd => display.cwd.clone().filter(|text| !text.is_empty()),
        StatusField::Branch => display.branch.clone().filter(|text| !text.is_empty()),
        StatusField::Provider => display.provider.clone().filter(|text| !text.is_empty()),
        StatusField::Model => display.model.clone().filter(|text| !text.is_empty()),
        StatusField::Context => context_text(display),
        StatusField::Elapsed if display.active => Some(format_elapsed(display.elapsed_millis)),
        StatusField::Elapsed => None,
        StatusField::Queued if display.queued_count > 0 => {
            Some(format!("{} queued", display.queued_count))
        }
        StatusField::Queued => None,
        StatusField::Phase if display.active && !display.phase.is_empty() => {
            Some(display.phase.clone())
        }
        StatusField::Phase => None,
        StatusField::Effort => display.effort.badge.clone().filter(|text| !text.is_empty()),
        StatusField::EffortRequested => display.effort.requested.clone(),
        StatusField::EffortEffective => display.effort.effective.clone(),
        StatusField::EffortNext => display.effort.next.clone(),
    }
}

pub(super) fn status_item_spans(item: &StatusItem, display: &StatusDisplay) -> Vec<Span> {
    let Some(value) = status_field_text(item.field, display) else {
        return Vec::new();
    };
    let text = format!("{}{}", sanitize_text(&item.label), sanitize_text(&value));
    vec![Span::new(text, Token::from(status_token(item, display)))]
}

/// Pure Rust footer layout: the `status` hook selects fields/order/tokens, Rust formats
/// available display data, measures, aligns and clips to the terminal width.
/// Fields that are unknown or do not apply are omitted rather than invented.
pub fn render_status_frame(
    presentation: &StatusPresentation,
    display: &StatusDisplay,
    width: usize,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let separator = sanitize_text(&presentation.separator);
    let build_side = |items: &[StatusItem]| -> Vec<Span> {
        let mut spans = Vec::new();
        for item in items {
            let item_spans = status_item_spans(item, display);
            if item_spans.is_empty() {
                continue;
            }
            if !spans.is_empty() && !separator.is_empty() {
                spans.push(Span::new(separator.clone(), Token::new(tokens::TEXT_MUTED)));
            }
            spans.extend(item_spans);
        }
        spans
    };
    let left = build_side(&presentation.left);
    let right = build_side(&presentation.right);
    if left.is_empty() && right.is_empty() {
        return Vec::new();
    }
    let spans_width = super::super::styled::spans_width;
    // Column 0 stays empty; content starts at column 1.
    let inner = width.saturating_sub(1).max(1);
    let left_width = spans_width(&left);
    let right_width = spans_width(&right);
    let mut spans = Vec::new();
    if left.is_empty() {
        let pad = inner.saturating_sub(right_width);
        if pad > 0 {
            spans.push(Span::new(" ".repeat(pad), Token::new(tokens::TEXT_MUTED)));
        }
        spans.extend(right);
    } else if right.is_empty() {
        spans.extend(left);
    } else if left_width + 1 + right_width <= inner {
        spans.extend(left);
        spans.push(Span::new(
            " ".repeat(inner - left_width - right_width),
            Token::new(tokens::TEXT_MUTED),
        ));
        spans.extend(right);
    } else {
        // One row: the left side is cut first, and the right side keeps its
        // width so model, effort and context stay readable.
        let room = inner.saturating_sub(right_width + 1);
        if room > 0 {
            let cut = clip_footer_line(StyledLine::new(left).with_alignment(Alignment::Left), room);
            spans.extend(cut.spans);
            spans.push(Span::new(" ", Token::new(tokens::TEXT_MUTED)));
        }
        spans.extend(right);
    }
    let mut out = vec![Span::new(" ", Token::new(tokens::TEXT_MUTED))];
    out.extend(spans);
    vec![clip_footer_line(
        StyledLine::new(out).with_alignment(Alignment::Left),
        width,
    )]
}

pub(super) fn clip_footer_line(line: StyledLine, width: usize) -> StyledLine {
    let spans = super::super::styled::truncate_spans(&line.spans, width, false);
    StyledLine { spans, ..line }
}

#[cfg(test)]
mod tests {
    use super::{SemanticToken, StatusField, StatusPresentation, StatusStyle, parse_status_style};

    #[test]
    fn status_items_accept_field_names_and_objects() {
        let presentation = StatusPresentation::from_json(&serde_json::json!({
            "left": ["cwd", {"field": "branch", "label": "ref ", "token": "accent"}]
        }))
        .expect("both status field forms parse");

        assert_eq!(presentation.left[0].field, StatusField::Cwd);
        assert_eq!(presentation.left[1].field, StatusField::Branch);
        assert_eq!(presentation.left[1].label, "ref ");
        assert_eq!(presentation.left[1].token, SemanticToken::Accent);
        assert!(matches!(
            parse_status_style(&serde_json::json!({"left": ["model"]})),
            Ok(StatusStyle::Structured(_))
        ));
    }
}
