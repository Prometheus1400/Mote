//! First-party plugins with parts of Mote they do not own.

use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;
#[path = "support/plugin_terminal.rs"]
mod plugin_terminal;
use plugin_terminal::Terminal;

#[tokio::test]
async fn a_picker_takes_the_look_and_changes_of_its_own() {
    let own = "mote.register_action('open', function()
        mote.ui.pick({
            title = 'Fruit', preview_rows = 0, hint = 'pick one',
            style = { max_rows = 1, markers = { selected = '=>' } },
            rows = { { title = 'apple', preview = 'three' }, { title = 'banana' } },
            on_choose = function() end,
        })
    end, { scope = 'global', shortcut = 'ctrl+x' })";
    let look = "{ 'mote.ui.presets', opts = { preset = 'codex' } }";
    let session = Session::open_with(own, look, |_, headless| headless).await;
    let terminal = Terminal::open(&session);
    terminal
        .input
        .push(InputEvent::Key(KeyStroke::new("ctrl+x")));
    let (_, live) = terminal
        .until("showed the picker", |_, live| live.contains("=> apple"))
        .await;
    assert!(live.contains("pick one"), "{live}");
    assert!(
        !live.contains("banana") && !live.contains("three"),
        "{live}"
    );
}

#[tokio::test]
async fn vim_insert_mode_accepts_a_mention() {
    let session = Session::open("'mote.vim'", |_, headless| headless).await;
    std::fs::create_dir_all(session.work().join("src")).unwrap();
    std::fs::write(session.work().join("src/composer.rs"), "").unwrap();
    let host = session.headless.ui_host().unwrap();
    assert!(host.selected_editor().is_some(), "Vim edits the draft");
    let terminal = Terminal::open(&session);
    // Vim keeps its Normal mode across drafts, so start from Insert.
    terminal.write("@comp");
    terminal
        .until("offered the file", |_, live| {
            live.contains("src/composer.rs")
        })
        .await;
    terminal.input.push(InputEvent::Enter);
    terminal
        .until("took the file", |_, live| live.contains("@src/composer.rs"))
        .await;
}
