# Mote

A fast, terminal-native coding agent with a minimal Rust core and replaceable Lua 5.4 extensions.

## Run Mote

Build and run from this repository with a Rust toolchain:

```sh
cargo run --locked --
cargo run --locked -- --help
```

The interactive terminal is the default. Headless mode accepts prompts from stdin or one `--prompt TEXT` turn:

```sh
cargo run --locked -- --headless --prompt "Hello"
```

Without a configured provider, the launcher uses its offline scripted model and makes no network requests. Choose a model with `--model MODEL_ID` when needed; route precedence is explicit CLI model, saved session selection, configured default, then unconfigured. While idle, change the session model with `/models`; Mote records and confirms that selection before switching routes. CLI and global-default choices do not create session records. `--help` lists connection flags and model route:

```sh
cargo run --locked -- --connection api-key --model MODEL_ID
cargo run --locked -- --login chatgpt
cargo run --locked -- --connection chatgpt --model MODEL_ID
```

Sessions default to `.mote/store`; `--store DIR` overrides the root. The bundled SQLite store is the default; JSONL remains available explicitly in `init.lua` with `return {{name='bundled.store',opts={backend='jsonl'}}}`. Only the selected backend discovers sessions; switching backends does not convert history. See the [session-resume storage measurements](experiments/06-session-resume/README.md) and separately scoped [interactive startup/resume measurements](experiments/06-session-resume/interactive/README.md). Per-user configuration resolves under `XDG_CONFIG_HOME/mote` (or `~/.config/mote`): `settings.json`, `theme.json` and `init.lua`. `--init PATH` overrides the configuration entry point. Credentials use `XDG_DATA_HOME/mote` and cached model catalogs use `XDG_CACHE_HOME/mote`, falling back under `HOME`. There is no legacy location or `.luau` filename fallback or migration. First-party presets and the effort key live in [`plugins/`](plugins/README.md). The colour themes (`bundled/themes/`), the required context and session-store pieces stay in `bundled/`. All of them need no configuration.

## Start here

Read the [engineering specification](docs/engineering-spec.md) for the main turn and component contracts. The [architecture](docs/design/architecture.md) shows the components, where extensions fit and how one edit finishes.

The [implementation plan](docs/implementation-plan.md#detailed-implementation-plans) links nine worker plans and the in-progress [Lua 5.4 runtime migration](docs/implementation/lua-runtime.md). The [readiness review](docs/research/implementation-readiness.md) explains what the experiments have established and what still needs proof. The [source map](docs/design/source-map.md) links to Codex and Pi code, proposed Rust crates and [compatibility checks](experiments/04-rust-reuse/README.md).

- [Session runtime and agent loop](docs/design/session-runtime-and-agent-loop.md) — first detailed component draft, with a [Rust experiment](experiments/05-session-loop/README.md).
- [Model layer and agent loop](docs/design/model-layer-and-loop.md) — when a streamed tool call can run and what happens on disconnect.
- [Tool system](docs/design/tool-system.md) — registration, replacement, checks, nested calls and what the UI can inspect.
- [Extension host](docs/design/extension-host.md) — how a Lua 5.4 extension loads, shares state with a footer and reloads.
- [Context manager and session store](docs/design/context-and-session-store.md) — what the model can see, how compaction works and what survives a fork.
- [Project brief](docs/brief.md): goals, constraints, and success criteria.
- [Earlier review](docs/research/architecture-review.md) — how decisions 0001–0031 held up during a single edit.
- [Engineering specification roadmap](docs/roadmap.md) — investigations and references behind the design.
- [Research queue](docs/research/README.md): architectural questions and next investigations.
- [Architecture](docs/design/architecture.md): system boundaries and turn flow.
- [Decision records](docs/decisions/README.md): accepted choices and their rationale.
- [Experiment backlog](experiments/README.md): follow-up prototypes for specific architectural uncertainties.

Normal completion [waits for the session store](docs/decisions/0035-confirm-save-before-completion.md). Tools [wait for a successful model response](docs/decisions/0036-whole-response-before-dispatch.md).

## Working approach

Research answers a question with evidence. Design proposes how Mote should work. Decision records capture choices once made. Experiments test uncertain assumptions before they become architecture.

The original notes have moved: `NOTES.md` into the brief and architecture, `ARCHITECTURE_REFERENCES.md` into research references and architecture, and `REUSE_AND_DEPENDENCIES.md` into the research shortlist and experiment queue. Existing upstream findings retain their 2026-12-16 snapshot date; they were not reverified during this restructure.
