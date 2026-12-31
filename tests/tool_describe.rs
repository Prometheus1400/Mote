//! `display.describe`: a tool says what one call does, and every look draws
//! it. Checked with throwaway plugins, through the live tool group.

use std::sync::Arc;

use mote::contracts::{Call, CallActivity, CallState, Entry, Outcome, Record, Reply, Status};
use mote::extensions::host::{self, Loaded};
use mote::runtime::{CallbackKind, InvokeRequest};
use mote::terminal::frontend::views::ToolGroupTracker;

const DEPLOY: &str = r#"mote.tools.register({ name = "deploy", handler = function() end, display = {
    label = "ship",
    describe = function(call)
        if call.args.plain then return nil end
        if call.args.boom then error("no idea") end
        if call.args.odd then return { colour = "red" } end
        return {
            verb = call.status == "running" and "Deploying" or call.status == "error" and "Could not deploy" or "Deployed",
            subject = call.args.app,
            detail = call.output and #call.output .. " bytes" or "soon",
            body = call.args.body,
        }
    end,
} })
"#;

/// Prints everything a look gets for a call.
const PRINT: &str = r#"mote.ui.register_tool_group(function(ctx)
    local rows = {}
    for _, call in ipairs(ctx.calls) do
        rows[#rows + 1] = table.concat({ call.label, call.verb, call.argument, call.arguments, call.output }, "|")
    end
    return rows
end)
"#;

async fn plugin(setup: &str) -> Arc<Loaded> {
    let source = format!("return {{ setup = function() {setup} end }}");
    let loaded = host::load(None, vec![("demo".to_string(), source)])
        .await
        .unwrap();
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );
    Arc::new(loaded)
}

fn tracker(args: &str, result: Option<(Status, &str)>, expanded: bool) -> ToolGroupTracker {
    let mut tracker = ToolGroupTracker::new(100);
    tracker.set_expanded(expanded);
    tracker.on_call(CallActivity {
        id: "c1".into(),
        name: "deploy".into(),
        parent: None,
        state: CallState::Accepted,
        preview: None,
        outcome: None,
    });
    tracker.feed_record(&Record {
        pos: 1,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: String::new(),
            calls: vec![Call {
                id: "c1".into(),
                name: "deploy".into(),
                args: args.into(),
            }],
            usage: None,
            metadata: None,
        }),
    });
    if let Some((status, output)) = result {
        tracker.feed_record(&Record {
            pos: 2,
            entry: Entry::Tool(Outcome::new("c1", status, output)),
        });
    }
    tracker
}

async fn rows(tracker: &mut ToolGroupTracker, loaded: &Loaded) -> Vec<String> {
    let rows = tracker.drain_live_rows_styled(loaded).await;
    rows.iter()
        .map(|row| row.plain_text().trim_end().to_string())
        .collect()
}

async fn draw(
    loaded: &Loaded,
    args: &str,
    result: Option<(Status, &str)>,
    expanded: bool,
) -> Vec<String> {
    rows(&mut tracker(args, result, expanded), loaded).await
}

#[tokio::test]
async fn a_look_gets_the_tools_words() {
    let loaded = plugin(&format!("{DEPLOY}{PRINT}")).await;
    let app = r#"{"app":"shop"}"#;
    assert_eq!(
        draw(&loaded, app, None, false).await,
        ["ship|Deploying|shop|soon|"]
    );
    assert_eq!(
        draw(&loaded, app, Some((Status::Succeeded, "fine")), false).await,
        ["ship|Deployed|shop|4 bytes|fine"]
    );
    for status in [Status::Failed, Status::Rejected] {
        let shown = draw(&loaded, app, Some((status, "bad")), false).await;
        assert_eq!(shown, ["ship|Could not deploy|shop|3 bytes|bad"]);
    }
    // The state of a cancelled call says more than the tool can.
    assert_eq!(
        draw(&loaded, app, Some((Status::Cancelled, "")), false).await,
        ["ship||shop|0 bytes|"]
    );
}

#[tokio::test]
async fn nil_and_unfinished_arguments_leave_the_call_to_the_other_hints() {
    let loaded = plugin(&format!("{DEPLOY}{PRINT}")).await;
    assert_eq!(
        draw(&loaded, r#"{"app":"shop","plain":true}"#, None, false).await,
        [r#"ship|||app="shop" plain=true|"#]
    );
    draw(&loaded, r#"{"app":"sh"#, None, false).await;
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );
}

#[tokio::test]
async fn a_shorter_body_shows_only_while_collapsed() {
    let loaded = plugin(DEPLOY).await;
    let done = || Some((Status::Succeeded, "one\ntwo"));
    let short = r#"{"app":"shop","body":"brief"}"#;
    let none = r#"{"app":"shop","body":false}"#;
    let header = " • deployed shop · 7 bytes";
    assert_eq!(
        draw(&loaded, short, done(), false).await,
        [header, "   brief"]
    );
    assert_eq!(draw(&loaded, none, done(), false).await, [header]);
    for args in [short, none] {
        let shown = draw(&loaded, args, done(), true).await;
        assert_eq!(shown, [header, "   one", "   two"]);
    }
}

#[tokio::test]
async fn a_broken_describe_is_reported_once_and_the_call_still_shows() {
    for (args, problem) in [
        (r#"{"app":"shop","boom":true}"#, "no idea"),
        (r#"{"app":"shop","odd":true}"#, "unknown field colour"),
    ] {
        let loaded = plugin(DEPLOY).await;
        let mut tracker = tracker(args, Some((Status::Succeeded, "fine")), false);
        for _ in 0..5 {
            tracker.set_expanded(false);
            let shown = rows(&mut tracker, &loaded).await;
            assert!(shown[0].starts_with(r#" • ship app="shop""#), "{shown:?}");
        }
        draw(&loaded, args, Some((Status::Succeeded, "fine")), false).await;
        let problems = loaded.live_diagnostics();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].owner.as_deref(), Some("demo"));
        let text = &problems[0].message;
        assert!(
            text.contains("display.describe of tool deploy") && text.contains(problem),
            "{text}"
        );
    }
}

#[tokio::test]
async fn describe_must_be_a_function() {
    let source = r#"return { setup = function()
        mote.ui.register_tool_display("deploy", { describe = "Deployed" })
    end }"#;
    let loaded = host::load(None, vec![("demo".to_string(), source.to_string())])
        .await
        .unwrap();
    let problems = format!("{:?}", loaded.live_diagnostics());
    assert!(
        problems.contains("display.describe must be a function"),
        "{problems}"
    );
}

#[tokio::test]
async fn a_hint_or_a_look_can_say_it_differently() {
    let own = r#"mote.ui.register_tool_display("deploy", { describe = function(call)
        return { verb = "Sent", subject = call.args.app:upper() }
    end })
"#;
    let loaded = plugin(&format!("{DEPLOY}{own}")).await;
    let app = r#"{"app":"shop"}"#;
    assert_eq!(draw(&loaded, app, None, false).await, [" · sent SHOP"]);

    // Taking the look away brings the tool's own words back.
    let switch = format!(
        "{DEPLOY} mote.extensions.export('look', function(on) mote.ui.set_look(on and function() {own} end or nil) end)"
    );
    let loaded = plugin(&switch).await;
    let deploying = " · deploying shop · soon";
    assert_eq!(draw(&loaded, app, None, false).await, [deploying]);
    for (on, expected) in [(true, " · sent SHOP"), (false, deploying)] {
        let switch = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "demo",
            "look",
            CallbackKind::Export,
            vec![on.into()],
        );
        loaded.host.invoke(switch).await.unwrap();
        assert_eq!(draw(&loaded, app, None, false).await, [expected]);
    }
}

#[tokio::test]
async fn a_look_that_does_not_know_verbs_still_shows_the_call() {
    let loaded = plugin(&format!(
        r#"{DEPLOY} mote.ui.register_tools(function(ctx)
            return {{ {{ text = ctx.name .. ": " .. ctx.argument .. ", " .. ctx.summary }} }}
        end)"#
    ))
    .await;
    let shown = draw(&loaded, r#"{"app":"shop"}"#, None, false).await;
    assert_eq!(shown, ["deploy: shop, soon"]);
}
