# Working on Mote

Mote is a terminal coding agent: a Rust core with Lua 5.4 extensions. Read the [architecture](docs/design/architecture.md) before changing how components interact, and the matching [design doc](docs/README.md) before changing one of them. [Open issues](https://github.com/Prometheus1400/Mote/issues) list what is left to do.

**Before editing a file**, read each `AGENTS.md` from the root of the worktree you're editing down to the file's directory, in order. More specific instructions take precedence. Mote loads instructions down to its working directory, so starting at the root won't give you the rules for [`src/`](src/AGENTS.md), [`bundled/`](bundled/AGENTS.md), [`plugins/`](plugins/AGENTS.md) or [`tests/`](tests/AGENTS.md). For Rust files beside their module directories, follow the [module guide](src/AGENTS.md) too.

## Designing changes

- **Give each fact one owner.** For example, the session says when a turn ends. A client can't infer that from an empty queue.
- **Trace the change from producer to consumer.** For a tool result, check what the user sees, what the next request says and what survives reopening the session.
- **Prefer fewer concepts.** Reuse what fits. Add an abstraction when it removes complexity or enforces a rule. Delete the path it replaces.
- **Make invalid states hard to express.** Choose types that carry exactly the data each case needs.
- **Design for long sessions.** Ask what an operation copies, serializes, revisits and keeps alive. Routine work should depend on the active task, not the age of the session.
- **Test the guarantee.** A different implementation that keeps the same promise should usually pass the same test.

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
| `docs/book/` | The user manual. With the plugin READMEs it makes the site |
| `assets/` | The particle mark and the brand colours |
| `bundled/` | Lua that Mote needs or ships as a component: context, store, themes and the effort key |
| `plugins/` | First-party plugins with their Lua tests, built only on the public API and installed from git. List each in `mote-plugins.json` |
| `types/mote.lua` | The public Lua API. Its comments are [the reference on the site](docs/design/testing.md#the-lua-api-reference). Update it with every API change, and [the guide](docs/book/writing-extensions.md) when an example changes |
| `examples/` | A session store in Lua, tested by the `agent` suite |
| `tests/` | Integration tests, grouped by `tests/suites/` |
| `experiments/` | Prototypes and benchmarks, with their results |
| `.github/` | CI: the offline test and benchmark workflows, the check of pull request titles, the release workflow, and their scripts |
| `install.sh`, `CHANGELOG.md` | The installer that users run, and the release notes |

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

[Testing](docs/design/testing.md) says what goes where. Tests need a C compiler and the SQLite 3 development library.

## Rules

- **Never call a real model in a test**, even when credentials or a local server are available. Use scripted replies or a fixture transport. A missing fixture must fail the test. ([0080](docs/decisions/0080-offline-model-tests.md))
- **No backward compatibility.** This holds through the beta, for saved sessions too: no aliases, no migrations, no readers for old data. Change the contract, update every caller and delete the old path.
- **Bundled Lua gets no private API.** Anything `bundled/` or `plugins/` can do, a user's plugin can do.
- **Rust provides capabilities and enforces invariants. Lua decides how those capabilities become features.** Rust owns execution, cancellation and the terminal. You should be able to explain a new extension API in terms of Mote even if you delete the plugin that motivated it.
- **Errors are `anyhow::Error`, or a `thiserror` type where code tells them apart.** Do not return a `String` as an error. Print an `anyhow::Error` with `{error:#}`, because `{error}` leaves out its causes. A library error whose text already has its cause, such as one from `mlua` or `image`, goes in as text, or the cause shows twice.
- **Rust must not name a plugin** beyond its entry in `src/extensions/assets.rs`. This holds for tests too.
- **A change to one plugin stays in `plugins/NAME/`**, its tests included, which are Lua. Other folders follow only when something it offers them changes: rows, exports, events, or an option that a look sets. If it breaks a test elsewhere that asserts how this plugin draws or behaves, that test is coupled to it: move it, don't update its expected text. ([tests/](tests/AGENTS.md))
- **Keep native scrollback.** Finished output leaves the live area, and routine redraws never revisit it.
- **Imported code keeps its attribution.** Record the commit, paths and changes under `third_party/`, with the licence. Codex is the first place to look for terminal code, and Pi for extension design.
- **Never suppress a lint or weaken a lint setting only to make CI pass.** Fix the cause. If following the lint would make the code worse, put `#[expect(clippy::name, reason = "…")]` on the smallest item and give the tradeoff. Remove an expectation once it is no longer met; don't replace it with `#[allow]`. A change to lint settings, or a broad exception, is reviewed on its own merits.
- Raise it with Kaleb when a change conflicts with one of these rules or a settled design choice.

## Worktrees

Keep the main checkout (`~/Projects/Mote`) on `main`. Work in a separate worktree on its own branch: `git worktree add .worktrees/<topic> -b <branch> origin/main`, after `git fetch`.

## Pull requests

When a PR changes what users see in the terminal, use the [TUI screenshot skill](.agents/skills/tui-pr-screenshot/SKILL.md) to capture and attach the affected state to the description.

Every change reaches `main` through a pull request that is squashed into one commit. Never push to `main` or merge into it locally.

**When asked to implement something, go all the way to an open pull request.** Don't stop at uncommitted or local commits: commit, push and open it without waiting to be asked. Merging still waits for Kaleb.

1. Push the branch and open the pull request with `gh pr create`.
2. Wait for the `ci` and `title` checks: `gh pr checks`. Fix what fails. Never weaken a test or a check to get past it. The tests run on macOS only every night and for a release. For a change that depends on the system, run them on a Mac first, or start them with `gh workflow run rust.yml --ref BRANCH`.
3. Merge only when Kaleb asks: `gh pr merge --squash`. Then update the main checkout with `git pull --ff-only`, and remove the worktree and the branch. Git does not see a squashed branch as merged, so this takes `git branch -D`; first check that the pull request is merged and the branch has nothing newer.

**Stack pull requests that depend on each other**, with the [`gh stack` extension](https://github.com/github/gh-stack): one branch and pull request per change, each based on the one below. After changing a lower branch, run `gh stack rebase`, check the branches above again and `gh stack push`. A stack merges from the bottom, and merging a pull request takes every open one below it. So check `ci`, `title` and review for that whole range, and ask Kaleb to approve the range. Merge it with `gh stack merge NUMBER --squash`, where NUMBER is the top pull request of the range; it does not ask before merging when it is not run from a terminal, so never run it before Kaleb approves. Each pull request becomes one commit.

**The title becomes the commit on `main`, and release notes will be made from those.** Write `type: What changed`, or `type(scope): What changed`, for someone who uses Mote:

| Type | For | In release notes |
| --- | --- | --- |
| `feat`, `fix`, `perf` | Something new, a repair, or a speedup that users notice | Yes |
| `refactor`, `docs`, `test`, `ci`, `build`, `chore`, `revert` | Everything else | No |

- For a change to one plugin, the scope is its folder in `plugins/`: `feat(vim): Add text objects`.
- `!` before the colon marks a change that breaks a plugin, a configuration, a command or saved sessions: `feat!: Rename mote.ui.row`. It is always in the notes.
- **End the description of such a pull request with a `BREAKING CHANGE:` footer** that says what the user has to do. It goes into the notes word for word, under the title, so write it for someone who uses Mote, and nobody edits it at the release. Only the "Generated with" line may follow. A line in it that starts like `Note: ` ends the footer, so use bullets:

  ```text
  BREAKING CHANGE: If you restyle `mote.dock`:

  - Rename `facts` to `fields` in what `inspect` returns.
  ```
- Commits on the branch can have any message.

Never change the repository's settings, rules or secrets, or publish a release, unless Kaleb asks for that. You use Kaleb's GitHub login, so GitHub will not stop you.

## Releases

Use the [Mote release skill](.agents/skills/mote-release/SKILL.md) when preparing, validating, or publishing a release.

**Merging a release pull request cuts a release branch, validates it, and publishes it when validation passes.** Change the version in `Cargo.toml` only in a release pull request, when Kaleb asks for a release. Leave merging it to Kaleb unless told to. A passing candidate starts `Publish release` automatically; dispatch it by hand only to resume a failed upload or when the automatic run does not start. [Releasing](docs/design/releasing.md) has the steps.

## Documentation

Docs describe Mote as it is now. Git keeps the history. [`docs/decisions/`](docs/decisions/README.md) is an archive from the initial build: keep its files and links working, add no new records, and mark nothing superseded in them.

| What you have | Where it goes |
| --- | --- |
| A change to how something works | Edit its design doc in the same change |
| A change that users see | Edit the manual in `docs/book/` or the plugin's README in the same change. Their examples are [tested](docs/design/testing.md#examples-in-the-documentation) |
| A settled choice with alternatives worth remembering | Explain it in its design doc in `docs/design/`, with why the alternatives lost. For a contentious change, put the reasoning in the pull request description, which the squash commit keeps |
| Something left to do | An issue on [GitHub](https://github.com/Prometheus1400/Mote/issues); 1.0.0 work goes in the [1.0.0 milestone](https://github.com/Prometheus1400/Mote/milestone/1) |
| A question that needs investigating | The issue or pull request it informs, with sources, versions and dates; lasting facts go in the design doc |
| A prototype or benchmark | `experiments/`, with the command, environment and results |

- Say what was measured or tested and what was not. Never present a planned check as a result.
- Check local Markdown links and run `git diff --check` after editing docs.
