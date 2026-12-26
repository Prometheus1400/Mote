# Phase 2 · Extensions, context and storage

**2A–2E complete · 2026-12-21** · [Delivery plan](../implementation-plan.md) · [First turn](first-turn.md)

**Verified offline:** `cargo fmt --check`, `cargo check --locked --all-targets`, both integration targets (`readme_turn` and `extensions_storage`) and `cargo test --locked` passed. The full suite ran 161 tests, including the 19 [extension and storage traces](../../tests/extensions_storage.rs).

Phase 1 leaves a Rust core in `src/{contracts,session,agent_loop,tools,prepare,headless}.rs` and fixtures in `tests/support/`. Keep it passing. Every model response comes from a deterministic script. Tests never contact a real LLM, including for plugin requests or compaction.

Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for every worker.

## 2A · Extend the shared contract

Astra 6.3 gives one worker the manifests, `src/contracts.rs`, module declarations and host wiring. Keep the [Phase 1 types](../../src/contracts.rs) and add the following operations. Keep mutable VM state on its owner and exchange owned values across the Rust boundary.

```text
load(init, bundled) -> registrations by owner, plus diagnostics
prepare(guidance, history_view, remaining_tokens, estimate) -> ordered Item[]
list() -> session descriptors
open(session_id) -> working directory, lineage, confirmed position
read(session_id, inclusive_range) -> records
fork(parent_id, through, directory_override) -> child descriptor
```

Add namespaced extension entries to history. The session retains pending entries, merges them with store reads through the requested boundary and rejects out-of-range references. Give Lua 5.4 a read-only view. All direct model requests use the injected model. Never block the session inbox while a handler waits.

Run `cargo test --locked --test agent readme_turn::` before splitting 2B–2D among workers. Astra 6.3 verifies the shared build, then dispatches those tasks in parallel.

## 2B · Plugin specs and runtime ownership

Implement `src/extensions.rs` and `src/extensions/host.rs` after setup hands off the module root. Accept bundled specs plus `init.lua` results and explicitly imported spec modules. Do not scan directories. Resolve all specs, `enabled` values, options and explicit implementation choices before setup. Invoke each enabled plugin’s `setup(opts)` once per load with the public `mote` API available. Inline registrations follow the same owner and error rules. Ordinary imported modules do not become plugins.

Isolate successful registrations by owner. Disabled plugins do not run. Failed setup discards that owner’s pending registrations and reports the owner and error. Honor explicit replacement selection, automatically use a sole replacement, and warn on multiple unselected replacements while retaining the built-in if present. Load order never breaks ties. On idle reload or session switch, cancel retiring work and discard late callbacks. Reject reload during a turn.

Expose tool registration, checks, completion feedback, named exports and queued events through the public API. Suspend the caller while a host operation waits. Exercise a Lua 5.4 reviewer calling a reader in the same VM. Deliver queued events after yield or return. Collect independent completion feedback once per proposed closure and report callback failures by owner.

Check options, disabled entries, imports, inline registration, setup failure and both conflict declaration orders. Assert unlisted files do not load and stale callbacks cannot mutate the rebuilt host.

## 2C · Context preparation and prompt guidance

Own `src/context.rs`, `src/prepare.rs` and `bundled/context/`. Publish the [manager contract](../decisions/0077-context-input.md) to Lua 5.4. The manager receives a bounded history view, model and tool-aware budget, token estimator, and assembled guidance. Return an ordered list of history references or new provider-neutral messages. Rust resolves references against the same session boundary and preserves original call IDs and compatible metadata. Do not append request-only summaries to history.

Implement bundled prompt assembly, project instructions, skills and compaction in Lua 5.4. Reuse discovered instructions and skills until idle reload or session change. Collect prompt contributions once per step before context selection. For automatic compaction or `/compact`, call the injected model with older entries and append a successful summary as a namespaced record. Preserve recent call groups. Replacement managers can bypass all bundled summarization. The manager may keep, adapt or omit guidance. A transient retry reuses prepared input and exact tool definitions without recollecting contributions or rerunning context selection. Earlier accepted tool results appear in the next step’s bounded view.

In tests, capture requests with a scripted provider. Verify references and summary preserve call IDs, omit an unselected entry, and exclude entries beyond a fork boundary. Count preparation calls across tool follow-up and dropped-response retry. Use scripted summary output for compaction.

## 2D · Session store and recovery

Storage defaults are set by [Decision 0083](../decisions/0083-bundled-sqlite-session-store.md): bundled SQLite, with JSONL retained as an explicit backend and no automatic conversion. See the [session-resume storage measurements](../../experiments/06-session-resume/README.md) and [interactive startup/resume measurements](../../experiments/06-session-resume/interactive/README.md) for their distinct workloads and reported timings.

Own `src/store.rs`, `bundled/store/sqlite.lua` and temporary-file tests. Expose the public asynchronous store operations through Rust. Use one `sessions.sqlite3` per `--store` root and transactional history writes. Preserve the optional JSONL implementation at `bundled/store/jsonl.lua`; only the selected backend can list and open its sessions.

Persist directory and lineage. Scan once on open, index record offsets in memory, then update them on ordered appends. Confirm the highest contiguous position. Copy only the confirmed prefix through a complete call group or turn when forking. Give the child its own identity and inherit the directory unless overridden. Test range reads, directory restoration and fork exclusion.

## 2E · End-to-end extension and storage trace

The 2A owner connects these modules in `src/session.rs`, `src/agent_loop.rs`, `src/tools.rs` and `src/headless.rs`. On reopen the session appends and confirms an unknown result for each unmatched saved top-level call. Never replay it. A failed save stops dispatch and exits cleanly. Use explicit barriers for held saves and callbacks.

Run `cargo test --locked --test agent extensions_storage::` against `tests/extensions_storage.rs`. Run the README case with the Lua 5.4 reader, context manager and store swapped one at a time. Check a scripted summary, a held save, a second reopen with no duplicate recovery result, a fork before the edit, and idle reload during a pending extension request. A new VM inherits no live closures. Compare records fetched on cold open and warm continuation.
