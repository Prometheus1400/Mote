# Mote

A fast, terminal-native coding agent with a minimal Rust core and replaceable Luau extensions.

Mote is in research and architecture design. There is no runnable agent yet.

## Start here

Read the [engineering specification](docs/engineering-spec.md) for the main turn and component contracts. The [three architecture diagrams](docs/design/diagrams.md) show the components, where extensions fit and how one edit finishes.

The [implementation plan](docs/implementation-plan.md#detailed-implementation-plans) links all six worker plans. Start with the [first-turn assignments](docs/implementation/first-turn.md) and [Rust interfaces](docs/implementation/first-turn-contracts.md). The [readiness review](docs/research/implementation-readiness.md) explains what the experiments have established and what still needs proof. The [source map](docs/design/source-map.md) links to Codex and Pi code, proposed Rust crates and [compatibility checks](experiments/04-rust-reuse/README.md).

- [Session runtime and agent loop](docs/design/session-runtime-and-agent-loop.md) — first detailed component draft, with a [Rust experiment](experiments/05-session-loop/README.md).
- [Model layer and agent loop](docs/design/model-layer-and-loop.md) — when a streamed tool call can run and what happens on disconnect.
- [Tool system](docs/design/tool-system.md) — registration, replacement, checks, nested calls and what the UI can inspect.
- [Extension host](docs/design/extension-host.md) — how a Luau extension loads, shares state with a footer and reloads.
- [Context manager and session store](docs/design/context-and-session-store.md) — what the model can see, how compaction works and what survives a fork.
- [Project brief](docs/brief.md): goals, constraints, and success criteria.
- [Earlier review](docs/research/architecture-review.md) — how decisions 0001–0031 held up during a single edit.
- [Engineering specification roadmap](docs/roadmap.md) — investigations and references behind the design.
- [Research queue](docs/research/README.md): architectural questions and next investigations.
- [Proposed architecture](docs/design/architecture.md): current system boundaries and turn flow.
- [Decision records](docs/decisions/README.md): accepted choices and their rationale.
- [Experiment backlog](experiments/README.md): follow-up prototypes for specific architectural uncertainties.

Normal completion [waits for the session store](docs/decisions/0035-confirm-save-before-completion.md). Tools [wait for a successful model response](docs/decisions/0036-whole-response-before-dispatch.md).

## Working approach

Research answers a question with evidence. Design proposes how Mote should work. Decision records capture choices once made. Experiments test uncertain assumptions before they become architecture.

The original notes have moved: `NOTES.md` into the brief and architecture, `ARCHITECTURE_REFERENCES.md` into research references and architecture, and `REUSE_AND_DEPENDENCIES.md` into the research shortlist and experiment queue. Existing upstream findings retain their 2026-12-16 snapshot date; they were not reverified during this restructure.
