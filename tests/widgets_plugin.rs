//! The order of the views above the composer: the hook that chooses it, and
//! `mote.widgets`, which is built on it. Both through the real UI bridge.

use std::sync::Arc;
use std::time::Duration;

use mote::contracts::{
    ControlReply, LiveEvent, ModelError, PendingInput, PendingKind, RetryWait, Stop,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::TerminalCore;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::input::{PointerInput, PointerKind};
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::{Clock, InputEvent, ManualClock, SystemClock};

/// Three plugins with views. `me.list` can have the keys, counts how often it
/// was drawn, and shows nothing after `ctrl+e`.
const VIEWS: &str = r#"
local function plugin(name, setup) return { name = name, setup = setup } end
-- A helper has to be given the plugin's own `mote`.
local function rows(mote, id, lines)
    mote.ui.register_view({ id = id, area = "above-composer", render = function() return { lines = lines } end })
end
return {
    plugin("me.first", function() rows(mote, "one", { "first one" }) rows(mote, "two", { "first two" }) end),
    plugin("me.list", function()
        local drawn, empty = 0, false
        mote.ui.register_view({ id = "list", area = "above-composer", focusable = true, render = function(ctx)
            drawn = drawn + 1
            if empty then return nil end
            local state = ctx.focused and "keys" or "idle"
            return { lines = { "list " .. state .. " height " .. ctx.height, "list b", "list c" } }
        end })
        mote.ui.register_action("open", function() return { focus = "list" } end, { scope = "global", shortcut = "ctrl+t" })
        mote.ui.register_action("close", function() return { focus = "composer" } end, { view = "list", shortcut = "q" })
        mote.ui.register_action("empty", function() empty = true mote.ui.request_refresh("list") end,
            { scope = "global", shortcut = "ctrl+e" })
        mote.ui.register_action("count", function() return { draft = "drawn " .. drawn } end, { scope = "global", shortcut = "ctrl+y" })
    end),
    plugin("me.last", function() rows(mote, "last", { "last" }) end),
    EXTRA
}
"#;

struct Screen {
    loaded: Arc<Loaded>,
    core: TerminalCore,
    bridge: UiBridge,
}

impl Screen {
    async fn new(extra: &str) -> Screen {
        Screen::at(Arc::new(SystemClock), extra).await
    }

    /// With the time of `clock`.
    async fn at(clock: Arc<dyn Clock>, extra: &str) -> Screen {
        let dir = tempfile::tempdir().unwrap();
        let init = dir.path().join("init.lua");
        std::fs::write(&init, VIEWS.replace("EXTRA", extra)).unwrap();
        let specs = BundledSources::embedded_only().specs_for(&["bundled.theme.default-dark"]);
        let loaded = host::load_with_home(Some(&init), specs, None)
            .await
            .unwrap();
        let loaded = Arc::new(loaded);
        let mut core = TerminalCore::new(80, 24);
        let mut bridge = UiBridge::new();
        bridge.set_clock(clock);
        bridge.sync_host(Some(Arc::clone(&loaded)), &mut core);
        bridge.refresh(&mut core).await;
        Screen {
            loaded,
            core,
            bridge,
        }
    }

    /// With `mote.widgets` and these options.
    async fn with(opts: &str) -> Screen {
        let folder = env!("CARGO_MANIFEST_DIR");
        let plugin = format!("{{ 'mote.widgets', opts = {opts} }}");
        Screen::new(&format!("{{ dir = {folder:?}, plugins = {{ {plugin} }} }}")).await
    }

    /// With this body of the hook itself.
    async fn hook(body: &str) -> Screen {
        let setup = format!("mote.ui.register_layout(function(ctx) {body} end)");
        Screen::new(&format!("plugin('me.order', function() {setup} end)")).await
    }

    /// What the views show, joined, with `_` for a blank row.
    fn views(&self) -> String {
        let live = self.bridge.compose_live_frame(&self.core);
        let rows = live.iter().map(|line| line.plain_text());
        let rows = rows.take_while(|row| !row.contains("Write a message"));
        let rows = rows.map(|row| if row.is_empty() { "_".into() } else { row });
        let rows = rows.collect::<Vec<_>>().join("|");
        // The space above the composer is not theirs.
        rows.trim_end_matches("|_").trim_end_matches('_').into()
    }

    async fn press(&mut self, key: &str) -> String {
        let event = InputEvent::Key(KeyStroke::new(key));
        self.bridge.route_input(&mut self.core, &event).await;
        self.bridge.refresh(&mut self.core).await;
        // Once more, because a view that has gone gives the keys back.
        self.bridge.mark_dirty();
        self.bridge.refresh(&mut self.core).await;
        self.views()
    }
}

const LIST: &str = "list idle height 0|list b|list c";

#[tokio::test]
async fn the_hook_orders_hides_spaces_and_limits_views() {
    let plain = Screen::new("").await.views();
    assert_eq!(plain, format!("first one|first two|{LIST}|last"));
    assert_eq!(Screen::hook("return nil").await.views(), plain);
    assert_eq!(Screen::hook("return {}").await.views(), "");

    // One that is not there and one named twice are passed over.
    let own = Screen::hook(
        "return {
            { owner = 'me.last', id = 'last', gap = 2 },
            { owner = 'me.gone', id = 'gone' },
            { owner = 'me.list', id = 'list', gap = 1, max_rows = 2 },
            { owner = 'me.last', id = 'last' },
        }",
    )
    .await;
    assert_eq!(own.views(), "last|_|list idle height 2|list b");

    let told = Screen::hook(
        "local names = {}
        for i, view in ipairs(ctx.views) do names[i] = view.owner .. '/' .. view.id end
        assert(table.concat(names, ' ') == 'mote/retry mote/queue me.first/one me.first/two me.list/list me.last/last')
        assert(ctx.width == 80 and ctx.height == 24 and ctx.active == false)
        return { ctx.views[6] }",
    )
    .await;
    assert_eq!(told.views(), "last");
}

#[tokio::test]
async fn a_hook_that_fails_leaves_every_view_in_place() {
    for body in [
        "error('no')",
        "return 'last'",
        "return { { owner = 'me.last' } }",
        "return { { owner = 'me.last', id = 'last', max_rows = 0 } }",
        "return { { owner = 'me.last', id = 'last', gap = 9 } }",
    ] {
        let screen = Screen::hook(body).await;
        let views = screen.views();
        assert!(views.contains("first one|first two|list idle"), "{views}");
        let problems = format!("{:?}", screen.loaded.live_diagnostics());
        assert!(
            problems.contains("ui.layout callback"),
            "{body}: {problems}"
        );
    }
}

#[tokio::test]
async fn a_hidden_view_is_not_drawn_and_never_keeps_the_keys() {
    let hide = "local out = {}
        for _, view in ipairs(ctx.views) do
            if not view.focused then out[#out + 1] = view end
        end
        return out";
    let mut screen = Screen::hook(hide).await;
    // Hidden as soon as it has the keys, so it gives them back and is there again.
    let views = screen.press("ctrl+t").await;
    assert!(views.contains(LIST), "{views}");
    screen.press("x").await;
    assert_eq!(screen.core.composer().draft(), "x");

    let mut screen = Screen::with("{ views = { ['me.list'] = false } }").await;
    assert_eq!(screen.views(), "_|first one|first two|last");
    let views = screen.press("ctrl+y").await;
    assert!(!views.contains("list"), "{views}");
    assert_eq!(screen.core.composer().draft(), "drawn 0");
}

/// While it is hidden its refresh requests are lost, so an old drawing would
/// stay for good.
#[tokio::test]
async fn a_view_that_comes_back_is_drawn_again() {
    let mut screen = Screen::new(
        "plugin('me.count', function()
            local drawn = 0
            mote.ui.register_view({ id = 'count', area = 'above-composer', render = function()
                drawn = drawn + 1
                return { lines = { 'count ' .. drawn } }
            end })
            mote.ui.register_layout(function(ctx)
                return { ctx.views[5], not ctx.views[5].focused and ctx.views[7] or nil }
            end)
        end)",
    )
    .await;
    assert_eq!(screen.views(), format!("{LIST}|count 1"));
    assert!(!screen.press("ctrl+t").await.contains("count"));
    assert_eq!(screen.press("q").await, format!("{LIST}|count 2"));
}

#[tokio::test]
async fn widgets_places_plugins_and_single_views() {
    let default = Screen::with("nil").await.views();
    assert_eq!(default, format!("_|first one|first two|{LIST}|last"));

    let own = "{ order = { 'me.list', '*', { 'me.first/one', gap = 1 } } }";
    let views = Screen::with(own).await.views();
    assert_eq!(views, format!("_|{LIST}|first two|last|_|first one"));

    // A view named by itself is not also placed with its plugin.
    let own = "{ gap = 1, order = { 'me.first/two', 'me.first' }, views = { ['me.first'] = { gap = 0 } } }";
    assert_eq!(Screen::with(own).await.views(), "_|first two|first one");

    let own = "{ views = {
        ['me.first'] = { min_width = 81 }, ['me.last'] = { min_height = 25 }, ['me.list/list'] = { max_rows = 1 },
    } }";
    assert_eq!(Screen::with(own).await.views(), "_|list idle height 1");

    let own = "{ layout = function(default, ctx) return { default[#default], default[3] } end }";
    assert_eq!(Screen::with(own).await.views(), "_|last|first one");
}

#[tokio::test]
async fn a_view_keeps_its_keys_wherever_it_is_and_gets_its_room() {
    let own =
        "{ gap = 1, order = { 'me.last', 'me.list' }, views = { ['me.list'] = { max_rows = 1 } } }";
    let mut screen = Screen::with(own).await;
    assert_eq!(screen.views(), "_|last|_|list idle height 1");
    let open = "_|last|_|list keys height 0|list b|list c";
    assert_eq!(screen.press("ctrl+t").await, open);
    assert_eq!(screen.press("q").await, "_|last|_|list idle height 1");
    // A view that shows nothing has no gap either.
    assert_eq!(screen.press("ctrl+e").await, "_|last");
}

#[tokio::test]
async fn a_look_offers_an_order_and_the_user_has_the_last_word() {
    let look = "plugin('me.look', function()
        mote.extensions.export('ui.options', function(owner)
            if owner == 'mote.widgets' then return { order = { 'me.last', 'me.first' }, gap = 1 } end
        end)
    end)";
    let folder = env!("CARGO_MANIFEST_DIR");
    let with = |opts: &str| {
        let plugin = format!("{{ 'mote.widgets', opts = {opts} }}");
        format!("{look}, {{ dir = {folder:?}, plugins = {{ {plugin} }} }}")
    };
    let views = Screen::new(&with("nil")).await.views();
    assert_eq!(views, "_|last|_|first one|_|first two");
    let views = Screen::new(&with("{ order = { 'me.first' }, top = 0 }"))
        .await
        .views();
    assert_eq!(views, "first one|_|first two");
}

/// The dock of a plugin that is between the composer and the footer.
const BELOW: &str = "plugin('me.dock', function()
    local pressed = 'none'
    mote.ui.register_view({ id = 'dock', area = 'below-composer', focusable = true, render = function(ctx)
        local rows = {}
        for i = 1, 3 do rows[i] = { key = 'k' .. i, label = 'job ' .. i .. ' ' .. pressed } end
        return { type = 'column', action = 'press', rows = rows }
    end })
    mote.ui.register_action('press', function(arg) pressed = arg.target_id mote.ui.request_refresh('dock') end, { view = 'dock' })
    mote.ui.register_status(function() return { text = 'the footer' } end)
end)";

impl Screen {
    fn rows(&self) -> Vec<String> {
        let live = self.bridge.compose_live_frame(&self.core);
        live.iter().map(|line| line.plain_text()).collect()
    }
}

#[tokio::test]
async fn a_view_below_the_composer_is_above_the_footer_and_takes_clicks() {
    let mut screen = Screen::new(BELOW).await;
    assert_eq!(screen.views(), format!("first one|first two|{LIST}|last"));
    let rows = screen.rows();
    let at = |text: &str| rows.iter().position(|row| row.contains(text)).unwrap();
    assert!(at("Write a message") < at("job 1"), "{rows:?}");
    assert_eq!(at("job 3"), at("job 1") + 2);
    assert!(at("job 3") < at("the footer"), "{rows:?}");

    let row = at("job 2") as u16;
    screen.bridge.note_drawn(Some((0, 0, rows.len())));
    let press = InputEvent::Pointer(PointerInput {
        column: 1,
        row,
        kind: PointerKind::Down(crossterm::event::MouseButton::Left),
    });
    screen.bridge.route_input(&mut screen.core, &press).await;
    screen.bridge.refresh(&mut screen.core).await;
    let rows = screen.rows();
    assert!(rows.iter().any(|row| row.contains("job 1 k2")), "{rows:?}");
}

#[tokio::test]
async fn a_low_terminal_keeps_the_composer_and_the_footer() {
    let mut screen = Screen::new(BELOW).await;
    let size = InputEvent::Resize {
        width: 80,
        height: 6,
    };
    screen.core.on_input(size);
    screen.bridge.mark_dirty();
    screen.bridge.refresh(&mut screen.core).await;
    let rows = screen.rows().join("|");
    assert!(rows.contains("Write a message"), "{rows}");
    assert!(rows.contains("the footer"), "{rows}");
    assert!(!rows.contains("job 3"), "{rows}");
}

/// Blank rows it starts with itself count, so `mote.activity` is not further
/// down when it is the only one.
#[tokio::test]
async fn the_first_view_has_blank_rows_above_it() {
    let first = |name: &str| {
        format!(
            "return {{ {{ owner = 'me.gone', id = 'gone', top = 1 }}, {{ owner = '{name}', id = 'last', top = 1, gap = 3 }} }}"
        )
    };
    assert_eq!(Screen::hook(&first("me.last")).await.views(), "_|last");
    let blank = "plugin('me.blank', function() rows(mote, 'last', { '', 'own' }) end), plugin('me.order', function()
        mote.ui.register_layout(function() BODY end) end)";
    let screen = Screen::new(&blank.replace("BODY", &first("me.blank"))).await;
    assert_eq!(screen.views(), "_|own");

    // Below the composer there is no text to keep away from.
    let folder = env!("CARGO_MANIFEST_DIR");
    let with_dock = format!("{BELOW}, {{ dir = {folder:?}, plugins = {{ 'mote.widgets' }} }}");
    let rows = Screen::new(&with_dock).await.rows();
    let dock = rows.iter().position(|row| row.contains("job 1")).unwrap();
    let rows_alone = Screen::new(BELOW).await.rows();
    let alone = rows_alone.iter().position(|row| row.contains("job 1"));
    // The blank row is above the first view instead of under the last one.
    assert_eq!(Some(dock), alone, "{rows:?}");
}

/// One setting for the rows above and below the composer and the footer, up to
/// both edges of the terminal.
#[tokio::test]
async fn one_margin_is_for_every_plugin_and_can_be_zero() {
    let jobs = "plugin('me.jobs', function()
        mote.extensions.export('dock_rows', function()
            return { { id = 'a', label = ('x'):rep(200) } }
        end)
        mote.extensions.export('line_items', function() return { { id = 'edge', text = 'edge' } } end)
    end)";
    let folder = env!("CARGO_MANIFEST_DIR");
    for (widgets, dock, area, left, right) in [
        ("nil", "nil", "below-composer", 1, 0),
        ("0", "nil", "below-composer", 0, 0),
        ("0", "nil", "above-composer", 0, 0),
        ("2", "nil", "below-composer", 2, 2),
        ("{ left = 0, right = 3 }", "nil", "above-composer", 0, 3),
        ("{ right = 3 }", "nil", "below-composer", 1, 3),
        ("4", "{ left = 0 }", "below-composer", 0, 4),
    ] {
        let mut screen = Screen::new(&format!(
            "{jobs}, {{ dir = {folder:?}, plugins = {{
                {{ 'mote.widgets', opts = {{ margin = {widgets} }} }},
                {{ 'mote.dock', opts = {{ margin = {dock}, area = '{area}', marker = '' }} }},
                {{ 'mote.line', opts = {{ margin = {dock},
                    lines = {{ {{ left = {{ 'me.jobs' }}, right = {{ 'me.jobs' }} }} }} }} }},
            }} }}"
        ))
        .await;
        screen.press("down").await;
        let rows = screen.rows();
        let edges = |row: &String| {
            let start = row.chars().take_while(|cell| *cell == ' ').count();
            (start, 80 - row.trim_end().chars().count())
        };
        let job = rows.iter().find(|row| row.contains("xxx")).unwrap();
        assert_eq!(
            edges(job),
            (left, right),
            "{widgets} {dock} {area}: {rows:?}"
        );
        assert_eq!(
            edges(rows.last().unwrap()),
            (left, right),
            "the footer: {rows:?}"
        );
    }
}

/// A plugin of somebody else is restyled as Mote's own are, whichever loads
/// first, with none of them there. The user's own options win.
#[tokio::test]
async fn any_plugin_takes_options_and_margins_from_any_look() {
    let view = |given: &str| {
        format!(
            "plugin('you.clock', function()
                local restyle = require('bundled.look')
                mote.ui.register_view({{ id = 'clock', area = 'above-composer', render = function(ctx)
                    local opts = restyle.options(mote, 'you.clock', {{ mark = '*', words = {{ a = 'a', b = 'b' }} }}, {given})
                    return restyle.in_margin(mote, opts.margin, ctx, function(inner)
                        return {{ lines = {{ opts.mark .. opts.words.a .. opts.words.b .. inner.width }} }}
                    end)
                end }})
            end)"
        )
    };
    let look = "plugin('LOOK', function()
        mote.extensions.export('ui.options', function(owner)
            if owner == 'you.clock' then return { mark = '>', words = { a = 'A' } } end
        end)
        mote.extensions.export('ui.margin', function() return { margin = { left = 2, right = 5 } } end)
    end)";
    let user = "plugin('zz.user', function()
        mote.extensions.export('ui.margin', function() return { margin = { left = 4 }, priority = 1 } end)
    end)";
    let (before, after) = (
        look.replace("LOOK", "a.look"),
        look.replace("LOOK", "z.look"),
    );
    for (plugins, expected) in [
        (view("nil"), " *ab79"),
        (format!("{before}, {}", view("nil")), "  >Ab73"),
        (format!("{}, {after}", view("nil")), "  >Ab73"),
        (
            format!(
                "{before}, {}",
                view("{ words = { a = 'mine' }, margin = { right = 0 } }")
            ),
            "  >mineb78",
        ),
        // Each side is the first one set, by priority and not by name.
        (format!("{before}, {}, {user}", view("nil")), "    >Ab71"),
    ] {
        let screen = Screen::new(&plugins).await;
        let rows = screen.rows();
        let row = rows.iter().find(|row| row.contains("b7")).unwrap();
        assert_eq!(row.trim_end(), expected);
    }
}

/// An animation asks for its next frame while it draws this one. The wait
/// starts then, and not with the next frame.
#[tokio::test]
async fn a_view_that_asks_while_it_draws_is_drawn_again_in_time() {
    let clock = Arc::new(ManualClock::new());
    let mut screen = Screen::at(
        clock.clone(),
        "plugin('me.count', function()
            local drawn = 0
            mote.ui.register_view({ id = 'count', area = 'above-composer', render = function()
                drawn = drawn + 1
                mote.ui.request_refresh('count', 50)
                return { lines = { 'frame ' .. drawn } }
            end })
        end)",
    )
    .await;
    for frame in 1..=3 {
        assert!(screen.views().ends_with(&format!("frame {frame}")));
        let due = screen.bridge.next_timer().expect("a frame is due");
        let wait = due.saturating_duration_since(clock.now());
        assert_eq!(wait, Duration::from_millis(50));
        // The loop sleeps this long and redraws. Nothing else marks a change.
        clock.advance(wait - Duration::from_millis(1));
        assert!(!screen.bridge.refresh(&mut screen.core).await, "too early");
        clock.advance(Duration::from_millis(1));
        assert!(screen.bridge.refresh(&mut screen.core).await);
    }
}

/// Two that take the place of the composer: `one` until ctrl+o, then `two`.
const IN_PLACE: &str = r#"plugin("me.form", function()
    local open, picked = "one", ""
    mote.ui.register_view({ id = "one", area = "composer", data = { "composer" }, render = function(ctx)
        if open ~= "one" then return nil end
        local state = "height " .. ctx.height .. (ctx.data.composer.draft_empty and " empty" or " typed") .. picked
        local lines = { state, { text = "pick a", key = "a", action = "pick" }, "the end" }
        return { lines = lines, input = { after = 2, prompt = "name:", placeholder = "nobody" } }
    end })
    mote.ui.register_view({ id = "two", area = "composer", render = function()
        if open then return { lines = { "the other" } } end
    end })
    mote.ui.register_action("pick", function(ctx) picked = " " .. ctx.target_id mote.ui.request_refresh("one") end, { view = "one" })
    mote.ui.register_action("open", function()
        open = open == "one" and "two" or nil
        mote.ui.request_refresh("one") mote.ui.request_refresh("two")
    end, { scope = "global", shortcut = "ctrl+o" })
end)"#;

#[tokio::test]
async fn a_view_in_place_of_the_composer_takes_the_text_and_gives_the_draft_back() {
    let mut screen = Screen::new("").await;
    for input in [
        InputEvent::Paste("a draft".into()),
        InputEvent::Left,
        InputEvent::Left,
    ] {
        screen.core.on_input(input);
    }
    let with_form = Screen::new(IN_PLACE).await;
    screen
        .bridge
        .sync_host(Some(Arc::clone(&with_form.loaded)), &mut screen.core);
    screen.bridge.refresh(&mut screen.core).await;

    // It is alone in its place, and the draft is out of sight.
    let tail = |screen: &Screen| {
        let rows = screen.rows();
        let start = rows.iter().position(|row| row == "last").unwrap() + 1;
        rows[start..].join("|").trim_matches('|').to_string()
    };
    let shown = tail(&screen);
    assert!(
        shown.starts_with("height 2") && shown.contains("empty|pick a|name: ▏ nobody|the end"),
        "{shown}"
    );
    screen.core.on_input(InputEvent::Paste("Ada".into()));
    screen.bridge.refresh(&mut screen.core).await;
    let shown = tail(&screen);
    assert!(shown.contains("typed|pick a|name: Ada▏|the end"), "{shown}");

    // Clicks reach its rows, on both sides of the text field.
    let rows = screen.rows();
    screen.bridge.note_drawn(Some((0, 0, rows.len())));
    let press = InputEvent::Pointer(PointerInput {
        column: 1,
        row: rows.iter().position(|row| row == "pick a").unwrap() as u16,
        kind: PointerKind::Down(crossterm::event::MouseButton::Left),
    });
    screen.bridge.route_input(&mut screen.core, &press).await;
    screen.bridge.refresh(&mut screen.core).await;
    assert!(tail(&screen).contains("typed a|"), "{}", tail(&screen));

    // The next one waited, and has no text field.
    let open = InputEvent::Key(KeyStroke::new("ctrl+o"));
    screen.bridge.route_input(&mut screen.core, &open).await;
    screen.bridge.refresh(&mut screen.core).await;
    assert_eq!(tail(&screen), "the other");
    screen.bridge.route_input(&mut screen.core, &open).await;
    screen.bridge.refresh(&mut screen.core).await;
    assert!(tail(&screen).contains("a dra▏ft"), "{}", tail(&screen));
}

#[tokio::test]
async fn a_low_terminal_cuts_the_view_and_keeps_its_text_field() {
    let mut screen = Screen::new(&format!("{IN_PLACE},\n{BELOW}")).await;
    let size = InputEvent::Resize {
        width: 80,
        height: 5,
    };
    screen.core.on_input(size);
    screen.bridge.mark_dirty();
    screen.bridge.refresh(&mut screen.core).await;
    let rows = screen.rows().join("|");
    assert!(rows.contains("height 2 empty|pick a|name:"), "{rows}");
    assert!(!rows.contains("the end") && !rows.contains("job"), "{rows}");
    assert!(rows.contains("the footer"), "{rows}");
}

/// Mote's own rows among the views of plugins.
impl Screen {
    async fn queue(&mut self, texts: &[&str]) -> String {
        let waiting = |(id, text): (usize, &&str)| PendingInput {
            id: id as u64 + 1,
            kind: PendingKind::FollowUp,
            text: text.to_string(),
            held: false,
        };
        let waiting = texts.iter().enumerate().map(waiting).collect();
        self.core.on_pending_input(waiting);
        self.redraw().await
    }

    async fn redraw(&mut self) -> String {
        self.bridge.mark_dirty();
        self.bridge.refresh(&mut self.core).await;
        self.views()
    }

    /// Start a turn whose first request failed, and is sent again in a minute.
    async fn retry(&mut self) {
        self.core.on_control_reply(Ok(ControlReply::Started(1)));
        self.core.on_live(LiveEvent::Retrying {
            turn: 1,
            step: 1,
            attempt: 2,
            wait: Some(RetryWait {
                attempt: 2,
                max_attempts: 5,
                delay: std::time::Duration::from_secs(60),
                error: ModelError::new(Stop::Transient).with_provider("openai"),
            }),
        });
        self.redraw().await;
    }
}

const PLAIN: &str = "first one|first two|list idle height 0|list b|list c|last";

#[tokio::test]
async fn a_layout_moves_hides_and_limits_the_queue_like_any_view() {
    let queue = ["a", "b"];
    let mut plain = Screen::new("").await;
    assert_eq!(
        plain.queue(&queue).await,
        format!("_| ↳ 1. a| ↳ 2. b|{PLAIN}")
    );
    assert_eq!(plain.queue(&[]).await, PLAIN);

    for (own, expected) in [
        (
            "{ order = { 'me.last', 'mote/queue' } }",
            "_|last| ↳ 1. a| ↳ 2. b",
        ),
        (
            "{ order = { 'me.last', { 'mote', gap = 1, max_rows = 1 } } }",
            "_|last|_| ↳ 1. a",
        ),
        ("{ order = { 'me.last' } }", "_|last"),
        (
            "{ order = { 'me.last', '*' }, views = { ['me.first'] = false, ['me.list'] = false, ['mote/queue'] = false } }",
            "_|last",
        ),
    ] {
        assert_eq!(
            Screen::with(own).await.queue(&queue).await,
            expected,
            "{own}"
        );
    }
    // A plugin that calls itself so is not Mote.
    let mut other =
        Screen::new("plugin('mote', function() rows(mote, 'queue', { 'not the queue' }) end)")
            .await;
    let views = other.queue(&["a"]).await;
    assert_eq!(views, format!("_| ↳ 1. a|{PLAIN}"));
    let problems = format!("{:?}", other.loaded.live_diagnostics());
    assert!(problems.contains("'mote' is reserved"), "{problems}");
}

#[tokio::test]
async fn the_wait_before_a_retry_is_a_view_too() {
    let row = "openai request failed · retrying in 60s";
    let mut screen = Screen::with("{ order = { 'me.last', 'mote/retry' } }").await;
    screen.retry().await;
    let views = screen.views();
    assert!(
        views.starts_with("_|last| ") && views.contains(row),
        "{views}"
    );
    let mut screen = Screen::with("{ views = { ['mote/retry'] = false } }").await;
    screen.retry().await;
    assert!(!screen.views().contains("retrying"), "{}", screen.views());
}

/// The data goes to whoever asks for it, under any ID, and takes nothing away.
#[tokio::test]
async fn views_get_the_data_they_ask_for_whatever_they_are_called() {
    let mut screen = Screen::new(
        "plugin('me.data', function()
            local function show(id, data)
                mote.ui.register_view({ id = id, area = 'above-composer', data = data, render = function(ctx)
                    local names = {}
                    for name in pairs(ctx.data) do names[#names + 1] = name end
                    table.sort(names)
                    local queued = ctx.data.queue and #ctx.data.queue or 'none'
                    return { lines = { id .. ' ' .. table.concat(names, ',') .. ' ' .. queued } }
                end })
            end
            show('queue') show('spinner', { 'turn' }) show('messages', { 'queue', 'composer' }) show('count', { 'queue' })
            mote.ui.register_layout(function(ctx)
                local out = {}
                for _, view in ipairs(ctx.views) do
                    if view.owner == 'mote' or view.owner == 'me.data' then out[#out + 1] = view end
                end
                return out
            end)
        end)",
    )
    .await;
    assert_eq!(
        screen.queue(&["a"]).await,
        " ↳ 1. a|queue  none|spinner turn none|messages composer,queue 1|count queue 1"
    );

    let screen = Screen::new(
        "plugin('me.wrong', function()
            mote.ui.register_view({ id = 'x', data = { 'spinner' }, render = function() end })
        end)",
    )
    .await;
    let problems = format!("{:?}", screen.loaded.live_diagnostics());
    assert!(
        problems.contains("no data 'spinner'; there is turn, queue, composer"),
        "{problems}"
    );
}

/// A suggestion to hide a view is where the layout starts from. Many can make
/// it, the user has the last word, and it is gone with a setup that fails.
#[tokio::test]
async fn a_plugin_suggests_what_to_hide_and_the_layout_decides() {
    let hide = "plugin('me.a', function() mote.ui.register_hidden_view('mote/queue') end),
        plugin('me.b', function()
            mote.ui.register_hidden_view('mote/queue')
            mote.ui.register_hidden_view('me.list/list')
        end)";
    let folder = env!("CARGO_MANIFEST_DIR");
    let with = |opts: &str| {
        format!(
            "{hide}, {{ dir = {folder:?}, plugins = {{ {{ 'mote.widgets', opts = {opts} }} }} }}"
        )
    };
    let rest = "first one|first two|last";
    assert_eq!(Screen::new(hide).await.queue(&["a"]).await, rest);
    for (opts, expected) in [
        ("nil", format!("_|{rest}")),
        (
            "{ order = { 'mote/queue', '*' } }",
            format!("_| ↳ 1. a|{rest}"),
        ),
        (
            "{ views = { ['mote/queue'] = true } }",
            format!("_| ↳ 1. a|{rest}"),
        ),
        // Settings alone say how it looks if it is there.
        (
            "{ views = { ['mote/queue'] = { gap = 2 } } }",
            format!("_|{rest}"),
        ),
        ("{ order = { 'me.list' } }", format!("_|{LIST}")),
    ] {
        assert_eq!(
            Screen::new(&with(opts)).await.queue(&["a"]).await,
            expected,
            "{opts}"
        );
    }

    let failing =
        "plugin('me.a', function() mote.ui.register_hidden_view('mote/queue') error('no') end)";
    let views = Screen::new(failing).await.queue(&["a"]).await;
    assert_eq!(views, format!("_| ↳ 1. a|{PLAIN}"));
}

/// The suggestion of a look ends with the look.
#[tokio::test]
async fn a_look_hides_a_view_only_while_it_is_on() {
    let mut screen = Screen::new(
        "plugin('me.look', function()
            local function look() mote.ui.register_hidden_view('mote/queue') end
            mote.ui.set_look(look)
            mote.ui.register_action('off', function() mote.ui.set_look(nil) end, { scope = 'global', shortcut = 'ctrl+n' })
            mote.ui.register_action('on', function() mote.ui.set_look(look) end, { scope = 'global', shortcut = 'ctrl+b' })
        end)",
    )
    .await;
    assert_eq!(screen.queue(&["a"]).await, PLAIN);
    assert_eq!(screen.press("ctrl+n").await, format!("_| ↳ 1. a|{PLAIN}"));
    assert_eq!(screen.press("ctrl+b").await, PLAIN);
}

/// A view that fails says so in its own place, and only there: what it hid
/// stays hidden.
#[tokio::test]
async fn a_view_that_fails_shows_why_until_it_draws_again() {
    let mut screen = Screen::new(
        "plugin('me.queue', function()
            mote.ui.register_view({ id = 'messages', area = 'above-composer', data = { 'queue' }, render = function(ctx)
                if #ctx.data.queue == 2 then error('two is too many') end
                return { lines = { #ctx.data.queue .. ' waiting' } }
            end })
            mote.ui.register_hidden_view('mote/queue')
        end)",
    )
    .await;
    assert_eq!(screen.queue(&["a"]).await, format!("{PLAIN}|1 waiting"));
    for _ in 0..2 {
        let views = screen.queue(&["a", "b"]).await;
        let row = views.strip_prefix(&format!("{PLAIN}| me.queue/messages failed to draw: "));
        assert!(
            row.is_some_and(|row| row.contains("two is too many") && !row.contains('|')),
            "{views}"
        );
    }
    assert_eq!(screen.queue(&["a"]).await, format!("{PLAIN}|1 waiting"));
}

/// While a turn runs, the terminal looks at its views many times a second. One
/// is drawn only when what it asked for has changed.
#[tokio::test]
async fn a_running_turn_redraws_only_views_whose_data_changed() {
    let counted = |id: &str, data: &str| {
        format!(
            "do local drawn = 0
            mote.ui.register_view({{ id = '{id}', area = 'above-composer', data = {data}, render = function()
                drawn = drawn + 1
                return {{ lines = {{ '{id} ' .. drawn }} }}
            end }}) end "
        )
    };
    let mut screen = Screen::new(&format!(
        "plugin('me.count', function() {}{}{}{} mote.ui.register_hidden_view('mote/retry') end)",
        counted("plain", "nil"),
        counted("queue", "{ 'queue' }"),
        counted("turn", "{ 'turn' }"),
        "mote.ui.register_view({ id = 'spinner', area = 'above-composer', render = function()
            mote.ui.request_refresh('spinner', 1)
            return { lines = { 'spin' } }
        end })",
    ))
    .await;
    let drawn = |views: String| views.rsplit_once("|last|").unwrap().1.to_string();
    screen.retry().await;
    let before = drawn(screen.views());
    for _ in 0..5 {
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        assert_eq!(drawn(screen.redraw().await), before);
    }
    let after = drawn(screen.queue(&["a"]).await);
    assert_eq!(after, before.replace("queue 1", "queue 2"));
}
