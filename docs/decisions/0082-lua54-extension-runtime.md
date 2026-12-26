# 0082. Use Lua 5.4 with native modules for extensions

Status: Accepted
Date: 2026-12-23
Decision maker: Kaleb

## Context

An extension must be able to use existing Lua libraries, including native SQLite bindings, to replace the session store. Luau does not provide the standard Lua C-module ecosystem. The user requested a Lua migration and type information wherever possible.

## Decision

Use Lua 5.4 through `mlua`, with a vendored interpreter. Configuration and extension files use `.lua`; the global entry point is `init.lua` in the XDG config root. There is no legacy `.luau` fallback.

Keep standard Lua `require`, `package.loaded`, `package.path` and `package.cpath`. Insert a Mote searcher after `preload` for embedded and explicit caller-relative source paths, following Neovim's loader-extension pattern rather than replacing the module system. Keep the standard filesystem and native searchers in their existing order. Ordinary modules use the VM's shared standard cache; private extension entry-point environments remain separate.

Native modules must match the Lua 5.4 ABI. Extensions are trusted code: loading a native module grants in-process native execution, not sandboxed access. The host does not enable the debug library by default.

Keep the shared VM, private extension environments, registration ownership, coroutine-based host awaits, generation retirement and session-scoped reload contracts. Rust remains responsible for execution mechanisms and typed boundary validation. Code Mode remains JavaScript in its separate runtime.

Use LuaLS annotations for the public API, bundled extensions and examples. LuaLS provides editor/static-checker types; Lua itself does not enforce these annotations.

## Consequences

Third-party extensions can implement storage with native Lua libraries rather than requiring a Rust adapter for every backend. Native code shares the process's permissions and failure domain. Installed modules must be built for Lua 5.4 and the host platform; other Lua ABIs are not interchangeable.

Existing Luau extensions must convert syntax and filenames. There is no compatibility layer or migration requirement during active development. The single-VM scheduling and lifetime decisions remain in force; this decision replaces their language choice, not their ownership rules.

This partially supersedes [0014](0014-shared-luau-runtime.md), [0017](0017-cooperative-luau-callbacks.md), [0040](0040-luau-configuration.md) and [0057](0057-embedded-luau-defaults.md). Historical research and benchmark results retain their original interpreter names. Implementation and acceptance checks are tracked in the [migration work order](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/implementation/lua-runtime.md).
