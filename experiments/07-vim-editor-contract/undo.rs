use mote::extensions::host;
use mote::terminal::frontend::composer::{Composer, KeyStroke, RouteContext};

const EDITOR: &str = r#"return { setup = function()
    local insert = false
    mote.ui.register_editor(function(ctx)
        if not insert and ctx.key == "C" then
            insert = true
            return { ops = { { op = "delete_range", start = ctx.cursor, ["end"] = #ctx.draft } }, undo_group = "begin" }
        end
        if insert and ctx.key == "escape" then insert = false; return { undo_group = "end" } end
        if not insert and ctx.key == "u" then return { ops = { { op = "undo" } } } end
        return { handled = false }
    end)
end }"#;

#[tokio::test]
async fn one_insert_session_should_be_one_undo() {
    let loaded = host::load_with_home(None, vec![("vim".into(), EDITOR.into())], None).await.unwrap();
    let ctx = RouteContext::composer();
    for (label, middle) in [("typing only", None), ("with backspace", Some("backspace"))] {
        let mut c = Composer::new();
        c.load_draft("old text", 0);
        let mut keys = vec![KeyStroke::character('C'), KeyStroke::character('a'), KeyStroke::character('b')];
        if let Some(k) = middle { keys.push(KeyStroke::named(k, None)); }
        keys.extend([KeyStroke::character('c'), KeyStroke::named("escape", None), KeyStroke::character('u')]);
        for k in keys { c.route_key(&loaded, &k, &ctx).await; }
        println!("{label}: after one u -> {:?}", c.draft());
    }
}
