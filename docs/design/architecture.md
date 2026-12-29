# Mote architecture

Mote is a terminal coding agent you can change through Lua 5.4 extensions. Rust runs the agent: scheduling, cancellation, model streams, file and process access, and the terminal. Lua supplies the behaviour people want to change: tools, context handling, storage, commands and the look.

## Goals

- **Everything replaceable, on equal terms.** Bundled Lua uses the public API that user plugins get. Replacing a tool, the context manager or the store needs no Rust build.
- **Fast, and still fast in long sessions.** Startup should take under 50 ms. Routine updates must not cost more as the transcript grows. [Performance](../../experiments/README.md#performance) has the measurements.
- **Native scrollback.** Finished output belongs to the terminal, not to a full-screen app.
- **Full tool access.** Mote has [no built-in approval prompts](../decisions/0063-full-tool-access.md). Extensions can block or confirm calls.
- **Honest outcomes.** Mote never reports a turn as finished before it is saved, never reruns a tool to recover, and says "unknown" when it cannot tell whether a change happened.

Using the agent loop as a library, running several sessions in one process and sandboxing plugins are not goals. Native Lua modules are trusted code inside the Mote process.

## Components

| Component | Owns | Extensions can |
| --- | --- | --- |
| [Frontend](frontend.md) | Draft, focus, live area, scrollback | Replace editing, add views and actions, restyle any surface |
| [Session](session-runtime-and-agent-loop.md) | Accepted history, the queue, cancellation and when a turn ends | Observe events, add their own history records |
| [Agent loop](session-runtime-and-agent-loop.md) | Running one step: prepare, ask the model, run tools | Ask for another step through completion checks |
| [Model layer](providers.md) | Provider formats, sign-in, model choice | Make their own model requests |
| [Tool system](tool-system.md) | Which tools exist, checks, running calls | Add, replace, filter and check tools |
| [Context manager](context-and-session-store.md) | What the model sees | Replace it completely |
| [Session store](context-and-session-store.md) | Saving and reading history | Replace it completely |
| [Extension host](extension-host.md) | The Lua VM, plugin loading, conflicts | |

A process runs [one active session](../decisions/0072-session-extension-lifetime.md) with one Lua VM. The terminal and headless clients use the same session, commands and extensions.

```mermaid
flowchart LR
    U[Terminal or headless client] -->|submit, steer, cancel| S[Session]
    S -->|live events| U
    S -->|starts a turn| L[Agent loop]
    L -->|results| S
    L --> C[Context manager]
    L --> M[Model layer]
    L --> T[Tool system]
    S --> D[(Session store)]
    X[Extension host] -.->|Lua| C & T & D & U
```

## One request, start to finish

> Fix the typo in README and tell me what changed.

This is one **turn**. Each model reply plus the tools it asks for is one **step**. Here there are three.

1. **Read.** The client submits the prompt. The session accepts it into history and starts the loop. The loop collects guidance from extensions, works out the token budget, and asks the context manager for the model input. The model asks for `read`. The tool system runs any checks, then the reader. The session accepts the result.
2. **Edit.** The next step sees that result at once, even if it is still being saved. The model asks for `edit`. The tool runs only after the [whole reply has arrived](../decisions/0036-whole-response-before-dispatch.md), so a dropped connection never leaves half a batch applied.
3. **Explain.** The model answers. The loop reports that it is done. The session checks for messages you sent meanwhile, [waits for the save](../decisions/0035-confirm-save-before-completion.md), and then reports the turn as complete.

The terminal draws progress throughout, but never decides what happened. The headless client follows the same path without drawing.

## Three views of a conversation

Keep these apart when changing code:

- **History** is what happened. It is append-only and belongs to the session. Summaries and plugin records are added to it and never replace anything.
- **Model input** is what one request contains. The context manager chooses it.
- **The transcript** is what you see. The frontend can rebuild it from history at any width.

## How extensions take part

An extension can **observe** an event, **influence** a decision (block a call, add an instruction, filter a list) or **implement** a role ([0008](../decisions/0008-extension-roles.md)). Many extensions can observe and influence the same thing.

A role has one owner. Replacing the editor leaves every check and listener on `edit` in place. If one plugin replaces a role, it wins. If two do, Mote names both, keeps its own version, and waits for `init.lua` to [choose](../decisions/0042-select-replacements.md). Load order never decides.

A failing extension loses only its own registrations or that one callback. The exception is a missing context manager or store: [the session does not open](../decisions/0016-extension-load-failures.md), and Mote never substitutes another.

## Upstream references

Mote borrows from two projects. [Codex](https://github.com/openai/codex) is the reference for terminal rendering and reusable Rust; imported code is listed in [`third_party/codex`](../../third_party/codex/README.md). [Pi](https://github.com/earendil-works/pi) is the reference for extension design. Where Mote differs, the design docs in this folder describe how Mote works now, and the [decision archive](../decisions/README.md) records what early choices were made against.
