# How Code Mode runs a script

**Source walkthrough · Updated 2026-12-17** · [Mote design options](../code-mode.md)

We traced a script from launch to tool dispatch and completion at [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245) and [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7). We read source and selected tests without running them. Documentation was accessed 2026-12-16 unless otherwise noted.

## Pi — a tool calling other tools

Pi [registers Code Mode as a tool](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/extensions/codemode/index.ts#L37-L54). Its [JavaScript environment](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/docs/codemode.md#L1-L18) uses QuickJS. The [worker shares the process](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/extensions/codemode/execute.ts#L60-L72). Pi [creates and closes a sandbox per call](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/extensions/codemode/execute.ts#L631-L673). A [worker test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/test/codemode-worker-admission.test.ts#L76-L109) expects capacity to remain occupied until a worker actually exits, even after the caller sees cancellation.

The [tool execution context](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/types.ts#L406-L425) adds a callable tool list and a way to run another tool. The [runner](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L978-L1006) supplies the parent call ID and a default cancellation signal. Code Mode [excludes itself](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/extensions/codemode/tool.ts#L161-L164). [Tests](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/test/suite/agent-session-codemode.test.ts#L444-L534) expect three calls in the details of one transcript result and show that a plugin can block a child call.

Pi [persists explicitly saved values](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/extensions/codemode/execute.ts#L661-L687) as custom entries on success. [Earlier writes to files](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/docs/codemode.md#L16-L18) can survive script failure. These are separate kinds of state.

## Configured Pi transcript

Pi’s Codemode View reads individual calls from `details.calls` and passes their names and statuses to Quiet Transcript. The UI can see that a child failed even when the script catches the error and succeeds. [Decision 0011](../../decisions/0011-code-mode-results.md) requires this visibility and leaves presentation to the frontend.

**Local evidence.** Inspected the `.pi/` tree in the dotfiles repository at `bb4747e71d1082b91a309bd5cd9b698f41627407` on 2026-12-17. Sources include `agent/settings.json`, `agent/extensions/README.md`, `agent/extensions/codemode-view/index.ts` and `agent/extensions/quiet-transcript/{api,summary}.ts`. All eight selected renderer tests passed under Node v26.11.1 from `.pi/`. These tests exercise the extensions in isolation.

```sh
node --test --test-name-pattern='codemode|nested|Expanded caps' \
  tests/quiet-call-renderer.test.ts tests/quiet-stability.test.ts \
  agent/extensions/codemode-view/test/presentation.test.ts
```

## Codex — JavaScript cells

Each [cell](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/code-mode-runtime/src/cell_actor/mod.rs#L64-L84) starts a runtime that [creates a V8 isolate and context](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/code-mode-runtime/src/runtime/mod.rs#L178-L215). A [host callback](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/code-mode-runtime/src/runtime/callbacks.rs#L56-L78) creates a JavaScript promise and sends a tool request with an ID. The [service](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/code-mode-runtime/src/service.rs#L500-L531) distinguishes yielding output, completing and terminating. Codex also provides a [separate host service](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/code-mode-host/src/lib.rs#L1-L24).

The session [copies stored values into a new cell](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/code-mode-runtime/src/session_runtime/mod.rs#L164-L194) and [applies writes at completion](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/code-mode-runtime/src/session_runtime/mod.rs#L287-L305). This shows how values can outlive a script without sharing its live globals. It does not establish persistence across process restarts.

## Rust bindings for JavaScript

Documentation checked 2026-12-17. [rquickjs 0.15.0](https://docs.rs/crate/rquickjs/0.15.0) embeds QuickJS-NG. Its [async support](https://docs.rs/rquickjs/0.15.0/rquickjs/) bridges Rust futures and JavaScript promises. A runtime serializes access to the interpreter. Mote can still overlap independent host operations while JavaScript waits.

[AsyncRuntime](https://docs.rs/rquickjs/0.15.0/rquickjs/struct.AsyncRuntime.html) exposes an interrupt handler and stack and memory limits. Its memory limit has no effect with a custom allocator. Verify the chosen build enforces the limit. Interrupting JavaScript and cancelling host work are separate responsibilities. The crate remains a candidate. We have not run it in Mote.

## What Luau offers

The [Luau sandbox guide](https://luau.org/sandbox/) recommends separate VMs for trusted and untrusted code. It describes memory controls and interrupts, including the limitation of long-running native functions. The Rust binding exposes [memory limits](https://docs.rs/mlua/latest/mlua/struct.Lua.html#method.set_memory_limit), [interrupts](https://docs.rs/mlua/latest/mlua/struct.Lua.html#method.set_interrupt) and [asynchronous host functions](https://docs.rs/mlua/latest/mlua/struct.Lua.html#method.create_async_function). These are building blocks. Mote would still need to schedule concurrent tool requests, bound output and cancel work in the host. No isolation, latency or model reliability measurements have been made.
