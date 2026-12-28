//! The escape-injection checks on every preset.

use crate::escapes::{self, Field};
use crate::presets;
use mote::extensions::assets::BundledSources;

#[tokio::test]
async fn no_preset_can_be_used_to_control_the_terminal() {
    let themes = ["bundled.theme.default-dark"];
    for preset in ["mote", "quiet", "codex", "claude-code"] {
        let specs = BundledSources::embedded_only().specs_for(&themes);
        let loaded = presets::load(specs, Some(preset)).await.unwrap();
        // The one row of quiet doesn't say what a call was about.
        let summarised: &[Field] = match preset {
            "quiet" => &[Field::Argument, Field::Path],
            _ => &[],
        };
        escapes::check_every_field(preset, &loaded, summarised).await;
    }
}
