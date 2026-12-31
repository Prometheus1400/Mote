//! How a call is shown from its recorded arguments, without knowing its tool.
//!
//! A kind of tool Mote knows is about one argument, such as the command of a
//! shell call. Any other call shows all of its arguments as they were given,
//! the way pi does (`third_party/pi`). A tool that wants better words gives a
//! `describe` function in its display hint.

use serde_json::Value;

use crate::contracts::Call;
use crate::sanitize::truncate_inline;

/// The arguments in the order given. Anything but a JSON object, which a
/// well-formed call never has, is one argument named `args`.
fn entries(arguments: &str) -> Vec<(String, Value)> {
    if arguments.trim().is_empty() {
        return Vec::new();
    }
    match serde_json::from_str(arguments) {
        Ok(Value::Object(fields)) => fields.into_iter().collect(),
        Ok(Value::Null) => Vec::new(),
        Ok(other) => vec![("args".to_string(), other)],
        Err(_) => vec![("args".to_string(), Value::String(arguments.to_string()))],
    }
}

/// Every argument as `key=<JSON>`, in one line of at most `max_bytes`.
pub(crate) fn argument_line(arguments: &str, max_bytes: usize) -> String {
    let pairs: Vec<String> = entries(arguments)
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    truncate_inline(&pairs.join(" "), max_bytes)
}

/// Every argument as `key: value`, for expanded output. A string is as it is
/// and anything else is indented JSON. Later lines of a value are indented.
/// The text is not yet safe to draw.
pub(crate) fn argument_block(arguments: &str) -> String {
    entries(arguments)
        .into_iter()
        .map(|(name, value)| {
            let text = match value {
                Value::String(text) => text,
                other => format!("{other:#}"),
            };
            format!("{name}: {}", text.replace('\r', "").replace('\n', "\n  "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The argument that calls of a known kind of tool are about.
fn main_argument(kind: &str) -> Option<&'static str> {
    match kind {
        "read" | "edit" | "write" => Some("path"),
        "shell" => Some("command"),
        "codemode" => Some("code"),
        _ => None,
    }
}

/// What a turn event says a call is about, in one line: `argument` for a known
/// kind of tool, or else all of them as `arguments`. `declared` is the kind in
/// the tool's display hint, which counts only when the call has its argument.
pub(crate) fn event_argument(
    call: &Call,
    declared: Option<&str>,
) -> Option<(&'static str, String)> {
    const MAX_BYTES: usize = 200;
    let parsed: Option<Value> = serde_json::from_str(&call.args).ok();
    let main = [declared, Some(call.name.as_str())]
        .into_iter()
        .flatten()
        .filter_map(main_argument)
        .find_map(|name| parsed.as_ref()?.get(name)?.as_str());
    let (field, text) = match main {
        Some(text) => ("argument", truncate_inline(text, MAX_BYTES)),
        None => ("arguments", argument_line(&call.args, MAX_BYTES)),
    };
    (!text.is_empty()).then_some((field, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_argument_is_shown_in_the_order_given() {
        for (arguments, line, block) in [
            (
                r#"{"query":"retry policy","limit":5,"cursor":null,"api_key":"k"}"#,
                r#"query="retry policy" limit=5 cursor=null api_key="k""#,
                "query: retry policy\nlimit: 5\ncursor: null\napi_key: k",
            ),
            (
                r#"{"note":"a\r\nb","at":{"x":[1]}}"#,
                r#"note="a\r\nb" at={"x":[1]}"#,
                "note: a\n  b\nat: {\n    \"x\": [\n      1\n    ]\n  }",
            ),
            (r#"["a"]"#, r#"args=["a"]"#, "args: [\n    \"a\"\n  ]"),
            ("free, text", r#"args="free, text""#, "args: free, text"),
            ("{}", "", ""),
            ("null", "", ""),
            ("", "", ""),
        ] {
            assert_eq!(argument_line(arguments, 96), line, "{arguments}");
            assert_eq!(argument_block(arguments), block, "{arguments}");
        }
    }

    #[test]
    fn the_line_is_safe_and_bounded() {
        let long = "é".repeat(400);
        let line = argument_line(&format!("{{\"a\u{9b}b\":\"{long}\"}}"), 64);
        assert!(line.len() <= 64, "{line}");
        assert!(!line.chars().any(char::is_control), "{line:?}");
    }

    #[test]
    fn a_turn_event_names_the_main_argument_of_a_known_kind() {
        let told = |name: &str, args: &str, declared: Option<&str>| {
            let call = Call {
                id: "c".into(),
                name: name.into(),
                args: args.into(),
            };
            event_argument(&call, declared)
        };
        let some = |field: &'static str, text: &str| Some((field, text.to_string()));
        assert_eq!(
            told("shell", r#"{"command":"ls\n-l"}"#, None),
            some("argument", "ls -l")
        );
        assert_eq!(
            told("peek", r#"{"path":"a.rs"}"#, Some("read")),
            some("argument", "a.rs")
        );
        assert_eq!(
            told("peek", r#"{"query":"x"}"#, Some("read")),
            some("arguments", r#"query="x""#)
        );
        assert_eq!(
            told("lookup", r#"{"path":"a.rs"}"#, None),
            some("arguments", r#"path="a.rs""#)
        );
        assert_eq!(told("lookup", "{}", None), None);
    }
}
