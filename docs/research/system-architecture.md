# What are Mote's core components and how do they cooperate?

**Explicit contracts accepted · 2026-12-16**

[Decision 0007](../decisions/0007-session-turn-ownership.md) separates the session runtime from the agent loop. The loop executes steps and proposes an outcome. The session decides when a request is finished.

## Follow one request

> Fix “recieve” in README.md and tell me what changed.

The [pinned Pi and Codex walkthrough](references/one-request.md) traces both interactive clients in source. Both put a longer-lived session around a model/tool cycle. They differ in what the loop can reach and what “turn” means.

| Moment | Pi | Codex |
| --- | --- | --- |
| Submit | The session prepares a run. The agent gives the loop a snapshot of messages and tools. | The session starts a task. The loop receives the session itself and a turn context. |
| Read, then edit | Each response and its tools end a turn. Session listeners append messages, and the CLI [rebuilds context from history](references/history-and-context.md#pi-standard-cli--a-tree-of-entries) before each request. | Both calls happen within one turn. The loop records results through the session and prepares the next request from updated history. |
| Explain | The third turn ends. The session can still retry or continue before it signals that the run has settled. | The loop finds no more work. The session finishes the task and reports completion to the client. |
| Interrupt the edit | An edit can report an abort after the write succeeded. | The turn can be marked interrupted even if the final patch outcome is unavailable. |

For discussion, call the whole request a **turn** and each model response plus its requested tools a **step**. That gives this example one turn with three steps. An extension that inspects every tool result and one that runs once when the user’s request finishes need different signals.

## Who owns execution and history?

| Question | One runtime | Session runtime and separate loop |
| --- | --- | --- |
| Who owns the read result? | The runtime updates its history and prepares the next model request directly. | The loop reports the result. The session accepts it into history. The context manager can then include it in the next request. |
| Who handles cancellation? | The runtime stops dispatch, tracks remaining tools and decides when to accept more work. | The session requests cancellation. The loop stops dispatch and reports outstanding effects. The session decides when it can accept more work. |
| What survives resume or fork? | The runtime must distinguish saved state from active execution internally. | The session restores a session or creates a fork. A fresh loop starts only when execution is needed. |
| What is the tradeoff? | Fewer handoffs and one place to order updates. Loop tests may need session setup and persistence substitutes. | The loop can be tested with fake collaborators. The contract must prevent stale context, duplicate history and late results crossing turns. |

Both options can support a headless client, replaceable Luau tools and independent storage. Neither requires a server or separate Rust crates.

## How much of the session can the loop access?

The [product goal](../brief.md) gives us little reason to optimize for a standalone library (A). We chose C to make the loop’s dependencies explicit while keeping session management in the runtime.

| Approach | When the read tool finishes | Main tradeoff |
| --- | --- | --- |
| B · Session-aware loop | The loop calls the session directly to record the result and prepare the next request. | Easy to coordinate new behavior. The loop can grow dependent on unrelated session features. |
| **C · Explicit contracts (accepted)** | The loop submits results to the session through a narrow contract and asks the context manager for the next request. | Dependencies are visible. The contract must specify when the context manager can see each result. |

The session can implement the history contract itself. That keeps ordering in one place while hiding storage, fork handling and other session operations from the loop. This internal Rust boundary need not become a public Luau API.

## Accepted responsibilities

The session still answers questions about history and unfinished work after the loop exits. The loop reports results without knowing the storage format or managing a second authoritative transcript.

- **Session runtime** accepts input, owns session identity and history ordering, routes steering and cancellation, and publishes the final outcome to clients.
- **Agent loop** receives the work and access to context, model, tools and continuation policy. It owns the active step and reports progress, completed results and why it stopped.
- **Handoff** uses a direct call when the loop needs confirmation that the next step can see a result. Progress events let the frontend render independently. Acceptance into logical history and a successful disk flush are separate guarantees.

Consider pressing Escape just after the file changes. The session can report “Interrupted” while the tool outcome is still unknown. If the next prompt is “finish that fix,” the agent should check the file before repeating the edit. This same rule should hold after resume or with a replacement store.

The [turn control investigation](turn-control.md) examines this split when a correction arrives between edits or just as the loop proposes completion.

## Follow-up checks

Use these scenarios to check the proposed contracts.

| Scenario | What the design must explain |
| --- | --- |
| Submit and stream | Who records input, starts a turn, assembles context, calls the model, and emits frontend progress |
| Tool use and continuation | Who selects definitions, dispatches execution, records results, and decides whether to continue |
| Cancel or fail | Who owns active work and records the outcome; how the session becomes usable again |
| Resume or fork | What is persisted, reconstructed, or derived; whether the UI or full-history loading is required |
| Replace context or storage | Which responsibilities change and which collaborators should remain independent |

The [resume and fork example](session-and-context.md) explores which results the next request can see. We still need to decide what must be saved before acknowledging completion and how to handle a result arriving after cancellation. Detailed event schemas and extension APIs can wait.
