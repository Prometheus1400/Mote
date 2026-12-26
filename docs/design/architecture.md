# Mote architecture

Status: Draft component proposal · Updated: 2026-12-25

Mote runs [one active session per process](../decisions/0072-session-extension-lifetime.md). The session runtime owns the conversation. The agent loop runs one step at a time. Rust coordinates execution and Lua 5.4 extensions supply replaceable behavior. The [brief](../brief.md) explains why these boundaries matter for Mote.

For a single walkthrough, start with the [engineering specification](../engineering-spec.md). This document connects each contract to its decisions and research. The [gap checklist](../research/specification-gap-checklist.md) tracks follow-up decisions. The [implementation plan](../implementation-plan.md) sequences work across these components. This is a draft synthesis of the [accepted decisions](../decisions/README.md). Open choices are called out separately.

## Proposed components

| Component | What it receives and returns | What it controls |
| --- | --- | --- |
| [Frontend](#ui-extensions) | Sends commands to the session. Presents progress, results and the final outcome to terminal or headless clients. | Input, focus, live views and scrollback commits. Extensions can replace editing behavior and views. Hiding a widget leaves execution unchanged. |
| [Session runtime](#changing-an-active-turn) | Takes user input and step results. Starts work, orders accepted history and publishes the turn outcome. | Session identity, pending input, cancellation requests, resume and fork. It alone closes the turn. |
| [Agent loop](#a-normal-turn) | Receives operations scoped to one turn. Requests model output, dispatches tools, reports results and proposes an outcome. | Step execution. The loop combines [completion checks](session-runtime-and-agent-loop.md#completion-checks) into one request for another step. The loop stops dispatch on cancellation. |
| [Model layer](#where-rust-and-lua-54-fit) | Takes prepared input, tool definitions and model settings. Streams text, calls, usage, provider metadata and errors to the loop. | Provider communication and translation. Rust owns route selection; the user can switch the session model while idle. |
| [Tool system](#running-a-tool) | Supplies callable definitions. Receives requests and returns progress and outcomes linked to call IDs. | Availability, checks and scheduling. Extensions supply tools and can block a call. Rust tracks child work and signals cancellation. |
| [Context manager](#state-and-rendering) | Receives [instructions from the session](../decisions/0059-independent-prompt-builder.md) and a history reader. Chooses which instructions and history to include in model input. | Replaceable selection, compaction and derived state. A fork excludes later parent entries, even when reusing a summary. |
| [Session store](#resuming-and-forking-a-conversation) | Takes entries ordered by the session. Returns saved history and fork lineage. | Replaceable persistence, indexing and retrieval. The backend determines what can be recovered. |
| [Extension host](#how-extensions-participate) | Loads bundled and user extensions, exposes successful registrations and runs callbacks for other components. | Shared Lua 5.4 VM, registration conflicts, discovery, callback lifetime and reload. A failed plugin loses its pending registrations. |

## Component relationships

The proposed starting point is one local executable. The frontend talks to the session runtime through commands and events and receives current state and streamed updates. The runtime starts and steers agent-loop turns, saves history through the session store, supplies history and instructions to the context manager and loads extensions. The loop requests prepared input from the context manager, lists and calls tools through the tool system and requests model output from the model layer. The tool system invokes extensions as Lua 5.4 tools, while extensions can request permitted child tool calls and direct model responses. Frontend views and input, prompt assembly, completion checks, context selection, tool definitions and checks, and session stores are replaceable roles that extensions can supply. That separation leaves room for a future transport; crate boundaries, process layout and the [proposed Rust stack](source-map.md#rust-stack) remain provisional.

The [shared Rust command registry](../decisions/0068-shared-command-registry.md) combines built-ins with successful Lua 5.4 registrations. The frontend handles editor actions locally. Terminal and headless clients resolve session commands by name to [the same selected handler](../decisions/0069-command-replacements.md). A plugin can replace `/fork` while the session retains ownership of fork history.

## A normal turn

A [turn](../decisions/0007-session-turn-ownership.md) covers one user request. A [step](../research/system-architecture.md) covers one model response plus its tools. A read, an edit and a final explanation can take three steps in one turn.

1. The frontend submits user input to the session runtime.
2. The runtime updates the logical session and starts the agent loop.
3. The session [collects contributions once per step](../decisions/0079-prompt-timing.md) and supplies guidance from the Lua 5.4 prompt builder. Rust [calculates the input budget](../decisions/0078-request-budget.md) using the selected model, connection, callable tools and output reserve. The context manager chooses what fits. The loop sends that input with the same tool definitions to the model layer.
4. The model layer streams output to the loop. The runtime makes progress available to the frontend, which renders it independently.
5. After the whole response succeeds and the session accepts the assistant message, the loop dispatches requested tools and reports the results to the session. Once accepted, those results are available to the context manager for the next step.
6. The loop proposes an outcome. The session checks for pending input. When there is no more work, it waits for the store to confirm the final history position before publishing normal completion.

[Decision 0034](../decisions/0034-session-task.md) gives each open session one Tokio task. It orders frontend commands and loop reports through a shared inbox while the loop waits for the model or tools. The [session and loop spec](session-runtime-and-agent-loop.md) describes the handoff.

The walkthrough above follows a successful edit. Live progress can reach the frontend before the session accepts a result. [Decision 0035](../decisions/0035-confirm-save-before-completion.md) allows live context to read accepted results while saves are pending. A queued follow-up waits for confirmation through the final answer.

[Decision 0053](../decisions/0053-independent-completion-checks.md) lets independent Lua 5.4 checks request another step before normal completion. In the [verification example](../research/continuation.md#two-extensions-one-more-step), the loop gathers both findings and the session authorizes one more step. [Decision 0054](../decisions/0054-extension-stopping-rules.md) leaves stopping rules to the extensions. Mote sets no shared limit on repeated requests. [Decision 0055](../decisions/0055-completion-check-errors.md) keeps the other checks’ feedback when one throws and surfaces the error to the user.

## Running a tool

In the [tool system spec](tool-system.md), Rust defaults, Lua 5.4 tools and MCP server tools share a registry. The loop submits the calls from one model response to the tool system, which validates arguments, applies checks and schedules execution. A call can emit live progress. Each call returns one final outcome with its original ID, including a reason if execution was blocked. The loop reports those outcomes to the session.

[Decision 0009](../decisions/0009-code-mode-and-sequential-calls.md) runs direct calls in request order, one at a time. Built-in Code Mode can run independent calls in parallel inside a single outer call.

[Decision 0070](../decisions/0070-native-tool-defaults.md) puts the [five default tools](tool-system.md#bundled-coding-tools) in Rust. An extension can replace `edit` and reuse Rust’s checked write, or change how diffs render while retaining the native editor.

For shared logic, prefer a [Lua 5.4 library or exported function](tool-system.md#reusing-another-plugins-code). [Any running tool can call another permitted tool](../decisions/0010-nested-tool-calls.md). For example, a plugin’s `review_changes` tool and Code Mode can both request `read`. The tool system checks each request, runs the active reader and returns the outcome to the caller. The reader must be able to run while the caller waits.

[Tools are available inside and outside Code Mode by default](../decisions/0012-tool-availability.md). A tool can opt out of either setting. The tool system filters the available definitions and enforces the same rule when a call arrives. [Full access is the default](../decisions/0063-full-tool-access.md). Any blocking or confirmation policy belongs to an extension. The session has no approval workflow.

[Decision 0038](../decisions/0038-nested-tool-visibility.md) keeps all nested calls inspectable. In the [blocked read example](tool-system.md#inspecting-nested-calls), the reviewer succeeds and the denied read remains visible under it. The model receives one review result. When a script calls the reviewer, [Code Mode availability applies to its children](../decisions/0039-inherit-code-mode-availability.md).

### MCP client

[Decision 0033](../decisions/0033-native-mcp-client.md) places the Model Context Protocol client inside the tool system. Rust owns connections, tool discovery, request and result translation, cancellation and cleanup. The loop dispatches by tool name and call ID regardless of source. Lua 5.4 extensions can filter available tools, check invocations, customize rendering and build management UI.

[Decision 0073](../decisions/0073-tool-exposure-and-children.md) qualifies server tools by name, such as `github__edit`. Configuration and Lua 5.4 filters govern both discovery and dispatch for all tool sources.

In the [issue lookup](tool-system.md#3-an-mcp-issue-lookup), a check can stop the call before any request to read the issue reaches the server. Code Mode goes through the same checks. The [SDK proposal](source-map.md#mcp-client) leaves server configuration and exposure presets open.

### Code Mode

[Decision 0013](../decisions/0013-in-process-code-mode.md) gives each Code Mode call a fresh JavaScript runtime inside Mote, separate from the Lua 5.4 environment for installed extensions. The script can await several tool calls together. Its descendants cannot call `codemode`. A return closes admission and waits for outstanding child calls, even if the script omitted `await`. Rust checks and runs each call, propagates cancellation and releases the runtime when the invocation ends. [rquickjs](../research/references/code-mode.md#rust-bindings-for-javascript) is the first candidate to evaluate.

In the [two-read example](tool-system.md#2-code-mode-compares-two-files), the script gets both files. The model gets one comparison with any relevant failures. The frontend receives each read’s progress and outcome linked to the Code Mode call, even if the script omits a failed read from its output. The session saves the parent result and compact child outcomes, omitting intermediate file contents by default. [Decision 0011](../decisions/0011-code-mode-results.md) defines this split.

## Changing an active turn

[Turn control](../research/turn-control.md) distinguishes steering, which changes the active turn, from a follow-up, which waits for a new turn. A correction can arrive while the loop is proposing completion. The session owns that decision. The exact response to input that arrives too late remains open.

[Decision 0006](../decisions/0006-steering-after-tool-batches.md) fixes steering delivery at the end of the current tool batch. In the [two-edit example](../research/turn-control.md#when-should-steering-take-effect), both edits run before the model sees the correction. Cancellation can interrupt a batch, though [an edit already underway](../research/references/one-request.md#interrupt-while-the-edit-is-writing) may still change the file.

[Decision 0018](../decisions/0018-rust-owned-cancellation.md) gives Rust responsibility for cancelling the turn. The loop stops dispatching new work. Rust signals every outstanding operation in the turn, including child tools, and releases native resources. The extension host delivers a cancellation error to each suspended Lua 5.4 callback in the turn. Plugins can clean up their own state but cannot veto cancellation.

[Decision 0032](../decisions/0032-cancellation-grace-period.md) bounds the wait for running work. In the [two-edit example](../research/interrupted-batches.md), the session keeps the successful edit and records whether the second was cancelled before execution or its outcome is unknown. A late write can still finish.

[Decision 0075](../decisions/0075-turn-boundaries.md) requires a confirmed save before publishing completion or interruption. Cancellation cannot change an outcome during final saving. Save failure stops dispatch and Mote reports the error and exits. After interruption or failure, queued follow-ups wait for explicit resumption or removal, and undelivered steering returns to the user. Steering that arrives during context preparation waits for the next step boundary.

## State and rendering

Keep three representations distinct:

- **Session history/state:** what happened and what the active session knows, coordinated by the runtime and persisted by a replaceable store.
- **Model context:** the input selected or derived for a particular model request, including external context representations.
- **Rendered transcript.** The frontend provides one inline view. Ctrl+O redraws the same conversation in expanded form, in place.

[Decision 0019](../decisions/0019-immutable-scrollback-and-transcript-viewer.md) keeps active tools, unfinished text, the composer and widgets live. Once stable rows enter native scrollback, their components leave routine rendering. A spinner tick should visit no committed entries. [Decision 0081](../decisions/0081-rebuildable-terminal-output.md) allows the frontend to rebuild retained output on resize, successful reload or theme confirmation. [Phase 9](../implementation/terminal-reflow.md) keeps that work out of the session runtime and tests the effects of clearing native scrollback.

Under [Decision 0047](../decisions/0047-streaming-markdown.md), the [frontend](frontend.md#streaming-a-reply) prints stable blocks while later text remains live. A paragraph can enter scrollback while a table below it is still growing. If [generation fails during the table](frontend.md#streaming-a-reply), the paragraph stays visible with an interruption notice. The session records only the successful response.

Expansion ([decision 0088](../decisions/0088-in-place-expansion.md)) lays out recorded entries again on demand, in place, without executing tools. Collapsing again redraws the compact view.

Compaction changes model context independently of session history. Session identity belongs to the runtime. Replacing the store does not guarantee that a new backend can open an [existing session](../decisions/0002-separate-context-and-storage.md).

[Decision 0002](../decisions/0002-separate-context-and-storage.md) establishes separate, replaceable contracts for storage and context. The context manager chooses what to read. One extension can implement both contracts without duplicating its data.

The [context and store draft](context-and-session-store.md) proposes a reader fixed to one session and an accepted position. The session combines saved and pending entries within that boundary. In the [edit example](context-and-session-store.md#follow-one-edit), the manager fetches two new entries while the final save is pending. The [bundled Lua 5.4 manager](../decisions/0044-bundled-compaction.md) summarizes older conversation near the context limit or on [`/compact`](context-and-session-store.md#bundled-compaction-policy). It keeps recent messages verbatim and [appends summaries](../decisions/0043-bundled-context-summaries.md) without deleting the originals. The selected manager runs directly. A replacement can use external state or skip summarization entirely. The opt-in [phase 10 `bundled.memory` manager](../implementation/reversible-memory.md) summarizes eligible ranges and exposes search and recall without changing the agent loop. Its [offline probe](../../experiments/06-session-resume/memory.md) measures early-hit search, not a full indexed search; no full-text/content index is implemented. Invariant, three-adapter wire, SQLite/JSONL fold/reload/fork, budget and overflow recovery checks pass. Broader performance evidence remains open.

The [Phase 10 implementation](../implementation/memory-parity.md) keeps reference rendering, reminder cadence and fold selection in the Lua manager. A prompt contributor supplies stable guidance. A changing reminder is temporary user input at the selected request's tail, separate from system instructions and saved history. Bounded ordinary extension records preserve policy and fold evidence for resume and fork. Rust enforces the final budget even when the manager suppresses reminders. [Prefixes and a reply filter](../decisions/0091-reply-filters-and-prefixes.md) keep its position tags out of sight, and a [provider overflow](../decisions/0092-overflow-retry.md) triggers one smaller request. It tells the user about reminders and shortened messages through saved [notices](../decisions/0089-minimal-native-look-and-notices.md).

[Decision 0077](../decisions/0077-context-input.md) lets the manager return an ordered mix of references and new messages. Rust resolves references through the same bounded history reader. The model adapter translates the result for the chosen provider. In the [mixed example](context-and-session-store.md#what-the-manager-returns), Lua 5.4 supplies a summary and reuses the original edit without rebuilding its call or result.

## Resuming and forking a conversation

[Decision 0003](../decisions/0003-linear-history-and-forks.md) gives each session one linear, append-only history. Resume continues the same session. `/fork` creates a new session and records the parent identity and fork position. The child inherits entries through that position. Later entries belong only to the session that appended them.

[Only the selected store](../decisions/0074-session-storage.md) lists and opens its sessions. Resume restores the working directory and forks inherit it unless overridden. The runtime saves an unknown outcome against each unmatched top-level call before using reopened history. It never replays those calls.

The [bundled SQLite store](../decisions/0083-bundled-sqlite-session-store.md) is the default, with one `sessions.sqlite3` per selected store root and transactional history writes. Optional `store.latest` accelerates `HistoryView.latest`, not a separate backend. Rust checks pending writes first, then calls it for the confirmed prefix. Only when absent does Rust use reverse reads in 64-entry ranges; nil and errors from an implemented operation are authoritative. JSONL remains explicitly selectable with `return {{name='bundled.store',opts={backend='jsonl'}}}`; there is no conversion between backends. Other stores may share inherited entries by reference. The session and context manager use logical positions in either case.

The [fork example](../research/session-history.md#one-edit-two-possible-conversations) shows a fork at a finding recorded before an edit. A context checkpoint containing the later edit is invalid for the child. The file on disk may still contain the edit. If a required component is missing, the session runtime [refuses to open that session](../decisions/0016-extension-load-failures.md) and identifies the missing component. It cannot silently switch backends.

[Decision 0004](../decisions/0004-extension-history-entries.md) lets extensions append namespaced data alongside messages and tool results. The store preserves the order and fork boundary. The extension interprets its own entries, and the context manager chooses what reaches the model. For example, a checklist can load the last list saved before an edit even if the parent has since marked the task complete.

[Decision 0005](../decisions/0005-queued-follow-ups.md) keeps waiting follow-ups in memory. The runtime coordinates delivery. If the process exits while a request is queued, reopening the session will neither restore nor execute it. Once a message enters history, ordinary persistence rules apply. [Mutable storage for extensions](../research/mutable-session-state.md) remains a separate question.

## How extensions participate

Under [Decision 0056](../decisions/0056-bundled-defaults.md), startup and idle reload both begin with bundled Lua 5.4 entries. A missing or empty `init.lua` keeps the same defaults. The host applies exclusions before setup and selects replacements after registration. [Decision 0057](../decisions/0057-embedded-luau-defaults.md) embeds bundled Lua 5.4 source in the release executable. Development builds read the same files from the source tree. Both use the same [host contract](extension-host.md#where-the-host-gets-lua-54-source).

The [user’s `init.lua`](../decisions/0071-plugin-specs.md) declares plugins with options and imports collections explicitly. The host resolves all options before calling `setup(opts)` once per enabled plugin. [Inline tools, hooks and UI actions](../decisions/0041-inline-extensions.md) use the same public API as standalone extensions. In the [loading example](extension-host.md#how-extensions-cooperate), the footer finds an edit counter through a session-local export.

[Decision 0008](../decisions/0008-extension-roles.md) gives plugins three ways to participate. They can observe an outcome, influence a decision or supply an implementation. The host tracks registrations. The [draft component map](../research/replaceable-services.md#where-each-decision-belongs) shows examples of each role.

For example, the tool system could let a plugin block writes to generated files. When the call is allowed, the selected editor runs. The session accepts the result and notifies listeners. Replacing the editor leaves the check and listeners in place.

Several extensions can [contribute instructions](../decisions/0060-prompt-contributions.md) at once. [Separate Lua 5.4 extensions](../decisions/0061-project-guidance.md) discover project instructions and skills using Rust file operations and metadata parsing. One prompt builder decides how to combine their contributions. Contributors cannot rewrite the assembled prompt.

The [bundled defaults](../decisions/0062-guidance-defaults.md) reuse project instructions and the skill catalog across steps until an idle reload. The model can request a skill’s full instructions with the selected `read` tool.

The host [selects replacements per exclusive role](../decisions/0042-select-replacements.md) after successful registration. A sole replacement takes over automatically. Explicit selections win. On unresolved conflicts the host names the role and owners, keeps the built-in if available and activates none of the competing plugins for that role. Loading order confers no priority.

### Custom events and exported functions

[Decision 0027](../decisions/0027-extension-communication.md) lets extensions publish and subscribe to custom events and explicitly export functions to each other. In the [Work Dock example](../research/extension-communication.md#open-work-dock-halfway-through-a-turn), the dock queries each provider for current rows, listens for changes and calls the selected row’s owner to stop a run. An export alone never registers a model tool or Code Mode binding.

Under [decision 0030](../decisions/0030-host-managed-provider-discovery.md), the host lists providers by capability. Extensions define the functions and data that make up each capability. A test runner can advertise running jobs once. Work Dock, a replacement dashboard and a headless extension can all find it independently.

Each extension owns the state it exposes. Under [decision 0028](../decisions/0028-session-local-communication.md), the host tracks subscriptions and exports per session. Work Dock can only reach that session’s providers. After a switch or fork, a late reply from the previous session cannot populate the new view.

[Decision 0029](../decisions/0029-queued-custom-events.md) queues custom notifications. If a Vim extension announces a mode change, the host can start the status widget’s listener once the publisher yields or returns. The publisher continues without waiting for the widget.

### Connecting the frontend to a session

Under [Decision 0046](../decisions/0046-frontend-snapshot-and-subscription.md), the session task captures current work and subscribes the [frontend](frontend.md) to subsequent changes in one operation. A reader supplies history through the accepted position at that moment. In the [edit example](frontend.md#an-edit-finishes-while-the-first-page-loads), the page ends at request 102 and result 103 arrives on the live stream. The frontend matches them by call ID. Opening the transcript viewer keeps the same subscription.

## UI extensions

In the [checklist example](../research/terminal-rendering.md#follow-one-checklist-update), the session reports one result. A headless client can consume it directly. The terminal frontend can also show a plugin’s live count and a tool-specific result view. A later count update leaves the older result intact.

[Decision 0020](../decisions/0020-live-tool-groups.md) lets extensions group consecutive tool calls across model responses in the same turn. The frontend closes the group before visible assistant text or a separately rendered tool, or when the turn completes or is cancelled. It commits the stable summary once. Individual calls keep their identities and outcomes.

[Decision 0021](../decisions/0021-components-and-styled-lines.md) lets Lua 5.4 mix built-in components with custom styled lines. Rust assigns space and provides text measurement. Lua 5.4 can keep a failure beside the title and move counts to a second line as the view narrows. Rust places and clips the result and writes it to the terminal.

[Decision 0022](../decisions/0022-scoped-ui-actions.md) gives Rust responsibility for focus and shortcut routing. Lua 5.4 extensions implement named actions, local by default or explicitly global. Mote warns about overlapping bindings and names the competing extensions.

[Decision 0052](../decisions/0052-input-precedence.md) orders input by local shortcuts, direct input to the focused component, global shortcuts, then default behavior. Dispatch ends when handled or when [bindings tie](../decisions/0023-shortcut-precedence.md). [Interrupt](../decisions/0051-interrupt-shortcut.md) follows the same rules as other global actions. Once the session accepts cancellation, Rust carries it out.

The [layout proposal](../research/ui-layout.md) gives Rust control of the live transcript, areas above and below the composer, the composer itself and the footer. [Decision 0024](../decisions/0024-widget-ordering.md) lets one Lua 5.4 extension order the independently registered widgets in an area. A composite widget such as Work Dock controls its own children and occupies one position.

[Decision 0025](../decisions/0025-working-and-queue-widgets.md) puts the bundled working indicator and queue preview above the composer by default. Each is an ordinary widget. Reordering, replacing or hiding either leaves agent execution and the session’s delivery of pending input unchanged.

[Decision 0048](../decisions/0048-reuse-live-views.md) lets Rust reuse a widget’s last output until its inputs change or its extension [requests a refresh](frontend.md#when-your-extension-needs-a-refresh). In the [spinner example](../research/live-rendering.md#two-widgets-with-different-clocks), Rust composes a new frame without calling the chart extension again. Drawing never determines which session updates are accepted.

[Decision 0049](../decisions/0049-declarative-extension-views.md) keeps widget state, private child components and handlers in Lua 5.4. Rust receives a description of each registered view and routes local actions to the focused component. In the [Work Dock example](frontend.md#work-dock-after-a-row-moves), the dock owns selection across list updates. Its Inspect action reads the current selection and leaves it unchanged.

### Composer

[Decision 0026](../decisions/0026-composer-editing-behavior.md) keeps the draft, cursor, selection, attachments, rendering and undo history in Rust. One selected Lua 5.4 extension interprets editing keys and groups changes across keystrokes. Other extensions can decorate the composer and supply autocomplete suggestions even when Vim is active.

[Decision 0031](../decisions/0031-autocomplete-ranking.md) lets several extensions [contribute, filter or annotate suggestions](../research/composer.md#autocomplete-hooks). One Lua 5.4 extension orders the remaining suggestions. Mote supplies a default, so an issue plugin can return matches for `#42` without configuring ranking. Rust displays the menu and applies the original edit for the selected match.

[Decision 0050](../decisions/0050-composer-menu-input.md) lets the selected editor handle a key using menu state or defer to Rust’s menu controls. A locally handled Escape cannot also interrupt the turn. [Decision 0087](../decisions/0087-composer-editor-and-newline.md) adds newline and line-editing defaults, extended keyboard reporting and an external editor that takes the terminal while the session keeps running.

## Where Rust and Lua 5.4 fit

Rust owns the native agent loop, scheduling, cancellation, streaming and performance-critical I/O. Lua 5.4 supplies replaceable behavior such as tools, context policies, workflows, storage, commands and UI composition. Bundled extensions must use the same public facilities as user extensions.

The extension host exposes [direct model requests](../decisions/0064-direct-model-requests.md) to Lua 5.4. The caller supplies the input and receives the response. Requests default to the active conversation model. A context manager can choose a different configured model for a summary without changing the conversation model or reentering the agent loop.

The host owns conversation-model selection. Users can switch it while idle with `/models`; Mote appends a `mote.model` selected entry and waits for confirmation before installing the new route. Failed changes leave the prior route active. CLI and global-default choices do not append session records; legacy JSONL session settings migrate on open only when no saved selection exists ([Decision 0084](../decisions/0084-host-owned-model-selection.md)). The Rust model layer handles [API keys and subscription sign-in](../decisions/0065-provider-authentication.md) for both paths. Extensions can request direct responses but cannot change the conversation model.

One [OpenAI Responses adapter](../decisions/0066-openai-responses-adapter.md) supports API keys and Sign in with ChatGPT. When the plan reaches a limit, Mote reports it and [leaves the billing choice to the user](../decisions/0067-explicit-billing-switch.md). A shared Rust crate handles other providers. Users select a supported model through CLI, session or configured default, in that precedence order; otherwise the session is unconfigured. A public Lua 5.4 API for registering new providers remains optional.

The loop consumes streamed text, tool calls, usage and errors. [Decision 0036](../decisions/0036-whole-response-before-dispatch.md) allows live previews and requires the whole response to finish successfully before any of its tools run. In the [interrupted stream example](model-layer-and-loop.md#if-the-connection-drops), the interrupted attempt leaves both files untouched. The successful retry supplies the calls that proceed to tool checks.

[Decision 0014](../decisions/0014-shared-luau-runtime.md) gives bundled and user extensions one shared Lua 5.4 VM with private globals per extension. Ordinary modules use standard `require`, `package.loaded`, `package.path` and `package.cpath`; Mote adds `package.searchers` for embedded and configuration-relative source. Native modules must match the Lua 5.4 ABI and run as trusted in-process code under the process's permissions and failure domain, not in a sandbox. The host leaves Lua's debug library disabled by default. Public API declarations, bundled extensions and examples use LuaLS annotations in `types/mote.lua`; Rust still validates values at the host boundary. Reload, switching sessions and entering a fork each replace the VM and rebuild all registrations. Rust cancels outstanding extension work and drops late callbacks. Even an unchanged plugin loses its in-memory variables.

The session accepts [`/reload` only while idle](../decisions/0015-idle-only-reload.md). During a turn it tells the user to retry afterward, leaves the current VM running and queues nothing. The [draft loading contract](../research/rust-luau-boundary.md#proposed-component-contract) proposes collecting registrations before enabling live session actions. If a [plugin fails to load](../decisions/0016-extension-load-failures.md), the host reports its name and error, discards its pending registrations and continues with the remaining plugins.

[Decision 0017](../decisions/0017-cooperative-luau-callbacks.md) lets the host run other eligible callbacks while one waits for Rust. In the [nested call example](../research/rust-luau-boundary.md#why-a-waiting-tool-must-give-way), a reviewer pauses while a Lua 5.4 reader from the same plugin runs. The reviewer resumes with the outcome and can see any changes the reader made to shared plugin state. The next direct model call still waits for the review to finish.

Native primitives may provide filesystem, process, network, and terminal operations to extensions. Native modules must match the Lua 5.4 ABI; loading them grants trusted in-process access under the process's permissions and failure domain, not a sandbox. The capability model and resource lifecycle need later design; the existence of a Lua 5.4 VM alone establishes no OS isolation guarantee.

## First-class reasoning effort

[Decision 0085](../decisions/0085-first-class-effort.md) makes Rust own typed effort selection, capability resolution, confirmed persistence and frozen per-step settings. A bundled Shift+Tab action and replaceable live status expose effort through public APIs. Provider support includes reasoning continuation, not only a request parameter. See the [effort investigation](../research/reasoning-effort.md), [Pi source trace](../research/references/pi-effort.md) and [capability evidence](../research/references/effort-capabilities.md).

Status 2026-12-26: the offline [delivery plan](../implementation/reasoning-effort.md) work orders A–E have landed; live provider compatibility is unverified. Changes during a turn apply at the next unprepared step and leave in-flight retries unchanged; a held save never blocks input or cancellation. Effort updates do not relax idle-only conversation-model switching.

## Retrying a model request

The model layer classifies transient failures. The loop [automatically retries the current request](../decisions/0037-bounded-model-retries.md) within a limit and reports progress through the session. Retries reuse the prepared model input and tool definitions. Cancellation stops retries. The [read and edit example](model-layer-and-loop.md#if-the-connection-drops) shows how the loop reuses accepted results without repeating earlier work.

## Research basis and follow-up

The [reference strategy](../brief.md#reference-strategy) is to start from Codex for TUI architecture and reusable Rust code, and Pi for modularity and extension architecture. Mote's additional focus is replaceable context management and session storage.

The [source map](source-map.md) links pinned Codex and Pi implementations to their Mote counterparts. The [Rust checks](../../experiments/04-rust-reuse/README.md) cover two isolated Codex utilities and the proposed dependency set.

Detailed investigations remain available for [extension execution](../research/rust-luau-boundary.md), [replaceable services](../research/replaceable-services.md), [session/context](../research/session-and-context.md), [terminal rendering](../research/terminal-rendering.md), and [earlier dependency candidates](../research/reuse-and-dependencies.md). The [experiment backlog](../../experiments/README.md) is follow-up work, not the starting point for component design.
