//! Quoting for text that a test writes into a parser, so that a path with an
//! apostrophe, a space or a quote reaches the parser as one value.

/// `text` as one POSIX shell word, for `sh -c`.
pub fn shell_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `text` as a Lua string literal. The debug form escapes `"`, `\` and control
/// characters, all of which Lua reads the same way.
pub fn lua_string(text: &str) -> String {
    format!("{text:?}")
}
