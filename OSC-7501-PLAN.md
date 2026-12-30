# OSC 7501 program status for Mote

Implement this on `feat/osc-7501` in **one PR**: `feat: Report agent status to terminals with OSC 7501`. Someone working in another tab should be able to tell when Mote needs an answer or has finished, without reading the transcript.

**Temporary handoff:** Once the feature is implemented, tested and documented, delete `OSC-7501-PLAN.md` in this branch. The final PR diff should contain the feature and its permanent documentation, not this plan.

Start with [AGENTS.md](AGENTS.md), the [architecture](docs/design/architecture.md), [frontend](docs/design/frontend.md), [extension host](docs/design/extension-host.md) and [testing guide](docs/design/testing.md). Read the local rules for [frontend](src/frontend/AGENTS.md), [plugins](plugins/AGENTS.md) and [tests](tests/AGENTS.md) before editing those directories.

## Contract

Follow the [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status). Send one root record for the interactive terminal. Use the session on screen, as the composer does. Do not aggregate background sessions or assign child IDs. No change to session events, saved history, the agent loop, headless output or JSON mode.

```mermaid
flowchart LR
    Core[TerminalCore and live outcomes] --> Status[Desired status]
    Host[Scoped Lua waits] --> Status
    Status --> Sink[Terminal sink: compare and write]
    Sink --> Terminal[OSC 7501]
```

Resolve the first applicable state:

| Condition | Report |
| --- | --- |
| Native credential prompt owns input | `blocked`, `kind=auth` |
| One or more explicit plugin waits | `blocked`, kind of the most recently opened live wait |
| Active turn, automatic follow-up handoff, running shell command or manual compaction | `working` |
| Successful work, not yet acknowledged | `done` |
| Failed work, not yet acknowledged | `error` |
| Otherwise, including startup and confirmed interruption | `idle` |

Acknowledge `done` or `error` on the next user key or paste, before routing it, even if a plugin consumes it. Process the input normally. A resize, redraw, refresh timer or replay cannot acknowledge a result. Ordinary pickers and composer focus don't mean the agent is blocked. Closing a wait reveals the current underlying state, not a snapshot from when it opened.

## 1. Derive status in the frontend

Add `src/frontend/program_status.rs` and wire it through `src/frontend/mod.rs`. Use a typed `ProgramStatus` with `Idle`, `Working`, `Blocked(BlockKind)`, `Done`, `Error`. Keep `clear` a writer operation. Remember just the resting outcome and any transition the existing state can't represent. Keep the changes to `src/frontend/core.rs` small.

- Use `TerminalCore::active_turn()`, `shell_running()`, `masked_prompt()` and `pending_input()`. Inspect `on_live`, `attach_with` and the input dispatch in `src/frontend/loop.rs`. Reconcile after state changes and before sleeping, independent of whether a frame is due. Don't emit from render callbacks.
- Only live `Completed`, `Failed` and `Interrupted` settle turns. Stay `working` through retries, failed individual tools, automatic compaction, cancellation requests and the save barrier. Don't infer success from an assistant record, an empty queue or a missing active turn. Handle a fatal save failure before the loop's early exit.
- **Queue boundary:** `src/session.rs` publishes `Completed` before `start_next_followup` accepts the next prompt. While handing off to a non-held `PendingKind::FollowUp`, keep reporting `working`. A held follow-up or queued steering alone must not suppress a result. Test the actual event order, not a debounce timer.
- On attach, use the snapshot for current work. Reset the previous result on session switch. After overflow, if a previously running turn is now idle and the outcome was missed, show `idle`. Never manufacture `done` from catch-up, turn-zero records, `/resume` or a transcript rebuild.
- For `!` and `!!`, use `ShellDone.result.status` and `saved` in `src/frontend/core/shell.rs`: success → `done`, cancellation → `idle`, execution or save failure → `error`. For manual `/compact`, publish and flush `working` **before** `Effect::Invoke` awaits `port.invoke` in `src/frontend/loop.rs`. Settle from the actual reply; only `InvokeOutcome::Handled` counts as success. Don't mark unrelated slash commands busy.

## 2. Write only changed records

Add a typed operation to `OutputSink` in `src/frontend/writer.rs`. Capture transitions in tests and write through `RatatuiSink`'s existing backend. These are exact Rust byte strings, including the string terminator:

```rust
b"\x1b]7501;state=working:app=mote\x1b\\"
b"\x1b]7501;state=blocked:app=mote:kind=question\x1b\\"
b"\x1b]7501;state=clear\x1b\\"
```

Each report replaces the previous record. Include `app=mote` on every state and `kind` only on `blocked`. Use fixed values only. No prompt, path, tool, session name, error text, `msg`, `title` or progress. No raw OSC API for Lua.

- Enable direct emission on interactive TTY output only. Skip known VTE versions below 0.54 (`VTE_VERSION` numeric value below `5400`). No Rex-specific check, capability query, user setting or additional input parser.
- Compare with the last successfully written status, including kind. Flush even without a frame. Never add rows, move the cursor, trigger redraws or write on every spinner tick.
- Trace `suspend`, `resume`, `finish`, `Drop` and `restore_terminal_modes` through `src/terminal.rs`, including `TerminalModeGuard` and the panic hook. Clear an owned record before handing off to an external editor, on normal quit, termination and panic. Invalidate the cache and republish on resume. Make cleanup idempotent: a root clear removes **all** records, so don't clear when disabled, already cleared or suspended. For a fatal session failure, leave `error` as the final report rather than immediately erasing it. Preserve terminal restoration even if a write fails.

## 3. Let plugins declare a wait

Expose `mote.ui.blocked(kind)` in `src/extensions/host/ui.rs`. Accept exactly `"question"`, `"permission"` or `"auth"`; reject invalid kinds. Return an opaque Lua 5.4 to-be-closed handle. This declares a wait, not a way to set arbitrary terminal state.

```lua
local waiting <close> = mote.ui.blocked("question")
return mine.result:wait()
```

Give each wait its own identity in the current host generation. Remove only that wait on close, including out-of-order closes and repeated kinds. Reuse the host's cancellation behavior (`LuaCall::drop` and `a_dropped_call_ends_at_once` in `src/extensions/host.rs`). Prove cleanup on return, error, cancellation and host retirement without waiting for GC. Old handles must not affect a replacement host.

Wake the loop on effective changes even without a view refresh. `Loaded::wait_for_refresh` checks a readiness predicate, so notification alone can be lost. Track a pending change and consume it in the frontend, or use an equivalent existing wake path. Do not poll, invent a dummy view, or call the writer from Lua.

In `plugins/ask/init.lua`, acquire the handle inside `ask(spec)` once `mine` owns the open question, before `mine.result:wait()`. Keep the existing `<close>` cleanup and events. A caller waiting for `open.closed` must not claim another wait. Keep all plugin-specific code and tests in `plugins/ask/`. Rust must not identify a plugin or guess from tool names or rendered text.

## 4. Verify and hand off

Use scripted replies and injected writers only. Never call a real model. Assert the ordered records, not just the final state. In particular, a successful question followed by a queued turn should produce:

```text
idle → working → blocked(question) → working → done → idle → clear
```

The answer resumes work. Only the second turn reports `done`. A key acknowledges it, and quitting clears the record. Also test failure and acknowledgement, held queues, retries, interruption, snapshot recovery, shell and compaction outcomes, native auth, ordinary pickers, overlapping waits and cancellation. Check exact bytes, duplicate suppression across redraws, VTE gating, cleanup and resume, and absence of OSC in headless/JSON output. Use generic Lua fixtures for the host API and Lua tests for the question plugin.

Run focused checks during development, then the repository's format, Clippy and offline test checks. Include:

```sh
cargo test --locked --lib program_status
cargo test --locked --test ui terminal_controls::
cargo test --locked --test ui escape_injection::
MOTE_LUA_TESTS=ask/ cargo test --locked --test plugins plugin_tests
```

Follow [In Rex](docs/design/testing.md#in-rex) and verify the actual indicators from another tab with a scripted turn, a question, acknowledgement and exit. Capture the affected state per the [screenshot skill](.agents/skills/tui-pr-screenshot/SKILL.md). Record what you ran and anything you couldn't verify.

Update `types/mote.lua`, `docs/book/writing-extensions.md`, `docs/book/usage.md`, `docs/design/frontend.md`, `docs/design/extension-host.md` and the plugin README where relevant. Check local links and `git diff --check`. Remove this handoff once the implementation is complete. Open one PR; leave merging to Kaleb.

## Reference implementations

- Codex: [state and acknowledgement](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/chatwidget/status_surfaces.rs), [writer](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/terminal_program_status.rs) and [VTE guard](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/terminal_capabilities.rs). Follow its direct, state-only OSC reporting.
- Pi: [reporter](https://github.com/earendil-works/pi/blob/f2b1a589b/packages/coding-agent/src/modes/interactive/program-status-reporter.ts) and [terminal](https://github.com/earendil-works/pi/blob/f2b1a589b/packages/tui/src/terminal.ts). Use its newest-wait-wins semantics. Pi shares detection with an existing terminal probe; Mote doesn't need one for this protocol.

Use these for behavior. Follow the repository's attribution rules for any imported code or changes to adapted Codex code.
