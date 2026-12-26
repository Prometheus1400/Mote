# Phase 4 · Providers, write and shell

**Implemented · 2026-12-21 · Offline fixtures** · [Plan](../implementation-plan.md) · [Model contract](../design/model-layer-and-loop.md) · [Source and crate candidates](../design/source-map.md)

Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for every worker.

Astra 6.3 reviews the shared interface after 4A. Workers can then implement 4B, 4C and 4D independently. A final worker combines their patches in 4E. Production code supports the [two OpenAI connections](../decisions/0066-openai-responses-adapter.md). Tests exercise both entirely in memory.

## Running Mote

The [launcher](../../src/main.rs) defaults to the offline echo model. To use a provider, choose one route explicitly:

- `mote --connection api-key --model ID` reads `OPENAI_API_KEY`.
- `mote --login chatgpt` opens browser sign-in. Then run `mote --connection chatgpt --model ID` with a model available to that account. Add `--account ID` to select among signed-in accounts.

Both modes enable native `read`, `edit`, `write` and `shell` with the user's permissions. Shell commands run in the session directory, with no time limit unless the call sets `timeout_seconds`. Cancelling or timing out stops the command's processes, including children that moved to their own process group or session. A process that fully detached (double fork, re-parented to pid 1) cannot be found and may keep running. A timeout returns the output so far, even when a detached process still holds the pipe. `read` and `edit` refuse files over 10 MiB and anything that is not a regular file. `write` and `edit` replace the file through a temporary file where they can. Lua 5.4 extensions can check or replace each tool.

## Offline test boundary

| Test subject | Use the real implementation of | Inject |
| --- | --- | --- |
| Agent turn, summary or plugin | Session, context manager, tools and loop | `ScriptedModel` from [phase 1](first-turn.md) |
| Provider behavior | Request encoder, Responses parser and error mapping | In-memory transport, synthetic account metadata, fake credential source and counters |
| End-to-end client | Headless or terminal entry point, loop, adapter and local tools | Same fixture transport and accounts, temporary workspace and captured I/O |

Require explicit dependencies in the application constructor. The production launcher constructs network clients. Test constructors have no default connection, ambient credential lookup, browser sign-in, remote catalog lookup or token-count request. Fixture requests never leave the process. A missing fixture, unexpected route, extra attempt or unused expected response fails the test.

Keep tests deterministic on a developer machine with credentials already configured. Use a fake credential source that fails on unexpected access. Run the compiled suite with outbound networking disabled in CI, after dependency installation. Cargo’s offline mode alone only controls Cargo’s downloads.

## 4A · Separate provider logic from I/O

The setup worker owns `Cargo.toml`, `Cargo.lock`, `src/contracts.rs`, `src/providers.rs` and `src/providers/transport.rs`. Move the phase 1 file handlers from `src/tools.rs` to `src/tools/files.rs` before handing them to 4D. Keep the existing registration path intact. Extend the [phase 1 types](first-turn-contracts.md) with provider-tagged metadata on messages, optional usage on replies and structured error codes. Retain call identities when translating assistant calls and results. Carry the step’s cancellation signal into streaming work.

Define these operations before dispatching parallel work. Names are proposed.

```text
resolve(model_alias) -> { model_id, connection_id, kind, limits }
credentials(connection_id) -> Result<Credential, AuthError>
send(connection_id, encoded_request) -> stream<Result<Bytes, TransportError>>
decode(frame) -> Preview | Completed(Reply) | Stopped(Stop)
```

Give 4B a provider client built with the selected transport and credential source. Keep the same model and connection across all attempts of a step. Keep credentials inside the Rust client. Verify the fixture transport can return one frame split across two chunks, end a stream early or suspend until cancellation. Keep the first three phase targets passing.

## 4B · Implement the Responses adapter

The adapter worker owns `src/providers/openai.rs` and synthetic fixtures under `tests/data/responses/`. Encode the resolved input and exact tool list from preparation. Map connection-specific options in one place using the [provider reference](../research/references/chatgpt-plan.md). Route direct Lua 5.4 requests through the same adapter with the caller’s input.

Buffer incomplete frames, assemble argument fragments by call ID and emit previews. Return executable calls only on explicit successful completion. Preserve raw failure codes alongside typed errors. Discard partial calls on truncation, disconnect, cancellation or a plan limit. A transport retry belongs to the loop.

## 4C · Connect authentication and model selection

The connection worker owns `src/providers/auth.rs` and `src/providers/catalog.rs`. Resolve configured aliases to one connection and model. Support API keys and ChatGPT sign-in. Inject credential storage, refresh and model discovery. Reject an unavailable connection and distinguish access denial from transient failures. Keep secrets out of history, diagnostics and Lua 5.4.

Use fake accounts with both connection types configured for one model. Simulate a limit after an edit preview. Assert that the selected connection stays on ChatGPT, the API-key source is untouched and the editor never runs. Only a separate explicit user choice can switch billing.

## 4D · Finish native tools

The tools worker owns `src/tools/files.rs` and `src/tools/shell.rs`. Reuse the checked edit path and add `write`. Spawn shell work in the session directory, stream bounded output, handle split UTF-8 and collect exit status. Signal cancellation and release child resources. Evaluate [Codex’s output helpers](../design/source-map.md#codex-code-to-reuse) and [record attribution](../design/source-map.md#before-importing-code) for imports. Test with temporary files and local helper processes.

## 4E · Wire and verify

The integration worker owns final registry and launcher wiring, `tests/support/transport.rs` and `tests/provider_tools.rs`. Replay the same scripted task through each fixture account. Return a write request, run a local check via shell, send its matching result and finish with a streamed explanation.

| Injected sequence | Required observation |
| --- | --- |
| Fragmented arguments, then success | Exactly one tool execution with the original call ID. |
| Disconnect after preview, then success | Two attempts on the same connection, identical prepared input, one dispatch. |
| Limit, malformed completion, truncation or overflow | Specific failure, zero dispatches from that attempt and no billing fallback. |
| Held response, then cancel | No further attempt or late tool execution. |
| Direct summary request | Returned text and usage, zero implicit turns, tool calls or history entries. |

## Exit evidence

`cargo test --locked --test agent provider_tools:: -- --nocapture` reports the [fixture routes](../../tests/provider_tools.rs). Each account made three `/v1/responses` requests: write, shell check and explanation. A disconnect after the write preview raised the API-key count to four with identical retry bytes and one write. The subscription limit stopped after one request, with no edit or API-key access. The direct Lua 5.4 summary used one request and left history empty.

Run `cargo test --locked` for the full regression suite. These checks do not verify live account access or service compatibility.
