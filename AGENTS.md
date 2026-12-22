# Working on Mote

Mote is in research and architecture design. Start with [the brief](docs/brief.md), [research queue](docs/research/README.md), and [proposed architecture](docs/design/architecture.md).

Current priority: core components, responsibilities, state ownership, and high-level data flow. Derive extension APIs and targeted experiments from that design.

Follow the [reference strategy](docs/brief.md#reference-strategy): Codex for TUI architecture and reusable Rust infrastructure; Pi as the starting point for extensibility and plugin/extension architecture. Explain departures against Mote's requirements.

## Where work belongs

- Put question-driven investigations in `docs/research/`. Keep upstream walkthroughs in `docs/research/references/` and link them from the relevant question.
- Maintain the coherent system proposal in `docs/design/architecture.md`. Add `docs/design/proposals/` when a substantial alternative needs a separate discussion.
- Maintain component identities and structural relationships in `docs/design/diagrams/model.c4`, with views and scenarios in `views.c4`. Follow the [diagram workflow](docs/design/diagrams.md). Update architecture prose alongside the model; run `npm run diagrams:check` and `npm run diagrams:export` after changes. Never hand-edit the generated diagram README.
- Record settled architectural choices in `docs/decisions/`, with rationale and evidence. A recommendation in research is not an accepted decision.
- Put runnable prototypes in `experiments/`, each with a question, run instructions, and results. Let findings inform production crate boundaries.

## Evidence and status

Distinguish observations, hypotheses, and recommendations. Give research and design documents a status and date. For upstream code, record the repository, inspected commit, paths, and method; use commit-pinned links where possible. For documentation, record the URL and access date. Mark missing provenance rather than inventing it.

Existing upstream notes were migrated from an unpinned 2026-12-16 snapshot. Reverify relevant claims before using them to settle a decision or import code. Preserve source attribution and record modifications for imported code.

Record benchmark environment, versions, workload, method, and reproducible commands. Planned experiments must stay marked as unrun until measurements exist. Update the research queue and architecture when findings change the proposal.

## Implementation and tests

Use the [implementation plan](docs/implementation-plan.md) to find the current phase, file owners and acceptance checks. For implementation, Astra 6.3 is the orchestrator. It settles shared contracts and verifies the integrated changes. Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for every worker, including implementation, integration, tests and fixes.

[Unit and integration tests must never call a real LLM](docs/decisions/0080-offline-model-tests.md), even when a developer has credentials or a local inference server. Inject scripted responses or a fixture transport. Missing fixtures must fail the test without falling back to a provider.

## Scope and checks

Preserve the project's stated Rust/Luau, extensibility, and native-scrollback direction. Surface conflicts with those goals explicitly. Keep the core execution mechanism separate from replaceable behavior; bundled defaults should use the same public extension contracts as user replacements.

Keep documents short and linked. Check local Markdown links and `git diff --check` after documentation changes. Run and record appropriate build or benchmark commands when changing an experiment; do not imply that documentation work verified upstream code or performance.
