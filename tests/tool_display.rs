//! Offline checks for tool display hints: `mote.tools.register{display=...}`
//! and `mote.ui.register_tool_display(name, display)`. A test plugin's own
//! `tool_group` hook echoes the context each call receives, so the rows
//! show exactly what the host passed. No provider or network is involved.

use std::sync::Arc;

use serde_json::{Value, json};
use tempfile::TempDir;

use mote::contracts::{Call, CallActivity, CallState, Entry, Outcome, Pos, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::views::ToolGroupTracker;

const THEMES: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

/// Loads one plugin file through an init.lua that lists it, the way a user
/// would. The temp dir is returned so the files outlive the load.
async fn load_plugin(plugin: &str) -> (Arc<Loaded>, TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("display.lua"), plugin).expect("write plugin");
    let init = dir.path().join("init.lua");
    std::fs::write(&init, "return { \"./display.lua\" }\n").expect("write init.lua");
    let specs = BundledSources::embedded_only().specs_for(&THEMES);
    let loaded = host::load_with_home(Some(&init), specs, None)
        .await
        .expect("display fixture load");
    (Arc::new(loaded), dir)
}

/// The plugin registers its tools and display hints from `setup_body`, then
/// a `tool_group` hook that prints `name|label|kind|argument|arguments` for
/// every call. `problems` collects messages from pcall-wrapped registrations.
fn plugin(setup_body: &str) -> String {
    format!(
        r#"return {{ setup = function()
    local problems = {{}}
{setup_body}
    mote.ui.register_tool_group(function(ctx)
        local rows = {{}}
        for _, call in ipairs(ctx.calls) do
            rows[#rows + 1] = table.concat({{ call.name, call.label, call.kind, call.argument, call.arguments }}, "|")
        end
        for _, problem in ipairs(problems) do rows[#rows + 1] = "problem: " .. problem end
        return rows
    end)
end }}"#
    )
}

fn call(id: &str, name: &str, args: &Value) -> Call {
    Call {
        id: id.into(),
        name: name.into(),
        args: args.to_string(),
    }
}

fn activity(id: &str, name: &str) -> CallActivity {
    CallActivity {
        id: id.into(),
        name: name.into(),
        parent: None,
        state: CallState::Accepted,
        preview: None,
    }
}

fn assistant(calls: Vec<Call>) -> Record {
    Record {
        pos: 1,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: String::new(),
            calls,
            usage: None,
            metadata: None,
        }),
    }
}

/// Rows of one tool group holding `calls`, each answered with a success.
async fn group_rows(loaded: &Loaded, calls: Vec<Call>) -> Vec<String> {
    let mut tracker = ToolGroupTracker::new(120);
    for item in &calls {
        tracker.on_call(activity(&item.id, &item.name));
    }
    assert!(tracker.feed_record(&assistant(calls.clone())));
    for (index, item) in calls.iter().enumerate() {
        let outcome = Outcome::new(&item.id, Status::Succeeded, "ok");
        let record = Record {
            pos: (index + 2) as Pos,
            entry: Entry::Tool(outcome),
        };
        assert!(tracker.feed_record(&record));
    }
    tracker
        .drain_live_rows_styled(loaded)
        .await
        .iter()
        .map(|line| line.plain_text())
        .collect()
}

#[tokio::test]
async fn label_and_kind_hints_reach_the_group_context() {
    let (loaded, _dir) = load_plugin(&plugin(
        r#"
    mote.tools.register("lookup", function() return "ok" end)
    mote.tools.register("peek", function() return "ok" end)
    mote.ui.register_tool_display("lookup", { label = "Lookup" })
    mote.ui.register_tool_display("peek", { label = "Peek", kind = "read" })
"#,
    ))
    .await;
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );

    let rows = group_rows(
        &loaded,
        vec![
            call(
                "c1",
                "lookup",
                &json!({"path": "ignored", "query": "rust", "limit": 3}),
            ),
            call("c2", "peek", &json!({"path": "src/lib.rs"})),
        ],
    )
    .await;
    assert_eq!(
        rows,
        vec![
            r#"lookup|Lookup|generic||path="ignored" query="rust" limit=3"#.to_string(),
            "peek|Peek|read|src/lib.rs|".to_string(),
        ]
    );
}

#[tokio::test]
async fn every_closed_display_kind_maps_to_its_presentation_kind() {
    let (loaded, _dir) = load_plugin(&plugin(
        r#"
    for _, name in ipairs({ "inspect", "change", "create", "run", "execute" }) do
        mote.tools.register(name, function() return "ok" end)
    end
    mote.ui.register_tool_display("inspect", { kind = "read" })
    mote.ui.register_tool_display("change", { kind = "edit" })
    mote.ui.register_tool_display("create", { kind = "write" })
    mote.ui.register_tool_display("run", { kind = "shell" })
    mote.ui.register_tool_display("execute", { kind = "codemode" })
"#,
    ))
    .await;
    let rows = group_rows(
        &loaded,
        vec![
            call("c1", "inspect", &json!({ "path": "a.rs" })),
            call(
                "c2",
                "change",
                &json!({ "path": "a.rs", "old": "a", "new": "b" }),
            ),
            call("c3", "create", &json!({ "path": "b.rs", "content": "b" })),
            call("c4", "run", &json!({ "command": "ls" })),
            call("c5", "execute", &json!({ "code": "return 1" })),
        ],
    )
    .await;
    assert_eq!(
        rows,
        vec![
            "inspect|inspect|read|a.rs|".to_string(),
            "change|change|edit|a.rs|".to_string(),
            "create|create|write|b.rs|".to_string(),
            "run|run|shell|ls|".to_string(),
            "execute|execute|codemode||".to_string(),
        ]
    );
}

#[tokio::test]
async fn kind_hint_falls_back_to_generic_when_arguments_do_not_fit() {
    let (loaded, _dir) = load_plugin(&plugin(
        r#"
    mote.tools.register("peek", function() return "ok" end)
    mote.ui.register_tool_display("peek", { kind = "read" })
"#,
    ))
    .await;
    // A read needs a path; without one the call stays generic and shows what
    // it was given.
    let rows = group_rows(&loaded, vec![call("c1", "peek", &json!({"query": "x"}))]).await;
    assert_eq!(rows, vec![r#"peek|peek|generic||query="x""#.to_string()]);
}

#[tokio::test]
async fn register_tool_display_overrides_the_tools_own_hint() {
    let (loaded, _dir) = load_plugin(&plugin(
        r#"
    mote.tools.register({
        name = "lookup",
        handler = function() return "ok" end,
        display = { label = "Old", kind = "read" },
    })
    mote.ui.register_tool_display("lookup", { label = "New" })
"#,
    ))
    .await;
    let rows = group_rows(
        &loaded,
        vec![call("c1", "lookup", &json!({"query": "rust"}))],
    )
    .await;
    // The explicit hint replaces the tool's own hint as a whole.
    assert_eq!(
        rows,
        vec![r#"lookup|New|generic||query="rust""#.to_string()]
    );
}

#[tokio::test]
async fn invalid_display_hints_report_an_error_naming_the_field() {
    let (loaded, _dir) = load_plugin(&plugin(
        r#"
    local bad = {
        { "lookup", { colour = "red" } },
        { "lookup", { argument = "query" } },
        { "lookup", { kind = "bogus" } },
        { "lookup", { label = "   " } },
        { "lookup", "not a table" },
    }
    for _, case in ipairs(bad) do
        local ok, err = pcall(mote.ui.register_tool_display, case[1], case[2])
        if not ok then problems[#problems + 1] = tostring(err) end
    end
"#,
    ))
    .await;
    let component = loaded
        .ui_component(host::UiSurface::ToolGroup)
        .expect("plugin tool_group hook");
    let value = loaded
        .invoke_ui_component(
            &component,
            vec![json!({
                "width": 120,
                "preceded_by_prose": false,
                "expanded": false,
                "calls": [],
            })],
            None,
        )
        .await
        .expect("tool_group render");
    let text = value.to_string();
    for field in [
        "display.colour",
        "display.argument",
        "display.kind must be one of",
        "display.label must be a non-empty string",
        "display must be a table",
    ] {
        assert!(text.contains(field), "no error naming {field:?}: {text}");
    }
}

/// A call that stands alone gets the same facts as one in a group.
#[tokio::test]
async fn one_call_has_the_same_facts_alone_and_in_a_group() {
    let load = async |hook: &str| {
        load_plugin(&format!(
            r#"return {{ setup = function()
    for _, name in ipairs({{ "peek", "wrong" }}) do mote.tools.register(name, function() return "ok" end) end
    mote.ui.register_tool_display("peek", {{ label = "Peek", kind = "read" }})
    mote.ui.register_tool_display("wrong", {{ kind = "shell" }})
    local function facts(call)
        return table.concat({{ call.name, call.label, call.kind, call.server, call.argument, call.arguments, call.status }}, "|")
    end
    {hook}
end }}"#
        ))
        .await
    };
    let (alone, _dir) = load("mote.ui.register_tools(facts)").await;
    let grouped = "mote.ui.register_tool_group(function(ctx) return { facts(ctx.calls[1]) } end)";
    let (grouped, _dir2) = load(grouped).await;
    for (name, args, wanted) in [
        (
            "peek",
            json!({ "path": "a.rs" }),
            "peek|Peek|read||a.rs||success",
        ),
        // The hint does not fit the arguments.
        (
            "wrong",
            json!({ "query": "x" }),
            r#"wrong|wrong|generic|||query="x"|success"#,
        ),
        (
            "docs__find",
            json!({ "query": "x" }),
            r#"docs__find|find|mcp|docs||query="x"|success"#,
        ),
        (
            "shell",
            json!({ "command": "ls" }),
            "shell|shell|shell||ls||success",
        ),
    ] {
        let made = || vec![call("c1", name, &args)];
        let one = group_rows(&alone, made()).await;
        assert!(one.contains(&wanted.to_string()), "{name}: {one:?}");
        assert_eq!(group_rows(&grouped, made()).await, [wanted]);
    }
}
