# Working on Mote

Mote has a working headless core. Start with the [implementation plan](docs/implementation-plan.md) for the current phase and the [engineering specification](docs/engineering-spec.md) for component contracts. See [the brief](docs/brief.md), [research queue](docs/research/README.md) and [architecture](docs/design/architecture.md) for design context.

Follow the [reference strategy](docs/brief.md#reference-strategy): Codex for TUI architecture and reusable Rust infrastructure; Pi as the starting point for extensibility and plugin/extension architecture. Explain departures against Mote's requirements.

## Branches and worktrees

Keep the main checkout (`~/Projects/Mote`) on `main`. Do all work in a separate git worktree on its own branch, under the ignored `.worktrees/` directory: `git worktree add .worktrees/<topic> -b <branch>`. Do not switch the main checkout to another branch.

## Where work belongs

- Put question-driven investigations in `docs/research/`. Keep upstream walkthroughs in `docs/research/references/` and link them from the relevant question.
- Maintain the coherent system proposal in `docs/design/architecture.md`. Add `docs/design/proposals/` when a substantial alternative needs a separate discussion.
- Record settled architectural choices in `docs/decisions/`, with rationale and evidence. A recommendation in research is not an accepted decision.
- Put runnable prototypes in `experiments/`, each with a question, run instructions, and results. Let findings inform production crate boundaries.
- Put non-bundled plugins in the top-level `plugins/` directory. Bundle only essential plugins.

## Evidence and status

Distinguish observations, hypotheses, and recommendations. Give research and design documents a status and date. For upstream code, record the repository, inspected commit, paths, and method; use commit-pinned links where possible. For documentation, record the URL and access date. Mark missing provenance rather than inventing it.

Existing upstream notes were migrated from an unpinned 2026-12-16 snapshot. Reverify relevant claims before using them to settle a decision or import code. Preserve source attribution and record modifications for imported code.

Record benchmark environment, versions, workload, method, and reproducible commands. Planned experiments must stay marked as unrun until measurements exist. Update the research queue and architecture when findings change the proposal.

## Implementation and tests

Use the [implementation plan](docs/implementation-plan.md) to find the current phase, file owners and acceptance checks. For implementation, Astra 6.3 is the orchestrator. It settles shared contracts and verifies the integrated changes. Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for every worker, including implementation, integration, tests and fixes.

Mote is in active development. Do not add backward compatibility: no aliases for renamed APIs or tools, no migrations and no readers for old session data. Change the contract, update every caller and delete the old path.

[Unit and integration tests must never call a real LLM](docs/decisions/0080-offline-model-tests.md), even when a developer has credentials or a local inference server. Inject scripted responses or a fixture transport. Missing fixtures must fail the test without falling back to a provider.

Test files compile into three suites, so few binaries are linked: `agent`, `ui` and `bench`. List each new `tests/*.rs` file in one `tests/suites/*.rs` file. While iterating, run `cargo test --locked --lib` or one file with `cargo test --locked --test ui themes::`. Run the full suite before merging.

## Scope and checks

Preserve the project's stated Rust/Lua 5.4, extensibility, and native-scrollback direction. Surface conflicts with those goals explicitly. Keep the core execution mechanism separate from replaceable behavior; bundled defaults should use the same public extension contracts as user replacements.

Keep documents short and linked. Check local Markdown links and `git diff --check` after documentation changes. Run and record appropriate build or benchmark commands when changing an experiment; do not imply that documentation work verified upstream code or performance.
