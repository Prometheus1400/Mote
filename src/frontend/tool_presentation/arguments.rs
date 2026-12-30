//! The arguments of a call the model is still writing. Recorded arguments are
//! shown by [`crate::call_arguments`].

use serde_json::Value;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
