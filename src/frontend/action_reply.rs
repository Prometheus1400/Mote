//! What a key action or a picker's `on_choose` returns. It is read whole
//! before any of it takes effect, so that a mistake changes nothing.

use serde_json::Value;

#[derive(Debug, Default, PartialEq)]
pub struct ActionReply {
    pub draft: Option<String>,
    pub focus: Option<String>,
    /// Send the composer's text, as a follow-up when true.
    pub submit: Option<bool>,
}

impl ActionReply {
    /// Anything but a table asks for nothing.
    pub fn from_json(value: &Value) -> anyhow::Result<ActionReply> {
        let fields = match value {
            Value::Object(fields) => fields,
            // An empty Lua table can arrive as an empty list.
            Value::Array(items) if !items.is_empty() => {
                anyhow::bail!("it returns a table with draft, submit or focus, not a list")
            }
            _ => return Ok(ActionReply::default()),
        };
        let given = fields.keys().map(String::as_str);
        crate::fields::only(given, "what it returned", &["draft", "submit", "focus"])?;
        let text = |field: &str| match fields.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(other) => Err(anyhow::anyhow!("{field} is not a text: {other}")),
        };
        let submit = match fields.get("submit") {
            None | Some(Value::Null) => None,
            Some(how) => match how.as_str() {
                Some("send") => Some(false),
                Some("follow_up") => Some(true),
                _ => anyhow::bail!("submit is \"send\" or \"follow_up\", not {how}"),
            },
        };
        Ok(ActionReply {
            draft: text("draft")?,
            focus: text("focus")?,
            submit,
        })
    }
}
