//! `mote.ui`: views, keys, themes, notices, text helpers and the look of Mote's own parts.

use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::{
    Clock, DELAY_MAX_MS, PendingView, PluginCtx, ROLE_COMPOSER_EDITOR, UiSurface, domain,
    json_to_lua, lua_to_json, only_fields, runtime_err, tool_detail_ui_key,
    tool_display_from_value, ui_diff_style_options, ui_parse_spans, ui_span_rows_to_lua,
    ui_spans_to_lua, ui_width, waits,
};
use crate::contracts::{ActionCondition, ActionScope, NoticeLevel, ViewData, ViewWhen};
use crate::sanitize::sanitize_text;
use crate::terminal::frontend::composer::EditorPresentation;
use crate::terminal::frontend::graphics;
use crate::terminal::frontend::styled::tokens;

const VIEW_FIELDS: [&str; 6] = ["id", "area", "focusable", "when", "data", "render"];
const ACTION_FIELDS: [&str; 7] = [
    "name", "handler", "view", "scope", "shortcut", "priority", "when",
];

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "ui")?;
    waits::install(lua, &table, ctx)?;
    {
        let c = ctx.clone();
        table.raw_set(
            "register_view",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let id_of = |table: &Table| {
                    table
                        .get::<Option<String>>("id")?
                        .ok_or_else(|| runtime_err("mote.ui.register_view table needs an id"))
                };
                let (view_id, opts, func) = match values.as_slice() {
                    [Value::Table(table), Value::Function(func)] => {
                        (id_of(table)?, Some(table), func.clone())
                    }
                    [Value::String(id), Value::Function(func)] => {
                        (id.to_str()?.to_string(), None, func.clone())
                    }
                    [Value::String(id), Value::Table(opts), Value::Function(func)] => {
                        (id.to_str()?.to_string(), Some(opts), func.clone())
                    }
                    [Value::Table(table)] => {
                        let id = id_of(table)?;
                        let func = table.get::<Option<Function>>("render")?.ok_or_else(|| {
                            runtime_err("mote.ui.register_view table needs a render function")
                        })?;
                        (id, Some(table), func)
                    }
                    _ => {
                        return Err(runtime_err("mote.ui.register_view expects (id, fn), (id, opts, fn) or ({id=..., render=fn, ...})"));
                    }
                };
                let (mut area, mut focusable, mut data) = (None, None, Vec::new());
                let mut when = ViewWhen::default();
                if let Some(opts) = opts {
                    only_fields(opts, &format!("mote.ui.register_view: view \"{view_id}\""), &VIEW_FIELDS)?;
                    area = opts.get::<Option<String>>("area")?;
                    focusable = opts.get::<Option<bool>>("focusable")?;
                    if let Some(name) = opts.get::<Option<String>>("when")? {
                        let known = ViewWhen::NAMES.iter().find(|(known, _)| *known == name);
                        let Some((_, wanted)) = known else {
                            let names = ViewWhen::NAMES.map(|(name, _)| name).join(", ");
                            return Err(runtime_err(format!(
                                "mote.ui.register_view: `when` is '{name}'; it can be {names}"
                            )));
                        };
                        when = *wanted;
                    }
                    for name in opts.get::<Option<Vec<String>>>("data")?.unwrap_or_default() {
                        let known = ViewData::NAMES.iter().find(|(known, _)| *known == name);
                        let Some((_, kind)) = known else {
                            let names = ViewData::NAMES.map(|(name, _)| name).join(", ");
                            return Err(runtime_err(format!(
                                "mote.ui.register_view: no data '{name}'; there is {names}"
                            )));
                        };
                        if !data.contains(kind) {
                            data.push(*kind);
                        }
                    }
                }
                if view_id.is_empty() {
                    return Err(runtime_err("mote.ui.register_view: view id must not be empty"));
                }
                c.add_view(PendingView {
                    view_id,
                    area: area.unwrap_or_else(|| "main".to_string()),
                    focusable: focusable.unwrap_or(false),
                    when,
                    data,
                    render: Value::Function(func),
                });
                Ok(())
            })?,
        )?;
        let c = ctx.clone();
        table.raw_set(
            "register_hidden_view",
            lua.create_function(move |_lua, name: String| {
                if !name.rsplit_once('/').is_some_and(|(owner, id)| !owner.is_empty() && !id.is_empty()) {
                    return Err(runtime_err(format!(
                        "mote.ui.register_hidden_view: '{name}' is not the name of a view, such as 'mote/queue'"
                    )));
                }
                c.add_hidden_view(name);
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_theme",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let (name, definition) = match values.as_slice() {
                    [Value::String(name), Value::Table(definition)] => {
                        (name.to_str()?.to_string(), definition)
                    }
                    _ => {
                        return Err(runtime_err(
                            "mote.ui.register_theme expects (name, definition table)",
                        ));
                    }
                };
                if name.is_empty() {
                    return Err(runtime_err(
                        "mote.ui.register_theme: theme name must not be empty",
                    ));
                }
                let json = lua_to_json(&Value::Table(definition.clone())).map_err(runtime_err)?;
                let object = json.as_object().ok_or_else(|| {
                    runtime_err("mote.ui.register_theme: definition must be a table")
                })?;
                if let Some(extends) = object.get("extends")
                    && !extends.is_string()
                {
                    return Err(runtime_err(
                        "mote.ui.register_theme: extends must be a string",
                    ));
                }
                if let Some(colors) = object.get("colors")
                    && !colors.is_object()
                {
                    return Err(runtime_err(
                        "mote.ui.register_theme: colors must be a table",
                    ));
                }
                c.register(|regs| regs.themes.push((name, json)));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_action",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let parse_opts = |name: &str, table: &Table| -> mlua::Result<(Option<String>, ActionScope, Option<String>, i64, Vec<ActionCondition>)> {
                    only_fields(table, &format!("mote.ui.register_action: action \"{name}\""), &ACTION_FIELDS)?;
                    let view_id = table.get::<Option<String>>("view")?;
                    let scope = match table.get::<Option<String>>("scope")? {
                        Some(text) if text == "global" => ActionScope::Global,
                        Some(text) if text == "local" => ActionScope::Local,
                        Some(other) => {
                            return Err(runtime_err(format!(
                                "mote.ui.register_action scope must be \"local\" or \"global\", got \"{other}\""
                            )))
                        }
                        None => ActionScope::Local,
                    };
                    let shortcut = table.get::<Option<String>>("shortcut")?;
                    let priority = table.get::<Option<i64>>("priority")?.unwrap_or(0);
                    let when = table
                        .get::<Option<Vec<String>>>("when")?
                        .unwrap_or_default()
                        .into_iter()
                        .map(|name| {
                            let known = ActionCondition::NAMES;
                            known.iter().find(|(known, _)| *known == name).map(|(_, c)| *c).ok_or_else(|| {
                                runtime_err(format!(
                                    "mote.ui.register_action: no condition \"{name}\"; use {}",
                                    known.map(|(name, _)| name).join(", ")
                                ))
                            })
                        })
                        .collect::<mlua::Result<Vec<ActionCondition>>>()?;
                    if view_id.is_none() && when.contains(&ActionCondition::ViewVisible) {
                        return Err(runtime_err("mote.ui.register_action: \"view_visible\" needs a `view`"));
                    }
                    Ok((view_id, scope, shortcut, priority, when))
                };
                let (name, view_id, scope, shortcut, priority, when, func) = match values.as_slice() {
                    [Value::String(name), Value::Function(func)] => (
                        name.to_str()?.to_string(),
                        None,
                        ActionScope::Local,
                        None,
                        0,
                        Vec::new(),
                        func.clone(),
                    ),
                    [Value::String(name), Value::Function(func), Value::Table(opts)] => {
                        let name = name.to_str()?.to_string();
                        let (view_id, scope, shortcut, priority, when) = parse_opts(&name, opts)?;
                        (name, view_id, scope, shortcut, priority, when, func.clone())
                    }
                    [Value::Table(table)] => {
                        let name = table
                            .get::<Option<String>>("name")?
                            .ok_or_else(|| runtime_err("mote.ui.register_action table needs a name"))?;
                        let (view_id, scope, shortcut, priority, when) = parse_opts(&name, table)?;
                        let func = table.get::<Option<Function>>("handler")?.ok_or_else(|| {
                            runtime_err("mote.ui.register_action table needs a handler function")
                        })?;
                        (name, view_id, scope, shortcut, priority, when, func)
                    }
                    _ => {
                        return Err(runtime_err("mote.ui.register_action expects (name, fn[, opts]) or ({name=..., handler=fn, ...})"));
                    }
                };
                if name.is_empty() {
                    return Err(runtime_err("mote.ui.register_action: action name must not be empty"));
                }
                let action = (name, view_id, scope, shortcut, priority, when, Value::Function(func));
                c.register(|regs| regs.actions.push(action));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_editor = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, value: Value| {
                let mut presentation = None;
                let func = match &value {
                    Value::Function(func) => func.clone(),
                    Value::Table(table) => {
                        only_fields(
                            table,
                            "mote.ui.register_editor: the editor",
                            &["handler", "presentation"],
                        )?;
                        if let Some(given) = table.get::<Option<Value>>("presentation")? {
                            let given = lua_to_json(&given).map_err(runtime_err)?;
                            EditorPresentation::from_json(&given).map_err(|error| {
                                runtime_err(format!("mote.ui.register_editor: {error:#}"))
                            })?;
                            presentation = Some(given);
                        }
                        table.get::<Option<Function>>("handler")?.ok_or_else(|| {
                            runtime_err("mote.ui.register_editor table needs a handler function")
                        })?
                    }
                    _ => {
                        return Err(runtime_err(
                            "mote.ui.register_editor expects a function or {handler=fn}",
                        ));
                    }
                };
                c.add_candidate(ROLE_COMPOSER_EDITOR.to_string());
                c.register(|regs| regs.editors.push((Value::Function(func), presentation)));
                Ok(())
            }
        };
        table.raw_set(
            "register_editor",
            lua.create_function(make_editor(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_paste",
            lua.create_function(move |_lua, (handler, options): (Function, Option<Table>)| {
                let mut priority = 0;
                if let Some(options) = &options {
                    only_fields(
                        options,
                        "mote.ui.register_paste: the options",
                        &["priority"],
                    )?;
                    priority = options.get::<Option<i64>>("priority")?.unwrap_or(0);
                }
                c.register(|regs| {
                    regs.paste_handlers
                        .push((priority, Value::Function(handler)))
                });
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_tool_images",
            lua.create_function(move |_lua, callback: Function| {
                c.register(|regs| regs.tool_images.push(Value::Function(callback)));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "image_rows",
            lua.create_function(move |lua, (path, options): (String, Option<Table>)| {
                let (mut columns, mut rows) = (60, 12);
                if let Some(options) = &options {
                    only_fields(
                        options,
                        "mote.ui.image_rows: the options",
                        &["columns", "rows"],
                    )?;
                    columns = options.get::<Option<u16>>("columns")?.unwrap_or(columns);
                    rows = options.get::<Option<u16>>("rows")?.unwrap_or(rows);
                }
                let Some(cell) = *c.shared.image_cell.lock().unwrap() else {
                    return Ok(mlua::Value::Nil);
                };
                let mut path = std::path::PathBuf::from(path);
                if path.is_relative()
                    && let Some(link) = c.shared.session_link.lock().unwrap().as_ref()
                {
                    path = link.directory.join(path);
                }
                // Anything that cannot be shown is as good as no image support.
                let placed = match graphics::place(&path, cell, columns, rows) {
                    Ok(placed) => placed,
                    Err(_) => return Ok(mlua::Value::Nil),
                };
                let lines = lua.create_table()?;
                for row in 0..placed.rows() {
                    let span = lua.create_table()?;
                    span.set("text", placed.row(row))?;
                    span.set("token", placed.token())?;
                    let line = lua.create_table()?;
                    line.set("spans", lua.create_sequence_from([span])?)?;
                    lines.push(line)?;
                }
                Ok(mlua::Value::Table(lines))
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_tool_display",
            lua.create_function(move |_lua, (name, value): (String, Value)| {
                if name.trim().is_empty() {
                    return Err(runtime_err(
                        "mote.ui.register_tool_display: name must not be empty",
                    ));
                }
                let display = tool_display_from_value(&value, "mote.ui.register_tool_display")?;
                c.add_tool_display(name, display, true);
                Ok(())
            })?,
        )?;
    }
    {
        for surface in UiSurface::ALL {
            let c = ctx.clone();
            let name = surface.as_str().to_string();
            table.raw_set(
                format!("register_{}", surface.as_str()),
                lua.create_function(move |_lua, value: Value| {
                    c.add_ui(name.clone(), value)?;
                    Ok(())
                })?,
            )?;
        }
        {
            let c = ctx.clone();
            table.raw_set(
                "register_tool_detail",
                lua.create_function(move |_lua, (name, callback): (String, Value)| {
                    if name.trim().is_empty() {
                        return Err(runtime_err(
                            "mote.ui.register_tool_detail: name must not be empty",
                        ));
                    }
                    let Value::Function(_) = callback else {
                        return Err(runtime_err(
                            "mote.ui.register_tool_detail: callback must be a function",
                        ));
                    };
                    c.add_ui(tool_detail_ui_key(&name), callback)?;
                    Ok(())
                })?,
            )?;
        }
        table.raw_set(
            "display_width",
            lua.create_function(|_lua, text: String| {
                Ok(crate::terminal::frontend::styled::display_width(&text) as i64)
            })?,
        )?;
        table.raw_set(
            "sanitize_text",
            lua.create_function(|_lua, text: String| Ok(sanitize_text(&text)))?,
        )?;
        table.raw_set(
            "strip_ansi",
            lua.create_function(|_lua, text: String| {
                Ok(crate::terminal::frontend::ui_helpers::strip_ansi(&text))
            })?,
        )?;
        table.raw_set(
            "split_span_lines",
            lua.create_function(|lua, value: Value| {
                let spans = ui_parse_spans(&value)?;
                let rows = crate::terminal::frontend::ui_helpers::split_span_lines(&spans, 2);
                ui_span_rows_to_lua(lua, &rows)
            })?,
        )?;
        table.raw_set(
            "spans_width",
            lua.create_function(|_lua, value: Value| {
                let spans = ui_parse_spans(&value)?;
                Ok(crate::terminal::frontend::styled::spans_width(&spans) as i64)
            })?,
        )?;
        table.raw_set(
            "truncate_text",
            lua.create_function(
                |_lua, (text, width, option): (String, Option<f64>, Option<Value>)| {
                    let width = ui_width(width, 0);
                    let ellipsis = match option {
                        Some(Value::Boolean(ellipsis)) => ellipsis,
                        Some(Value::Table(options)) => {
                            options.get::<Option<bool>>("ellipsis")?.unwrap_or(true)
                        }
                        Some(Value::Nil) | None => true,
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.truncate_text ellipsis option must be a boolean or table",
                            ));
                        }
                    };
                    Ok(crate::terminal::frontend::styled::truncate_text(
                        &text, width, ellipsis,
                    ))
                },
            )?,
        )?;
        table.raw_set(
            "truncate_spans",
            lua.create_function(
                |lua, (spans, width, option): (Value, Option<f64>, Option<Value>)| {
                    let spans = ui_parse_spans(&spans)?;
                    let width = ui_width(width, 0);
                    let ellipsis = match option {
                        Some(Value::Boolean(ellipsis)) => ellipsis,
                        Some(Value::Table(options)) => {
                            options.get::<Option<bool>>("ellipsis")?.unwrap_or(true)
                        }
                        Some(Value::Nil) | None => true,
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.truncate_spans ellipsis option must be a boolean or table",
                            ));
                        }
                    };
                    let clipped =
                        crate::terminal::frontend::styled::truncate_spans(&spans, width, ellipsis);
                    ui_spans_to_lua(lua, &clipped)
                },
            )?,
        )?;
        table.raw_set(
            "pad_spans",
            lua.create_function(
                |lua, (spans, width, options): (Value, Option<f64>, Option<Table>)| {
                    let spans = ui_parse_spans(&spans)?;
                    let width = ui_width(width, 0);
                    let token = options
                        .as_ref()
                        .map(|table| table.get::<Option<Value>>("token"))
                        .transpose()?
                        .flatten();
                    let token = match token {
                        None | Some(Value::Nil) => {
                            crate::terminal::frontend::styled::Token::new(tokens::TEXT_PRIMARY)
                        }
                        Some(Value::String(token)) => {
                            crate::terminal::frontend::styled::Token::new(
                                token.to_str()?.to_string(),
                            )
                        }
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.pad_spans token must be a token string",
                            ));
                        }
                    };
                    let background = options
                        .as_ref()
                        .map(|table| table.get::<Option<Value>>("background"))
                        .transpose()?
                        .flatten();
                    let background = match background {
                        None | Some(Value::Nil) | Some(Value::Boolean(false)) => None,
                        Some(Value::String(token)) => {
                            Some(crate::terminal::frontend::styled::Token::new(
                                token.to_str()?.to_string(),
                            ))
                        }
                        Some(_) => {
                            return Err(runtime_err(
                                "mote.ui.pad_spans background must be a token string or false",
                            ));
                        }
                    };
                    let padded = crate::terminal::frontend::styled::pad_spans(
                        &spans,
                        width,
                        &token,
                        background.as_ref(),
                    );
                    ui_spans_to_lua(lua, &padded)
                },
            )?,
        )?;
        table.raw_set(
            "fit_spans_right",
            lua.create_function(
                |lua,
                 (left, right, width, options): (
                    Value,
                    Option<Value>,
                    Option<f64>,
                    Option<Table>,
                )| {
                    let left = ui_parse_spans(&left)?;
                    let right = right.as_ref().map(ui_parse_spans).transpose()?;
                    let width = ui_width(width, 0);
                    let min_left = ui_width(
                        options
                            .as_ref()
                            .map(|table| table.get::<Option<f64>>("min_left"))
                            .transpose()?
                            .flatten(),
                        0,
                    );
                    let gap = ui_width(
                        options
                            .as_ref()
                            .map(|table| table.get::<Option<f64>>("gap"))
                            .transpose()?
                            .flatten(),
                        2,
                    );
                    let fill_token = options
                        .as_ref()
                        .map(|table| table.get::<Option<String>>("fill_token"))
                        .transpose()?
                        .flatten()
                        .unwrap_or_else(|| tokens::TEXT_MUTED.to_string());
                    let gap_token = options
                        .as_ref()
                        .map(|table| table.get::<Option<String>>("gap_token"))
                        .transpose()?
                        .flatten()
                        .unwrap_or_else(|| tokens::TEXT_MUTED.to_string());
                    let fill_token = crate::terminal::frontend::styled::Token::new(fill_token);
                    let gap_token = crate::terminal::frontend::styled::Token::new(gap_token);
                    let fitted = crate::terminal::frontend::styled::fit_spans_right(
                        &left,
                        right.as_deref(),
                        width,
                        min_left,
                        gap,
                        &fill_token,
                        &gap_token,
                    );
                    ui_spans_to_lua(lua, &fitted)
                },
            )?,
        )?;
        table.raw_set(
            "row",
            lua.create_function(|lua, (value, width): (Value, Option<f64>)| {
                let json = lua_to_json(&value).map_err(runtime_err)?;
                let spec = crate::terminal::frontend::ui_helpers::parse_row_spec(&json);
                let row = crate::terminal::frontend::ui_helpers::row(&spec, ui_width(width, 0));
                let output = lua.create_table()?;
                output.raw_set("spans", ui_spans_to_lua(lua, &row)?)?;
                Ok(output)
            })?,
        )?;
        table.raw_set(
            "detail_diff_rows",
            lua.create_function(|lua, (value, width): (Value, Option<f64>)| {
                let width = ui_width(width, 0);
                if width == 0 {
                    return Ok(Value::Table(lua.create_table()?));
                }
                let json = lua_to_json(&value).map_err(runtime_err)?;
                let parsed = crate::terminal::frontend::views::parse_diff_row_formats(&json)
                    .map_err(runtime_err)?;
                let rows: Vec<crate::terminal::frontend::tool_presentation::DiffRow> = parsed
                    .into_iter()
                    .map(|row| {
                        use crate::terminal::frontend::tool_presentation::{DiffLineKind, DiffRow};
                        let kind = match row.sign {
                            '+' => DiffLineKind::Addition,
                            '-' => DiffLineKind::Removal,
                            _ => DiffLineKind::Context,
                        };
                        let text = row
                            .spans
                            .into_iter()
                            .map(|span| span.text)
                            .collect::<String>()
                            .replace(
                                '\t',
                                crate::terminal::frontend::tool_presentation::TAB_REPLACEMENT,
                            );
                        DiffRow {
                            kind,
                            sign: kind.gutter_sign(),
                            old_line: (kind == DiffLineKind::Removal).then_some(row.number),
                            new_line: (kind != DiffLineKind::Removal).then_some(row.number),
                            text,
                            text_token: kind.text_token(),
                            background_token: kind.background_token(),
                        }
                    })
                    .collect();
                let mut lines =
                    crate::terminal::frontend::tool_presentation::diff_styled_lines(&rows, width)
                        .into_iter()
                        .flat_map(|line| {
                            crate::terminal::frontend::styled::wrap_styled_line(&line, width)
                        })
                        .collect::<Vec<_>>();
                for line in &mut lines {
                    while crate::terminal::frontend::styled::spans_width(&line.spans) > width {
                        let Some(span) = line.spans.last_mut() else {
                            break;
                        };
                        if span.text.is_empty() {
                            line.spans.pop();
                        } else if span
                            .text
                            .chars()
                            .next_back()
                            .is_some_and(char::is_whitespace)
                        {
                            span.text.pop();
                        } else {
                            break;
                        }
                    }
                }
                let serialized =
                    serde_json::to_value(lines).map_err(|error| runtime_err(error.to_string()))?;
                json_to_lua(lua, &serialized)
            })?,
        )?;
        table.raw_set(
            "format_diff_rows",
            lua.create_function(
                |lua, (value, width, options): (Value, Option<f64>, Option<Table>)| {
                    let json = lua_to_json(&value).map_err(runtime_err)?;
                    let rows = crate::terminal::frontend::views::parse_diff_row_formats(&json)
                        .map_err(runtime_err)?;
                    let width = ui_width(width, 0);
                    let (final_closes, tab_width, style) = ui_diff_style_options(&options)?;
                    let formatted = crate::terminal::frontend::styled::format_diff_rows_styled(
                        &rows,
                        width,
                        final_closes,
                        tab_width,
                        &style,
                    );
                    ui_span_rows_to_lua(lua, &formatted)
                },
            )?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "set_theme",
            lua.create_function(move |_lua, name: String| {
                if name.is_empty() {
                    return Err(runtime_err("theme: theme name must not be empty"));
                }
                c.register(|regs| regs.selected_theme = Some(name));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "notify",
            lua.create_function(move |_lua, (text, options): (Value, Option<mlua::Table>)| {
                let Value::String(text) = text else {
                    return Err(runtime_err("mote.ui.notify: text must be a string"));
                };
                let text = text.to_str().map_err(|error| runtime_err(format!("mote.ui.notify: {error}")))?.to_string();
                if text.trim().is_empty() {
                    return Err(runtime_err("mote.ui.notify: text must not be empty"));
                }
                let mut level = NoticeLevel::Info;
                let mut persist = false;
                if let Some(options) = options {
                    match options.get::<Value>("level")? {
                        Value::Nil => {}
                        Value::String(value) => {
                            let name = value.to_str()?;
                            level = NoticeLevel::parse(name.as_ref()).ok_or_else(|| {
                                runtime_err(
                                    "mote.ui.notify: level must be \"info\", \"warning\" or \"error\"",
                                )
                            })?;
                        }
                        _ => {
                            return Err(runtime_err(
                                "mote.ui.notify: level must be a string",
                            ));
                        }
                    }
                    match options.get::<Value>("persist")? {
                        Value::Nil => {}
                        Value::Boolean(value) => persist = value,
                        _ => {
                            return Err(runtime_err(
                                "mote.ui.notify: persist must be true or false",
                            ));
                        }
                    }
                }
                c.notify(text, level, persist);
                Ok(())
            })?,
        )?;
        let c = ctx.clone();
        table.raw_set(
            "after",
            lua.create_function(move |lua: &Lua, args: (Value, Value, Value)| {
                c.after(lua, Clock::Frontend, "mote.ui.after", args)
            })?,
        )?;
        super::pick::install(lua, &table, ctx)?;
        let c = ctx.clone();
        table.raw_set(
            "request_refresh",
            lua.create_async_function(move |lua: Lua, (view_id, delay): (String, Option<f64>)| {
                let c = c.clone();
                async move {
                    let delay_ms = match delay {
                        None => 0,
                        Some(ms) if ms.is_finite() && ms >= 0.0 && ms <= DELAY_MAX_MS as f64 => {
                            ms.round() as u64
                        }
                        Some(_) => {
                            return Err(runtime_err(format!(
                                "mote.ui.request_refresh: delay must be a number of milliseconds from 0 to {DELAY_MAX_MS}"
                            )));
                        }
                    };
                    let generation = c.generation_for(&lua);
                    c.request_refresh(view_id, generation, delay_ms);
                    Ok(())
                }
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "set_look",
            lua.create_function(move |lua, value: Value| {
                let build = match value {
                    Value::Nil => None,
                    Value::Function(func) => Some(func),
                    other => {
                        return Err(runtime_err(format!(
                            "mote.ui.set_look expects a function or nil, got {}",
                            other.type_name()
                        )));
                    }
                };
                c.set_look(lua, build)
            })?,
        )?;
    }
    Ok(())
}
