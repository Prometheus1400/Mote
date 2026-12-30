//! `mote.http.request`: a read-only authenticated GET bound to one
//! configured provider connection. Credentials never enter Lua; the host
//! injects them, checks the origin (or exact built-in usage endpoint),
//! refuses redirects and bounds time and response size. Connections with
//! no usable credential return `nil, "unavailable"` (or `"denied"`), and
//! transport failures return `nil, reason` with a sanitized reason.

use std::sync::Arc;

use mlua::{Lua, Table, Value};
use serde_json::Value as JsonValue;

use super::failure::fault_err;
use super::{PluginCtx, lua_to_json, runtime_err, services_or_err};
use crate::contracts::{ConnectionHttpError, ConnectionHttpRequest, Fault};

const MAX_CONNECTION_LEN: usize = 128;
const MAX_URL_LEN: usize = 8192;
const ALLOWED_FIELDS: [&str; 2] = ["connection", "url"];

fn invalid(message: impl Into<String>) -> mlua::Error {
    runtime_err(format!("mote.http.request: {}", message.into()))
}

fn parse_request(value: &Value) -> mlua::Result<ConnectionHttpRequest> {
    let raw = lua_to_json(value).map_err(|error| invalid(format!("{error:#}")))?;
    let JsonValue::Object(fields) = raw else {
        return Err(invalid("options must be a table"));
    };
    for key in fields.keys() {
        if !ALLOWED_FIELDS.contains(&key.as_str()) {
            return Err(invalid(format!("unknown field `{key}`")));
        }
    }
    let connection = match fields.get("connection") {
        Some(JsonValue::String(text)) if !text.trim().is_empty() => {
            if text.len() > MAX_CONNECTION_LEN {
                return Err(invalid("connection name is too long"));
            }
            text.clone()
        }
        _ => return Err(invalid("connection must be a non-empty string")),
    };
    let url = match fields.get("url") {
        Some(JsonValue::String(text)) if !text.is_empty() => {
            if text.len() > MAX_URL_LEN {
                return Err(invalid("url is too long"));
            }
            text.clone()
        }
        _ => return Err(invalid("url must be a non-empty string")),
    };
    Ok(ConnectionHttpRequest {
        connection,
        url,
        account: None,
    })
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let http = lua.create_table()?;
    let c = ctx.clone();
    http.raw_set(
        "request",
        lua.create_async_function(move |lua: Lua, value: Value| {
            let c = c.clone();
            async move {
                let services = services_or_err(&c.shared, &lua)?;
                services.cancel.check().map_err(fault_err)?;
                let request = parse_request(&value)?;
                let http = services.connection_http.clone().ok_or_else(|| {
                    runtime_err(
                        "mote.http.request: connection HTTP is not available in this callback",
                    )
                })?;
                match http.request(request, services.cancel.clone()).await {
                    Ok(response) => {
                        let out = lua.create_table()?;
                        out.raw_set("status", response.status)?;
                        out.raw_set("body", lua.create_string(&response.body)?)?;
                        Ok((Value::Table(out), Value::Nil, Value::Nil))
                    }
                    Err(error) => {
                        // Only a refused sign-in says more: the user has to act.
                        let detail = match &error {
                            ConnectionHttpError::Denied(message) => {
                                Value::String(lua.create_string(message)?)
                            }
                            _ => Value::Nil,
                        };
                        let reason = match &error {
                            ConnectionHttpError::Cancelled => {
                                return Err(fault_err(Fault::Cancelled));
                            }
                            ConnectionHttpError::Unavailable(_) => "unavailable".to_string(),
                            ConnectionHttpError::Denied(_) => "denied".to_string(),
                            ConnectionHttpError::Invalid(message) => {
                                return Err(invalid(message));
                            }
                            ConnectionHttpError::Transport(message) => message.clone(),
                        };
                        Ok((
                            Value::Nil,
                            Value::String(lua.create_string(&reason)?),
                            detail,
                        ))
                    }
                }
            }
        })?,
    )?;
    mote.raw_set("http", http)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::Lua;

    fn call(_lua: &Lua, table: Table) -> mlua::Result<ConnectionHttpRequest> {
        parse_request(&Value::Table(table))
    }

    #[test]
    fn parses_connection_and_url() {
        let lua = Lua::new();
        let table = lua.create_table().unwrap();
        table.set("connection", "chatgpt").unwrap();
        table
            .set("url", "https://chatgpt.com/backend-api/wham/usage")
            .unwrap();
        let request = call(&lua, table).unwrap();
        assert_eq!(request.connection, "chatgpt");
        assert_eq!(request.url, "https://chatgpt.com/backend-api/wham/usage");
        assert!(request.account.is_none());
    }

    #[test]
    fn refuses_unknown_fields_and_unsafe_options() {
        let lua = Lua::new();
        let headers = lua.create_table().unwrap();
        headers.set("x-a", "1").unwrap();
        for (field, value) in [
            ("method", Value::String(lua.create_string("POST").unwrap())),
            ("body", Value::String(lua.create_string("{}").unwrap())),
            ("headers", Value::Table(headers)),
            ("timeout_ms", Value::Integer(5000)),
            ("max_bytes", Value::Integer(100)),
        ] {
            let table = lua.create_table().unwrap();
            table.set("connection", "chatgpt").unwrap();
            table.set("url", "/backend-api/wham/usage").unwrap();
            table.raw_set(field, value).unwrap();
            assert!(call(&lua, table).is_err(), "{field} must be refused");
        }
        let lua = Lua::new();
        let table = lua.create_table().unwrap();
        table.set("connection", "").unwrap();
        table.set("url", "/x").unwrap();
        assert!(call(&lua, table).is_err());
    }
}
