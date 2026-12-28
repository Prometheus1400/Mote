//! First-party plugins with parts of Mote they do not own.

use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;

use crate::plugin_session;
use crate::plugin_terminal;
use plugin_session::Session;
use plugin_terminal::Terminal;

#[tokio::test]
async fn a_picker_takes_the_look_and_changes_of_its_own() {
    let own = "mote.ui.register_action('open', function()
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

const FAILED_SERVER: &str = "mote.ui.register_action('tell', function()
    mote.agent.send('for the model only', { wake = true, display = {
        title = 'Server exited with code 1', status = 'failed', tail = true,
        body = 'one\\ntwo\\nthree\\nfour\\nfive\\nport in use',
    } })
end, { scope = 'global', shortcut = 'ctrl+x' })";

#[tokio::test]
async fn a_message_to_the_agent_is_drawn_like_a_call_in_each_look() {
    let cases = [
        (
            "mote",
            "◇ Server exited",
            "\n  … 1 earlier line",
            "\n  one\n",
        ),
        (
            "quiet",
            "◇ Server exited",
            "\n  … 1 earlier line",
            "\n  one\n",
        ),
        ("codex", "• Server exited", "\n  └ … +1 line", "\n  └ one\n"),
        (
            "claude-code",
            "⏺ Server exited",
            "\n  ⎿  … +3 lines (ctrl+o",
            "\n  ⎿  one\n",
        ),
    ];
    for (look, heading, short, full) in cases {
        let plugins =
            format!("'mote.tools', {{ 'mote.ui.presets', opts = {{ preset = '{look}' }} }}");
        let session = Session::open_with(FAILED_SERVER, &plugins, |_, headless| headless).await;
        session.expect_answers(1);
        let terminal = Terminal::open(&session);
        terminal
            .input
            .push(InputEvent::Key(KeyStroke::new("ctrl+x")));
        let (screen, _) = terminal
            .until("showed the message", |screen, _| {
                screen.contains("port in use")
            })
            .await;
        assert!(screen.contains(heading), "{look}: {screen}");
        assert!(screen.contains(short), "{look}: {screen}");
        assert!(!screen.contains("for the model"), "{look}: {screen}");
        assert_eq!(session.message("for the model").await, "for the model only");
        terminal
            .input
            .push(InputEvent::Key(KeyStroke::new("ctrl+o")));
        terminal
            .until("showed all of it", |screen, _| screen.contains(full))
            .await;
    }
}

#[tokio::test]
async fn a_plugin_draws_messages_itself_or_leaves_them_to_mote() {
    let own = format!(
        "{FAILED_SERVER}
        mote.ui.register_agent_message(function(message, ctx)
            if ctx.expanded then return nil end
            return {{ message.status .. ' / ' .. message.title .. ' / ' .. tostring(message.tail) }}
        end)"
    );
    let session = Session::open_with(&own, "'mote.tools'", |_, headless| headless).await;
    session.expect_answers(1);
    let terminal = Terminal::open(&session);
    terminal
        .input
        .push(InputEvent::Key(KeyStroke::new("ctrl+x")));
    terminal
        .until("used the hook", |screen, _| {
            screen.contains("failed / Server exited with code 1 / true")
        })
        .await;
    terminal
        .input
        .push(InputEvent::Key(KeyStroke::new("ctrl+o")));
    terminal
        .until("used the native look", |screen, _| {
            screen.contains("◇ Server exited with code 1\n  one")
        })
        .await;
    // The message woke the agent, whose answer the screen does not wait for.
    session.settled_after(1).await;
}

#[tokio::test]
async fn suggestions_and_pickers_follow_the_look() {
    let own = "mote.commands.register('probe-one', function() end, { description = 'the first' })
        mote.commands.register('probe-three', function() end, { description = 'the third' })
        mote.ui.register_action('open', function()
            mote.ui.pick({ title = 'Fruit', rows = { { title = 'apple' } }, on_choose = function() end })
        end, { scope = 'global', shortcut = 'ctrl+x' })";
    let cases = [
        (
            "mote",
            "\n ▌ /probe-one    the first\n   /probe-three  the third",
            "▌ apple",
        ),
        (
            "quiet",
            "\n /probe-one    the first\n /probe-three  the third",
            "› apple",
        ),
        (
            "codex",
            "\n\n  /probe-one    the first\n  /probe-three  the third",
            "› apple",
        ),
        (
            "claude-code",
            "─\n  /probe-one    the first\n  /probe-three  the third",
            "❯ apple",
        ),
    ];
    for (look, menu, picked) in cases {
        let plugins = format!("{{ 'mote.ui.presets', opts = {{ preset = '{look}' }} }}");
        let session = Session::open_with(own, &plugins, |_, headless| headless).await;
        let terminal = Terminal::open(&session);
        terminal.write("/probe-");
        terminal
            .until("showed the commands", |_, live| live.contains(menu))
            .await;
        terminal.input.push(InputEvent::Escape);
        terminal
            .input
            .push(InputEvent::Key(KeyStroke::new("ctrl+x")));
        terminal
            .until("showed the picker", |_, live| live.contains(picked))
            .await;
    }
}
