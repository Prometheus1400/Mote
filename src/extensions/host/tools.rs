//! `mote.tools`: the tools of plugins, and what stands between the model and a call.

use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Table, Value};
use serde_json::{Value as JsonValue, json};

use super::{
    PluginCtx, domain, failure::fault_err, json_to_lua, lua_to_json, runtime_err, services_or_err,
    tool_display_from_value,
};
use crate::contracts::{Availability, Call, OutcomeData, ToolContext};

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

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "tools")?;
    {
        let c = ctx.clone();
        table.raw_set(
            "register",
            lua.create_function(move |_lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let mut display = None;
                let (name, func, schema, availability) = match values.as_slice() {
                    [Value::String(name), Value::Function(func)] => (
                        name.to_str()?.to_string(),
                        func.clone(),
                        "{}".to_string(),
                        Availability::Everywhere,
                    ),
                    [Value::String(name), Value::Function(func), schema_value] => (
                        name.to_str()?.to_string(),
                        func.clone(),
                        schema_from_value(schema_value)?,
                        Availability::Everywhere,
                    ),
                    [Value::Table(table)] => {
                        let name = table
                            .get::<Option<String>>("name")?
                            .ok_or_else(|| runtime_err("tool table needs a name"))?;
                        let mut found = None;
                        for field in ["execute", "run", "handler", "call"] {
                            if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                                found = Some(func);
                                break;
                            }
                        }
                        let func = found.ok_or_else(|| {
                            runtime_err("tool table needs an execute/run/handler function")
                        })?;
                        let schema = match table.get::<Option<Value>>("schema") {
                            Ok(Some(value)) => schema_from_value(&value)?,
                            _ => "{}".to_string(),
                        };
                        let availability = match table.get::<Option<Value>>("availability")? {
                            Some(Value::String(text)) => availability_from_name(&text.to_str()?)?,
                            Some(other) => {
                                return Err(runtime_err(format!(
                                    "mote.tools.register availability must be a string, got {}",
                                    other.type_name()
                                )));
                            }
                            None => Availability::Everywhere,
                        };
                        if let Some(value) = table.get::<Option<Value>>("display")? {
                            display = Some(tool_display_from_value(&value, "mote.tools.register")?);
                        }
                        (name, func, schema, availability)
                    }
                    _ => {
                        return Err(runtime_err(
                            "mote.tools.register expects (name, fn) or ({name=..., execute=fn})",
                        ));
                    }
                };
                if let Some(display) = display {
                    c.add_tool_display(name.clone(), display, false);
                }
                c.add_callback(format!("tool.{name}"), Value::Function(func));
                c.register(|regs| regs.tool_defs.push((name.clone(), schema, availability)));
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
