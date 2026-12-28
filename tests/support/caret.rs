//! Text with the caret in it, so that a test asserts on the text and on where
//! the cursor is in it.

use mote::terminal::frontend::styled::Caret;
use mote::terminal::{Span, StyledLine};

/// The line that holds the caret and the span in it: the first mark of the last
/// marked line, as the terminal writer takes it.
fn caret(lines: &[StyledLine]) -> Option<(usize, usize, Caret)> {
    lines.iter().enumerate().rev().find_map(|(row, line)| {
        line.spans.iter().enumerate().find_map(|(at, span)| {
            let shape = span.attributes.caret?;
            Some((row, at, shape))
        })
    })
}

/// The text of each line, with `‸` before the cell the cursor is on.
pub fn with_caret(lines: &[StyledLine]) -> Vec<String> {
    let mut lines = lines.to_vec();
    if let Some((row, at, _)) = caret(&lines) {
        lines[row].spans.insert(at, Span::plain("‸"));
    }
    lines.iter().map(StyledLine::plain_text).collect()
}

/// The shape of the cursor over `lines`, or `None` when it is hidden.
pub fn shape(lines: &[StyledLine]) -> Option<&'static str> {
    caret(lines).map(|(_, _, shape)| match shape {
        Caret::Default => "default",
        Caret::Block => "block",
        Caret::Bar => "bar",
    })
}
