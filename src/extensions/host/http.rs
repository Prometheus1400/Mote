//! `mote.http.request`: an authenticated HTTP request bound to one
//! configured provider connection. Credentials never enter Lua; the host
//! injects them, checks the origin, refuses redirects and bounds time and
//! response size.

use std::sync::Arc;
use std::time::Duration;

use mlua::{Lua, Table, Value};
use serde_json::Value as JsonValue;

use super::failure::fault_err;
use super::{PluginCtx, lua_to_json, runtime_err, services_or_err};
use crate::contracts::{ConnectionHttpError, ConnectionHttpMethod, ConnectionHttpRequest, Fault};

const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MIN_TIMEOUT_MS: u64 = 100;
const MAX_TIMEOUT_MS: u64 = 60_000;
const DEFAULT_MAX_BYTES: i64 = 512_000;
const MAX_MAX_BYTES: i64 = 4_194_304;
const MAX_CONNECTION_LEN: usize = 128;
const MAX_URL_LEN: usize = 8192;
const MAX_HEADER_COUNT: usize = 64;
const MAX_HEADER_VALUE_LEN: usize = 8192;
const ALLOWED_FIELDS: [&str; 7] = [
    "connection",
    "method",
    "url",
    "headers",
    "body",
    "timeout_ms",
    "max_bytes",
];

fn invalid(message: impl Into<String>) -> mlua::Error {
    runtime_err(format!("mote.http.request: {}", message.into()))
}

fn parse_method(value: Option<&JsonValue>) -> mlua::Result<ConnectionHttpMethod> {
    match value {
        None | Some(JsonValue::Null) => Ok(ConnectionHttpMethod::Get),
        Some(JsonValue::String(text)) if text.eq_ignore_ascii_case("GET") => {
            Ok(ConnectionHttpMethod::Get)
        }
        Some(JsonValue::String(text)) if text.eq_ignore_ascii_case("POST") => {
            Ok(ConnectionHttpMethod::Post)
        }
        Some(_) => Err(invalid("method must be \"GET\" or \"POST\"")),
    }
}

fn parse_uint(value: &JsonValue, field: &str) -> mlua::Result<u64> {
    match value {
        JsonValue::Number(number) => {
            if let Some(int) = number.as_u64() {
                return Ok(int);
            }
            if let Some(float) = number.as_f64()
                && float.is_finite()
                && float >= 0.0
                && float.fract() == 0.0
                && float <= u64::MAX as f64
            {
                return Ok(float as u64);
            }
            Err(invalid(format!("{field} must be a non-negative integer")))
        }
        _ => Err(invalid(format!("{field} must be a non-negative integer"))),
    }
}

fn parse_headers(value: Option<&JsonValue>) -> mlua::Result<Vec<(String, String)>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if matches!(value, JsonValue::Null) {
        return Ok(Vec::new());
    }
    let JsonValue::Object(object) = value else {
        return Err(invalid("headers must be a table of names to values"));
    };
    if object.len() > MAX_HEADER_COUNT {
        return Err(invalid(format!(
            "no more than {MAX_HEADER_COUNT} headers are allowed"
        )));
    }
    let mut headers = Vec::with_capacity(object.len());
    for (name, value) in object {
        let Some(value) = value.as_str() else {
            return Err(invalid(format!("header `{name}` must have a string value")));
        };
        if value.len() > MAX_HEADER_VALUE_LEN {
            return Err(invalid(format!("header `{name}` is too long")));
        }
        if name.is_empty()
            || name.bytes().any(|b| b <= 0x20 || b >= 0x7f)
            || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err(invalid(format!(
                "header `{name}` has an invalid name or value"
            )));
        }
        headers.push((name.to_ascii_lowercase(), value.to_string()));
    }
    Ok(headers)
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
    let method = parse_method(fields.get("method"))?;
    let headers = parse_headers(fields.get("headers"))?;
    let body = match fields.get("body") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(text)) => Some(text.as_bytes().to_vec()),
        Some(_) => return Err(invalid("body must be a string")),
    };
    if method == ConnectionHttpMethod::Get && body.is_some() {
        return Err(invalid("a GET request cannot have a body"));
    }
    let timeout_ms = match fields.get("timeout_ms") {
        None | Some(JsonValue::Null) => DEFAULT_TIMEOUT_MS,
        Some(value) => {
            let ms = parse_uint(value, "timeout_ms")?;
            if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&ms) {
                return Err(invalid(format!(
                    "timeout_ms must be between {MIN_TIMEOUT_MS} and {MAX_TIMEOUT_MS}"
                )));
            }
            ms
        }
    };
    let max_bytes = match fields.get("max_bytes") {
        None | Some(JsonValue::Null) => DEFAULT_MAX_BYTES as u64,
        Some(value) => {
            let bytes = parse_uint(value, "max_bytes")?;
            if bytes == 0 || bytes > MAX_MAX_BYTES as u64 {
                return Err(invalid(format!(
                    "max_bytes must be between 1 and {MAX_MAX_BYTES}"
                )));
            }
            bytes
        }
    };
    Ok(ConnectionHttpRequest {
        connection,
        method,
        url,
        headers,
        body,
        timeout: Duration::from_millis(timeout_ms),
        max_bytes: max_bytes as usize,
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
                let response = http
                    .request(request, services.cancel.clone())
                    .await
                    .map_err(|error| match error {
                        ConnectionHttpError::Cancelled => fault_err(Fault::Cancelled),
                        other => runtime_err(format!("mote.http.request: {other}")),
                    })?;
                let headers = lua.create_table()?;
                for (name, value) in response.headers {
                    let name = name.to_ascii_lowercase();
                    let merged = match headers.raw_get::<Option<String>>(name.clone())? {
                        Some(previous) => format!("{previous}, {value}"),
                        None => value,
                    };
                    headers.raw_set(name, merged)?;
                }
                let out = lua.create_table()?;
                out.raw_set("status", response.status)?;
                out.raw_set("headers", headers)?;
                out.raw_set("body", lua.create_string(&response.body)?)?;
                Ok(out)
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
    fn parses_defaults_and_headers() {
        let lua = Lua::new();
        let table = lua.create_table().unwrap();
        table.set("connection", "chatgpt").unwrap();
        table
            .set("url", "https://chatgpt.com/backend-api/wham/usage")
            .unwrap();
        table.set("headers", lua.create_table().unwrap()).unwrap();
        let request = call(&lua, table).unwrap();
        assert_eq!(request.method, ConnectionHttpMethod::Get);
        assert_eq!(request.timeout, Duration::from_millis(DEFAULT_TIMEOUT_MS));
        assert_eq!(request.max_bytes, DEFAULT_MAX_BYTES as usize);
        assert!(request.body.is_none());
    }

    #[test]
    fn refuses_unknown_fields_bad_types_and_unbounded_values() {
        let lua = Lua::new();
        let table = lua.create_table().unwrap();
        table.set("connection", "chatgpt").unwrap();
        table.set("url", "https://chatgpt.com/x").unwrap();
        table.set("extra", true).unwrap();
        assert!(call(&lua, table).is_err());

        let table = lua.create_table().unwrap();
        table.set("connection", "chatgpt").unwrap();
        table.set("url", "https://chatgpt.com/x").unwrap();
        table.set("timeout_ms", 1).unwrap();
        assert!(call(&lua, table).is_err());

        let table = lua.create_table().unwrap();
        table.set("connection", "chatgpt").unwrap();
        table.set("url", "https://chatgpt.com/x").unwrap();
        table.set("body", "{}").unwrap();
        assert!(call(&lua, table).is_err());

        let table = lua.create_table().unwrap();
        table.set("connection", "chatgpt").unwrap();
        table.set("url", "https://chatgpt.com/x").unwrap();
        let headers = lua.create_table().unwrap();
        headers.set("accept", 1).unwrap();
        table.set("headers", headers).unwrap();
        assert!(call(&lua, table).is_err());
    }

    #[test]
    fn parses_post_body_and_limits() {
        let lua = Lua::new();
        let table = lua.create_table().unwrap();
        table.set("connection", "anthropic").unwrap();
        table.set("method", "POST").unwrap();
        table
            .set("url", "https://api.anthropic.com/v1/messages")
            .unwrap();
        table
            .set("body", "{\"model\":\"claude-haiku-4-5\"}")
            .unwrap();
        table.set("timeout_ms", 5000).unwrap();
        table.set("max_bytes", 1000).unwrap();
        let headers = lua.create_table().unwrap();
        headers.set("anthropic-version", "2023-06-01").unwrap();
        table.set("headers", headers).unwrap();
        let request = call(&lua, table).unwrap();
        assert_eq!(request.method, ConnectionHttpMethod::Post);
        assert_eq!(request.timeout, Duration::from_millis(5000));
        assert_eq!(request.max_bytes, 1000);
        assert_eq!(
            request.headers,
            vec![("anthropic-version".to_string(), "2023-06-01".to_string())]
        );
        assert_eq!(request.body.unwrap(), br#"{"model":"claude-haiku-4-5"}"#);
    }
}
