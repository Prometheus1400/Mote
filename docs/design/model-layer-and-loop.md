# Model layer and agent loop

**Dispatch timing, loop retries and direct requests accepted · 2026-12-20** · [Implementation defaults](../decisions/0076-implementation-defaults.md) · [Engineering overview](../engineering-spec.md) · [Source comparison](../research/references/model-streams.md)

> The model asks to edit README and CHANGELOG in one response. Mote receives the entire README call. The connection drops halfway through the CHANGELOG arguments. Has README changed?

**[Decision 0036](../decisions/0036-whole-response-before-dispatch.md) requires a successful whole response before any tool runs.** Neither edit starts from the interrupted attempt. A successful retry can supply fresh calls. Users still see text and tool previews as the model generates them.

## Two ways to start the first tool

| | A · Wait for a successful response (accepted) | B · Start each completed call as it arrives |
| --- | --- | --- |
| When can README start? | Once both requests have arrived and the provider confirms success. | As soon as the provider confirms the first call is complete and it passes checks. |
| If the stream drops during CHANGELOG | This attempt has run no tools. A new model request cannot repeat an edit from this attempt. | README may already have changed. The loop must account for that outcome before asking the model to continue. |
| On a long response | The first tool waits for the remaining generation. | Time spent running README can overlap generation of CHANGELOG. |
| Effect on history | Record one assistant message followed by the ordered results. | Record individual calls as they arrive and reconcile any results with the unfinished message. |

[Pi follows A. Codex supports both and defaults to B in the reviewed code](../research/references/model-streams.md). Both fit Mote’s [sequential direct tools](../decisions/0009-code-mode-and-sequential-calls.md). B overlaps model generation with the first tool. It can still run tools one at a time.

Mote applies this rule to ordinary tools, MCP and Code Mode. Once a Code Mode script starts, its child calls can still run in parallel.

## Component contract

| Component | Receives | Returns or does |
| --- | --- | --- |
| Agent loop | Selected context, tool definitions, model settings and the turn’s cancellation signal | Forwards progress and controls bounded retries within the same step. |
| Model layer | The prepared request and cancellation signal | Reports live updates and one outcome per attempt. Identifies transient failures. Preserves call IDs, argument boundaries, usage when available and metadata needed on the next request. |
| Session | Live progress, then the completed assistant message | Makes the message and ordered call IDs readable in history. [Saving can proceed concurrently](../decisions/0035-confirm-save-before-completion.md). |
| Tool system | One call at a time from the accepted message | Validates arguments, runs extension checks and returns an outcome for the original call ID. |

Before asking for context, the loop identifies the model, connection and callable definitions for the request. [Rust supplies the manager’s budget](../decisions/0078-request-budget.md) using the applicable limits, output reserve and estimated fixed input costs. Reuse the same definitions for submission.

[Pi and provider APIs](../research/references/request-budget.md) illustrate why measured usage and estimates are separate. A previous count may describe different tools or history. The connection may support a separate token count, and reserving output locally works even when the connection cannot enforce an output cap.

The [context manager’s output](../decisions/0077-context-input.md) can combine new messages and references to history. Rust resolves those references within the session’s supplied history view before provider translation. The adapter preserves call relationships and uses original provider metadata only when compatible with the selected target.

### Offline tests

[Decision 0080](../decisions/0080-offline-model-tests.md) covers both request paths. For loop and extension tests inject a scripted model. For adapter tests keep the encoder and stream parser and [replace the transport](../implementation/providers-and-shell.md). Missing replies fail locally. No test may call a live model or use a developer’s credentials.

### Provider authentication

[Decision 0065](../decisions/0065-provider-authentication.md) requires API keys and subscription sign-in. The Rust model layer resolves credentials for the selected provider. The loop and Lua 5.4 callers use the same account setup. Neither needs to implement a login flow.

For example, a user signs in with a subscription and starts an edit. The context manager can summarize earlier messages with that account before the edit proceeds. If the manager names a model from another provider, Rust checks access for that provider. The extension receives the response or an error without receiving credentials.

[Decision 0066](../decisions/0066-openai-responses-adapter.md) puts one OpenAI Responses adapter behind this contract. It handles OpenAI API keys and ChatGPT plan access. A shared crate covers other providers.

For example, the model proposes an edit and the [ChatGPT plan reaches a limit](../research/chatgpt-plan.md) before the response completes. The loop discards the proposed call and reports the limit. A direct request returns the same error to Lua 5.4. Even if an API key is configured, [switching to API billing requires an explicit user choice](../decisions/0067-explicit-billing-switch.md).

### Direct requests from Lua 5.4

[Decision 0064](../decisions/0064-direct-model-requests.md) gives extensions a second way to reach the model layer. A Lua 5.4 caller supplies its own instructions and input. Rust handles provider access and authentication, tracks usage separately from the conversation reply and ties cancellation to the calling operation. The response goes back to Lua 5.4. The session records no assistant message for that request.

The active conversation model is the default. An extension can name another configured model for one call. Each alias resolves to a model ID and connection ID. Rust exposes the connection type, capabilities and known limits. It never changes connections implicitly. If unavailable, Rust returns an error and the extension decides whether to try another configured reference.

For example, the context manager can summarize older entries with a cheaper model while the loop waits. The next edit still uses the conversation model. The summary request bypasses the usual prompt builder, context preparation, tool dispatch and completion checks. The manager saves a summary only after success. A failure, cancellation or truncated reply leaves the previous context intact.

The [bounded retry policy](../decisions/0037-bounded-model-retries.md) belongs to the loop. A truncation or context overflow returns a specific error, dispatches no tools, and does not retry the same oversized request. After an overflow the loop [prepares one smaller request](../decisions/0092-overflow-retry.md).

Reply text passes through any [registered reply filters](../decisions/0091-reply-filters-and-prefixes.md) before it is shown or saved.

### What the loop sees

These Rust types illustrate the accepted distinction between progress and executable output. The exact interface remains open.

```rust
enum ModelEvent {
    Progress(Preview),               // text or a tool preview for the UI
    Finished(ModelOutput),           // one complete assistant message
    Stopped(ModelStop),              // no calls from this attempt may run
}

enum ModelStop { Transient(ModelError), Truncated, ContextOverflow, Cancelled, Failed(ModelError) }
```

Only `Finished` supplies an ordered list of requested calls. The loop records the message once through the [active turn handle](session-runtime-and-agent-loop.md#loop-to-session). Once the session accepts it, the loop checks cancellation and sends each call through normal tool checks. A complete response can still contain invalid arguments. The tool system returns a validation error for that call.

The model layer needs affirmative evidence that the response finished successfully. A parseable JSON object, a completed call or the end of a network stream alone is insufficient. In the [genai adapter reviewed](../research/references/model-streams.md#what-genai-exposes), even a truncated response can produce an end event. If the stream disappears without a terminal outcome, the model layer reports an interruption and indicates whether the failure is transient.

### If the connection drops

[Decision 0037](../decisions/0037-bounded-model-retries.md) gives the loop a limited number of attempts for transient failures. Suppose the read succeeds in step 1 and the connection drops during step 2.

| Moment | What Mote does |
| --- | --- |
| The model previews an edit, then disconnects | The model layer identifies a transient failure. No edit runs. The preview never becomes an executable message. |
| Another attempt is available | The loop reports the retry through the session. It [reuses step 2’s input and tools](../decisions/0079-prompt-timing.md), including the accepted read result. Prompt contributors and the context manager do not run again. |
| The new response succeeds | The session accepts one assistant message. The loop submits its calls through the usual checks. |
| The user cancels during the wait | Stop waiting and start no further requests. |
| The failure is permanent or the limit is reached | Report the failure through the session. Keep earlier results intact. |

The retry applies only to generation. If README was edited successfully and a later model request for an explanation drops, retry the explanation. The edit stays in history and never runs again as part of that retry. A tool returning an error follows the [tool outcome contract](../research/tool-system.md#one-edit-from-request-to-result).

Additional attempts can cost time and money. The retry count and backoff timing are implementation choices.
