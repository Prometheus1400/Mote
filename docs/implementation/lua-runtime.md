# Lua 5.4 extension runtime

**Status: Complete · 2026-12-23**

[Decision 0082](../decisions/0082-lua54-extension-runtime.md) replaces the Luau language choice with Lua 5.4. The goal is to let extensions use the native Lua ecosystem, including SQLite-backed session stores, without changing Mote's replaceable component contracts.

## Work boundaries

| Area | Required result |
| --- | --- |
| Interpreter | Vendored Lua 5.4 through `mlua`; async, serde and Send support retained |
| Host lifecycle | Shared VM, private extension entry points, coroutine awaits and retired-generation cancellation preserved |
| Modules | Standard `require` and cache; Mote extends `package.searchers` for its sources; normal package and native loaders remain available |
| Files | Bundled scripts and active fixtures use `.lua`; XDG config entry point is `init.lua`; `--init` overrides it |
| Types | LuaLS public API declarations and useful annotations throughout bundled scripts and examples; typed Rust boundary validation |
| SQLite proof | A real native SQLite binding loaded through the production host; session-store substitution exercised offline |
| Documentation | Current contracts identify Lua 5.4; historical Luau investigations retain their provenance |

No legacy filename fallback, new execution-budget mechanism or Code Mode language change is part of this work. Existing uncommitted terminal and XDG changes must remain intact. Native modules are trusted in-process code, not a sandbox.

```mermaid
flowchart LR
    Init["XDG init.lua or --init"] --> Host["Private extension entry point"]
    Host --> Require["Standard Lua require"]
    Require --> Search["Mote and standard searchers"]
    Search --> Lua["Lua source"]
    Search --> Native["Lua 5.4 native module"]
    Host --> API["Typed Rust host contracts"]
```

## Acceptance checks

- `cargo fmt --check`, `cargo check --locked --all-targets`, full offline `cargo test --locked --no-fail-fast` and a release build.
- Existing context, JSONL, extension replacement, nested-await, reload and retired-callback regression tests execute under Lua 5.4.
- The public JSON sentinel, explicit empty arrays and tool-call identity survive serialization unchanged.
- Lua source modules, embedded modules, shared `package.loaded` caching, explicit relative source imports and native modules load through standard `require`; load errors are not hidden by fallback.
- A native SQLite session store creates, appends, reads and reopens persisted history through the public store interface, without a real model request.
- Missing modules produce useful Lua diagnostics. Tests never depend on ambient Lua modules, credentials or providers.
- LuaLS checks and any unavailable tooling or native-platform limitations are reported explicitly.
- Release terminal appearance probes pass; renamed embedded assets are tested from outside the repository.

All model-dependent tests use strict fixtures under [ADR 0080](../decisions/0080-offline-model-tests.md). Dependency acquisition happens before network-denied tests; tests must not fetch native modules.

## Native module and SQLite checks

[`build.rs`](../../build.rs) exports the statically linked interpreter's symbols from the production executable. [`lua_native`](../../tests/lua_native.rs) compiles a small C module and loads it through `package.cpath`, without linking a second Lua runtime.

The [SQLite store example](../../examples/sqlite-store/README.md) uses the public store contract and the lsqlite3 API. [`sqlite_store`](../../tests/sqlite_store.rs) exercises native SQLite persistence, cross-process reopen, append, read and fork, preserving opaque context summaries and child metadata. Its native fixture implements the consumed API subset against system SQLite3; an installed third-party lsqlite3 build was not tested.

```sh
cargo test --locked --test agent -- lua_native:: sqlite_store::
cargo test --release --locked --test agent -- lua_native:: sqlite_store::
```

Tests need a C compiler and SQLite3 development headers/library. CI installs `libsqlite3-dev` during networked image preparation, then runs acceptance tests with networking disabled. Local native loading was verified on macOS arm64; Linux linkage and CI image preparation were not executed locally. SQLite calls in the example are synchronous and block the Lua host thread.

## Exit evidence · 2026-12-23

Independent checks passed on macOS arm64:

- `cargo fmt --check` and `cargo check --locked --all-targets`.
- Full network-denied `cargo test --locked --no-fail-fast`: **947 passed, 0 failed, 2 ignored**. Both new native integration tests executed.
- Release `lua_native` and `sqlite_store` tests: **2 passed**, followed by `cargo build --release --locked`.
- LuaLS 3.17.1, configured for Lua 5.4: **zero diagnostics**, including the SQLite example. Rust continues to validate public host boundaries at runtime.
- Release terminal appearance probe: **58 assertions passed**, using the renamed embedded assets outside the repository.
- Local Markdown path links and `git diff --check` passed.

The native fixture validates the Lua 5.4 ABI and real SQLite operations, not compatibility with every third-party native module. No real model, provider account or authentication service was called by the tests.
