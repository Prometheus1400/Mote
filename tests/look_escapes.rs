//! The escape-injection checks on every preset.

#[path = "support/escapes.rs"]
mod escapes;
#[path = "support/presets.rs"]
mod presets;
use mote::extensions::assets::BundledSources;

#[tokio::test]
async fn no_preset_can_be_used_to_control_the_terminal() {
    let themes = ["bundled.theme.default-dark"];
    for preset in ["mote", "quiet", "codex", "claude-code"] {
        let specs = BundledSources::embedded_only().specs_for(&themes);
        let loaded = presets::load(specs, Some(preset)).await.unwrap();
        escapes::check_every_field(preset, &loaded).await;
    }
}
