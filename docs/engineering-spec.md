# Mote engineering specification

**First draft for review · 2026-12-20** · [Three architecture diagrams](design/diagrams.md) · [Code reuse and Rust crates](design/source-map.md) · [Decision records](decisions/README.md)

Mote is a terminal coding agent you can change through Luau extensions. A user can replace editing behavior, the tools the model calls, or the way Mote remembers a long conversation without rebuilding Rust. Bundled behavior uses the same public contracts as user extensions.

The proposed starting point is one local executable. Rust coordinates execution, owns native resources and draws the terminal. The component boundaries below describe who can make a decision. Several components can share one crate.

Start with the [eight components](design/diagrams/README.md#mote-core-components-draft) to see who calls whom. Switch to [replaceable behavior](design/diagrams/README.md#mote-replaceable-behavior-draft) to see where Luau extensions supply implementations, checks and views.

## Follow one request

> Fix the typo in README and tell me what changed.

This request is one **turn**. Each model response and the tools it requests form one **step**. Here the model needs three steps.

1. **Read.** The frontend submits the prompt. The session runtime accepts it into history and starts the agent loop. The loop asks the context manager for model input and the tool system for available definitions. The model requests `read`. The tool system checks and runs it. The loop reports the result to the session.
2. **Edit.** The next context request can read the accepted result. The model requests `edit`. A check can block the write and explain why. Otherwise the selected editor runs. The frontend can show progress immediately. The session records the outcome against the call that produced it.
3. **Explain.** The model streams an explanation. The loop proposes completion. The session checks for pending input. Before publishing normal completion, it [waits for the store to confirm history through the explanation](decisions/0035-confirm-save-before-completion.md). A headless client follows the same flow without constructing terminal widgets.

The [turn diagram](design/diagrams/README.md#mote-a-turn-with-tool-use-draft) zooms in on the edit and the final reply. Replacing `edit` changes how the file is modified. The tool system still runs any registered extension checks, and the session still owns history and turn closure.

[One Tokio task per open session](decisions/0034-session-task.md) processes user commands and loop reports in order. The loop can wait for a tool while the session handles incoming commands. The [session runtime and agent loop spec](design/session-runtime-and-agent-loop.md) follows the same request entry by entry. The [steering example](design/session-runtime-and-agent-loop.md#how-the-session-decides) shows what happens if you steer just as the agent finishes answering.

## Component contracts

| Component | What its callers can rely on | What can change |
| --- | --- | --- |
| Frontend | Submits commands, routes focused input and presents progress and outcomes. Owns the draft, undo history and terminal writes. | Editing behavior, suggestions, widgets, actions and result views. |
| Session runtime | Owns session identity, orders accepted input and results, coordinates cancellation and decides when a turn ends. | Extensions supply the prompt builder, observe lifecycle events and append their own records. |
| Agent loop | Runs the active step using context, model and tool contracts. Controls retries, reports results and proposes an outcome. | [Independent completion checks](design/session-runtime-and-agent-loop.md#completion-checks) can request another step. |
| Model layer | Translates requests, streams output and metadata, and identifies transient failures for the loop. | Select a supported provider through configuration. Adding providers through Luau is optional. |
| Tool system | Lists Luau and MCP tools alongside built-ins, validates requests, runs checks, tracks child work and returns an outcome per call ID. | Named implementations and independent checks. Any blocking check stops the call. |
| Context manager | Chooses what history to read and prepares the next model input. | Selection, summaries, compaction and external context strategies. |
| Session store | Saves and retrieves ordered history, metadata and fork lineage. Confirms the position saved through each write or batch. | Backend, format, indexing and retrieval. Existing histories may depend on their original backend. |
| Extension host | Loads extensions, tracks ownership, runs callbacks and reports conflicts. | Bundled and user extensions can observe, influence or implement behavior. |

## How the contracts fit together

### Run a command

The terminal and headless clients share [one Rust registry](decisions/0068-shared-command-registry.md) of built-in and Luau commands. The terminal uses it for autocomplete and routes the chosen command to its owner. A script can invoke a session command by name and arguments.

[Command names follow the usual replacement rules](decisions/0069-command-replacements.md). If one plugin replaces `/fork` to create a Git worktree, the terminal and scripts invoking `fork` by name both get that behavior. If two plugins compete, Mote names both in a warning and requires an explicit choice in `init.luau` to activate one.

An extension command such as `/stash pop` needs the composer and stays in the frontend. Invoking a command adds no automatic chat message. A handler can [explicitly request a turn](research/command-routing.md#follow-a-command-under-b).

### Change a running agent

A **steer** changes the active turn after the current batch of tool calls. In the [two-edit example](research/turn-control.md#when-should-steering-take-effect), both edits finish before the model sees the correction. A **follow-up** waits in memory for a later turn. **Cancel** stops new dispatch and signals outstanding work. The session closes as interrupted when tracked work settles or a [short grace period](decisions/0032-cancellation-grace-period.md) expires. It reports unresolved operations. Rust continues cleanup.

The [interrupted-batch proposal](research/interrupted-batches.md) keeps the completed assistant message and every real result. If README succeeds and cancellation stops CHANGELOG before dispatch, Mote appends an ordinary result for CHANGELOG’s call ID saying it was cancelled before execution. The next request contains both calls, both results and the new prompt. Resume and fork inherit those entries normally. A running call whose outcome is unresolved says so rather than claiming no changes; cancellation does not roll back writes.

The agent says “Done” while a test is failing and a checklist item is open. [Each extension can give its own reason to continue](decisions/0053-independent-completion-checks.md). The loop combines both reasons into [one request for another step](research/continuation.md#two-extensions-one-more-step) in the same turn. The session decides whether to continue. [Each extension decides when to stop asking](decisions/0054-extension-stopping-rules.md). Mote sets no cap on these extra steps.

If a completion check throws, [Mote shows the extension’s name and error](decisions/0055-completion-check-errors.md) and keeps the other checks’ feedback. The error itself requests no extra step.

### Retry an interrupted model request

In the [interrupted stream example](design/model-layer-and-loop.md#if-the-connection-drops), the connection drops while the model generates a second edit. Neither preview runs. The model layer identifies the transient failure and the loop [retries the same request within a limit](decisions/0037-bounded-model-retries.md). The user sees the retry. Earlier tool results remain available. Cancellation stops further attempts.

### What ships with Mote?

Mote starts with [five replaceable tools](decisions/0058-bundled-coding-tools.md). [Full access is the default](decisions/0063-full-tool-access.md) for all available tools, including MCP tools and calls from Code Mode. Mote runs them without approval prompts in terminal and headless sessions. Extensions can add their own checks and handle any confirmation they require.

| Tool | Luau decides | Rust provides |
| --- | --- | --- |
| `read` | Which range to request and how to present it | File reads |
| `write` | When to create or overwrite a file | Directory creation and file writes |
| `edit` | Which text to replace and what to put there | A read and a write that checks for intervening changes |
| `shell` | How to configure the command and present output | Process execution, streaming and cancellation |
| `codemode` | How to expose JavaScript execution to the model | A fresh runtime and dispatch of permitted child calls |

### Run tools directly or through Code Mode

The UI can preview calls as they arrive. Mote [waits for the whole response to succeed](decisions/0036-whole-response-before-dispatch.md) before running any of them. Top-level calls then run sequentially in request order. To compare two files in parallel, the model can submit one Code Mode call. Each invocation gets a fresh in-process JavaScript runtime. Code Mode and other running tools can call permitted tools through the same checks. Tools default to availability inside and outside Code Mode and can opt out of either.

For [two parallel reads](design/tool-system.md#2-code-mode-compares-two-files), the script gets the file contents. The model gets one comparison result. The frontend sees both reads and their outcomes. History retains the comparison and compact child records, omitting full intermediate output by default.

The [tool system spec](design/tool-system.md) applies [the same visibility rules to every nested call](decisions/0038-nested-tool-visibility.md). A [blocked read](design/tool-system.md#inspecting-nested-calls) stays inspectable under a successful review. The UI can show a single summary, and the model gets one review result.

### Connect external tools

The tool system includes a [native Rust MCP client](decisions/0033-native-mcp-client.md). It discovers tools on connected servers and routes calls through the same checks as local tools. In the [issue lookup](design/tool-system.md#3-an-mcp-issue-lookup), a Luau extension can block the request or customize the result view. The call also works headlessly with no MCP plugin installed.

### Prepare the next model request

The session calls a [configurable Luau prompt builder](decisions/0059-independent-prompt-builder.md). [Two bundled Luau extensions](decisions/0061-project-guidance.md) discover guidance [once per session and again on idle reload](decisions/0062-guidance-defaults.md). Rust walks directories, reads files and parses skill metadata.

- **Project instructions.** Load global guidance first, then `AGENTS.md` files from the project root down to the working directory.
- **Skills.** Search user and project `.agents/skills` directories. Share the catalog with autocomplete and include names, descriptions and paths in the prompt. When a skill applies, the model uses `read` to open its `SKILL.md` through the normal tool checks.

For example, a team can replace skill discovery to include a shared directory. The project’s `cargo test` instruction and the selected editor’s guidance remain available.

A planning extension can [contribute an instruction](decisions/0060-prompt-contributions.md) such as “Update the plan when a step finishes.” The builder decides how to combine it with the project and tool guidance. An extension that needs control over the whole prompt can replace the builder.

The selected manager can keep, rewrite or omit those instructions. The loop combines the resulting model input with callable definitions from the tool system.

The [context manager and session store draft](design/context-and-session-store.md) follows one conversation across compaction, resume and fork. The proposed reader lets the manager request just the [two entries added since the read](design/context-and-session-store.md#follow-one-edit). The session includes the accepted edit result even while its save is pending.

Any Luau extension can [request a model response directly](decisions/0064-direct-model-requests.md) with its own input. The request uses the active conversation model unless the extension names another configured model for that call alone. If the model is unavailable, the extension receives an error and decides whether to fall back.

The Rust model layer manages [API keys and subscription sign-in](decisions/0065-provider-authentication.md) for both the loop and direct requests. One [OpenAI Responses adapter](decisions/0066-openai-responses-adapter.md) handles OpenAI API keys and Sign in with ChatGPT. A shared provider crate covers other providers.

If a ChatGPT request hits a usage limit, Mote reports the limit and stops retrying. [Only the user can switch to API billing](decisions/0067-explicit-billing-switch.md), even when a key is already configured.

An extension can use the signed-in account without receiving a key or token. Rust handles cancellation and usage accounting. The response goes back to the extension without creating a turn, tool calls or a transcript entry.

The [bundled Luau context manager](decisions/0044-bundled-compaction.md) compacts automatically near the model’s context limit. Users can also run [`/compact`](design/context-and-session-store.md#bundled-compaction-policy). Both paths can use a direct request to summarize older messages while keeping recent messages verbatim.

### Resume or fork

The session keeps one append-only history. Extensions can add namespaced entries. The context manager decides what reaches the model and can request only the entries it needs. [The bundled manager saves summaries in its own namespace](decisions/0043-bundled-context-summaries.md) and leaves original entries intact. A replacement runs directly and can ignore those summaries, use an external index or choose another strategy entirely. One plugin can supply both context and storage.

The [bundled store](decisions/0045-bundled-jsonl-store.md) scans one JSONL file on resume and keeps record locations in memory for subsequent reads. Resume continues the same session. A [fork before the edit](research/session-history.md#one-edit-two-possible-conversations) inherits the read and earlier entries under a new identity. It excludes the later edit, including any summary that already contains it. The file on disk stays changed.

### Extend behavior

[Mote ships as a single executable](decisions/0057-embedded-luau-defaults.md) with the bundled Luau source inside. Development builds read those files from the source tree so an idle reload picks up edits without rebuilding Rust. Both builds load user extensions from disk.

[Mote starts with bundled defaults](decisions/0056-bundled-defaults.md). A missing or empty `init.luau` keeps the same set. Adding a shortcut leaves other defaults in place. The [first configuration example](design/extension-host.md#starting-with-bundled-extensions) distinguishes disabling a widget from replacing a tool.

Users can [configure Mote in `init.luau`](decisions/0040-luau-configuration.md), load individual extensions and enable discovery in selected directories. They can also [register tools, hooks, shortcuts and widgets inline](design/extension-host.md#personal-customizations). The [extension host spec](design/extension-host.md) follows a small Luau extension that counts successful edits. A [footer reads the count](design/extension-host.md#how-extensions-cooperate) through an exported function. Reloading rebuilds both extensions.

Installed extensions share one Luau VM with private globals. A callback can yield while Rust works, allowing [a Luau tool to call another tool](research/rust-luau-boundary.md#why-a-waiting-tool-must-give-way). Reload replaces the VM only while idle. A failed extension loses its registrations. A session missing a required component cannot open. A sole replacement activates automatically. When replacements compete, Mote names the role and both extensions so the user can [choose an owner in `init.luau`](design/extension-host.md#selecting-a-replacement).

A [Work Dock](research/extension-communication.md#open-work-dock-halfway-through-a-turn) can discover activity providers through the host, call exported functions for current rows and subscribe to changes. These interactions stay within the session. Custom notifications wait until the publisher yields or returns. A headless consumer can query the same providers.

### Keep the terminal responsive

The [frontend](design/frontend.md) receives a [snapshot and a subscription](decisions/0046-frontend-snapshot-and-subscription.md) in one operation. It requests transcript pages through the snapshot’s history position as needed. If [an edit finishes while history loads](design/frontend.md#an-edit-finishes-while-the-first-page-loads), the terminal receives the result once and matches it to the pending call.

The frontend keeps unfinished text, active tool groups, widgets and the composer live. The [streaming policy](decisions/0047-streaming-markdown.md) lets a finished paragraph enter native scrollback while a table below it can still change width. If generation stops, the frontend discards the unfinished preview and marks any printed text as interrupted. Each retry starts with a fresh preview.

Only the successful assistant message enters history. A separate transcript viewer lays out retained entries on demand. In the [checklist example](research/terminal-rendering.md#follow-one-checklist-update), the live count advances to three while the earlier result still shows two. Opening the viewer never reruns tools.

Luau can group calls, compose widgets and draw styled lines within the space Rust assigns. Rust [reuses unchanged views](decisions/0048-reuse-live-views.md) so a spinner tick can leave other Luau widgets alone. Extensions [request a refresh](design/frontend.md#when-your-extension-needs-a-refresh) when private state changes what a widget should show.

Each widget keeps its state and handlers in Luau and returns [one view description per refresh](decisions/0049-declarative-extension-views.md). Rust lays out the view and routes local actions to the focused component. In [Work Dock](design/frontend.md#work-dock-after-a-row-moves), the extension owns selection. Enter inspects the currently selected job and does nothing if none is selected.

The frontend also owns editing state. A Vim extension can [group several edits into one undo](research/composer.md#one-edit-one-undo). Independent plugins can contribute, filter and annotate suggestions. One replaceable extension orders them. A Vim extension can [handle autocomplete keys](design/frontend.md#composer-input) to dismiss suggestions and leave Insert mode with one Escape while a tool keeps running.

The frontend [routes each key](design/frontend.md#input-precedence) through local shortcuts, focused input, global shortcuts and finally default behavior. It stops at the first handler that consumes the key or a shortcut conflict at the same priority. [Interrupt is an ordinary global action](decisions/0051-interrupt-shortcut.md). Extensions can override its shortcut. Once the session accepts cancellation, extensions cannot veto it.

## What to build and verify first

The [architecture review](research/spec-review.md) covers direct model requests, command routing and recovery after cancellation. Command ownership is settled. The [interrupted-batch contract](research/interrupted-batches.md) remains a recommendation pending agreement.

The follow-up [specification gap review](research/specification-gap-review.md) identifies cross-component contracts to settle before implementation, especially extension-host scope, session catalog metadata, terminal failure states and model-input identity.

The [Rust stack](design/source-map.md#rust-stack) uses Tokio for session tasks. The proposed bindings are mlua for Luau and Ratatui with Crossterm for the terminal. Try rquickjs for Code Mode and genai for providers beyond OpenAI. [Isolated checks](../experiments/04-rust-reuse/README.md) show that these crates compile together on one Mac. The [OpenAI adapter candidates](research/references/chatgpt-plan.md#rust-candidates) still need evaluation.

Start with [Codex’s bounded output buffer and UTF-8 handling](design/source-map.md#codex-code-to-reuse). Use [Pi’s extension loader, tool checks and Code Mode](design/source-map.md#pi-behavior-to-carry-over) as examples for the equivalent Rust and Luau behavior.

Use a scripted model to run the README turn above. Verify the following before relying on the design.

- Run the same request headlessly and in the terminal. Replace the reader, context manager and store independently through public extension contracts. Check that each replacement works without rebuilding Rust.
- Resume and fork a long session. Measure how much history each context strategy reads. Verify that the child cannot see the later edit.
- Measure startup against the [under 50 ms target](brief.md#goals-and-constraints). Check that spinner updates visit zero committed rows as history grows. The [Mote experiments](../experiments/README.md) still need to establish these results.

The [architecture](design/architecture.md) links each boundary to its rationale. The [research queue](research/README.md) tracks detailed design and validation separately.
