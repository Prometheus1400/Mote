# Session and loop handoff

**Five tests passed · 2026-12-18** · [Component draft](../../docs/design/session-runtime-and-agent-loop.md) · [Test source](handoff.rs)

Can the session accept steering while an edit is pending, apply it once after the batch and close the correct turn without waiting for a renderer?

## Reproduce

From the repository root, run the following commands.

```sh
cd experiments/05-session-loop
cargo test --locked --lib
cargo fmt --check
cargo clippy --locked --tests -- -D warnings
```

Tested on macOS 27.2.1 arm64 with rustc 1.97.0-nightly (d7f14d3d8), Cargo 1.97.0-nightly (a343accce) and Tokio 1.54.2. Formatting and Clippy passed.

## Method and results

Each test runs on a single-threaded Tokio runtime. A session task receives typed commands and scripted loop reports through one bounded channel. Each request has a separate reply. The held edit uses a pair of signals to control ordering. The three-second timeout catches a stall.

| Scenario | Observed |
| --- | --- |
| Read, edit, explain | The first two continuations exposed entries 1–3 and 1–5. Entry 6 completed one turn with one start and one finish event. |
| Steer during a held batch | The session acknowledged the steer before release. Both edit results preceded “explain both” in the next history. No observer read events until closure. |
| Steer on each side of completion | The first correction extended the turn. A follow-up started a new turn after closure. Steering addressed to the old turn was rejected. |
| Workflow and correction coincide | The session returned one continuation with the correction. The following answer closed the turn. |

The fifth test uses a simulated store. It confirms a prefix of the history and holds the remaining replies. The next step sees the edit immediately. Confirmation through the edit alone leaves the turn open. Confirmation through the final answer releases completion and starts the waiting follow-up. See [decision 0035](../../docs/decisions/0035-confirm-save-before-completion.md).

This demonstrates ordering for the tested schedules. The fixture copies small in-memory histories so tests can inspect them. It buffers start and finish events without a bound. Production history access and slow observers need separate checks.

There is no provider, tool execution, persistent storage, cancellation, Luau or terminal in this fixture. A continuation is an instruction to the scripted caller. Actual model requests remain to be checked in [experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services). No latency measurements or comparison with a lock were made.
