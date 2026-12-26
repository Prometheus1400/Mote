# Providers

Code: [`src/providers.rs`](../../src/providers.rs), [`src/providers/`](../../src/providers), [`src/effort.rs`](../../src/effort.rs), [`src/launcher/runtime.rs`](../../src/launcher/runtime.rs)

A **connection** is an account or key for one provider. A **route** is a connection plus a model ID. Every request names its exact route, and Mote [never changes it silently](../decisions/0067-explicit-billing-switch.md): not after a usage limit, not when an account is missing, and not to an API key that happens to be set.

| Connection | Adapter | Notes |
| --- | --- | --- |
| `api-key` | [OpenAI Responses](../../src/providers/openai.rs) | |
| `chatgpt` | The [same adapter](../decisions/0066-openai-responses-adapter.md) | Browser sign-in. Never reads an API key |
| `anthropic` | [`genai` crate](../../src/providers/shared_crate.rs) | |
| `opencode-go` | [Chat Completions](../../src/providers/opencode_go.rs) | One model, `deepseek-v4.1-flash`. See [routing and billing](../research/opencode-go.md) |

**No adapter has been checked against a live service.** Tests use recorded formats and an in-memory transport.

## What an adapter must do

- Turn Mote's request into the provider's format and keep call IDs intact.
- Stream previews, then return one complete reply or one typed failure. The end of a stream is not success: the provider must say that the reply finished.
- Discard every tool call from a reply that failed, was cut off or was cancelled.
- Say whether a failure is temporary. Retrying belongs to the [loop](session-runtime-and-agent-loop.md#retrying).
- Keep provider data that later requests need, such as reasoning, tagged with its origin. Send it back only to the same provider, connection and model.

## Choosing a model

The route comes from the first of these that is set: the command line, the session's saved choice, the default in `settings.json`. With none, Mote uses the offline scripted model.

`/models` works only between turns. The [session records the choice](../decisions/0084-host-owned-model-selection.md) as a `mote.model` entry and waits for the save before switching. If that fails, the old route stays. Command-line and default choices are not recorded. Extensions can use models but cannot change the conversation's model.

The terminal accepts typing before the provider is ready. Discovery runs in the background, and a prompt sent early waits for it. A cached model list is only for display: it does not prove access.

## Credentials

Rust holds them. Keys and accounts live in the data directory, apart from settings and cached lists, and never reach Lua, history or error messages. `/login` hides the key as you type. `/logout` removes the stored access, the cached list and a default that used it.

## Reasoning effort

[Effort](../decisions/0085-first-class-effort.md) is session state that Rust owns: `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, or the provider's default. Each model lists the levels it supports.

- Shift+Tab, `/effort`, `--effort` and `mote.effort` all go through the same operation. A choice is saved as a `mote.effort` entry before a request uses it. `--effort` is not saved.
- The level is fixed when a step is prepared. A change during a turn applies from the next step, and a retry keeps the old level.
- Asking for an unsupported level is an error. After a model switch or a resume, a saved level is mapped to the nearest supported one, and the footer shows both.
- Effort counts against the reply's token reserve, so it is settled before the context budget.

Two behaviours to know about. OpenAI returns replayable reasoning only when an effort is set explicitly. OpenCode Go gets an empty `reasoning_content` for earlier turns that have none, which follows Pi and is unverified.

## Requests from extensions

`mote.model.request` [asks a model directly](../decisions/0064-direct-model-requests.md), with the caller's own input. It uses the conversation's route unless the caller names another configured one. The reply goes to the caller: no turn, no tools, no history. Cancelling the calling operation cancels the request.
