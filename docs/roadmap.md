# From architecture research to Mote’s engineering specification

**First specification draft available · Updated 2026-12-20**

This is the research roadmap. For delivery order and worker assignments, use the [implementation plan](implementation-plan.md). The [readiness review](research/implementation-readiness.md) recommends testing the [scripted README turn](implementation/first-turn.md) first.

The [extension review](research/extension-simplification.md) settles plugin setup and one active session per process. [Decision 0075](decisions/0075-turn-boundaries.md) settles the [interrupted batch](research/interrupted-batches.md) from the earlier review.

The [model access investigation](research/model-access.md) covers [direct Luau requests](decisions/0064-direct-model-requests.md), [Rust-managed authentication](decisions/0065-provider-authentication.md), and the [dedicated OpenAI Responses adapter](decisions/0066-openai-responses-adapter.md). It serves OpenAI API keys and ChatGPT plan access through Sign in with ChatGPT. Mote will use a shared crate for other providers. The [crate choices](design/source-map.md#rust-stack) remain open.

Start with the [engineering specification](engineering-spec.md) and the [source and crate guide](design/source-map.md). The investigations below explain how the component contracts developed.

The first detailed [component draft](design/session-runtime-and-agent-loop.md) traces commands and results between the session and the loop. [Experiment 05](../experiments/05-session-loop/README.md) exercises the proposed handoff with scripted inputs. [Decision 0034](decisions/0034-session-task.md) settles scheduling. [Decision 0035](decisions/0035-confirm-save-before-completion.md) requires a confirmed save before normal completion. [Decision 0036](decisions/0036-whole-response-before-dispatch.md) requires a successful whole response before tool execution. The [model layer draft](design/model-layer-and-loop.md) compares [Pi and Codex](research/references/model-streams.md) and explains [bounded automatic retries](decisions/0037-bounded-model-retries.md) within a step.

The [tool system spec](design/tool-system.md) follows calls from registration to execution, history and presentation. [Decision 0038](decisions/0038-nested-tool-visibility.md) keeps all nested calls inspectable. The [source comparison](research/references/tool-execution.md#inputs-results-and-blocked-calls) connects Pi’s result fields and Codex’s handling of blocked calls to the draft.

The [extension host draft](design/extension-host.md) follows an edit counter from setup to idle reload. [Decision 0040](decisions/0040-luau-configuration.md) combines explicit loading and optional directory discovery in `init.luau`, drawing on [Pi and the local Neovim setup](research/references/extension-runtime.md#programmable-configuration).

[Decision 0041](decisions/0041-inline-extensions.md) allows personal customizations directly in `init.luau`. The [host example](design/extension-host.md#personal-customizations) uses the same shortcut registration in both forms.

[Decision 0042](decisions/0042-select-replacements.md) lets a single replacement take over automatically. Users can [pin a role](design/extension-host.md#selecting-a-replacement) before or after another replacement is installed.

The [context and store draft](design/context-and-session-store.md) traces an edit through a warm request, a cold resume and a fork. [Four reference paths](research/references/context-reuse.md) inform the proposed history reader. [Decision 0043](decisions/0043-bundled-context-summaries.md) keeps the bundled summary format independent of the public context contract. [Decision 0044](decisions/0044-bundled-compaction.md) defines automatic and manual compaction for the bundled Luau manager.

[Decision 0083](decisions/0083-bundled-sqlite-session-store.md) selects SQLite as the bundled default and retains JSONL as an explicit option under [Decision 0045](decisions/0045-bundled-jsonl-store.md). The [source walkthrough](research/references/session-storage.md) compares how Pi, Codex and OpenCode reopen and fork history. For Mote measurements, see the [session-resume storage report](../experiments/06-session-resume/README.md) and the separately scoped [interactive startup/resume report](../experiments/06-session-resume/interactive/README.md).

[Decision 0046](decisions/0046-frontend-snapshot-and-subscription.md) pairs a session snapshot with live updates. The [frontend spec](design/frontend.md) traces an edit that finishes while history loads. The [comparison](research/frontend-session.md) explains when replay and independent queries are useful.

[Decision 0047](decisions/0047-streaming-markdown.md) moves stable Markdown blocks into scrollback as the reply streams. The [retry example](design/frontend.md#streaming-a-reply) shows where a partially printed answer remains visible.

[Decision 0048](decisions/0048-reuse-live-views.md) lets Rust reuse unchanged live views. The [spinner example](research/live-rendering.md#two-widgets-with-different-clocks) shows how two widgets refresh independently.

[Decision 0049](decisions/0049-declarative-extension-views.md) keeps widget state in Luau and gives Rust one declarative description per registered view. The [Work Dock example](design/frontend.md#work-dock-after-a-row-moves) follows the selected job across a layout change.

[Decision 0050](decisions/0050-composer-menu-input.md) lets the selected editor handle autocomplete keys or defer to the menu. The [Escape example](design/frontend.md#composer-input) shows how a Vim extension can finish an edit while a tool keeps running.

[Decision 0051](decisions/0051-interrupt-shortcut.md) keeps Interrupt overridable. [Decision 0052](decisions/0052-input-precedence.md) places focused input between local and global shortcuts. The [Ctrl+F example](design/frontend.md#input-precedence) shows how focus and Vim mode change which action runs.

[Decision 0053](decisions/0053-independent-completion-checks.md) combines feedback from independent checks into one continuation request. The [reference notes](research/references/continuation.md) compare the local Pi goal extension, upstream Pi, Codex and Claude Code. [Decision 0054](decisions/0054-extension-stopping-rules.md) leaves each extension in charge of its own stopping rule. [Decision 0055](decisions/0055-completion-check-errors.md) preserves other feedback when a completion check throws.

[Decision 0056](decisions/0056-bundled-defaults.md) applies user configuration on top of bundled defaults. [Decision 0057](decisions/0057-embedded-luau-defaults.md) embeds Luau source in the release executable and reads it from disk during development.

[Decision 0070](decisions/0070-native-tool-defaults.md) selects five replaceable Rust tools. The [timeout example](research/coding-tools.md) shows how a Luau editor can reuse the checked write. [Isolated checks](../experiments/04-rust-reuse/edit-matching.md) compare Pi’s edit tool with Codex’s line matcher.

[Decision 0059](decisions/0059-independent-prompt-builder.md) makes the [Luau prompt builder](research/instructions.md) independently configurable. [Decision 0060](decisions/0060-prompt-contributions.md) lets extensions contribute guidance. The builder combines contributions and the context manager chooses what reaches the model.

[Decision 0061](decisions/0061-project-guidance.md) assigns project instructions and skill discovery to separate bundled Lua 5.4 extensions. Rust supplies file operations and metadata parsing. [Decision 0062](decisions/0062-guidance-defaults.md) loads guidance once per session, refreshes it on idle reload and uses the ordinary reader for skill text.

[Decision 0063](decisions/0063-full-tool-access.md) gives tools full access by default. [Optional extensions](research/tool-approvals.md) own blocking rules and any confirmation prompts.

## First investigation — follow one request

**Should Mote separate the session runtime from the agent loop? What state and decisions would each own?**

The [design options](research/system-architecture.md) and [Pi and Codex trace](research/references/one-request.md) informed [decision 0007](decisions/0007-session-turn-ownership.md). The loop runs steps through explicit contracts. The session owns turn completion.

> A user asks the agent to fix a typo. The model requests a file read, uses the result to request an edit, then explains the change.

The trace follows input, model context, tool dispatch, extension hooks and frontend progress. It also examines what the next turn can know if the user interrupts the edit while the file is being written.

## Second investigation — resume and fork

The [history and context comparison](research/session-and-context.md) follows the same edit into the next model request and a fork taken before the edit. The [source walkthrough](research/references/history-and-context.md) covers Pi’s standard CLI, Pi Durable and Codex.

[Context management and storage have separate contracts](decisions/0002-separate-context-and-storage.md). The remaining design work concerns how a context manager selects history and sees new results as the session changes.

## Third investigation — the shape of a session

[Decision 0003](decisions/0003-linear-history-and-forks.md) establishes one append-only history per session. Each `/fork` creates a new session with a parent and fork position. The [session history comparison](research/session-history.md) explains the tradeoffs. The [source walkthrough](research/references/logical-history.md) examines which data follows a path and which state can be reconstructed on resume.

## Fourth investigation — what to save and what to rebuild

[Decision 0004](decisions/0004-extension-history-entries.md) lets extensions append namespaced data to the same history as messages and tool results. The [recovery comparison](research/event-sourcing.md) shows how a checklist follows a fork and asks whether extensions also need separate mutable session values. The [source walkthrough](research/references/state-recovery.md) examines how Pi and Codex restore state and how Pi Durable handles an interrupted tool.

## Fifth investigation — mutable session state

[Decision 0005](decisions/0005-queued-follow-ups.md) keeps queued follow-ups in memory for the life of the agent process. The [use cases](research/mutable-session-state.md) and [source walkthrough](research/references/session-values.md) leave the broader question of mutable extension storage open.

## Sixth investigation — control during a turn

[Decision 0006](decisions/0006-steering-after-tool-batches.md) fixes steering delivery after the current tool batch. The [session spec](design/session-runtime-and-agent-loop.md#how-the-session-decides) describes how the session checks pending input before closing the turn. The [turn control comparison](research/turn-control.md) and [source walkthrough](research/references/turn-control.md) leave late input and cancellation details open.

## Seventh investigation — how extensions cooperate

[Decision 0008](decisions/0008-extension-roles.md) lets extensions observe, influence and implement. The [Pi walkthrough](research/references/pi-extension-contracts.md) informed the [draft component map](research/replaceable-services.md#where-each-decision-belongs). The [checklist walkthrough](design/architecture.md#ui-extensions) shows how a plugin can present state while its tools work headlessly.

## Eighth investigation — the tool system

[Decision 0009](decisions/0009-code-mode-and-sequential-calls.md) runs direct calls sequentially and bundles Code Mode for explicit parallel work. See the [draft tool contract](research/tool-system.md) and [Pi and Codex comparison](research/references/tool-execution.md).

## Ninth investigation — Code Mode

[Decision 0010](decisions/0010-nested-tool-calls.md) lets any running tool call other permitted tools through the same public contract as Code Mode. [Decision 0011](decisions/0011-code-mode-results.md) gives the model one result, exposes child calls to the UI and saves compact child outcomes. [Decision 0012](decisions/0012-tool-availability.md) makes tools available inside and outside Code Mode unless they opt out of either setting.

[Decision 0013](decisions/0013-in-process-code-mode.md) gives each Code Mode call a fresh JavaScript runtime inside Mote. Extensions stay in Luau. The [two-read example](design/tool-system.md#2-code-mode-compares-two-files) shows Rust coordinating calls. [rquickjs](research/references/code-mode.md#rust-bindings-for-javascript) is a candidate pending validation.

## Tenth investigation — extension runtime

[Decision 0014](decisions/0014-shared-luau-runtime.md) gives extensions private globals in one shared Luau VM and reloads them together. The [Lua host comparison](research/references/lua-plugin-hosts.md) explains the alternatives. [Decision 0015](decisions/0015-idle-only-reload.md) limits reloads to idle sessions. [Decision 0016](decisions/0016-extension-load-failures.md) lets loading continue after a plugin fails and prevents opening a session without a required component.

[Decision 0017](decisions/0017-cooperative-luau-callbacks.md) lets callbacks yield while waiting for Rust. The [nested call example](research/rust-luau-boundary.md#why-a-waiting-tool-must-give-way) follows a reviewer that pauses so the host can run its reader. [Decision 0018](decisions/0018-rust-owned-cancellation.md) makes Rust responsible for signalling cancellation and releasing native resources even if extension cleanup fails.

## Eleventh investigation — frontend and native scrollback

[Decision 0019](decisions/0019-immutable-scrollback-and-transcript-viewer.md) leaves committed scrollback untouched and opens a separate viewer for search and expansion. [Decision 0020](decisions/0020-live-tool-groups.md) lets a tool group span model responses within one turn. The [frontend proposal](research/terminal-rendering.md) follows a checklist through both views. [Codex and Pi](research/references/frontend.md) inform the design. The [Pi reference check](../experiments/03-inline-terminal-rendering/README.md) measures component visits independently of terminal writes.

## Twelfth investigation — UI components

[Decision 0021](decisions/0021-components-and-styled-lines.md) lets extensions combine built-in components with custom styled lines. [Pi, Yazi and WezTerm examples](research/references/ui-components.md) informed the drawing boundary. [Decision 0022](decisions/0022-scoped-ui-actions.md) makes actions local by default, allows explicit global actions and limits direct key handling to the focused component. [Decision 0023](decisions/0023-shortcut-precedence.md) gives local bindings priority and disables tied shortcuts in the affected context.

## Thirteenth investigation — UI layout

The [placement proposal](research/ui-layout.md) compares Pi’s widget areas, local ordering and Codex’s bottom pane. The [Pi check](../experiments/03-inline-terminal-rendering/widget-order.md) shows how replacing a widget can change its position. [Decision 0024](decisions/0024-widget-ordering.md) lets a Luau extension order independently registered widgets in an area. [Decision 0025](decisions/0025-working-and-queue-widgets.md) makes the working indicator and queue preview ordinary widgets above the composer by default.

## Fourteenth investigation — composer

[Decision 0026](decisions/0026-composer-editing-behavior.md) lets Luau implement Vim motions over a Rust-owned draft. Other extensions can [hook into autocomplete](research/composer.md#autocomplete-hooks). [Decision 0031](decisions/0031-autocomplete-ranking.md) lets several extensions contribute, filter and annotate suggestions. One replaceable extension decides the final order. [Pi checks](../experiments/03-inline-terminal-rendering/composer.md) cover grouped undo and keys shared with submission and completion. [Custom events](research/replaceable-services.md#custom-events-between-extensions) let extensions such as a Vim editor and mode display cooperate.

## Fifteenth investigation — extension communication

The [communication investigation](research/extension-communication.md) follows Work Dock as it discovers providers, reads current state and stops a selected run. [Pi checks](../experiments/02-replaceable-services/README.md) show how a callback can miss a delayed reply. [Decision 0027](decisions/0027-extension-communication.md) supports custom events for notifications and explicitly exported functions for calls. [Decision 0028](decisions/0028-session-local-communication.md) keeps both within one session. [Decision 0029](decisions/0029-queued-custom-events.md) queues custom events until the publisher yields or returns. [Decision 0030](decisions/0030-host-managed-provider-discovery.md) lets extensions discover providers by capability through the host.

## Sixteenth investigation — cancellation and turn closure

The [cancellation comparison](research/cancellation.md) follows a README write across an interrupt. [Offline Pi checks](../experiments/02-replaceable-services/cancellation.md) show how the same error can accompany different file contents. [Decision 0032](decisions/0032-cancellation-grace-period.md) gives outstanding work a short grace period. [Interruption waits for a confirmed history save](decisions/0075-turn-boundaries.md).

## Seventeenth investigation — MCP client

[Decision 0033](decisions/0033-native-mcp-client.md) makes MCP a native source of tools. [Pi’s integration and the Rust SDK](design/source-map.md#mcp-client) inform the implementation. Lua 5.4 extensions can still filter tools, check calls and customize their presentation.

## Proposed sequence

These phases describe research coverage. They do not prescribe the build order. The [research queue](research/README.md) separates proposed spec work from validation and detailed design.

| Phase | What a reader should understand afterward |
| --- | --- |
| 1. Agent architecture | Who owns work within a turn, what survives across turns, and how control passes between components. |
| 2. [Session and context](research/session-and-context.md) | What history preserves, what the model sees, and how resume and fork work with replaceable storage and external context. |
| 3. Models and tools | How provider streams, tool requests, results, failures, and continuation fit together. |
| 4. [Extensibility](research/replaceable-services.md) | What Rust guarantees and what bundled and user Lua 5.4 extensions can observe, customize, or replace through the same public contracts. |
| 5. [Frontend](research/terminal-rendering.md) | How terminal and headless clients follow execution, and how live output becomes native scrollback. |
| 6. [Validation](../experiments/README.md) | Which assumptions need prototypes, what the measurements show, and which risks remain. |
| 7. Engineering specification | How the contracts fit together across a normal turn, cancellation, failure, resume, and fork. |

## How we’ll make decisions

Use Pi for extension design and modularity, and Codex for frontend separation, rendering, and reusable Rust infrastructure. Study Pi’s experimental durable harness separately from its standard CLI. Test proposals against the [brief](brief.md), especially how rendering and context preparation scale with session length.

For each question, show the evidence, compare viable alternatives against the same criteria, and explain the recommendation. Pause for the project owner’s direction before treating a choice as settled. Record agreements in [decision records](decisions/README.md) and update the architecture and engineering specification together.

## What belongs in a component contract

Each contract should answer four questions in plain language.

- What does the component own, and where does its responsibility end?
- What does it receive from collaborators, and what results or guarantees does it provide?
- What can an extension replace, influence, or observe?
- What happens to active work and saved state on failure or cancellation?

Use short walkthroughs and small Mermaid diagrams where they clarify how the contracts interact. Link to supporting research and measurements. Leave exact Rust traits, Lua 5.4 signatures, event schemas, and crate layout for detailed design.
