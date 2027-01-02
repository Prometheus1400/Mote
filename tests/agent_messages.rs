//! A message that a plugin sends the agent is on screen as a block of its own,
//! which another plugin can draw in place of Mote.

use mote::clients::tui::InputEvent;
use mote::clients::tui::composer::KeyStroke;

use crate::plugin_session::Session;
use crate::plugin_terminal::Terminal;

const FAILED_SERVER: &str = "mote.ui.register_action('tell', function()
    mote.agent.send('for the model only', { wake = true, display = {
        title = 'Server exited with code 1', status = 'failed', tail = true,
        body = 'one\\ntwo\\nthree\\nfour\\nfive\\nport in use',
    } })
end, { scope = 'global', shortcut = 'ctrl+x' })";

#[tokio::test]
async fn a_plugin_draws_messages_itself_or_leaves_them_to_mote() {
    let own = format!(
        "{FAILED_SERVER}
        mote.ui.register_agent_message(function(message, ctx)
            if ctx.expanded then return nil end
            return {{ message.status .. ' / ' .. message.title .. ' / ' .. tostring(message.tail) }}
        end)"
    );
    let session = Session::open_with(&own, "", |_, headless| headless).await;
    session.expect_answers(1);
    let terminal = Terminal::open(&session);
    let key = |name| InputEvent::Key(KeyStroke::new(name));
    terminal.input.push(key("ctrl+x"));
    terminal
        .until("used the hook", |screen, _| {
            screen.contains("failed / Server exited with code 1 / true")
        })
        .await;
    terminal.input.push(key("ctrl+o"));
    terminal
        .until("used the native look", |screen, _| {
            screen.contains(" ◇ Server exited with code 1\n   one")
                && !screen.contains("model only")
        })
        .await;
    // The message woke the agent, whose answer the screen does not wait for.
    assert_eq!(session.message("for the model").await, "for the model only");
}
