# Working on Mote

Mote is a terminal coding agent: a Rust core with Lua 5.4 extensions. Read the [architecture](docs/design/architecture.md) before changing how components interact, and the matching [design doc](docs/README.md) before changing one of them. [Open work](docs/open-work.md) lists what is left to do.

## Where things are

| Path | Contents |
| --- | --- |
| `src/session.rs`, `src/agent_loop.rs` | Session task (history, turns, queue) and the loop that runs one step at a time |
| `src/contracts.rs` | Types and traits shared by every component. Start here when changing an interface |
| `src/prepare.rs`, `src/context.rs` | Request budget, guidance discovery and the context manager boundary |
| `src/store.rs`, `src/sqlite.rs` | Session store boundary and the SQLite API for Lua |
| `src/tools.rs`, `src/tools/` | Tool registry, native tools, Code Mode and the MCP client |
| `src/providers.rs`, `src/providers/`, `src/effort.rs` | Model adapters, sign-in, model catalog and reasoning effort |
| `src/extensions.rs`, `src/extensions/` | Lua host, embedded sources and plugin settings |
| `src/frontend/` | Terminal: event loop, state, composer, rendering and the native look |
| `src/main.rs`, `src/launcher.rs`, `src/headless.rs`, `src/remote.rs`, `src/remote/`, `src/commands.rs` | Command line, startup, headless client, its JSON mode with a client for it, and slash commands |
| `bundled/` | Lua that Mote needs or ships as a component: context, store, themes and the effort key |
| `plugins/` | First-party plugins with their Lua tests, built only on the public API and installed from git. List each in `mote-plugins.json` |
| `types/mote.lua` | The public Lua API. Update it with every API change |
| `tests/` | Integration tests, grouped by `tests/suites/` |
| `experiments/` | Prototypes and benchmarks, with their results |
| `.github/` | CI: the offline test and benchmark workflows, and their scripts |

## Commands

```sh
cargo fmt && stylua .                       # CI checks both; stylua.toml has the Lua style
cargo clippy --locked --all-targets --features bench -- -D warnings   # as in CI
git config core.hooksPath .githooks         # once per clone: check the format before a commit
cargo test --locked --lib                   # unit tests, fastest while iterating
cargo test --locked --test ui themes::      # one file of one suite
MOTE_LUA_TESTS=todo/ cargo test --locked --test plugins plugin_tests   # one plugin's Lua tests
cargo test --locked                         # everything; run before merging
cargo run --locked --                       # opens Mote; connect a model with /login
```

Test files compile into four suites, so few binaries are linked: `agent` and `ui` for the core, `plugins` for everything that needs a first-party plugin, and `bench`. List each new `tests/*.rs` file in one `tests/suites/*.rs` file. A plugin's own tests are Lua files in `plugins/NAME/tests/`, which need no listing and no compiling. [Testing](docs/design/testing.md) says what goes where. Tests need a C compiler and the SQLite 3 development library.

## Rules

- **Never call a real model in a test**, even when credentials or a local server are available. Use scripted replies or a fixture transport. A missing fixture must fail the test. ([0080](docs/decisions/0080-offline-model-tests.md))
- **No backward compatibility.** Mote is in active development: no aliases, no migrations, no readers for old data. Change the contract, update every caller and delete the old path.
- **Bundled Lua gets no private API.** Anything `bundled/` or `plugins/` can do, a user's plugin can do.
- **Rust provides capabilities and enforces invariants. Lua decides how those capabilities become features.** Rust owns execution, cancellation and the terminal. You should be able to explain a new extension API in terms of Mote even if you delete the plugin that motivated it.
- **Errors are `anyhow::Error`, or a `thiserror` type where code tells them apart.** Do not return a `String` as an error. Print an `anyhow::Error` with `{error:#}`, because `{error}` leaves out its causes. A library error whose text already has its cause, such as one from `mlua` or `image`, goes in as text, or the cause shows twice.
- **Rust must not name a plugin** beyond its entry in `src/extensions/assets.rs`.
- **Core tests must pass without optional plugins.** Test the engine and public API contracts in Rust, using fixture Lua where needed. Test plugin behaviour in Lua. Use integration and end-to-end tests to verify that real plugins work with Mote and each other.
- **Keep native scrollback.** Finished output leaves the live area, and routine redraws never revisit it.
- **Imported code keeps its attribution.** Record the commit, paths and changes under `third_party/`, with the licence. Codex is the first place to look for terminal code, and Pi for extension design.
- **Keep `FEEDBACK.md` in the main checkout up to date.** Move relevant items from Open Items to In Progress when work starts and to Closed Items once verified. Never commit this local file.
- Raise it with Kaleb when a change conflicts with one of these rules or an accepted decision.

## Worktrees

Keep the main checkout (`~/Projects/Mote`) on `main`. Work in a separate worktree on its own branch: `git worktree add .worktrees/<topic> -b <branch>`.

## Documentation

Docs describe Mote as it is now. Git keeps the history.

| What you have | Where it goes |
| --- | --- |
| A change to how something works | Edit its design doc in the same change |
| A settled choice with alternatives worth remembering | A new [decision record](docs/decisions/README.md). Only Kaleb accepts one |
| Something left to do | [Open work](docs/open-work.md), or a plan in `docs/plans/` if it needs one |
| A question that needs investigating | `docs/research/`, with sources, versions and dates |
| A prototype or benchmark | `experiments/`, with the command, environment and results |

- When a plan ships or a question is answered, move the lasting facts into the design doc and delete the file.
- Say what was measured or tested and what was not. Never present a planned check as a result.
- Check local Markdown links and run `git diff --check` after editing docs.
