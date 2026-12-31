//! Shortcuts that depend on the state of the terminal, and actions that hand
//! the keys to a view, through the real UI bridge.

use std::sync::Arc;

use mote::contracts::{PendingInput, PendingKind};
use mote::extensions::host::{Loaded, load};
use mote::terminal::InputEvent;
use mote::terminal::frontend::TerminalCore;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::shown::ShownAs;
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
        chips: Vec::new(),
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
async fn a_reply_with_a_mistake_changes_nothing() {
    for (reply, warning) in [
        (
            r#"{ drfat = "Explain this", submit = "send" }"#,
            "unknown field \\\"drfat\\\"",
        ),
        (r#"{ "send" }"#, "not a list"),
        (
            r#"{ draft = "Other", submit = "later" }"#,
            r#"submit is \"send\" or \"follow_up\", not \"later\""#,
        ),
        (
            r#"{ draft = 7, submit = "send" }"#,
            "draft is not a text: 7",
        ),
        (
            r#"{ draft = "Other", focus = 7, submit = "send" }"#,
            "focus is not a text: 7",
        ),
        (
            r#"{ draft = "Other", focus = "nowhere", submit = "send" }"#,
            "no focusable view nowhere",
        ),
        (
            r#"{ draft = "Other", focus = "plain", submit = "send" }"#,
            "no focusable view plain",
        ),
        (
            r#"{ focus = "panel", submit = true }"#,
            r#"submit is \"send\" or \"follow_up\", not true"#,
        ),
    ] {
        let source = format!(
            r#"return {{ setup = function()
            mote.ui.register_action("faulty", function() return {reply} end,
                {{ scope = "global", shortcut = "ctrl+t" }})
            mote.ui.register_view({{ id = "panel", area = "above-composer", focusable = true,
                render = function(ctx) return ctx.focused and "panel has keys" or "panel idle" end }})
            mote.ui.register_view({{ id = "plain", area = "above-composer", render = function() return "plain" end }})
        end }}"#
        );
        let mut screen = Screen::new(Arc::new(plugin(&source).await)).await;
        screen.core.composer_mut().replace_draft("/help");
        let event = InputEvent::Key(KeyStroke::new("ctrl+t"));
        let effects = screen.bridge.route_input(&mut screen.core, &event).await;
        let effects = format!("{effects:?}");
        assert!(effects.contains(warning), "{reply}: {effects}");
        assert!(!effects.contains("Command"), "{reply}: {effects}");
        assert!(!effects.contains("Invoke"), "{reply}: {effects}");
        assert_eq!(screen.core.composer().draft(), "/help", "{reply}");
        let shown = screen.press("shift+f12").await;
        assert!(shown.contains("panel idle"), "{reply}: {shown}");
    }
}

#[tokio::test]
async fn a_reply_that_is_no_table_is_ignored() {
    let source = r#"return { setup = function()
        for key, reply in pairs({ ["ctrl+t"] = "send", ["ctrl+r"] = true, ["ctrl+x"] = 7, ["ctrl+p"] = {} }) do
            mote.ui.register_action(key, function() return reply end, { scope = "global", shortcut = key })
        end
    end }"#;
    let mut screen = Screen::new(Arc::new(plugin(source).await)).await;
    screen.core.composer_mut().replace_draft("/help");
    for key in ["ctrl+t", "ctrl+r", "ctrl+x", "ctrl+p"] {
        let event = InputEvent::Key(KeyStroke::new(key));
        let effects = screen.bridge.route_input(&mut screen.core, &event).await;
        let effects = format!("{effects:?}");
        assert!(!effects.contains("action"), "{key}: {effects}");
        assert_eq!(screen.core.composer().draft(), "/help", "{key}");
    }
}

#[tokio::test]
async fn an_action_can_hand_the_keys_to_a_view_it_has_just_registered() {
    let source = r#"return { setup = function()
        mote.ui.register_action("open", function()
            mote.ui.register_view({ id = "late", area = "above-composer", focusable = true,
                render = function(ctx) return ctx.focused and "late has keys" or "late idle" end })
            return { focus = "late" }
        end, { scope = "global", shortcut = "ctrl+t" })
    end }"#;
    let mut screen = Screen::new(Arc::new(plugin(source).await)).await;
    let shown = screen.press("ctrl+t").await;
    assert!(shown.contains("late has keys"), "{shown}");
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

const VIEWS: &str = r#"return { setup = function()
    for _, when in ipairs({ "main", "shown", "always" }) do
        mote.ui.register_view({ id = when, area = "above-composer", when = when, render = function(ctx)
            return { text = "when " .. when .. (ctx.shown and " " .. ctx.shown.detail or "") }
        end })
    end
    mote.ui.register_view({ id = "plain", area = "above-composer", render = function()
        return { text = "when unsaid" }
    end })
    mote.ui.register_status(function(ctx) return { text = "another: " .. tostring(ctx.shown) } end)
end }"#;

fn helper() -> ShownAs {
    ShownAs {
        title: "helper".into(),
        detail: Some("gpt-5/high · a task with a long name".into()),
        token: Some(mote::terminal::SemanticToken::Warning),
        placeholder: Some("Ask the helper".into()),
    }
}

#[tokio::test]
async fn a_view_is_about_the_open_session_unless_it_says_otherwise() {
    let mut screen = Screen::new(Arc::new(plugin(VIEWS).await)).await;
    let open = screen.press("left").await;
    assert!(
        open.contains("when main\nwhen always\nwhen unsaid"),
        "{open}"
    );
    assert!(open.contains("another: false"), "{open}");

    screen.core.show(Some(helper()));
    let other = screen.press("left").await;
    assert!(
        !other.contains("when main") && !other.contains("when unsaid"),
        "{other}"
    );
    assert!(
        other.contains("when shown gpt-5/high") && other.contains("when always gpt-5/high"),
        "{other}"
    );
    assert!(other.contains("another: true"), "{other}");

    screen.core.show(None);
    assert_eq!(screen.press("left").await, open);
}

#[tokio::test]
async fn an_unknown_when_is_refused() {
    let source = VIEWS.replace("when = when,", "when = 'sometimes',");
    let loaded = plugin(&source).await;
    let problems = format!("{:?}", loaded.live_diagnostics());
    assert!(
        problems.contains("`when` is 'sometimes'; it can be main, shown, always"),
        "{problems}"
    );
}

#[tokio::test]
async fn another_session_has_a_bar_over_the_whole_width_and_a_composer_of_its_colour() {
    let mut screen = Screen::new(Arc::new(plugin("return { setup = function() end }").await)).await;
    for (width, wanted) in [
        (
            80,
            " helper · gpt-5/high · a task with a long name                   esc to go back ",
        ),
        (40, " helper · gpt-5/high · … esc to go back "),
        (20, " helper · gpt-5/hig…"),
    ] {
        screen.core = TerminalCore::new(width, 24);
        screen.core.show(Some(helper()));
        screen.bridge.refresh(&mut screen.core).await;
        let frame = screen.bridge.compose_live_frame(&screen.core);
        let bar = frame
            .iter()
            .find(|line| line.plain_text().contains("helper"));
        let bar = bar.expect("a bar");
        assert_eq!(bar.plain_text(), wanted);
        assert_eq!(bar.plain_text().chars().count(), usize::from(width));
        for span in &bar.spans {
            assert!(span.attributes.reverse, "{span:?}");
            assert_eq!(span.token.as_str(), "warning");
        }
        let composer = frame
            .iter()
            .find(|line| line.plain_text().contains("Ask the"));
        let composer = composer.expect("its placeholder");
        assert!(
            composer
                .spans
                .iter()
                .any(|span| span.token.as_str() == "warning"),
            "{composer:?}"
        );
    }
}
