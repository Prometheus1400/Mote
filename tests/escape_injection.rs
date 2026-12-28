//! Tool, model and user text cannot drive the terminal, in the native look or
//! through the hooks of a plugin's look.

#[path = "support/escapes.rs"]
mod escapes;
use escapes::{Field, check_every_field, tool_fixture};
use mote::extensions::host;
use mote::terminal::frontend::tool_presentation::ToolPresentation;

#[tokio::test]
async fn the_native_look_cannot_be_used_to_control_the_terminal() {
    let loaded = host::load_with_home(None, Vec::new(), None).await.unwrap();
    check_every_field("native", &loaded).await;
}

#[tokio::test]
async fn the_hooks_of_a_look_cannot_be_used_to_control_the_terminal() {
    let look = include_str!("fixtures/look.lua").to_string();
    let loaded = host::load_with_home(None, vec![("fixture.look".into(), look)], None)
        .await
        .unwrap();
    assert!(loaded.ui_component("tool_group").is_some());
    check_every_field("fixture", &loaded).await;
}

#[test]
fn sanitizer_keeps_joiners_and_right_to_left_letters() {
    use mote::terminal::frontend::styled::sanitize_text;
    let text = "a\u{200d}b\u{0301} \u{05d0}\u{0627}";
    assert_eq!(sanitize_text(text), text);
}

#[test]
fn raw_arguments_keep_escape_bytes_after_display_projection() {
    // Display sanitising must not touch what is recorded: the presentation
    // keeps the raw arguments, and the recorded call is not modified.
    let payload = "\u{1b}[31mred";
    let (call, outcome) = tool_fixture(Field::Argument, payload);
    let before = call.args.clone();
    let tool = ToolPresentation::from_recorded(&call, Some(&outcome));
    assert!(tool.raw_args.contains("31mred"));
    assert_eq!(call.args, before);
}
