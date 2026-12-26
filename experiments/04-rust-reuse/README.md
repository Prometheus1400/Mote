# Can Mote reuse these Rust building blocks?

A separate [edit comparison](edit-matching.md) covers the Codex line matcher and Pi’s installed editing tool.

**Isolated dependency and source checks · 2026-12-17** · [Implementation guide](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/source-map.md)

Two small Codex utilities built outside the Codex workspace. The proposed dependency set compiled together, and one test ran Luau and JavaScript in a single process. No agent implementation or provider credentials were involved.

| Check | Result | What it establishes |
| --- | --- | --- |
| [Codex head-tail buffer](https://github.com/openai/codex/tree/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/utils/head-tail-buffer) | 6 tests passed | The unmodified utility and its tests can run with a minimal workspace. |
| [Codex stream parser](https://github.com/openai/codex/tree/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/utils/stream-parser) | 28 tests passed | The complete parser builds independently. Extracting only UTF-8 handling still needs its own tests. |
| [Proposed stack](stack.toml) | Cargo check passed | Cargo resolved and checked the 16 direct dependencies and selected features together. |
| [Interpreter test](interpreters.rs) | 1 test passed | The binary evaluated a Luau expression through mlua and a separate JavaScript expression through rquickjs. |

## Reproduce

From the repository root, run `bash experiments/04-rust-reuse/check.sh`. The check needs a Rust toolchain, native compiler, curl, shasum and network access to GitHub and crates.io.

The [script](check.sh) uses a temporary directory. It fetches the two utilities at [Codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7), checks [SHA-256 digests](codex.sha256), and supplies inherited package settings and the test dependency in a [small workspace](utilities.toml). It runs the stack check separately, using the same generated lockfile for the interpreter test. The temporary workspaces are removed on exit. Cargo may retain cached packages. Transitive versions can change between runs.

Recorded on macOS 27.2.1, aarch64-apple-darwin, rustc 1.97.0-nightly (`d7f14d3d8`), Cargo 1.97.0-nightly (`a343accce`). No Codex source was copied into Mote. These checks cover one host and synchronous expressions. They leave provider behavior, async callbacks, runtime limits, terminal compatibility, performance and other platforms untested.
