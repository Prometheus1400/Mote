//! Interpretation and bounded row layout for declarative view trees.

use serde_json::Value as JsonValue;

use super::super::render::wrap_line_capped;
use super::super::styled::wrap_styled_line_capped;
use super::{
    NODE_FIELDS, PointerTarget, StyledLine, ViewKey, finish_styled_line, known_fields, list_field,
    object_str, parse_styled_line_spans, styled_label, validate_styled_line_spans,
};

#[derive(Default)]
pub(super) struct Interpreted {
    pub(super) rows: Vec<String>,
    pub(super) styled_rows: Vec<StyledLine>,
    labels: Vec<Option<String>>,
    pub(super) targets: Vec<PointerTarget>,
    pub(super) selected: Option<String>,
}

struct LayoutBounds {
    width: usize,
    max_height: Option<usize>,
}

impl LayoutBounds {
    fn rows_left(&self, out: &Interpreted) -> usize {
        self.max_height
            .map_or(usize::MAX, |cap| cap.saturating_sub(out.rows.len()))
    }
}

fn action_name(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(text) => Some(text.clone()),
        JsonValue::Object(object) => object_str(object, "name").map(str::to_string),
        _ => None,
    }
}

pub(super) fn interpret(
    tree: &JsonValue,
    key: &ViewKey,
    width: usize,
    max_height: Option<usize>,
) -> anyhow::Result<Interpreted> {
    let mut out = Interpreted::default();
    let bounds = LayoutBounds {
        width: width.max(1),
        max_height,
    };
    walk(tree, None, None, false, key, &bounds, &mut out)?;
    out.targets.sort_by_key(|target| target.row);
    out.selected = out.selected.filter(|selected| {
        out.targets
            .iter()
            .any(|target| &target.target_id == selected)
    });
    Ok(out)
}

fn emit_line(
    text: &str,
    styled: Option<StyledLine>,
    bounds: &LayoutBounds,
    capture_label: bool,
    out: &mut Interpreted,
) {
    let remaining = bounds.rows_left(out);
    if remaining == 0 {
        return;
    }
    match styled {
        Some(line) => {
            for (index, row) in wrap_styled_line_capped(&line, bounds.width, remaining)
                .into_iter()
                .enumerate()
            {
                out.rows.push(row.plain_text());
                out.styled_rows.push(row);
                out.labels
                    .push((index == 0 && capture_label).then(|| text.to_string()));
            }
        }
        None => {
            for (index, row) in wrap_line_capped(text, bounds.width, remaining)
                .into_iter()
                .enumerate()
            {
                out.styled_rows.push(StyledLine::plain(row.clone()));
                out.rows.push(row);
                out.labels
                    .push((index == 0 && capture_label).then(|| text.to_string()));
            }
        }
    }
}

fn walk(
    value: &JsonValue,
    inherited_action: Option<String>,
    parent_id: Option<&str>,
    has_target_ancestor: bool,
    key: &ViewKey,
    bounds: &LayoutBounds,
    out: &mut Interpreted,
) -> anyhow::Result<()> {
    match value {
        JsonValue::Null | JsonValue::Bool(_) => {}
        JsonValue::Number(number) => {
            if bounds.rows_left(out) > 0 {
                emit_line(&number.to_string(), None, bounds, has_target_ancestor, out);
            }
        }
        JsonValue::String(text) => {
            for line in text.split('\n') {
                emit_line(line, None, bounds, has_target_ancestor, out);
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                walk(
                    item,
                    inherited_action.clone(),
                    parent_id,
                    has_target_ancestor,
                    key,
                    bounds,
                    out,
                )?;
            }
        }
        JsonValue::Object(object) => {
            known_fields(object, "a row", &NODE_FIELDS)?;
            if out.selected.is_none() {
                out.selected = object_str(object, "selected").map(str::to_string);
            }
            let own_id = object_str(object, "id").map(str::to_string);
            let own_action = object.get("action").and_then(action_name);
            let action_ctx = own_action.clone().or_else(|| inherited_action.clone());
            let child_parent = own_id.as_deref().or(parent_id);
            let capture_label = has_target_ancestor || own_id.is_some();
            let kind = object_str(object, "type").unwrap_or_default();
            let start = out.rows.len();

            if let Some(spans) = list_field(object, "spans")? {
                if bounds.rows_left(out) > 0 {
                    let styled = finish_styled_line(object, parse_styled_line_spans(spans)?);
                    let label = styled.plain_text();
                    emit_line(&label, Some(styled), bounds, capture_label, out);
                    if let Some(id) = own_id
                        && out.rows.len() > start
                    {
                        out.targets.push(PointerTarget {
                            view: key.clone(),
                            target_id: id,
                            action: own_action.or(action_ctx),
                            row: start,
                            label,
                            parent_id: parent_id.map(str::to_string),
                        });
                    }
                } else {
                    validate_styled_line_spans(spans)?;
                }
                return Ok(());
            }

            if kind == "blank" {
                emit_line("", None, bounds, capture_label, out);
            }
            if let Some(label) = object_str(object, "text")
                && bounds.rows_left(out) > 0
            {
                let mut line = label.to_string();
                if let Some(status) = object_str(object, "status")
                    && !line.contains(status)
                {
                    line.push_str("  ");
                    line.push_str(status);
                }
                let label_style = styled_label(object, &line);
                for part in label.split('\n') {
                    if bounds.rows_left(out) == 0 {
                        break;
                    }
                    let plain = if part == label { &line } else { part };
                    let styled = if part == label {
                        label_style.clone()
                    } else {
                        styled_label(object, part)
                    };
                    emit_line(plain, styled, bounds, capture_label, out);
                }
            }
            if let Some(lines) = list_field(object, "lines")? {
                for item in lines {
                    walk(
                        item,
                        action_ctx.clone(),
                        child_parent,
                        capture_label,
                        key,
                        bounds,
                        out,
                    )?;
                }
            }
            if out.rows.len() == start
                && let Some(field_value) = object.get("value")
            {
                match field_value {
                    JsonValue::String(text) => {
                        emit_line(text, None, bounds, capture_label, out);
                    }
                    JsonValue::Number(number) if bounds.rows_left(out) > 0 => {
                        emit_line(&number.to_string(), None, bounds, capture_label, out);
                    }
                    _ => {}
                }
            }
            if let Some(id) = own_id
                && out.rows.len() > start
            {
                out.targets.push(PointerTarget {
                    view: key.clone(),
                    target_id: id,
                    action: own_action.or(action_ctx),
                    row: start,
                    label: out.labels[start].clone().unwrap_or_default(),
                    parent_id: parent_id.map(str::to_string),
                });
            }
        }
    }
    Ok(())
}
