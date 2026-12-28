//! Throwaway probe of the current editor contract for a Vim plugin. No model calls.
use mote::commands::{CommandDefinition, CommandTarget};
use mote::extensions::host;
use mote::terminal::frontend::composer::{
    Composer, ComposerPresentation, KeyStroke, RouteContext,
};

const EDITOR: &str = r#"return { setup = function()
    mote.ui.register_editor(function(ctx)
        if ctx.key == "x" then
            return { ops = { { op = "delete_range", start = ctx.cursor, ["end"] = ctx.cursor + 1 } }, menu = "dismiss" }
        end
        if ctx.key == "s" then
            return { ops = { { op = "set_selection", anchor = 0, head = 2 } } }
        end
        if ctx.key == "j" then return { handled = false, key = "down" } end
        if ctx.key == "g" then
            local seen = {}
            for k in pairs(ctx) do seen[#seen + 1] = k end
            table.sort(seen)
            error(table.concat(seen, ",") .. " | io=" .. type(io) .. " os=" .. type(os)
                .. " utf8=" .. type(utf8) .. " popen=" .. type(io and io.popen))
        end
        return { handled = false }
    end)
end }"#;

#[tokio::test]
async fn probe() {
    let loaded = host::load_with_home(None, vec![("vim".into(), EDITOR.into())], None)
        .await
        .expect("load");
    let ctx = RouteContext::composer();
    let key = |c| KeyStroke::character(c);

    // 1. Does an edit that asks to dismiss the menu keep it closed?
    let defs = vec![CommandDefinition {
        name: "model".into(),
        description: "d".into(),
        target: CommandTarget::Frontend,
        owner: "t".into(),
        required_args: 0,
        completions: vec![],
        builtin: false,
    }];
    let mut c = Composer::new();
    c.load_draft("/modz", 4);
    let out = c.route_key(&loaded, &key('x'), &ctx).await;
    println!("1 outcome={out:?} draft={:?} open_after_edit={}", c.draft(), c.menu().is_open());
    c.refresh_suggestions_for(&loaded, Some(&defs)).await; // ui.rs does this when the draft changed
    println!("1 open_after_refresh={}", c.menu().is_open());

    // 2. Can a key be remapped to another by deferring?
    let mut c = Composer::new();
    c.load_draft("ab\ncd", 0);
    let out = c.route_key(&loaded, &key('j'), &ctx).await;
    println!("2 outcome={out:?} draft={:?} cursor={}", c.draft(), c.cursor());

    // 3. Where is the cursor drawn? Visual selection too.
    let mut p = ComposerPresentation::default();
    p.cursor = "█".into();
    let rows = |c: &Composer| -> Vec<String> {
        c.styled_frame(40, 6, &p).lines().iter().map(|l| l.plain_text()).collect()
    };
    for cur in [0, 1] {
        let mut c = Composer::new();
        c.load_draft("abc", cur);
        println!("3 cursor={cur} rows={:?}", rows(&c));
    }
    let mut c = Composer::new();
    c.load_draft("abc", 0);
    c.route_key(&loaded, &key('s'), &ctx).await;
    println!("3 select(0,2) rows={:?}", rows(&c));

    // 4. What the editor can see, and which std libs exist.
    let mut c = Composer::new();
    c.route_key(&loaded, &key('g'), &ctx).await;
    println!("4 {:?}", c.take_warnings());
}
