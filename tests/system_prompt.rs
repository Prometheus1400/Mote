//! The system prompt as the model gets it: its parts, their order, and what a
//! tool that is not offered takes with it.

use mote::contracts::{InvokeOutcome, Message};

use crate::plugin_session::{Session, Store};

const CONTRIBUTORS: &str = r#"
mote.prompt.register_contributor(function() return "no name" end)
mote.prompt.register_contributor(function() return "first" end, { section = "Team" })
mote.prompt.register_contributor(function() error("asked without its tool") end, { tool = "teleport" })
mote.prompt.register_contributor(function() return "about edit" end, { section = "Editing", tool = "edit" })
mote.prompt.register_contributor(function() return "second" end, { section = "Team" })
mote.prompt.register_contributor(function() return "" end, { section = "Empty" })
mote.prompt.register_contributor(function(ctx) return "I am " .. tostring(ctx.identity) end, { section = "Skills" })
"#;

async fn prompt(session: &Session) -> String {
    let reply = session.headless.invoke_command("prompt", Vec::new()).await;
    assert_eq!(reply.unwrap(), InvokeOutcome::Handled);
    let mut notices = session.headless.ui_host().unwrap().take_notices();
    let shown = notices.pop().unwrap().text;
    session.turn("hello").await;
    let requests = session.model.requests();
    let Message::Instruction(sent) = &requests.last().unwrap().input[0] else {
        panic!("no instruction in {requests:?}");
    };
    assert_eq!(&shown, sent, "`/prompt` shows what is sent");
    shown
}

fn headings(prompt: &str) -> Vec<&str> {
    prompt
        .lines()
        .filter_map(|line| line.strip_prefix("# "))
        .collect()
}

fn open_in(root: &std::path::Path) {
    std::fs::write(root.join("work/AGENTS.md"), "Use tabs.\n").unwrap();
}

#[tokio::test]
async fn the_parts_have_names_and_a_fixed_order() {
    let session = Session::open_with(CONTRIBUTORS, "", |root, headless| {
        open_in(root);
        headless
    })
    .await;
    let prompt = prompt(&session).await;
    assert!(prompt.starts_with("You are Mote, "), "{prompt}");
    assert_eq!(
        headings(&prompt),
        [
            "Rules",
            "Project instructions",
            "Skills",
            "Other instructions",
            "Team",
            "Editing",
            "File mentions",
            "Environment",
        ],
        "{prompt}"
    );
    assert!(prompt.contains("# Team\n\nfirst\n\nsecond\n\n"), "{prompt}");
    assert!(prompt.contains("I am nil"), "{prompt}");
    assert!(
        prompt.contains("/work/AGENTS.md\">\nUse tabs.\n</file>"),
        "{prompt}"
    );
    let platform = format!("\n- Platform: {}\n", std::env::consts::OS);
    assert!(prompt.contains(&platform), "{prompt}");
}

#[tokio::test]
async fn a_part_goes_with_the_tool_it_is_about() {
    let hide = "mote.tools.register_filter(function(tool) return tool.name ~= 'edit' end)";
    let session =
        Session::open_with(&format!("{CONTRIBUTORS}{hide}"), "", |_, headless| headless).await;
    let prompt = prompt(&session).await;
    assert!(!prompt.contains("about edit"), "{prompt}");
    assert!(prompt.contains("# Team"), "{prompt}");
}

#[tokio::test]
async fn whoever_starts_the_session_says_who_the_agent_is() {
    let own =
        r#"{ name = "bundled.prompt", opts = { identity = "You are Kit.", rules = "- Rhyme." } },"#;
    let session = Session::open_on(Store::usual(), "", own, "", "", |_, headless| headless).await;
    let configured = prompt(&session).await;
    assert!(
        configured.starts_with("You are Kit.\n\n# Rules\n\n- Rhyme.\n\n"),
        "{configured}"
    );

    let session = Session::open_on(Store::usual(), CONTRIBUTORS, own, "", "", |_, headless| {
        headless.with_identity("You are a helper.".into())
    })
    .await;
    let given = prompt(&session).await;
    assert!(
        given.starts_with("You are a helper.\n\n# Rules\n\n- Rhyme."),
        "{given}"
    );
    assert!(given.contains("I am You are a helper."), "{given}");
}
