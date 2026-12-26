# Research queue

**Active research · Updated 2026-12-26**

The [UI test audit](test-audit-ui.md) records the redundant and weak UI tests removed or strengthened in the clone-based cleanup.

The [gap checklist](specification-gap-checklist.md) covers all 33 findings from the [DeepSeek review](specification-gap-review.md). The [readiness review](implementation-readiness.md) identifies what to prove in the [first implementation milestone](../implementation/first-turn.md).

The [extension design review](extension-simplification.md) led to native Rust tools, explicit plugin specs and one active session per process.

The [specification review](spec-review.md) identified three contracts for the full agent.

1. [Model access](model-access.md) — the [OpenAI adapter](../decisions/0066-openai-responses-adapter.md) reports ChatGPT limits and [leaves billing changes to the user](../decisions/0067-explicit-billing-switch.md).
2. [Commands](command-routing.md) — [Decision 0068](../decisions/0068-shared-command-registry.md) shares Rust’s built-in and extension command registry across frontends. [Decision 0069](../decisions/0069-command-replacements.md) applies existing replacement rules to built-in names in terminal and headless clients.
3. [Interrupted batches](interrupted-batches.md) — [Decision 0075](../decisions/0075-turn-boundaries.md) keeps real results, records what happened to unfinished calls and confirms the save before reporting interruption.

The session [collects prompt contributions](../decisions/0079-prompt-timing.md) once per agent step. The context manager [chooses messages and history references](../decisions/0077-context-input.md) within the [budget Rust provides](../decisions/0078-request-budget.md).

The [first engineering draft](../engineering-spec.md) follows one edit through all eight components. The [session and loop draft](../design/session-runtime-and-agent-loop.md) uses [one Tokio task per open session](../decisions/0034-session-task.md). [Normal completion waits for a confirmed save](../decisions/0035-confirm-save-before-completion.md).

[Decision 0043](../decisions/0043-bundled-context-summaries.md) places bundled summaries in history. [Decision 0044](../decisions/0044-bundled-compaction.md) covers automatic and manual compaction. [Replacement managers](../design/context-and-session-store.md#replacing-the-context-manager) control their own strategy and storage.

## Decisions for the draft

| Question | What the spec needs to say | Starting point |
| --- | --- | --- |
| [Save confirmation](session-and-context.md#when-should-a-turn-count-as-complete) | Accepted results are readable immediately. Normal completion waits for the last save. | [Decision 0035](../decisions/0035-confirm-save-before-completion.md) |
| [Model requests](../design/model-layer-and-loop.md) | Only successful whole responses supply calls for execution. | [Decision 0036](../decisions/0036-whole-response-before-dispatch.md) and [source comparison](references/model-streams.md) |
| [Retries](../design/model-layer-and-loop.md#if-the-connection-drops) | The model layer identifies transient failures. The loop limits retries and reports progress. | [Decision 0037](../decisions/0037-bounded-model-retries.md) |

[Decision 0038](../decisions/0038-nested-tool-visibility.md) extends Code Mode visibility to all child calls. [Decision 0039](../decisions/0039-inherit-code-mode-availability.md) applies script availability throughout the call chain.

[Decision 0040](../decisions/0040-luau-configuration.md) makes `init.luau` the user configuration entry point. [Decision 0041](../decisions/0041-inline-extensions.md) gives it the full public extension API. The [shortcut example](../design/extension-host.md#personal-customizations) shows how to move an inline registration into a standalone extension.

[Independent checks](../decisions/0053-independent-completion-checks.md) can request another step together. [Each extension decides when to stop asking](../decisions/0054-extension-stopping-rules.md).

[Decision 0070](../decisions/0070-native-tool-defaults.md) implements the [five default tools](../engineering-spec.md#what-ships-with-mote) in Rust. Luau plugins can replace each one independently.

## Investigation index

The [roadmap](../roadmap.md) links the earlier comparisons. Checks below refer to the [experiment backlog](../../experiments/README.md). Existing Pi results cover the reference setup only.

| Stage | Question | Decision informed | Next investigation | Status |
| --- | --- | --- | --- | --- |
| Review | [UX gaps](ux-gaps.md) | Which missing terminal behaviours to build first | Confirm the ranking and the open decisions in the [ten plans](../implementation/ux/README.md) | Ranked from source reading; nothing accepted |
| Implement | [First-class reasoning effort](reasoning-effort.md) | Typed session effort, supported-level cycling and provider continuation | Complete the [delivery contracts and acceptance checks](../implementation/reasoning-effort.md), using [capability evidence](references/effort-capabilities.md) | [0085](../decisions/0085-first-class-effort.md) accepted; offline implementation landed 2026-12-26. Live compatibility unverified |
| Plan | [Vim motions plugin](vim-motions.md) | Editor contract additions and plugin scope | Follow the [proposed plan](../implementation/vim-motions.md) from `main` at `ba48585` | [Probe run](../../experiments/07-vim-editor-contract/README.md); not accepted |
| Review | [Specification gaps](specification-gap-review.md) | Cross-component contracts | Validate the settled contracts in implementation | [All 33 addressed](specification-gap-checklist.md) |
| Review | [Interrupted batches](interrupted-batches.md) | What history and the next model request contain after cancellation | Capture the request after a skipped call and an unresolved write; reopen and fork the result | [Contract recorded](../decisions/0075-turn-boundaries.md), integration check pending |
| Validate | [Command routing](command-routing.md) | How slash commands reach their owners | Check that terminal and headless clients choose the same handler for `fork` in either plugin load order | [Decision 0068](../decisions/0068-shared-command-registry.md) shares the registry across frontends. [Decision 0069](../decisions/0069-command-replacements.md) applies replacement rules to built-in names |
| Review | [Model access](model-access.md) | Luau access to model requests and results | Clarify provider coverage, login flows and credential storage | [Decision 0066](../decisions/0066-openai-responses-adapter.md) selects one OpenAI Responses adapter. [Decision 0067](../decisions/0067-explicit-billing-switch.md) requires an explicit switch to API billing after a reported plan limit. Other providers and individual crates remain open |
| Draft | [System architecture](system-architecture.md) | Components, state ownership, and coordination | Check cancellation during retry when integrating a provider | [Explicit contracts accepted](../decisions/0007-session-turn-ownership.md) |
| Validate | [Project instructions and skills](project-guidance.md) | Discovery and prompt size | [Compare discovery cost and prompt size](project-guidance.md#what-to-check-later) | [Luau ownership](../decisions/0061-project-guidance.md) and [bundled defaults](../decisions/0062-guidance-defaults.md) accepted |
| Validate | [Model instructions](instructions.md) | How project and tool guidance reaches a replacement context manager | [Switch the editor and context manager independently](../design/context-and-session-store.md#checks-for-implementation) | [Independent builder](../decisions/0059-independent-prompt-builder.md) and [extension contributions](../decisions/0060-prompt-contributions.md) accepted |
| Validate | [Reversible working memory](references/context-reuse.md#bili--restore-details-from-a-summarized-range) | Can a Lua manager guide profitable folds and recall evidence after resume and fork? | [Reminder source trace](references/context-reuse.md#what-triggers-a-reminder-in-pi), [Phase 10 work orders](../implementation/memory-parity.md) and [offline probe](../../experiments/06-session-resume/memory.md) | Accepted-scope policy, three adapter wire formats and SQLite/JSONL recall/reload/forks pass offline checks; see the [verification record](../implementation/memory-parity-runbook.md#completion-record). Terminal echoes, provider-overflow forwarding and broader performance remain open; search measurements cover early hits only. |
| Validate | [Session and context](session-and-context.md) | History, model input, and persistence responsibilities | Validate transactional writes and optimized retrieval fallback, including pending writes | [Separate contracts](../decisions/0002-separate-context-and-storage.md), [SQLite default](../decisions/0083-bundled-sqlite-session-store.md), and [host-owned model selection](../decisions/0084-host-owned-model-selection.md) accepted; [JSONL](../decisions/0045-bundled-jsonl-store.md) remains an explicit option |
| Validate | [Tool approvals](tool-approvals.md) | Full access and optional extension checks | [Check direct and nested calls with and without a blocking plugin](../design/tool-system.md#checks-for-implementation) | [Full access by default accepted](../decisions/0063-full-tool-access.md) |
| Draft | [Tool system](tool-system.md) | Tool definition, execution, progress and outcomes | Verify the [tool contract](../design/tool-system.md#checks-for-implementation) during implementation | [Sequential direct calls and Code Mode](../decisions/0009-code-mode-and-sequential-calls.md) and [nested calls](../decisions/0010-nested-tool-calls.md) accepted |
| Detail | [Bundled coding tools](coding-tools.md) | File operations, shell and search | Check implementations against the [five-tool contract](../decisions/0070-native-tool-defaults.md) | [Pi and Codex comparison](references/coding-tools.md) and [isolated edit checks](../../experiments/04-rust-reuse/edit-matching.md) complete |
| Draft | [Extension host](../design/extension-host.md) | Entry points, options, setup and live session bindings | [Check startup and reload](../design/extension-host.md#checks-for-implementation) | [Programmable configuration](../decisions/0040-luau-configuration.md), [startup defaults](../decisions/0056-bundled-defaults.md) and [packaging](../decisions/0057-embedded-luau-defaults.md) accepted |
| Draft | [Extension roles and replaceable services](replaceable-services.md) | Observation, influence and replacement | Verify selection across different load orders during implementation | [Roles](../decisions/0008-extension-roles.md) and [replacement selection](../decisions/0042-select-replacements.md) accepted |
| Validate | [MCP client](tool-system.md#mcp-as-a-tool-source) | External tools and extension checks | Verify direct and Code Mode calls with a test server | [Native client accepted](../decisions/0033-native-mcp-client.md), [rmcp proposed](../design/source-map.md#mcp-client) |
| Validate | [Completion checks](continuation.md) | How extensions request another step | [Check feedback delivery when one extension throws](../design/session-runtime-and-agent-loop.md#what-still-needs-proof) | [Independent checks](../decisions/0053-independent-completion-checks.md), [stopping rules](../decisions/0054-extension-stopping-rules.md) and [error handling](../decisions/0055-completion-check-errors.md) accepted |
| Validate | [Turn control](turn-control.md) | Steering, cancellation and completion | [Scripted ordering passed](../../experiments/05-session-loop/README.md). Verify actual requests in experiment 02 | [Steering timing](../decisions/0006-steering-after-tool-batches.md), [turn ownership](../decisions/0007-session-turn-ownership.md) and [cancellation grace period](../decisions/0032-cancellation-grace-period.md) accepted |
| Validate | [Rust–Luau extension execution](rust-luau-boundary.md) | Loading, VM ownership, async callbacks and cleanup | Verify cleanup when a callback catches cancellation or fails | [Shared VM](../decisions/0014-shared-luau-runtime.md), [idle-only reload](../decisions/0015-idle-only-reload.md), [load failures](../decisions/0016-extension-load-failures.md), [cooperative execution](../decisions/0017-cooperative-luau-callbacks.md) and [Rust-owned cancellation](../decisions/0018-rust-owned-cancellation.md) accepted |
| Validate | [Code Mode](code-mode.md) | Script runtime, tool availability and results | Evaluate rquickjs with concurrent reads and cancellation | [In-process JavaScript](../decisions/0013-in-process-code-mode.md), [result split](../decisions/0011-code-mode-results.md) and [tool availability](../decisions/0012-tool-availability.md) accepted |
| Validate | [Event sourcing and recovery](event-sourcing.md) | Saved values, replay and extension state | Compare checkpoint recovery in experiment 02 | [Extension entries accepted](../decisions/0004-extension-history-entries.md), replay details open |
| Validate | [Extension communication](extension-communication.md) | Notifications, provider discovery and calls | Check discovery with a replacement dock and a headless consumer | [Events and exports](../decisions/0027-extension-communication.md), [session scope](../decisions/0028-session-local-communication.md), [queued delivery](../decisions/0029-queued-custom-events.md) and [host discovery](../decisions/0030-host-managed-provider-discovery.md) accepted. [Pi checks](../../experiments/02-replaceable-services/README.md) run, Mote untested |
| Validate | [UI layout](ui-layout.md) | Placement and ownership | Check execution and delivery with both widgets hidden or replaced | [Area ordering](../decisions/0024-widget-ordering.md) and [bundled widgets](../decisions/0025-working-and-queue-widgets.md) accepted, [Pi replacement check run](../../experiments/03-inline-terminal-rendering/widget-order.md) |
| Validate | [UI components](ui-components.md) | Layout, drawing and interaction | [Check selection, focus and action routing across refreshes](../design/frontend.md#checks-for-implementation) | [Drawing](../decisions/0021-components-and-styled-lines.md), [scoped actions](../decisions/0022-scoped-ui-actions.md), [shortcut precedence](../decisions/0023-shortcut-precedence.md) and [declarative views](../decisions/0049-declarative-extension-views.md) accepted |
| Validate | [Frontend and session](frontend-session.md) | How history and live updates meet | [Finish an edit while the initial page loads](../design/frontend.md#checks-for-implementation) | [Snapshot and subscription accepted](../decisions/0046-frontend-snapshot-and-subscription.md) |
| Validate | [Frontend and terminal rendering](terminal-rendering.md) | Session events, extension views and native scrollback | [Count widget callbacks and terminal writes separately](../design/frontend.md#checks-for-implementation) | [Two transcript views](../decisions/0019-immutable-scrollback-and-transcript-viewer.md), [live tool grouping](../decisions/0020-live-tool-groups.md), [streaming blocks](../decisions/0047-streaming-markdown.md) and [view reuse](../decisions/0048-reuse-live-views.md) accepted |
| Validate | [Source and crate guide](../design/source-map.md) | Rust dependencies and reusable code | Check provider tool streams, metadata and authentication | [Two Codex utilities and dependency set checked](../../experiments/04-rust-reuse/README.md). Production choices open |
| Validate | [Composer](composer.md) | Editing behavior, autocomplete and input routing | [Check focus, mode changes and shortcut conflicts](../design/frontend.md#checks-for-implementation) | [Editing](../decisions/0026-composer-editing-behavior.md), [ranking](../decisions/0031-autocomplete-ranking.md), [menu input](../decisions/0050-composer-menu-input.md), [Interrupt](../decisions/0051-interrupt-shortcut.md) and [input order](../decisions/0052-input-precedence.md) accepted |
| Detail | [Mutable session state](mutable-session-state.md) | Pending work and extension storage | Identify a need for mutable values beyond the in-memory queue | [In-memory queue accepted](../decisions/0005-queued-follow-ups.md), general API open |
| Detail | [Logical session history](session-history.md) | Session identity and forks | Revisit shared history retention when choosing a backend | [Linear history accepted](../decisions/0003-linear-history-and-forks.md) |

## Reference notes

- [Tool approvals](references/tool-approvals.md) compares terminal prompts, programmatic replies and unattended runs.
- [Project instructions and skills](references/project-guidance.md) traces local file discovery and when skill text reaches the model.
- The [model instructions comparison](references/instructions.md) follows project files and tool guidance into model requests.
- [Bundled defaults](references/bundled-defaults.md) traces first launch, packaging and overrides in Pi, Neovim, Yazi and WezTerm.

- [Reusing context](references/context-reuse.md) compares Pi, Pi Durable, Codex and Bili on history access, recovery and selecting relevant ranges.
- [Alma postmortems](references/alma-postmortems.md) extracts failure cases for compaction continuity, cancellation, memory fallback and truthful completeness receipts.

- [Codex](references/codex.md): primary reference for TUI architecture, streaming/scrollback rendering, frontend–runtime separation, and reusable Rust infrastructure.
- [Pi](references/pi.md): starting point for modular agent libraries, extensibility, and plugin/extension architecture.
- [Pi extension contracts](references/pi-extension-contracts.md) traces listener responses, tool checks and registration conflicts at a pinned revision.
- [Model access](references/model-access.md) compares Pi extension calls, Codex compaction and title generation, and the Rust crate candidate.
- [Pi effort](references/pi-effort.md) traces supported levels, Shift+Tab, persistence, public controls and provider continuation at a pinned revision; [capability evidence](references/effort-capabilities.md) records exact-model metadata and provider documentation.

The [core test audit](test-audit-core.md) records which non-UI tests were merged, added or left out, and the bugs found on the way.

Follow the [reference strategy](../brief.md#reference-strategy) when choosing what to study or adapt. Compare other subsystems across both projects where useful.

The two overviews above are from an unpinned 2026-12-16 snapshot. The [one-request trace](references/one-request.md), [history and context comparison](references/history-and-context.md), [logical history walkthrough](references/logical-history.md) and [state recovery walkthrough](references/state-recovery.md) pin both revisions for the paths they cover.

## Completing an investigation

State the question and criteria, present evidence with provenance, distinguish findings from hypotheses, and explain the design implication or next experiment. Link raw logs and runnable artifacts rather than filling the document with them.

Update this queue when the next action or conclusion changes. Feed recommendations into the [architecture](../design/architecture.md); record a choice in [decisions](../decisions/README.md) once it is settled. Create additional topic files when a concrete question needs investigation.
