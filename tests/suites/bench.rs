//! Ignored benchmarks and PTY probes, run by hand or from `experiments/`.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --features bench --test bench <file>::`.

#[path = "../file_mentions_bench.rs"]
mod file_mentions_bench;
#[path = "../interactive_resume_bench.rs"]
mod interactive_resume_bench;
#[path = "../memory_bench.rs"]
mod memory_bench;
#[path = "../memory_window_bench.rs"]
mod memory_window_bench;
#[path = "../notice_replay_bench.rs"]
mod notice_replay_bench;
#[path = "../provider_startup.rs"]
mod provider_startup;
#[path = "../session_resume_bench.rs"]
mod session_resume_bench;
