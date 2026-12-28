//! `mote.tools`: the tools of plugins, and what stands between the model and a call.

use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Table, Value};
use serde_json::{Value as JsonValue, json};

use super::{
    PluginCtx, ToolDef, domain, failure::fault_err, json_to_lua, lua_to_json, runtime_err,
    services_or_err, tool_display_from_value,
};
use crate::contracts::{Availability, Call, Definition, OutcomeData, ToolContext};

fn availability_from_name(value: &str) -> mlua::Result<Availability> {
    match value {
        "everywhere" => Ok(Availability::Everywhere),
        "code_mode_only" => Ok(Availability::CodeModeOnly),
        "outside_code_mode_only" => Ok(Availability::OutsideCodeModeOnly),
        other => Err(runtime_err(format!(
            "mote.tools.register availability must be \"everywhere\", \"code_mode_only\" or \"outside_code_mode_only\", got \"{other}\""
        ))),
    }
}

fn schema_from_value(value: &Value) -> mlua::Result<String> {
    match value {
        Value::String(text) => Ok(text.to_str()?.to_string()),
        Value::Table(_) => {
            let mut json = lua_to_json(value).map_err(runtime_err)?;
            json.sort_all_objects();
            serde_json::to_string(&json).map_err(|err| runtime_err(err.to_string()))
        }
        Value::Nil => Ok("{}".to_string()),
        other => Err(runtime_err(format!(
            "tool schema must be a string or table, got {}",
            other.type_name()
        ))),
    }
}

/// The names a tool's function can have, in the order they are looked for.
const TOOL_FUNCTIONS: [&str; 4] = ["execute", "run", "handler", "call"];

fn tool_from_table(table: &Table) -> mlua::Result<(Definition, Function)> {
    let name = table
        .get::<Option<String>>("name")?
        .ok_or_else(|| runtime_err("tool table needs a name"))?;
    // A field that is silently ignored is guidance the model never gets.
    for pair in table.pairs::<Value, Value>() {
        let field = pair?.0.to_string()?;
        if !["name", "description", "schema", "availability", "display"].contains(&field.as_str())
            && !TOOL_FUNCTIONS.contains(&field.as_str())
        {
            return Err(runtime_err(format!(
                "mote.tools.register: tool \"{name}\" has an unknown field \"{field}\""
            )));
        }
    }
    let mut func = None;
    for field in TOOL_FUNCTIONS {
        if let Ok(Some(found)) = table.get::<Option<Function>>(field) {
            func = Some(found);
            break;
        }
    }
    let func =
        func.ok_or_else(|| runtime_err("tool table needs an execute/run/handler function"))?;
    let text = |field: &str| match table.get::<Option<Value>>(field)? {
        Some(Value::String(text)) => Ok(Some(text.to_str()?.to_string())),
        Some(other) => Err(runtime_err(format!(
            "mote.tools.register {field} must be a string, got {}",
            other.type_name()
        ))),
        None => Ok(None),
    };
    let availability = match text("availability")? {
        Some(value) => availability_from_name(&value)?,
        None => Availability::Everywhere,
    };
    let schema = schema_from_value(&table.get("schema")?)?;
    let tool = Definition::with_availability(name, schema, availability)
        .described(text("description")?.unwrap_or_default());
    Ok((tool, func))
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "tools")?;
    {
        let c = ctx.clone();
        table.raw_set(
            "register",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let mut display = None;
                let (tool, func) = match values.as_slice() {
                    [Value::String(name), Value::Function(func), rest @ ..] if rest.len() < 2 => (
                        Definition::new(
                            name.to_str()?.to_string(),
                            schema_from_value(rest.first().unwrap_or(&Value::Nil))?,
                        ),
                        func.clone(),
                    ),
                    [Value::Table(table)] => {
                        if let Some(value) = table.get::<Option<Value>>("display")? {
                            display = Some(tool_display_from_value(&value, "mote.tools.register")?);
                        }
                        tool_from_table(table)?
                    }
                    _ => {
                        return Err(runtime_err(
                            "mote.tools.register expects (name, fn) or ({name=..., execute=fn})",
                        ));
                    }
                };
                let name = tool.name.clone();
                if let Some(display) = display {
                    c.add_tool_display(name.clone(), display, false);
                }
                c.add_callback(format!("tool.{name}"), Value::Function(func));
                c.register(|regs| {
                    regs.tool_defs.push(ToolDef {
                        owner: c.owner.clone(),
                        name: tool.name,
                        description: tool.description,
                        schema: tool.schema,
                        availability: tool.availability,
                    });
                });
                c.add_candidate(format!("tool.{name}"));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_tool_check = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, (tool, func): (String, Function)| {
                c.register(|regs| regs.tool_checks.push((tool, Value::Function(func))));
                Ok(())
            }
        };
        table.raw_set("register_check", lua.create_function(make_tool_check(c))?)?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_filter",
            lua.create_function(move |_lua, func: Function| {
                c.register(|regs| regs.tool_filters.push(Value::Function(func)));
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_detail",
            lua.create_function(move |_lua, (name, callback): (String, Value)| {
                if name.trim().is_empty() {
                    return Err(runtime_err(
                        "mote.tools.register_detail: name must not be empty",
                    ));
                }
                if !matches!(&callback, Value::Function(_)) {
                    return Err(runtime_err(
                        "mote.tools.register_detail: callback must be a function",
                    ));
                }
                c.add_tool_detail_default(name, callback);
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "definitions",
            lua.create_function(move |lua, ()| {
                let definitions = c
                    .shared
                    .services_for(lua)
                    .and_then(|services| services.tools.clone())
                    .map(|tools| tools.definitions())
                    .unwrap_or_default();
                json_to_lua(
                    lua,
                    &serde_json::to_value(&definitions).unwrap_or(json!([])),
                )
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "offered",
            lua.create_async_function(move |lua: Lua, name: String| {
                let c = c.clone();
                async move {
                    let services = services_or_err(&c.shared, &lua)?;
                    let tools = services
                        .tools
                        .clone()
                        .ok_or_else(|| runtime_err("no tools service in this callback"))?;
                    let context = services
                        .tool_context
                        .clone()
                        .unwrap_or_else(|| ToolContext {
                            scope: crate::contracts::ToolScope::OutsideCodeMode,
                            call_id: format!("{}:offered", c.owner),
                            generation: services.generation,
                            cancel: services.cancel.clone(),
                            parent: None,
                        });
                    let offered = tools.definitions_scoped(&context).await;
                    Ok(offered.iter().any(|definition| definition.name == name))
                }
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "call",
            lua.create_async_function(move |lua: Lua, (name, args): (String, Value)| {
                let c = c.clone();
                async move {
                    let services = services_or_err(&c.shared, &lua)?;
                    services.cancel.check().map_err(fault_err)?;
                    let tools = services
                        .tools
                        .clone()
                        .ok_or_else(|| runtime_err("no tools service in this callback"))?;
                    let args_text = match &args {
                        Value::Nil => String::new(),
                        Value::String(text) => text.to_str()?.to_string(),
                        other => {
                            let json = lua_to_json(other).map_err(runtime_err)?;
                            serde_json::to_string(&json)
                                .map_err(|err| err.to_string())
                                .map_err(runtime_err)?
                        }
                    };
                    // Rust assigns the child id and inherits
                    // generation, cancellation, parent and the
                    // Code Mode scope from the enclosing call;
                    // dispatch still reports provisional/settled
                    // activity through the checked router.
                    let outcome = match &services.tool_context {
                        Some(parent_ctx) => {
                            tools
                                .invoke_child(parent_ctx.clone(), name, args_text)
                                .await
                        }
                        None => {
                            let seq = c.shared.next_id();
                            let call_id = format!("{}:{seq}", c.owner);
                            let tool_context = ToolContext {
                                scope: crate::contracts::ToolScope::OutsideCodeMode,
                                call_id: call_id.clone(),
                                generation: services.generation,
                                cancel: services.cancel.clone(),
                                parent: None,
                            };
                            tools
                                .run_ctx(
                                    Call {
                                        id: call_id,
                                        name,
                                        args: args_text,
                                    },
                                    tool_context,
                                )
                                .await
                        }
                    };
                    let data = OutcomeData::from(&outcome);
                    json_to_lua(
                        &lua,
                        &serde_json::to_value(&data).unwrap_or(JsonValue::Null),
                    )
                }
            })?,
        )?;
    }
    Ok(())
}
