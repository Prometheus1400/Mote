# Mote engineering specification

**Engineering draft · 2026-12-23** · [Implementation plan](implementation-plan.md) · [Architecture](design/architecture.md) · [Lua 5.4 runtime decision](decisions/0082-lua54-extension-runtime.md) · [Code reuse and Rust crates](design/source-map.md) · [Decision records](decisions/README.md)

Mote is a terminal coding agent you can change through Lua 5.4 extensions. A user can replace editing behavior, the tools the model calls, or the way Mote remembers a long conversation without rebuilding Rust. Bundled behavior uses the same public contracts as user extensions.

Mote runs [one active session per process](decisions/0072-session-extension-lifetime.md). Start a second process to run another agent concurrently. Rust coordinates execution, owns native resources and draws the terminal. The component boundaries below describe who can make a decision. Several components can share one crate.

The [architecture](design/architecture.md#proposed-components) lists all eight components and their responsibilities. The [component contracts](#component-contracts) below show what callers can rely on and what extensions can replace.

## Follow one request

> Fix the typo in README and tell me what changed.

This request is one **turn**. Each model response and the tools it requests form one **step**. Here the model needs three steps.

1. **Read.** The frontend submits the prompt. The session runtime accepts it into history and starts the agent loop. The loop gets the available tool definitions. The context manager prepares model input using the step’s guidance and budget. The model requests `read`. The tool system checks and runs it. The loop reports the result to the session.
2. **Edit.** As soon as the session accepts a result, the next step can read it even if the store is still saving it. The model requests `edit`. A check can block the write and explain why. Otherwise the selected editor runs. The frontend can show progress immediately. The session records the outcome against the call that produced it.
3. **Explain.** The model streams an explanation. The loop proposes completion. The session checks for pending input. Before publishing normal completion, it [waits for the store to confirm history through the explanation](decisions/0035-confirm-save-before-completion.md). A headless client follows the same flow without constructing terminal widgets.

This walkthrough covers the edit and the final reply. Replacing `edit` changes how the file is modified. The tool system still runs any registered extension checks, and the session still owns history and turn closure.

[One Tokio task per open session](decisions/0034-session-task.md) processes user commands and loop reports in order. The loop can wait for a tool while the session handles incoming commands. The [session runtime and agent loop spec](design/session-runtime-and-agent-loop.md) follows the same request entry by entry. The [steering example](design/session-runtime-and-agent-loop.md#how-the-session-decides) shows what happens if you steer just as the agent finishes answering.

## Component contracts

| Component | What its callers can rely on | What can change |
| --- | --- | --- |
| Frontend | Submits commands, routes focused input and presents progress and outcomes. Owns the draft, undo history and terminal writes. | Editing behavior, suggestions, widgets, actions and result views. |
| Session runtime | Owns session identity, orders accepted input and results, coordinates cancellation and decides when a turn ends. | Extensions supply the prompt builder, observe lifecycle events and append their own records. |
| Agent loop | Runs the active step using context, model and tool contracts. Controls retries, reports results and proposes an outcome. | [Independent completion checks](design/session-runtime-and-agent-loop.md#completion-checks) can request another step. |
| Model layer | Translates requests, streams output and metadata, and identifies transient failures for the loop. | The host owns route selection. Users can switch models while idle; the session record is confirmed before a route change. [0084](decisions/0084-host-owned-model-selection.md) |
| Tool system | Lists Lua 5.4 and MCP tools alongside built-ins, validates requests, runs checks, tracks child work and returns an outcome per call ID. | Named implementations and independent checks. Any blocking check stops the call. |
| Context manager | Chooses what history to read and prepares the next model input. | Selection, summaries, compaction and external context strategies. |
| Session store | Saves and retrieves ordered history, metadata and fork lineage. Confirms the position saved through each write or batch. | Backend, format, indexing and retrieval. Existing histories may depend on their original backend. |
| Extension host | Loads extensions, tracks ownership, runs callbacks and reports conflicts. | Bundled and user extensions can observe, influence or implement behavior. |

## How the contracts fit together

### Run a command

The terminal and headless clients share [one Rust registry](decisions/0068-shared-command-registry.md) of built-in and Lua 5.4 commands. The terminal uses it for autocomplete and routes the chosen command to its owner. A script can invoke a session command by name and arguments.

[Command names follow the usual replacement rules](decisions/0069-command-replacements.md). If one plugin replaces `/fork` to create a Git worktree, the terminal and scripts invoking `fork` by name both get that behavior. If two plugins compete, Mote names both in a warning and keeps the built-in until `init.lua` selects an owner.

An extension command such as `/stash pop` needs the composer and stays in the frontend. Invoking a command adds no automatic chat message. A handler can [explicitly request a turn](research/command-routing.md#follow-a-command-under-b).

### Change a running agent

A **steer** changes the active turn at a step boundary. In the [two-edit example](research/turn-control.md#when-should-steering-take-effect), both edits finish before the model sees the correction. Once preparation starts, new corrections wait for the next boundary. A **follow-up** waits in memory for a new turn.

**Cancel** stops dispatch and gives outstanding work a [short grace period](decisions/0032-cancellation-grace-period.md). If README succeeded and CHANGELOG never started, [record both outcomes](research/interrupted-batches.md) against the original calls. If a write may have started and no result arrives before the deadline, report its outcome as unknown. Cancellation cannot undo it.

The session [confirms the final history save](decisions/0075-turn-boundaries.md) before reporting completion or interruption. Cancellation during that save cannot change the outcome. Normal completion can start the next follow-up. After cancellation, follow-ups stay paused until resumed or removed. A failed history save stops dispatch and Mote reports the error and exits.

The agent says “Done” while a test is failing and a checklist item is open. [Each extension can give its own reason to continue](decisions/0053-independent-completion-checks.md). The loop combines both reasons into [one request for another step](research/continuation.md#two-extensions-one-more-step) in the same turn. The session decides whether to continue. [Each extension decides when to stop asking](decisions/0054-extension-stopping-rules.md). Mote sets no cap on these extra steps.

If a completion check throws, [Mote shows the extension’s name and error](decisions/0055-completion-check-errors.md) and keeps the other checks’ feedback. The error itself requests no extra step.

### Retry an interrupted model request

In the [interrupted stream example](design/model-layer-and-loop.md#if-the-connection-drops), the connection drops while the model generates a second edit. Neither preview runs. The model layer identifies the transient failure and the loop [retries the same request within a limit](decisions/0037-bounded-model-retries.md). The user sees the retry. The loop resends the prepared input and tool definitions without rerunning tools or rebuilding context. Cancellation stops further attempts.

### What ships with Mote?

Rust supplies [five replaceable tools](decisions/0070-native-tool-defaults.md) directly. They are `read`, `write`, `edit`, `shell` and `codemode`. A Lua 5.4 plugin can replace just `edit` and reuse Rust’s checked file write. A plugin that only wants a different diff view can leave the editor in place.

[Full access is the default](decisions/0063-full-tool-access.md) in terminal and headless sessions, including MCP and Code Mode calls. Extensions can add their own checks and handle any confirmation they require.

### Run tools directly or through Code Mode

The UI can preview calls as they arrive. Mote [waits for the whole response to succeed](decisions/0036-whole-response-before-dispatch.md) before running any of them. Top-level calls then run sequentially in request order. To compare two files in parallel, the model can submit one Code Mode call. Each invocation gets a fresh in-process JavaScript runtime. Code Mode and other running tools can call permitted tools through the same checks. Tools default to availability inside and outside Code Mode and can opt out of either.

[Code Mode cannot call itself](decisions/0073-tool-exposure-and-children.md), even through another tool. When the script returns, Mote waits for all child calls it already accepted, including calls the script forgot to await.

For [two parallel reads](design/tool-system.md#2-code-mode-compares-two-files), the script gets the file contents. The model gets one comparison result. The frontend sees both reads and their outcomes. History retains the comparison and compact child records, omitting full intermediate output by default.

The [tool system spec](design/tool-system.md) applies [the same visibility rules to every nested call](decisions/0038-nested-tool-visibility.md). A [blocked read](design/tool-system.md#inspecting-nested-calls) stays inspectable under a successful review. The UI can show a single summary, and the model gets one review result.

### Connect external tools

The tool system includes a [native Rust MCP client](decisions/0033-native-mcp-client.md). It qualifies names by server, so `github__edit` can coexist with `edit`. Configuration and dynamic Lua 5.4 filters apply to all tool sources, both when advertising tools and when running them. In the [issue lookup](design/tool-system.md#3-an-mcp-issue-lookup), a Lua 5.4 extension can block the request or customize the result view. The call also works headlessly with no MCP plugin installed.

### Prepare the next model request

The session calls a [configurable Lua 5.4 prompt builder](decisions/0059-independent-prompt-builder.md). [Two bundled Lua 5.4 extensions](decisions/0061-project-guidance.md) discover guidance [once per session and again on idle reload](decisions/0062-guidance-defaults.md). Rust walks directories, reads files and parses skill metadata.

- **Project instructions.** Load global guidance first, then `AGENTS.md` files from the project root down to the working directory.
- **Skills.** Search user and project `.agents/skills` directories. Share the catalog with autocomplete and include names, descriptions and paths in the prompt. When a skill applies, the model uses `read` to open its `SKILL.md` through the normal tool checks.

For example, a team can replace skill discovery to include a shared directory. The project’s `cargo test` instruction and the selected editor’s guidance remain available.

The session [collects plugin guidance once per agent step](decisions/0079-prompt-timing.md), before the context manager chooses input. For example, after a test fails, a review plugin can [ask the model](decisions/0060-prompt-contributions.md) to explain the failure on the next step of the same turn. The builder combines contributions with project and tool guidance. A network retry reuses the prepared input.

[Rust calculates the budget](decisions/0078-request-budget.md) for the chosen model and connection. It accounts for the tool definitions, provider overhead and space for a reply. The manager gets the remaining capacity and a token estimator. It decides how much to spend on guidance, conversation and retrieved content.

The manager receives the assembled guidance and can keep, rewrite or omit it. It returns [an ordered mix of history references and new messages](decisions/0077-context-input.md). The loop pairs that input with the same definitions used for budgeting. The tool system checks availability again at dispatch.

In the [README example](design/context-and-session-store.md#what-the-manager-returns), a plugin writes a short summary and points to the original edit and result. Rust resolves those references even while the save is pending, preserves the call ID and handles provider formatting. A retrieval plugin can also construct the entire request from its own index.

Any Lua 5.4 extension can [request a model response directly](decisions/0064-direct-model-requests.md) with its own input. The request uses the active conversation model unless the extension names another configured model for that call alone. If the model is unavailable, the extension receives an error and decides whether to fall back.

The Rust model layer manages [API keys and subscription sign-in](decisions/0065-provider-authentication.md) for both the loop and direct requests. One [OpenAI Responses adapter](decisions/0066-openai-responses-adapter.md) handles OpenAI API keys and Sign in with ChatGPT. A shared provider crate covers other providers.

If a ChatGPT request hits a usage limit, Mote reports the limit and stops retrying. [Only the user can switch to API billing](decisions/0067-explicit-billing-switch.md), even when a key is already configured.

An extension can use the signed-in account without receiving a key or token. Rust handles cancellation and usage accounting. The response goes back to the extension without creating a turn, tool calls or a transcript entry.

The [bundled Lua 5.4 context manager](decisions/0044-bundled-compaction.md) compacts automatically near the model’s context limit. Users can also run [`/compact`](design/context-and-session-store.md#bundled-compaction-policy). Both paths can use a direct request to summarize older messages while keeping recent messages verbatim.

### Resume or fork

The session keeps one append-only history. Extensions can add namespaced entries. The context manager decides what reaches the model and can request only the entries it needs. [The bundled manager saves summaries in its own namespace](decisions/0043-bundled-context-summaries.md) and leaves original entries intact. A replacement runs directly and can ignore those summaries, use an external index or choose another strategy entirely. One plugin can supply both context and storage.

[Only the selected store](decisions/0074-session-storage.md) lists and opens its sessions. Resume restores the working directory. If a saved tool call has no result, the session saves an unknown outcome under the original ID before the next request. It never reruns the tool.

The [bundled SQLite store](decisions/0083-bundled-sqlite-session-store.md) is the default, with transactional history writes. Optional `store.latest` accelerates `HistoryView.latest`; Rust checks pending entries first, then the confirmed prefix. It uses 64-entry reverse reads only when the store does not implement the operation; an implemented operation’s nil or error is authoritative. JSONL remains available by explicitly selecting `return {{name='bundled.store',opts={backend='jsonl'}}}`. No automatic conversion occurs. Resume continues the same session. A [fork before the edit](research/session-history.md#one-edit-two-possible-conversations) inherits the read and earlier entries under a new identity. It excludes the later edit, including any summary that already contains it. The file on disk stays changed. Forks inherit the working directory unless overridden. Initially, offer [confirmed boundaries](decisions/0076-implementation-defaults.md) after complete call groups or turns.

### Extend behavior

[Mote ships as a single executable](decisions/0057-embedded-luau-defaults.md) with the bundled Lua 5.4 source inside. Development builds read those files from the source tree so an idle reload picks up edits without rebuilding Rust. Both builds load user extensions from disk.

[Mote starts with bundled defaults](decisions/0056-bundled-defaults.md). A missing or empty `init.lua` keeps the same set. Adding a shortcut leaves other defaults in place. The [first configuration example](design/extension-host.md#starting-with-bundled-extensions) distinguishes disabling a widget from replacing a tool.

In [`init.lua`](decisions/0071-plugin-specs.md), declare each plugin alongside its options or import a collection explicitly. Mote resolves the complete configuration, then calls `setup(opts)` once per enabled plugin. Small [inline customizations](design/extension-host.md#personal-customizations) need no plugin directory.

An explicit selection wins. A sole replacement takes over automatically. If several compete, Mote warns with the role and owners and keeps the built-in when available. Missing required services prevent opening the session.

Extensions share one Lua 5.4 VM with private entry-point environments and private globals. Ordinary modules use standard `require`, `package.loaded`, `package.path` and `package.cpath`; Mote adds `package.searchers` for embedded bundled source and configuration-relative files, with no legacy filename fallback. Native modules must match the Lua 5.4 ABI and run as trusted in-process code under the process's permissions and failure domain, not in a sandbox. The host leaves Lua's debug library disabled by default. Public API declarations, bundled extensions and examples use LuaLS annotations in `types/mote.lua`; Rust still validates values at the host boundary. In the [edit counter example](design/extension-host.md#how-extensions-cooperate), a footer reads the count through an exported function. Switching sessions, entering a fork or reloading rebuilds both plugins. Reload during a turn is rejected. On idle reload, Rust cancels outstanding extension work and discards late callbacks.

A [Work Dock](research/extension-communication.md#open-work-dock-halfway-through-a-turn) can discover activity providers through the host, call exported functions for current rows and subscribe to changes. These interactions stay within the session. Custom notifications wait until the publisher yields or returns. A headless consumer can query the same providers.

### Keep the terminal responsive

The [frontend](design/frontend.md) receives a [snapshot and a subscription](decisions/0046-frontend-snapshot-and-subscription.md) in one operation. It requests transcript pages through the snapshot’s history position as needed. If [an edit finishes while history loads](design/frontend.md#an-edit-finishes-while-the-first-page-loads), the terminal receives the result once and matches it to the pending call.

The frontend keeps unfinished text, active tool groups, widgets and the composer live. The [streaming policy](decisions/0047-streaming-markdown.md) lets a finished paragraph enter native scrollback while a table below it can still change width. If generation stops, the frontend discards the unfinished preview and marks any printed text as interrupted. Each retry starts with a fresh preview.

[Phase 9](implementation/terminal-reflow.md) will rebuild retained terminal output on resize, successful plugin reload and confirmed theme changes. The frontend owns replay, including source offsets and interruptions that never became session entries. Reuse the session’s bounded reads and current presentation hooks. Do not rerun tools, models or setup, or advance session positions. Clearing native scrollback may remove pre-launch shell output from the pane.

Only the successful assistant message enters history. Ctrl+O lays out retained entries again in expanded form on demand. In the [checklist example](research/terminal-rendering.md#follow-one-checklist-update), the live count advances to three while the earlier result still shows two. Opening the viewer never reruns tools.

Lua 5.4 can group calls, compose widgets and draw styled lines within the space Rust assigns. Rust [reuses unchanged views](decisions/0048-reuse-live-views.md) so a spinner tick can leave other Lua 5.4 widgets alone. Extensions [request a refresh](design/frontend.md#when-your-extension-needs-a-refresh) when private state changes what a widget should show.

Each widget keeps its state and handlers in Lua 5.4 and returns [one view description per refresh](decisions/0049-declarative-extension-views.md). Rust lays out the view and routes local actions to the focused component. In [Work Dock](design/frontend.md#work-dock-after-a-row-moves), the extension owns selection. Enter inspects the currently selected job and does nothing if none is selected.

The frontend also owns editing state. A Vim extension can [group several edits into one undo](research/composer.md#one-edit-one-undo). Independent plugins can contribute, filter and annotate suggestions. One replaceable extension orders them. A Vim extension can [handle autocomplete keys](design/frontend.md#composer-input) to dismiss suggestions and leave Insert mode with one Escape while a tool keeps running.

The frontend [routes each key](design/frontend.md#input-precedence) through local shortcuts, focused input, global shortcuts and finally default behavior. It stops at the first handler that consumes the key or a shortcut conflict at the same priority. [Interrupt is an ordinary global action](decisions/0051-interrupt-shortcut.md). Extensions can override its shortcut. Once the session accepts cancellation, extensions cannot veto it.

## What to build and verify first

The [readiness review](research/implementation-readiness.md) recommends starting with the [headless README edit](implementation/first-turn.md). The [implementation plan](implementation-plan.md) adds Lua 5.4 replacements, the terminal and real providers in stages. The checks below still need to run against Mote.

The [Rust stack](design/source-map.md#rust-stack) uses Tokio for session tasks. The proposed bindings are mlua for Lua 5.4 and Ratatui with Crossterm for the terminal. Try rquickjs for Code Mode and genai for providers beyond OpenAI. [Isolated checks](../experiments/04-rust-reuse/README.md) show that these crates compile together on one Mac. The [OpenAI adapter candidates](research/references/chatgpt-plan.md#rust-candidates) still need evaluation.

Start with [Codex’s bounded output buffer and UTF-8 handling](design/source-map.md#codex-code-to-reuse). Use [Pi’s extension loader, tool checks and Code Mode](design/source-map.md#pi-behavior-to-carry-over) as examples for the equivalent Rust and Lua 5.4 behavior.

[Unit and integration tests never call a real LLM](decisions/0080-offline-model-tests.md). Inject a scripted model for the [README turn](implementation/first-turn.md) and direct extension requests. Exercise [provider adapters](implementation/providers-and-shell.md) with synthetic streams and a transport that cannot send a network request.

- Run the same request headlessly and in the terminal. Replace the reader, context manager and store independently through public extension contracts. Check that each replacement works without rebuilding Rust.
- Drop the connection after a tool result. Verify the next step picks up fresh plugin guidance once and its retry reuses that input.
- Resume and fork a long session. Measure how much history each context strategy reads. Verify that the child cannot see the later edit.
- Measure startup against the [under 50 ms target](brief.md#goals-and-constraints). Check that spinner updates visit zero committed rows as history grows. The [Mote experiments](../experiments/README.md) still need to establish these results.

The [architecture](design/architecture.md) links each boundary to its rationale. The [research queue](research/README.md) tracks detailed design and validation separately.
