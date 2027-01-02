//! The cost of drawing tool calls again, for a tool that describes them and for
//! one that does not.

use std::sync::Arc;

use mote::contracts::{Call, CallActivity, CallState, Entry, Outcome, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::views::ToolGroupTracker;
use serde_json::{Value, json};

const LOOKS: [&str; 3] = ["native", "codex", "claude-code"];

async fn look(name: &str) -> Arc<Loaded> {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    let preset = match name {
        "native" => String::new(),
        name => format!(", 'mote.tools', {{ 'mote.ui.presets', opts = {{ preset = '{name}' }} }}"),
    };
    let source = format!(
        "return {{ {{ dir = {:?}, plugins = {{ 'mote.processes'{preset} }} }} }}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::write(&init, source).unwrap();
    let specs = BundledSources::embedded_only().specs_for(&["bundled.theme.default-dark"]);
    let loaded = host::load_with_home(Some(&init), specs, None)
        .await
        .unwrap();
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );
    Arc::new(loaded)
}

struct BenchCall<'a> {
    name: &'a str,
    args: Value,
    result: Option<(Status, &'a str)>,
}

/// The number of rows of one group.
async fn draw(loaded: &Loaded, width: usize, calls: &[BenchCall<'_>]) -> usize {
    let mut tracker = ToolGroupTracker::new(width);
    let mut made = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        let id = format!("c{index}");
        tracker.on_call(CallActivity {
            id: id.clone(),
            name: call.name.to_string(),
            parent: None,
            state: CallState::Accepted,
            preview: None,
        });
        made.push(Call {
            id,
            name: call.name.to_string(),
            args: call.args.to_string(),
        });
    }
    tracker.feed_record(&Record {
        pos: 1,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: String::new(),
            calls: made,
            usage: None,
            metadata: None,
        }),
    });
    for (index, call) in calls.iter().enumerate() {
        if let Some((status, output)) = &call.result {
            tracker.feed_record(&Record {
                pos: index as u64 + 2,
                entry: Entry::Tool(Outcome::new(format!("c{index}"), status.clone(), *output)),
            });
        }
    }
    tracker.drain_live_rows_styled(loaded).await.len()
}
/// How long one redraw of a group takes, in the native look and in each preset.
/// Prints; run with `--ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn cost_of_a_redraw() {
    for name in LOOKS {
        let loaded = look(name).await;
        let long = "x".repeat(100) + "\n";
        let output = format!(
            "Process web (p1): running, pid 7.\nOutput:\n{}",
            long.repeat(150)
        );
        let args = json!({"action": "start", "name": "web", "command": "npm run dev"});
        for tool in ["process", "unknown"] {
            let calls: Vec<_> = (0..10)
                .map(|_| BenchCall {
                    name: tool,
                    args: args.clone(),
                    result: Some((Status::Succeeded, output.as_str())),
                })
                .collect();
            let mut times = Vec::new();
            for _ in 0..50 {
                let started = std::time::Instant::now();
                assert!(draw(&loaded, 100, &calls).await > 0);
                times.push(started.elapsed());
            }
            crate::measure::times(&format!("redraw of 10 calls: {name}, {tool}"), &times);
        }
    }
}
