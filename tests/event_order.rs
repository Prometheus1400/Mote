//! Plugins hear of a turn in the order in which it happens.

use crate::plugin_session::{Session, Store};
use crate::wait::within;
use serde_json::json;

/// A tool `probe` and a listener for each event write their names to `log`.
/// `turn_started` runs first when a turn starts.
fn plugin(turn_started: &str) -> String {
    r#"{ name = "test.order", setup = function()
        local function log(name)
            local file = assert(io.open(mote.session.directory() .. "/log", "a"))
            file:write(name, "\n")
            file:close()
        end
        -- Many listeners, so that delivery takes longer than a quick call.
        for _, name in ipairs({ "turn_started", "reply_accepted" }) do
            for _ = 1, 200 do mote.on(name, function() end) end
        end
        for _, name in ipairs({ "turn_started", "reply_accepted", "tool_result_accepted", "turn_ended" }) do
            mote.on(name, function()
                if name == "turn_started" then TURN_STARTED end
                log(name)
            end)
        end
        mote.tools.register({
            name = "probe", description = "probe", schema = { type = "object" },
            execute = function()
                log("probe")
                return "ok"
            end,
        })
    end },"#
        .replace("TURN_STARTED", turn_started)
}

async fn log_of_a_turn(turn_started: &str) -> Vec<String> {
    let entries = plugin(turn_started);
    let session = Session::open_on(Store::Sqlite, "", &entries, "", "", |_, it| it).await;
    within(session.call("probe", json!({}))).await;
    let log = std::fs::read_to_string(session.work().join("log")).unwrap();
    log.lines().map(str::to_string).collect()
}

#[tokio::test]
async fn a_call_runs_after_plugins_have_heard_of_it_and_its_result_comes_last() {
    assert_eq!(
        log_of_a_turn("").await,
        [
            "turn_started",
            "reply_accepted",
            "probe",
            "tool_result_accepted",
            "reply_accepted",
            "turn_ended"
        ]
    );
}

/// This listener waits for something that only the turn itself brings about.
#[tokio::test]
async fn a_listener_that_waits_does_not_hold_up_the_turn() {
    let wait = r#"
        mote.process.spawn({ command = "until grep -q tool_result_accepted log; do sleep 0.01; done" }):wait()
    "#;
    assert_eq!(
        log_of_a_turn(wait).await,
        [
            "probe",
            "tool_result_accepted",
            "turn_started",
            "reply_accepted",
            "reply_accepted",
            "turn_ended"
        ]
    );
}
