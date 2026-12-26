# 0013. Run each Code Mode call in a fresh JavaScript runtime inside Mote

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

Code Mode needs to coordinate concurrent tool calls through Rust. JavaScript gives models familiar promise syntax. Whether that familiarity improves first-attempt correctness remains unmeasured. [Pi](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/code-mode.md#pi--a-tool-calling-other-tools) provides a precedent for running scripts in the host process with a fresh environment per call.

## Decision

Create a JavaScript runtime inside Mote for each Code Mode invocation. Release it when the call ends, including after failure or cancellation. Installed extensions keep their separate Luau environment.

The script can start several [permitted tool calls](0012-tool-availability.md) and await their promises together. Rust runs the tools and returns their outcomes. On normal JavaScript return, the host waits for every admitted child before completing the parent ([Decision 0073](0073-tool-exposure-and-children.md)); existing cancellation grace behavior is unchanged.

## Consequences

Each script starts with fresh globals. Completed effects such as file writes survive runtime disposal. The host must handle cancellation of both the script and pending tools.

Embedding avoids starting a helper process and passing tool requests between processes. A native engine crash can bring down Mote. Revisit a [separate process](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/code-mode.md#where-does-the-script-run) if we need stronger fault isolation or cannot reliably stop scripts.

[rquickjs](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/code-mode.md#rust-bindings-for-javascript) is the first candidate to test. [Experiment 01](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#01-rust-luau-boundary) will check concurrency, cancellation, resource limits and cleanup before we commit to a crate.
