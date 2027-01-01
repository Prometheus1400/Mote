//! Ignored benchmarks and PTY probes, run by hand or from `experiments/`.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --features bench --test bench <file>::`.

// Helpers, once for the whole suite. No suite uses all of each.
#[path = "../support/jsonl.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod jsonl;
#[path = "../support/measure.rs"]
mod measure;
#[path = "../support/plugin_session.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod plugin_session;
#[path = "../support/scripted.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod scripted;
#[path = "../support/seeded_store.rs"]
mod seeded_store;

#[path = "../file_mentions_bench.rs"]
mod file_mentions_bench;
#[path = "../infinite_context_bench.rs"]
mod infinite_context_bench;
#[path = "../infinite_context_window_bench.rs"]
mod infinite_context_window_bench;
#[path = "../interactive_resume_bench.rs"]
mod interactive_resume_bench;
#[path = "../notice_replay_bench.rs"]
mod notice_replay_bench;
#[path = "../provider_startup.rs"]
mod provider_startup;
#[path = "../seed_session.rs"]
mod seed_session;
#[path = "../session_resume_bench.rs"]
mod session_resume_bench;
#[path = "../stream_preview_bench.rs"]
mod stream_preview_bench;
#[path = "../tool_row_bench.rs"]
mod tool_row_bench;
