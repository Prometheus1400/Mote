//! Vim with the prompts of the session. Its keys are in `plugins/vim/tests/keys.lua`.

use std::path::Path;

use mote::terminal::frontend::composer::Composer;

#[allow(dead_code)]
#[path = "support/editor_cases.rs"]
mod editor_cases;
use editor_cases::{load, press};

#[tokio::test]
async fn vim_walks_prompts_from_the_first_and_last_rows() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/vim");
    let loaded = load(&folder, None).await;
    let mut composer = Composer::new();
    composer.prompts_mut().record("older", 1);
    composer.prompts_mut().record("two\nrows", 2);
    composer.load_draft("draft", 0);

    // Up in Insert mode is Mote's own.
    press(&mut composer, &loaded, "up", false).await;
    assert_eq!(composer.draft(), "two\nrows");
    press(&mut composer, &loaded, "escape", false).await;

    let mut drafts = Vec::new();
    for key in ["k", "j", "j"] {
        press(&mut composer, &loaded, key, false).await;
        drafts.push(composer.draft().to_string());
    }
    // Normal mode: older, newer, then the draft again.
    assert_eq!(drafts, ["older", "two\nrows", "draft"]);
    // The walk left Vim in Normal mode, where `k` is not typed.
    press(&mut composer, &loaded, "up", false).await;
    assert_eq!(composer.draft(), "two\nrows");
}
