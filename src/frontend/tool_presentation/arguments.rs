//! Readable arguments for tools Mote knows nothing about.
//!
//! A tool added by a user, a plugin or an MCP server reaches the UI as a
//! name and a JSON object. Presets still need the one argument that says
//! what the call is about. A tool can name it with a display hint
//! (`mote.tools.register{display = {argument = "query"}}`); otherwise it is
//! inferred from the recorded arguments, never from the tool's behavior.

use serde_json::{Map, Value};

/// Argument names that usually identify a call, most specific first. What a
/// call looks for or runs comes before where it looks.
const PRIMARY_KEYS: [&str; 21] = [
    "command",
    "cmd",
    "query",
    "pattern",
    "regex",
    "path",
    "file_path",
    "filePath",
    "file",
    "filename",
    "directory",
    "url",
    "uri",
    "name",
    "title",
    "id",
    "question",
    "prompt",
    "text",
    "message",
    "content",
];
const MAX_REST_VALUE_BYTES: usize = 48;
/// Key fragments (matched case-insensitively) whose values are secrets.
/// Token counts such as `max_tokens` are the exception.
const SENSITIVE_KEY_PARTS: [&str; 7] = [
    "token",
    "password",
    "secret",
    "api_key",
    "apikey",
    "authorization",
    "credential",
];
const MASK: &str = "•••";

/// The identifying argument and the remaining ones as `key=value` text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayArguments {
    pub primary: String,
    pub rest: String,
}

/// The complete top-level arguments of a call the model is still writing, as
/// a JSON object. An argument that is still arriving is left out whole, so a
/// name that marks a secret is always known before its value is shown.
pub fn complete_arguments(partial: &str) -> String {
    let is_object =
        |text: &str| serde_json::from_str::<Value>(text).is_ok_and(|value| value.is_object());
    if is_object(partial) {
        return partial.to_string();
    }
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    let mut end = None;
    for (index, byte) in partial.bytes().enumerate() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if in_string => escaped = true,
            b'"' => in_string = !in_string,
            _ if in_string => {}
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 1 => end = Some(index),
            _ => {}
        }
    }
    end.map(|end| format!("{}}}", &partial[..end]))
        .filter(|text| is_object(text))
        .unwrap_or_default()
}

/// Split recorded arguments for display. `hint` names the identifying
/// argument when the tool declared one. Both parts are single-line and
/// bounded to `max_bytes`.
pub fn display_arguments(
    arguments: Option<&Map<String, Value>>,
    hint: Option<&str>,
    max_bytes: usize,
) -> DisplayArguments {
    let Some(arguments) = arguments else {
        return DisplayArguments::default();
    };
    let shown: Vec<(&String, &Value)> = arguments
        .iter()
        .filter(|(_, value)| !is_blank(value))
        .collect();
    let sensitive: Vec<bool> = shown
        .iter()
        .map(|(name, value)| is_sensitive(name, value))
        .collect();
    let find = |key: &str| shown.iter().position(|(name, _)| name.as_str() == key);
    // A secret is never inferred as the identifying argument. A declared
    // hint may still name it; it is then shown masked like any other secret.
    let primary = hint
        .and_then(find)
        .or_else(|| {
            PRIMARY_KEYS
                .iter()
                .find_map(|key| find(key).filter(|&index| !sensitive[index]))
        })
        // A lone structured value is not an identifier; only scalars are.
        .or_else(|| {
            (shown.len() == 1 && !sensitive[0] && !shown[0].1.is_object() && !shown[0].1.is_array())
                .then_some(0)
        })
        .or_else(|| {
            shown
                .iter()
                .enumerate()
                .position(|(index, (_, value))| value.is_string() && !sensitive[index])
        });
    let rest = shown
        .iter()
        .enumerate()
        .filter(|(index, _)| Some(*index) != primary)
        .map(|(index, (name, value))| {
            let shown_value = if sensitive[index] {
                MASK.to_string()
            } else {
                super::truncate_inline(&rest_value(value), MAX_REST_VALUE_BYTES)
            };
            format!("{name}={shown_value}")
        })
        .collect::<Vec<_>>()
        .join(" ");
    DisplayArguments {
        primary: primary
            .map(|index| {
                if sensitive[index] {
                    MASK.to_string()
                } else {
                    super::truncate_inline(&plain_value(shown[index].1), max_bytes)
                }
            })
            .unwrap_or_default(),
        rest: super::truncate_inline(&rest, max_bytes),
    }
}

/// A value under a secret-looking key. A number under a `token` key is a
/// count; under any other key it may be a PIN.
fn is_sensitive(key: &str, value: &Value) -> bool {
    let lowered = key.to_ascii_lowercase();
    if value.is_number() && lowered.contains("token") {
        return false;
    }
    SENSITIVE_KEY_PARTS
        .iter()
        .any(|part| lowered.contains(part))
}

/// A copy of a structured value with every secret-looking field masked, so
/// nested secrets never reach the display.
fn redact_nested(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, field)| {
                    let field = if is_sensitive(name, field) {
                        Value::String(MASK.to_string())
                    } else {
                        redact_nested(field)
                    };
                    (name.clone(), field)
                })
                .collect::<Map<_, _>>(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_nested).collect()),
        other => other.clone(),
    }
}

fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

fn plain_value(value: &Value) -> String {
    match value {
        Value::String(text) => collapse(text),
        other => redact_nested(other).to_string(),
    }
}

fn rest_value(value: &Value) -> String {
    match value {
        Value::String(text) if text.chars().any(char::is_whitespace) => {
            Value::String(collapse(text)).to_string()
        }
        other => plain_value(other),
    }
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn split(arguments: Value, hint: Option<&str>) -> (String, String) {
        let shown = display_arguments(arguments.as_object(), hint, 96);
        (shown.primary, shown.rest)
    }

    #[test]
    fn the_identifying_argument_is_one_safe_line() {
        let shown = |args: Value, hint: Option<&str>| {
            let call = crate::contracts::Call {
                id: "c".into(),
                name: "t".into(),
                args: args.to_string(),
            };
            crate::terminal::frontend::tool_presentation::identifying_argument(&call, hint)
        };
        let command = json!({"command": "echo \u{1b}[31mred\u{1b}[0m\n\tdone"});
        assert_eq!(shown(command, None).unwrap(), "echo red done");
        let secret = json!({"api_key": "hunter2"});
        assert_eq!(shown(secret.clone(), None), None);
        assert_eq!(shown(secret, Some("api_key")).unwrap(), MASK);
        assert!(shown(json!({"path": "é".repeat(500)}), None).unwrap().len() <= 200);
        assert_eq!(shown(json!([1]), None), None);
    }

    #[test]
    fn primary_argument_prefers_hint_then_known_names_then_shape() {
        for (arguments, hint, primary, rest) in [
            (
                json!({"limit": 5, "query": "retry policy"}),
                None,
                "retry policy",
                "limit=5",
            ),
            (json!({"path": "src", "query": "x"}), None, "x", "path=src"),
            (
                json!({"path": "src", "query": "x"}),
                Some("query"),
                "x",
                "path=src",
            ),
            // A hint the call did not supply falls back to inference.
            (json!({"city": "Oslo"}), Some("missing"), "Oslo", ""),
            (json!({"count": 3}), None, "3", ""),
            (json!({"days": 2, "city": "Oslo"}), None, "Oslo", "days=2"),
            (json!({"a": 1, "b": true}), None, "", "a=1 b=true"),
            (
                json!({"path": "", "cursor": null, "url": "https://x.dev"}),
                None,
                "https://x.dev",
                "",
            ),
            (
                json!({"tags": ["a", "b"], "note": "two words", "id": 7}),
                None,
                "7",
                "tags=[\"a\",\"b\"] note=\"two words\"",
            ),
            (json!({}), None, "", ""),
            (json!("not an object"), None, "", ""),
        ] {
            assert_eq!(
                split(arguments.clone(), hint),
                (primary.to_string(), rest.to_string()),
                "{arguments} hint {hint:?}"
            );
        }
    }

    #[test]
    fn secret_values_are_masked_and_never_inferred_as_primary() {
        for (arguments, hint, primary, rest) in [
            (
                json!({"apiKey": "abc", "path": "src"}),
                None,
                "src",
                "apiKey=•••",
            ),
            (json!({"token": "abc"}), None, "", "token=•••"),
            (
                json!({"password": "hunter2", "note": "hi"}),
                None,
                "hi",
                "password=•••",
            ),
            (
                json!({"max_tokens": 512, "query": "x"}),
                None,
                "x",
                "max_tokens=512",
            ),
            (json!({"token_count": 7}), None, "7", ""),
            (json!({"password": 1234}), None, "", "password=•••"),
            (
                json!({"authorization": "Bearer x", "command": "ls"}),
                None,
                "ls",
                "authorization=•••",
            ),
            (
                json!({"Client_Secret": "s", "city": "Oslo"}),
                None,
                "Oslo",
                "Client_Secret=•••",
            ),
            (
                json!({"credential": "c1", "city": "Oslo"}),
                Some("credential"),
                "•••",
                "city=Oslo",
            ),
            (
                json!({"config": {"client_secret": "s"}}),
                None,
                "",
                r#"config={"client_secret":"•••"}"#,
            ),
            (json!({"password": "hunter2"}), None, "", "password=•••"),
        ] {
            assert_eq!(
                split(arguments.clone(), hint),
                (primary.to_string(), rest.to_string()),
                "{arguments} hint {hint:?}"
            );
        }
    }

    #[test]
    fn only_complete_arguments_of_a_streaming_call_are_used() {
        for (partial, complete) in [
            ("", ""),
            (r#"{"pa"#, ""),
            (r#"{"path":"a.rs"#, ""),
            (r#"{"path":"a.rs","#, r#"{"path":"a.rs"}"#),
            (r#"{"path":"a,b","password":"hun"#, r#"{"path":"a,b"}"#),
            (r#"{"path":"a\",\"b","n":[1,2"#, r#"{"path":"a\",\"b"}"#),
            (r#"{"at":{"x":1,"y":2},"n":1"#, r#"{"at":{"x":1,"y":2}}"#),
            (r#"{"path":"é,","text":"ü"#, r#"{"path":"é,"}"#),
            (r#"{"path":"a.rs"}"#, r#"{"path":"a.rs"}"#),
            (r#"["a","b"#, ""),
            ("free, text", ""),
        ] {
            assert_eq!(complete_arguments(partial), complete, "{partial}");
        }
    }

    #[test]
    fn values_stay_single_line_and_bounded() {
        let long = "x".repeat(400);
        let shown = display_arguments(
            json!({"command": format!("one\n\ttwo {long}"), "body": format!("a\nb{long}")})
                .as_object(),
            None,
            64,
        );
        assert!(shown.primary.starts_with("one two x"));
        assert!(shown.primary.len() <= 64 && shown.rest.len() <= 64);
        assert!(!shown.primary.contains('\n') && !shown.rest.contains('\n'));
    }
}
