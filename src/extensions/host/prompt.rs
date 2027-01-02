//! `mote.prompt`: the system prompt and what plugins add to it.

use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};

use super::{PluginCtx, ROLE_PROMPT_BUILDER, domain, runtime_err};

/// One registered prompt contribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptContributor {
    pub owner: String,
    /// The host's key for its function.
    pub export: String,
    /// The part of the prompt it belongs to. The builder decides what that
    /// means.
    pub section: Option<String>,
    /// It is asked only in a step that offers the model this tool.
    pub tool: Option<String>,
}

impl PromptContributor {
    pub fn new(owner: impl Into<String>, export: impl Into<String>) -> PromptContributor {
        PromptContributor {
            owner: owner.into(),
            export: export.into(),
            section: None,
            tool: None,
        }
    }
}

/// `section` and `tool` of `register_contributor`.
fn contributor_options(options: Option<&Table>) -> mlua::Result<(Option<String>, Option<String>)> {
    let (mut section, mut tool) = (None, None);
    for pair in options
        .into_iter()
        .flat_map(|table| table.pairs::<Value, Value>())
    {
        let (field, value) = pair?;
        let field = field.to_string()?;
        let slot = match field.as_str() {
            "section" => &mut section,
            "tool" => &mut tool,
            _ => {
                return Err(runtime_err(format!(
                    "mote.prompt.register_contributor: unknown option \"{field}\""
                )));
            }
        };
        *slot = match value {
            Value::String(text) if !text.to_str()?.trim().is_empty() => {
                Some(text.to_str()?.trim().to_string())
            }
            _ => {
                return Err(runtime_err(format!(
                    "mote.prompt.register_contributor: `{field}` must be a text"
                )));
            }
        };
    }
    Ok((section, tool))
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "prompt")?;
    {
        let c = ctx.clone();
        table.raw_set(
            "register_builder",
            lua.create_function(move |_lua, func: Function| {
                c.add_callback("prompt.build".to_string(), Value::Function(func));
                c.add_candidate(ROLE_PROMPT_BUILDER.to_string());
                Ok(())
            })?,
        )?;
    }
    {
        let c = ctx.clone();
        table.raw_set(
            "register_contributor",
            lua.create_function(move |_lua, (func, options): (Function, Option<Table>)| {
                let (section, tool) = contributor_options(options.as_ref())?;
                c.add_contribution(Value::Function(func), section, tool);
                Ok(())
            })?,
        )?;
    }
    Ok(())
}
