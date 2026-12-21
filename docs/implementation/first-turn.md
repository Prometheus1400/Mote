# First milestone · A real README edit

**Milestone agreed · Implementation details proposed · 2026-12-21 · Unstarted**

[Shared Rust interfaces](first-turn-contracts.md) · [Delivery plan](../implementation-plan.md) · [Six-entry example](../design/session-runtime-and-agent-loop.md#one-prompt-three-steps)

Astra 6.3 assigns tasks 1A–1G to DeepSeek V4.1 Flash 1214 high subagents and independently verifies the combined result. The headless client submits a prompt to Mote. The loop sends its prepared requests to an in-memory script. [No test calls a real model](../decisions/0080-offline-model-tests.md). Native tools operate on a temporary file. Only the session accepts history and announces completion.

The paths and commands below describe the proposed first implementation. Today the only Cargo project is [experiment 05](../../experiments/05-session-loop/README.md). Leave that fixture intact. Use one root package with a library entry point for the test client. Production crate boundaries and a public CLI can wait.

## Agree on this trace before coding

Create a fresh directory containing `README.md` with the line `I recieve updates.` and a trailing newline. Submit “Fix the typo in README and tell me what changed.” The test client must never point the editor at Mote’s own checkout.

| What the scripted model receives | What it returns | What the runtime must do |
| --- | --- | --- |
| Step 1 sees the prompt at position 1 and definitions for `read` and `edit`. | A complete request for `read` with ID `r1`. | Accept the assistant message at 2, then run the reader and record the misspelled line under `r1` at 3. |
| Step 2 sees the matching call and actual result through 3. | A complete request to replace `recieve` with `receive`, ID `e1`. | Accept the message at 4. Check the file is unchanged since the editor read it, write once, then record success under `e1` at 5. |
| Step 3 sees the accepted success through 5 while storage confirms only through 4. | An explanation of the correction. | Accept the answer at 6. Confirmation through 5 still holds the turn open. Confirmation through 6 releases exactly one completion. |

Reject an unexpected request in the script. Capture the actual requests and emitted outcomes. Verify the final bytes independently. The script cannot append history, call tools or mark the turn complete.

## Fixture protocol

Use these values for the scripted tool arguments. Keep the prompt and paths identical across cases. Worker 1C validates the input against the registered schema and returns a failure for a missing or ambiguous match.

```json
[
  {"id":"r1","name":"read","args":{"path":"README.md"}},
  {"id":"e1","name":"edit","args":{"path":"README.md","old":"recieve","new":"receive"}}
]
```

The fixture serializes each `args` object into `Call.args`. Set both model and connection to `scripted`. Use the fixed instruction “Report file changes.”, a deterministic estimator and the same ordered tool list on both attempts. For a budget test set a window of 1,000, reserve 200, framing 20 and definitions costing 80. Assert the manager receives 700. Count instruction text inside that allowance.

## Dispatch order

**1A · Setup worker.** Implement the [shared Rust interfaces and entry points](first-turn-contracts.md) in `src/contracts.rs` and `src/lib.rs`. Create a root package named `mote` using edition 2024 with one source module per worker below, including `src/headless.rs`. Own `Cargo.toml`, `Cargo.lock`, `.gitignore` and the initial module declarations, including `src/headless.rs`. Add Tokio with runtime, macros, sync, time and filesystem support, `serde_json` for arguments and `tempfile` as a test dependency. Ignore the root `/target/` directory and keep the existing experiment independent. Run `cargo generate-lockfile` and `cargo check --locked --all-targets`. Return the agreed type surface and build result.

**Astra 6.3 checkpoint.** Review the signatures against the trace. Check that a worker can provide a test model and store, pause an attempt, and observe accepted entries separately from save confirmation. Verify the build. Give every worker the same compiling revision or snapshot and agreed signatures. Freeze shared files for the batch.

**Dispatch independent workers.** Each owns its module and local tests. Give workers separate copies of the reviewed state for parallel builds. In a shared checkout, serialize changes that would break another worker’s test command.

| Worker | Exclusive files | Evidence to return |
| --- | --- | --- |
| 1B · Session | `src/session.rs` | One Tokio task orders submissions and reports. A held store acknowledgement leaves entry 5 readable and prevents early closure. |
| 1C · Native tools | `src/tools.rs` | Read and checked edit work on a temporary path. A changed file produces a conflict without overwriting it. |
| 1D · Preparation | `src/prepare.rs` | Use a fixture model limit and estimator. Deduct output reserve, formatting and actual tool definitions [once](../decisions/0078-request-budget.md). Pass the remainder and assembled guidance to a manager reading through the given position. Count preparations. |
| 1E · Loop | `src/agent_loop.rs` | Only successful whole messages authorize dispatch after acceptance. A dropped stream reuses prepared input and executes no preview. |
| 1F · Test fixtures | `tests/support/` and `tests/fixtures.rs` | Test the scripted model against matching and deliberately wrong requests. Hold store confirmations with signals, avoiding sleeps. |

Each module worker runs `cargo test --locked --lib`. The fixture worker runs `cargo test --locked --test fixtures`. Report named tests and failures. If a signature breaks, pause dependent work. Send the orchestrator the failing call and smallest proposed change. The setup worker applies the agreed fix. Affected workers update to the new baseline and rerun their checks.

**1G · Integrate after 1B–1F.** The orchestrator reviews the patches against the trace. One integration worker combines them and connects the real session, preparation, loop and tools in `src/headless.rs`. It writes `tests/readme_turn.rs` using the scripted model and controlled store from test support. The client uses the submission and observation operations the terminal will use.

Add `.github/workflows/rust.yml` alongside the existing diagram workflow. Fetch locked dependencies first. Run the acceptance commands in a test environment with no credentials and outbound connections disabled. Use a preloaded toolchain and dependency cache. The fixture harness must still reject unexpected requests on machines that have network access.

## Example assignment for 1C

> DeepSeek V4.1 Flash 1214 high task 1C. Implement native read and checked edit in `src/tools.rs` using `src/contracts.rs`. Follow the direct edit walkthrough in `docs/design/tool-system.md`. Preserve each call ID. For the fixture, support a single unambiguous exact match. If the file changes between the editor’s read and write, return a conflict and preserve the other writer’s bytes. Add deterministic unit tests inside `tools::tests` for success and conflict. Run `cargo test --locked --lib tools::tests` and report the tests executed, changed files and any missing contract. Leave the manifest, shared types, loop, match-policy extensions and other tools untouched.

## Orchestrator acceptance

Run these proposed commands from the repository root after integration. Confirm the intended tests actually ran.

```sh
cargo fmt --check
cargo test --locked --test readme_turn
cargo test --locked
```

Require two tests in `tests/readme_turn.rs` named `confirmed_edit` and `retry_after_preview`. The first follows the trace above. In the second, drop step 2 after an edit preview. Before allowing the retry, assert that the preview caused no accepted message or file change. Then let the retry succeed. Expect **three preparations, four model attempts, one read, one edit, six accepted entries and one completion**. Compare the two step 2 inputs and tool definitions. The final file must contain `I receive updates.` with its newline.

For 1F, queue expected requests and replies. Exhaustion, an extra attempt or an unused reply fails the case. Hold the retry response on a channel while the test checks the file and event log. In the script for step 3, wait until the observer has seen `Confirmed(4)` before returning the explanation. Hold store acknowledgement 5 until entry 6 is accepted, then release 5 and observe `Confirmed(5)`. Release 6 only after checking that completion is still pending. Use a timeout only to detect a stalled test.

Return a failing trace to the worker that owns the first divergence. Once both cases pass, preserve the tests and [swap in the first Luau reader](../implementation-plan.md#2-prove-users-can-replace-behavior). A passing first milestone establishes neither disk durability nor plugin compatibility.
