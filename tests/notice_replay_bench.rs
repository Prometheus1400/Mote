//! Time of one replay with 512 saved notices, which is what a resize, Ctrl+O or
//! a theme change redraws: the native look, a trivial notifier and a preset's.
//! Method and results are recorded in decision 0089.

use std::sync::Arc;

use mote::terminal::{SessionPort as _, TerminalCore};
use serde_json::json;

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;

const NOTICES: usize = 512;
const RUNS: usize = 21;

#[tokio::test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
async fn notice_replay_cost() {
    let trivial =
        "mote.register_ui_notice(function(notice) return { lines = { notice.text } } end)";
    let codex = "'mote.tools', { 'mote.ui.presets', opts = { preset = 'codex' } }";
    for (name, before, plugins) in [
        ("native", "", ""),
        ("trivial notifier", trivial, ""),
        ("codex notifier", "", codex),
    ] {
        let session = Session::open_with(before, plugins, |_, headless| headless).await;
        let hl = &session.headless;
        for i in 0..NOTICES {
            let text = format!("saved notice number {i}: the effort level is now high");
            hl.save_notice(json!({ "text": text, "level": "info", "owner": "bench" }))
                .await
                .unwrap();
        }
        hl.resume("s1").await.unwrap();
        let attached = hl.attach().await.unwrap();
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached_replaying(attached.snapshot);
        let mut millis = Vec::new();
        for _ in 0..RUNS {
            let replay = core.prepare_replay(Arc::clone(hl), hl.ui_host());
            let replay = replay.await.unwrap();
            millis.push(replay.stats.elapsed_nanos as f64 / 1e6);
            let shown = replay
                .rows
                .iter()
                .filter(|row| row.plain_text().contains("saved notice number"));
            assert_eq!(shown.count(), NOTICES, "{name}");
        }
        millis.sort_by(f64::total_cmp);
        eprintln!(
            "{name}: median {:.2} ms, min {:.2} ms, max {:.2} ms over {RUNS} runs",
            millis[RUNS / 2],
            millis[0],
            millis[RUNS - 1]
        );
        hl.shutdown().await;
    }
}
