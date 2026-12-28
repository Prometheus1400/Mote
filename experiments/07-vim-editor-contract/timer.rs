//! Can the editor handler use `mote.ui.after` as the clock for a `jj` chord? No model calls.
use mote::extensions::host;
use mote::terminal::frontend::composer::{Composer, KeyStroke, RouteContext};

const EDITOR: &str = r#"return { setup = function()
    local pending = false
    mote.ui.register_editor(function(ctx)
        if ctx.key == "j" then
            pending = true
            mote.ui.after("chord", 250, function() pending = false end)
            return { handled = false }
        end
        if ctx.key == "p" then error("pending=" .. tostring(pending)) end
        return { handled = false }
    end)
end }"#;

#[tokio::test]
async fn probe() {
    let loaded = host::load_with_home(None, vec![("vim".into(), EDITOR.into())], None)
        .await
        .expect("load");
    let ctx = RouteContext::composer();
    let mut c = Composer::new();
    c.route_key(&loaded, &KeyStroke::character('j'), &ctx).await;
    let requests = loaded.take_after_requests();
    println!("5 draft={:?} queued={}", c.draft(), requests.len());
    c.route_key(&loaded, &KeyStroke::character('p'), &ctx).await;
    println!("5 before timer: {:?}", c.take_warnings());
    for request in &requests {
        loaded.run_after(request).await.expect("run");
    }
    c.route_key(&loaded, &KeyStroke::character('p'), &ctx).await;
    println!("5 after timer: {:?}", c.take_warnings());
}
