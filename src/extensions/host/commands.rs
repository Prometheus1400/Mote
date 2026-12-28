//! `mote.commands`: slash commands.

use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::{PendingCommand, PluginCtx, domain, failure::fault_in, runtime_err};
use crate::commands::{CommandTarget, is_valid_command_name, normalize_command_name};

/// A parsed `mote.commands.register` call, before owner attribution.
struct CommandCall {
    name: String,
    handler: Value,
    complete: Option<Value>,
    description: String,
    target: CommandTarget,
    required_args: usize,
    completions: Vec<String>,
}

/// Options shared by the `(name, fn, opts)` and table forms of
/// `mote.commands.register`: description, target, minimum arguments and
/// completions (a static string table, or a completer function).
fn apply_command_options(table: &Table, call: &mut CommandCall) -> mlua::Result<()> {
    if let Some(description) = table.get::<Option<String>>("description")? {
        call.description = description;
    }
    if let Some(target) = table.get::<Option<String>>("target")? {
        call.target =
            CommandTarget::from_name(&target).map_err(fault_in("mote.commands.register"))?;
    }
    let required_args = table.get::<Option<usize>>("required_args")?;
    let min_args = table.get::<Option<usize>>("min_args")?;
    if let Some(required_args) = required_args.or(min_args) {
        call.required_args = required_args;
    }
    match table.get::<Option<Value>>("completions")? {
        Some(Value::Function(func)) => call.complete = Some(Value::Function(func)),
        Some(Value::Table(items)) => {
            let mut completions = Vec::new();
            for item in items.sequence_values::<String>() {
                completions.push(item.map_err(|err| err)?);
            }
            call.completions = completions;
        }
        Some(other) => {
            return Err(runtime_err(format!(
                "mote.commands.register completions must be a string table or function, got {}",
                other.type_name()
            )));
        }
        None => {}
    }
    if call.complete.is_none() {
        for field in ["complete", "completion"] {
            if let Some(func) = table.get::<Option<Function>>(field)? {
                call.complete = Some(Value::Function(func));
                break;
            }
        }
    }
    Ok(())
}

fn command_call_from_values(values: &[Value]) -> mlua::Result<CommandCall> {
    let base = |name: String, handler: Value| CommandCall {
        name,
        handler,
        complete: None,
        description: String::new(),
        target: CommandTarget::Session,
        required_args: 0,
        completions: Vec::new(),
    };
    let mut call = match values {
        [Value::String(name), Value::Function(func)] => {
            base(name.to_str()?.to_string(), Value::Function(func.clone()))
        }
        [
            Value::String(name),
            Value::Function(func),
            Value::Table(opts),
        ] => {
            let mut call = base(name.to_str()?.to_string(), Value::Function(func.clone()));
            apply_command_options(opts, &mut call)?;
            call
        }
        [Value::Table(table)] => {
            let name = table
                .get::<Option<String>>("name")?
                .ok_or_else(|| runtime_err("command table needs a name"))?;
            let mut handler = None;
            for field in ["handler", "execute", "run", "call"] {
                if let Ok(Some(func)) = table.get::<Option<Function>>(field) {
                    handler = Some(Value::Function(func));
                    break;
                }
            }
            let handler = handler
                .ok_or_else(|| runtime_err("command table needs a handler/execute/run function"))?;
            let mut call = base(name, handler);
            apply_command_options(table, &mut call)?;
            call
        }
        _ => {
            return Err(runtime_err(
                "mote.commands.register expects (name, fn[, opts]) or ({name=..., handler=fn, ...})",
            ));
        }
    };
    call.name = normalize_command_name(&call.name);
    if !is_valid_command_name(&call.name) {
        return Err(runtime_err(format!(
            "mote.commands.register: invalid command name '{}'",
            call.name
        )));
    }
    Ok(call)
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "commands")?;
    {
        let c = ctx.clone();
        let make_command = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, args: MultiValue| {
                let values: Vec<Value> = args.into_iter().collect();
                let call = command_call_from_values(&values)?;
                let command = PendingCommand {
                    name: call.name,
                    description: call.description,
                    target: call.target,
                    required_args: call.required_args,
                    completions: call.completions,
                    handler: call.handler,
                    complete: call.complete,
                };
                c.register(|regs| regs.commands.push(command));
                Ok(())
            }
        };
        table.raw_set("register", lua.create_function(make_command(c.clone()))?)?;
    }
    Ok(())
}
