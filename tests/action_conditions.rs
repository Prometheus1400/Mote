//! Shortcuts that depend on the state of the terminal, and actions that hand
//! the keys to a view, through the real UI bridge.

use std::sync::Arc;

use mote::contracts::{PendingInput, PendingKind};
use mote::extensions::host::{Loaded, load};
use mote::terminal::InputEvent;
use mote::terminal::frontend::TerminalCore;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::ui::UiBridge;

const PLUGIN: &str = r#"return { setup = function()
    local log, rows = {}, 2
    local function note(name, result)
        return function() log[#log + 1] = name return result end
    end
    -- Both have ctrl+t, and never at the same time.
    mote.ui.register_action("empty", note("empty", { focus = "panel" }),
        { scope = "global", shortcut = "ctrl+t", when = { "draft_empty", "idle" } })
    mote.ui.register_action("queued", note("queued"),
        { scope = "global", shortcut = "ctrl+t", when = { "draft_present", "queue_present" } })
    mote.ui.register_action("lost", note("lost", { focus = "nowhere" }), { scope = "global", shortcut = "ctrl+r" })
    mote.ui.register_action("back", note("back", { focus = "composer" }), { view = "panel", shortcut = "q" })
    mote.ui.register_action("vanish", function() rows = 0 mote.ui.request_refresh("panel") end,
        { view = "panel", shortcut = "v" })
    mote.ui.register_view({ id = "panel", area = "above-composer", focusable = true, render = function(ctx)
        if rows == 0 then return nil end
        return { lines = { ctx.focused and "panel has keys" or "panel idle", table.concat(log, ",") } }
    end })
end }"#;

struct Screen {
    core: TerminalCore,
    bridge: UiBridge,
}

impl Screen {
    async fn new(loaded: Arc<Loaded>) -> Screen {
        let mut core = TerminalCore::new(80, 24);
        let mut bridge = UiBridge::new();
        bridge.sync_host(Some(loaded), &mut core);
        bridge.refresh(&mut core).await;
        Screen { core, bridge }
    }

    async fn press(&mut self, key: &str) -> String {
        let event = InputEvent::Key(KeyStroke::new(key));
        self.bridge.route_input(&mut self.core, &event).await;
        self.bridge.refresh(&mut self.core).await;
        self.bridge
            .compose_live_frame(&self.core)
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

async fn plugin(source: &str) -> Loaded {
    load(None, vec![("panel".to_string(), source.to_string())])
        .await
        .unwrap()
}

#[tokio::test]
async fn a_shortcut_matches_only_while_its_conditions_hold() {
    let mut screen = Screen::new(Arc::new(plugin(PLUGIN).await)).await;
    screen.core.composer_mut().replace_draft("words");
    let shown = screen.press("ctrl+t").await;
    assert!(shown.contains("panel idle"), "{shown}");
    assert!(
        !shown.contains("queued") && !shown.contains("tied"),
        "{shown}"
    );

    screen.core.on_pending_input(vec![PendingInput {
        id: 1,
        kind: PendingKind::FollowUp,
        text: "later".into(),
        held: false,
    }]);
    let shown = screen.press("ctrl+t").await;
    assert!(shown.contains("panel idle"), "{shown}");
    screen.core.composer_mut().replace_draft("");
    screen.bridge.refresh(&mut screen.core).await;
    let shown = screen.press("ctrl+t").await;
    assert!(shown.contains("queued,empty"), "{shown}");
}

#[tokio::test]
async fn an_action_moves_the_keys_to_a_view_and_back() {
    let mut screen = Screen::new(Arc::new(plugin(PLUGIN).await)).await;
    let shown = screen.press("ctrl+t").await;
    assert!(shown.contains("panel has keys"), "{shown}");
    screen.press("z").await;
    assert_eq!(screen.core.composer().draft(), "", "the panel has the keys");
    let shown = screen.press("q").await;
    assert!(shown.contains("panel idle"), "{shown}");

    // A view that stops drawing gives the keys back.
    screen.press("ctrl+t").await;
    screen.press("v").await;
    screen.press("z").await;
    assert_eq!(screen.core.composer().draft(), "z");
    let event = InputEvent::Key(KeyStroke::new("ctrl+r"));
    let effects = screen.bridge.route_input(&mut screen.core, &event).await;
    let effects = format!("{effects:?}");
    assert!(effects.contains("no focusable view nowhere"), "{effects}");
}

#[tokio::test]
async fn an_action_reads_the_draft_and_can_replace_it() {
    let source = r#"return { setup = function()
        mote.ui.register_action("shout", function(ctx) return { draft = ctx.draft:upper() } end,
            { scope = "global", shortcut = "ctrl+t" })
        mote.ui.register_action("keep", function(ctx) end, { scope = "global", shortcut = "ctrl+r" })
        mote.ui.register_action("bad", function() return { draft = 7 } end, { scope = "global", shortcut = "ctrl+x" })
        mote.ui.register_action("local", function(ctx) return { draft = ctx.draft .. "?", focus = "composer" } end,
            { view = "panel", shortcut = "q" })
        mote.ui.register_action("enter", function() return { focus = "panel" } end, { scope = "global", shortcut = "ctrl+p" })
        mote.ui.register_view({ id = "panel", area = "above-composer", focusable = true,
            render = function() return "panel" end })
    end }"#;
    let mut screen = Screen::new(Arc::new(plugin(source).await)).await;
    screen.core.composer_mut().replace_draft("two\nrows");
    screen.press("ctrl+t").await;
    assert_eq!(screen.core.composer().draft(), "TWO\nROWS");
    screen.press("ctrl+r").await;
    assert_eq!(screen.core.composer().draft(), "TWO\nROWS");
    screen.press("ctrl+-").await;
    assert_eq!(screen.core.composer().draft(), "two\nrows", "one undo");

    // Also from a view that has the keys.
    screen.press("ctrl+p").await;
    screen.press("q").await;
    assert_eq!(screen.core.composer().draft(), "two\nrows?");

    let event = InputEvent::Key(KeyStroke::new("ctrl+x"));
    let effects = screen.bridge.route_input(&mut screen.core, &event).await;
    let effects = format!("{effects:?}");
    assert!(effects.contains("draft is not a text: 7"), "{effects}");
    assert_eq!(screen.core.composer().draft(), "two\nrows?");
}

#[tokio::test]
async fn a_shortcut_can_depend_on_a_view_that_has_rows() {
    let source = r#"return { setup = function()
        local rows, hits = 0, 0
        local function hit() hits = hits + 1 mote.ui.request_refresh("count") end
        mote.ui.register_view({ id = "panel", area = "above-composer", render = function() return rows > 0 and "panel" or nil end })
        mote.ui.register_view({ id = "count", area = "above-composer", render = function() return "hits " .. hits end })
        mote.ui.register_action("hit", hit, { view = "panel", scope = "global", shortcut = "ctrl+t", when = { "view_visible" } })
        mote.ui.register_action("turn", function() rows = 1 - rows mote.ui.request_refresh("panel") end,
            { scope = "global", shortcut = "ctrl+r" })
    end }"#;
    let mut screen = Screen::new(Arc::new(plugin(source).await)).await;
    assert!(screen.press("ctrl+t").await.contains("hits 0"));
    assert!(screen.press("ctrl+r").await.contains("panel"));
    assert!(screen.press("ctrl+t").await.contains("hits 1"));
    assert!(!screen.press("ctrl+r").await.contains("panel"));
    assert!(screen.press("ctrl+t").await.contains("hits 1"));

    let source = r#"return { setup = function()
        mote.ui.register_action("x", function() end, { shortcut = "x", when = { "view_visible" } })
    end }"#;
    let problems = format!("{:?}", plugin(source).await.diagnostics);
    assert!(problems.contains("needs a `view`"), "{problems}");
}

#[tokio::test]
async fn an_unknown_condition_is_explained() {
    let loaded = plugin(
        r#"return { setup = function()
            mote.ui.register_action("x", function() end, { shortcut = "x", when = { "sunny" } })
        end }"#,
    )
    .await;
    let problems = format!("{:?}", loaded.diagnostics);
    assert!(problems.contains("no condition") && problems.contains("sunny"));
    assert!(problems.contains("draft_empty"), "it lists the known ones");
}
