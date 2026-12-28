//! `mote.line`: the rows it draws, and what other plugins and looks give it.

use std::sync::Arc;

use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::views::parse_ui_lines;
use mote::terminal::{StyledLine, Token};
use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

/// A plugin with two items, and one that fails while the phase is `bad`.
const SOURCES: &str = r#"
local function plugin(name, items)
    return { name = name, setup = function() mote.extensions.export("line_items", items) end }
end
return {
    { dir = os.getenv("CARGO_MANIFEST_DIR"), plugins = { PLUGINS } },
    plugin("me.files", function(ctx)
        return {
            { id = "behind", text = "2 behind", token = "warning" },
            { id = "changed", spans = { { text = "+3", token = "success" }, { text = "\n-1", token = "error" } } },
        }
    end),
    plugin("me.weak", function(ctx)
        if ctx.phase == "bad" then error("no network", 0) end
        return {}
    end),
}
"#;

async fn load(plugins: &str) -> Arc<Loaded> {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(&init, SOURCES.replace("PLUGINS", plugins)).unwrap();
    let specs = BundledSources::embedded_only().specs_for(&["bundled.theme.default-dark"]);
    let loaded = host::load_with_home(Some(&init), specs, None)
        .await
        .unwrap();
    let problems = loaded.live_diagnostics();
    assert!(problems.is_empty(), "{problems:?}");
    Arc::new(loaded)
}

async fn with(opts: &str) -> Arc<Loaded> {
    load(&format!("{{ 'mote.line', opts = {opts} }}")).await
}

async fn draw(loaded: &Loaded, width: usize, fields: Value) -> Vec<StyledLine> {
    let mut ctx = json!({
        "surface": "status", "width": width, "height": 24, "theme": "default-dark",
        "now_ms": 5000, "active": false, "phase": "idle", "step": 0, "attempt": 1,
        "queued_count": 0, "cwd": "~/mote", "branch": "main", "provider": "openai",
        "model": "gpt-5", "effort": "medium", "effort_effective": "medium",
        "context_window": 200000, "context_used": 50000,
    });
    for (key, value) in fields.as_object().unwrap() {
        ctx[key] = value.clone();
    }
    let component = loaded.ui_component("status").unwrap();
    assert_eq!(component.owner(), Some("mote.line"));
    let value = loaded
        .invoke_ui_component(&component, vec![ctx], None)
        .await
        .unwrap();
    let rows = parse_ui_lines(&value).unwrap();
    for row in &rows {
        let text = row.plain_text();
        assert!(text.width() <= width, "{} columns: {text}", text.width());
    }
    rows
}

async fn text(loaded: &Loaded, width: usize, fields: Value) -> Vec<String> {
    let rows = draw(loaded, width, fields).await;
    rows.iter().map(StyledLine::plain_text).collect()
}

#[tokio::test]
async fn it_shows_facts_and_the_items_of_every_plugin() {
    let line = with("{}").await;
    let rows = draw(&line, 90, json!({})).await;
    let left = " ~/mote · on main · 2 behind · +3 -1";
    let right = "gpt-5 · medium · 25% context";
    let gap = " ".repeat(90 - left.width() - right.width());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].plain_text(), format!("{left}{gap}{right}"));
    let token = |text: &str| {
        let span = rows[0].spans.iter().find(|span| span.text == text);
        span.unwrap_or_else(|| panic!("{text}")).token.clone()
    };
    assert_eq!(token("2 behind"), Token::new("warning"));
    assert_eq!(token("+3"), Token::new("success"));

    // When it is too narrow, the longest items on the left are shortened first,
    // so a deep directory does not push out what comes after it.
    let deep = json!({ "cwd": "~/work/a-long-name/.worktrees/topic" });
    let narrow = text(&line, 80, deep).await;
    let left = " …ame/.worktrees/topic · on main · 2 behind · +3 -1 ";
    assert!(narrow[0].starts_with(left), "{narrow:?}");
    assert!(narrow[0].ends_with(right), "{narrow:?}");
    assert_eq!(narrow[0].width(), 80);
    assert_eq!(text(&line, 20, json!({})).await.len(), 1);

    // What is not known is left out, and nothing at all takes no row.
    let unknown = json!({ "branch": null, "effort": null, "context_used": null });
    let rows = text(&line, 90, unknown).await;
    assert!(rows[0].starts_with(" ~/mote · 2 behind"), "{rows:?}");
    assert!(rows[0].ends_with(" gpt-5 · 200k window"), "{rows:?}");
    let idle = "{ lines = { { left = { 'queued', 'phase', 'elapsed', 'me.weak' } } } }";
    let idle = with(idle).await;
    assert!(draw(&idle, 90, json!({})).await.is_empty());
}

#[tokio::test]
async fn the_context_warns_as_it_fills_and_says_why_it_is_not_known() {
    let line = with("{ lines = { { left = { 'context' } } } }").await;
    let full = |used: u64| json!({ "context_used": used });
    let unknown = |why: &str| json!({ "context_used": null, "context_unknown": why });
    for (fields, text, token) in [
        (full(158_000), "79% context", "text.muted"),
        (full(160_000), "80% context", "warning"),
        (full(180_000), "90% context · /compact", "error"),
        (unknown("compacted"), "context compacted", "text.muted"),
        (unknown("uncounted"), "context unknown", "text.muted"),
    ] {
        let rows = draw(&line, 60, fields).await;
        assert_eq!(rows[0].plain_text().trim(), text);
        assert_eq!(rows[0].spans.last().unwrap().token, Token::new(token));
    }
}

#[tokio::test]
async fn rows_items_and_their_settings_can_be_chosen() {
    let rows_of_my_own = "{
        margin = 0,
        separator = ' | ',
        lines = {
            { left = { 'me.files/changed', function(ctx) return ctx.model .. '!' end } },
            { left = { 'queued' } },
            {
                left = { { '*', label = 'files ' } },
                right = { { 'provider', min_width = 60 }, 'elapsed' },
                separator = ' ',
            },
        },
        items = { ['me.files'] = { token = 'accent' } },
    }";
    let line = with(rows_of_my_own).await;
    let turn = json!({ "active": true, "now_ms": 1000 });
    let rows = draw(&line, 60, turn).await;
    assert_eq!(rows.len(), 2, "the row without items takes no space");
    assert_eq!(rows[0].plain_text(), "+3 -1 | gpt-5!");
    let changed = rows[0]
        .spans
        .iter()
        .find(|span| span.text.starts_with("+3"));
    assert_eq!(changed.unwrap().token, Token::new("accent"));
    let last = rows[1].plain_text();
    assert!(last.starts_with("files 2 behind "), "{last}");
    assert!(last.ends_with(" openai 0s"), "{last}");

    let later = json!({ "active": true, "now_ms": 66000, "queued_count": 2 });
    let rows = text(&line, 59, later).await;
    assert_eq!(rows[1], "2 queued");
    assert!(rows[2].ends_with(" 1m 05s"), "{rows:?}");
    assert!(!rows[2].contains("openai"), "{rows:?}");

    let own_items = "{ items = {
        context = false,
        ['me.files/behind'] = false,
        model = { render = function(default, ctx) return default.spans[1].text:upper() end },
    } }";
    let line = with(own_items).await;
    let rows = text(&line, 90, json!({})).await;
    assert!(
        rows[0].starts_with(" ~/mote · on main · +3 -1  "),
        "{rows:?}"
    );
    assert!(rows[0].ends_with(" GPT-5 · medium"), "{rows:?}");

    let own = "{ render = function(default, ctx) return 'own ' .. #default.lines end }";
    let line = with(own).await;
    assert_eq!(text(&line, 90, json!({})).await, ["own 1"]);
}

#[tokio::test]
async fn an_item_that_fails_is_named_and_the_rest_stays() {
    let failing = "{ lines = { { left = { 'model', '*', function() error('oops', 0) end } } } }";
    let line = with(failing).await;
    let rows = text(&line, 90, json!({ "phase": "bad" })).await;
    let expected = [
        " gpt-5 · 2 behind · +3 -1",
        " me.weak: no network",
        " mote.line: oops",
    ];
    assert_eq!(rows, expected);
}

#[tokio::test]
async fn a_look_sets_the_footer_and_the_user_has_the_last_word() {
    for look in ["codex", "claude-code"] {
        let presets = format!("{{ 'mote.ui.presets', opts = {{ preset = '{look}' }} }}");
        let line = load(&format!("'mote.line', {presets}")).await;
        let rows = text(&line, 90, json!({})).await;
        let expected = "gpt-5 medium · ~/mote · 75% context left · 2 behind · +3 -1";
        assert_eq!(rows, [expected], "{look}");
        let opts = "{ separator = ' / ', items = { cwd = false, ['me.files'] = false } }";
        let line = load(&format!("{{ 'mote.line', opts = {opts} }}, {presets}")).await;
        let rows = text(&line, 90, json!({})).await;
        assert_eq!(rows, ["gpt-5 medium / 75% context left"], "{look}");
    }
}
