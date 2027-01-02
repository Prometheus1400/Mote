# Providers

Code: [`src/providers/mod.rs`](../../src/providers/mod.rs), [`src/providers/`](../../src/providers), [`src/providers/effort.rs`](../../src/providers/effort.rs), [`src/launcher/runtime.rs`](../../src/launcher/runtime.rs)

A **connection** is an account or key for one provider. A **route** is a connection plus a model ID. Every request names its exact route, and Mote [never changes it silently](../decisions/0067-explicit-billing-switch.md): not after a usage limit, not when an account is missing, and not to an API key that happens to be set.

| Connection | Adapter | Notes |
| --- | --- | --- |
| `api-key` | [OpenAI Responses](../../src/providers/openai.rs) | |
| `chatgpt` | The [same adapter](../decisions/0066-openai-responses-adapter.md) | Browser sign-in. Never reads an API key |
| `anthropic` | [`genai` crate](../../src/providers/shared_crate.rs) | |
| `opencode-go` | [Per-model protocol](../../src/providers/opencode_go.rs) | Chat Completions, Responses or Messages. See [OpenCode Go](#opencode-go) |
| Any name in `connections.json` | The one its `api` names | See [configured endpoints](#configured-endpoints) |

**No adapter has been checked against a live service.** Tests use recorded formats, an in-memory transport and scripted servers on loopback.

## What an adapter must do

- Turn Mote's request into the provider's format and keep call IDs intact.
- Stream previews, then return one complete reply or one typed failure. The end of a stream is not success: the provider must say that the reply finished.
- Discard every tool call from a reply that failed, was cut off or was cancelled.
- Say whether a failure is temporary. Retrying belongs to the [loop](session-runtime-and-agent-loop.md#retrying).
- Report usage with one meaning: input is the whole prompt, cached tokens included, and output is the whole reply, reasoning included. A count the provider did not send is left out, never made up. [Context use](frontend.md#context-use) depends on it.
- Let the provider reuse what it has read before. OpenAI does so by itself. Anthropic caches only marked blocks, so a request with tools marks the system prompt, which covers the tools too, and the last message. A request without tools, such as one for a summary, is asked once and not marked, because writing to the cache costs extra.
- Send the [images](tool-system.md#images) of a tool result. OpenAI Responses and Anthropic take them inside the result. Chat Completions does not, so they follow in a user message after the results of that step.
- Keep provider data that later requests need, such as reasoning, tagged with its origin. Send it back only to the same provider, connection and model.

## Configured endpoints

[`endpoints.rs`](../../src/providers/endpoints.rs) reads `connections.json` once at startup. The [manual](../book/providers.md#your-own-endpoint) lists its fields. The user [owns the file](../decisions/0099-configured-endpoints.md) and Mote never writes it. An invalid file stops the launch with the connection's name and the problem.

- **Identity.** The entry's name is both the connection and the provider, so replies, saved reasoning and keys are never confused with those of the real service. An entry with a built-in name can only [set model sizes](#context-windows).
- **Destination.** The transport sends a connection's requests only to its own URL, and follows no redirect. Plain `http` is allowed, because local servers use it.
- **Keys.** The variable in `key_env` comes first, then the key from `/login NAME`. With `"auth": "none"`, no credential is sent. A connection with a [`key_command`](#key-commands) has neither source.
- **Budget.** `context_window` and `max_output_tokens` set the [request budget](session-runtime-and-agent-loop.md). Without them, the [defaults](#context-windows) apply. `genai` asks Anthropic-compatible servers for up to 64,000 output tokens for a model it does not know, so set `max_output_tokens` when the server refuses that.
- **Silence.** A read may stall for ten minutes, against one minute for a built-in provider: a local model can take that long to read a prompt. Cancelling still works at once.
- **Effort.** Only the user knows what these models take, so a model has the levels its `efforts` lists and no others. Without the list, and for an unlisted model, only the provider's default is available. The OpenAI formats send the level in their own field, with `off` as `none`. Anthropic-compatible servers get adaptive thinking and `output_config.effort`, or disabled thinking for `off`. Mote sets these fields itself, because `genai` chooses them by model name, which says nothing about another server's models. Token budgets are not offered.
- **Preserved thinking.** An endpoint model with `preserved_thinking` gets [`drop_block`](#thinking-bound-to-its-conversation), with the beta in the `anthropic-beta` header, added to any the entry lists, or in the body with `betas_in_body`. Both are off by default: a model's name says nothing about what a server takes, and a gateway in front of Bedrock can drop the header. OpenCode Go's Claude models get neither until a live check shows that Go takes them.

Compatible servers differ from the documented format. [`chat_completions.rs`](../../src/providers/chat_completions.rs) holds the shared Chat Completions code, with a strict dialect for Go's DeepSeek models and a compatible one for other Go chat models and configured endpoints. The compatible one accepts a missing `[DONE]`, choice index or tool-call index, `stop` after a tool call, and running usage totals. It still needs an explicit finish reason, and releases no tool call from a reply that was cut off. Chat Completions reasoning goes back to the server under the field name it arrived in. An unsigned Anthropic-compatible thinking block is not replayable.

## Thinking bound to its conversation

Claude's [preserved thinking](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking) checks each replayed thinking block against the system prompt, tools and messages sent before it. Mote builds those anew from the current configuration, so a resumed or compacted session can fail the check, and then every retry fails too.

For a model with the check, the adapter sends `thinking.block_binding.prefix_mismatch_behavior: "drop_block"` under `thinking-binding-controls-2026-08-01`. The server leaves out what no longer fits, and Mote's history keeps it. A request without a `thinking` field gets `{"type": "adaptive"}` to hold the setting, which is what these models do anyway. Disabled thinking takes no setting. The built-in route knows the models by their exact ID; a [configured endpoint](#configured-endpoints) says so in its entry.

The other choices lost. Removing thinking from the store loses reasoning that may be valid again, and retrying the same request cannot succeed. Effort is not part of the check, so per-message effort would protect only the prompt cache. Keeping the system prompt, tools and history append-only would keep the reasoning instead of dropping it, but it changes how a session is built, and is not done.

Checked against Anthropic's documentation on 2026-12-30 and with scripted servers. **Not checked against a live service or gateway.**

## OpenCode Go

Mote discovers chat models at `https://opencode.ai/inference/go/v1/models`, using the Go key when connected. Discovery uses the same coalesced refresh and `models-cache.json` persistence as ChatGPT. A failed refresh keeps the last catalog; without a usable cache, [`opencode_go_models.json`](../../src/providers/opencode_go_models.json) supplies an offline snapshot. Logout and key replacement invalidate pending refreshes and cached Go metadata. Discovery is skipped without a Go key.

The snapshot comes from the discovery response read on 2026-12-29. **No inference request has been checked against the live service.** Go's [Console documentation](https://opencode.ai/docs/console/go/) describes account-side billing and access; a catalog entry does not prove access.

```mermaid
flowchart LR
    Discovery[Go discovery] --> Cache[Shared catalog refresh and disk cache]
    Bundled[Bundled snapshot] --> Catalog[Go model metadata]
    Cache --> Catalog
    Catalog --> Route[Prepared route snapshot]
    Route --> Chat[Chat Completions codec]
    Route --> Responses[Responses codec]
    Route --> Messages[Anthropic adapter]
```

- **Protocols.** Each model chooses its recommended supported API and Go base URL: Chat Completions, Responses or Messages. Decision and embedding models, Google-native APIs and unsupported chat reasoning fields are omitted. Requests must stay on HTTPS `opencode.ai` under `/inference/go/`; discovery cannot redirect billing to `/inference/` or another host ([0067](../decisions/0067-explicit-billing-switch.md)).
- **Sign-in and headers.** A Console API key (`oc_sk_…`) on an API-key connection. Chat Completions, Responses and discovery use Bearer auth; Messages uses `x-api-key`. Inference requests send `User-Agent: mote/<version>` and a stable `x-opencode-session` per Mote session, including when a prepared route is rebound to a newly opened session.
- **Metadata.** Each model carries its context window, useful output cap, image support and effort levels. Go uses the full discovered window, without the built-in 272,000-token cap. An output limit at or above the context window is not treated as a separate output cap. Explicit sizes in `connections.json` win; missing sizes fall back to `model_sizes.json`, then the unlisted-model budget.
- **Effort.** DeepSeek chat models retain their thinking toggle and reasoning replay rules. Other chat models use `reasoning_effort`, Responses uses `reasoning.effort`, and Messages uses the existing adaptive-thinking adapter. Only metadata-backed levels are offered. A toggle without known levels, such as `longcat-2.5`, leaves effort at the provider's default.
- **Typed models.** `opencode-go:MODEL_ID` is accepted even if discovery missed it. A known model uses its metadata; an unlisted ID uses Go Chat Completions and provider-default effort. Model spelling is passed through, not rewritten into another ID.
- **Usage and errors.** Each protocol uses its existing usage parser and typed errors. Chat Completions requests ask for usage and ignore gateway cost and allowance fields. `401` and `403` deny access; `402` maps to `Limit`; `429` and `502`/`503`/`504` stay transient. Provider message text is never copied into user-facing errors.
- **Billing fallback.** In Console, enabling **Use balance** on the **Go subscription** page (on by default for Go Teams) makes Go fall back to the workspace's pay-as-you-go balance after Go limits run out instead of blocking. That happens provider-side: Mote cannot stop it. Users who want Go requests to stop at the limit must turn **Use balance** off in Console.
- **Thinking with tools.** DeepSeek thinking mode is on by default and requires every earlier assistant turn's `reasoning_content` back when tools are present, or the API returns HTTP 400. With effort `Omitted` and tools, Mote keeps `thinking: disabled` unless every emitted assistant turn carries valid replay; with a level set, an assistant turn without valid replay (old session, model switch, reply without reasoning) is sent with `reasoning_content: ""`. That last rule departs from the general "do not manufacture missing material" rule and follows Pi's DeepSeek handling (commit `f2b1a589b`, `packages/ai/src/api/openai-completions.ts` around line 1302). Whether the Go gateway forwards `thinking`, `reasoning_effort` and `reasoning_content` and accepts that empty placeholder is unverified; a live check should send one tool request and one plain request.

## Key commands

[`key_command.rs`](../../src/providers/key_command.rs) runs the program a connection names, and [takes its output as the key](../decisions/0121-key-commands.md).

- **When.** Once for each attempt at a request, so retries and requests from extensions run it too. Mote keeps no key from it. Listing models, `/login` and the check before a prompt is accepted do not run it: naming a command counts as connected.
- **One at a time.** A connection's requests wait for each other's command, so a helper that rotates a refresh token is not raced by this Mote. Other processes are not held back.
- **Where.** In the config directory, never the project's, with no shell. A relative path is refused.
- **Isolated.** No input, standard error discarded, and on Unix a session of its own, so it has no controlling terminal.
- **Limits.** 30 seconds and 64 KiB. A time out or a cancel kills its process tree. What a finished command left running stays.
- **Failure.** The request ends as `AuthDenied` with the code `key_command_failed`, and is not retried. The error names the program and the reason, never its arguments or output. No other credential stands in.

A server that refuses the key does not make Mote run the command again within that request.

## Context windows

Each model has its own [request budget](session-runtime-and-agent-loop.md#a-step). Mote takes the first of these that is known:

1. The `context_window` in `connections.json`. For a built-in connection an entry can hold only this: `{"anthropic": {"models": [{"id": "claude-opus-5-6", "context_window": 1000000}]}}`.
2. For OpenCode Go, the full discovered or bundled window, then the uncapped size in Mote's own list.
3. For other built-in connections, the size in Mote's own list, up to 272,000 tokens and never past the point where the provider starts to charge more for the whole request. OpenAI does that above 272,000 tokens and Claude Haiku 5.5 above 100,000. An entry in `connections.json` goes past both.
4. 100,000 tokens.

A model with a known size keeps 8,000 tokens free for the reply, or a quarter of a small window. Others keep 1,000. When a configured endpoint gives no size, the server may hold far less than 100,000, so Mote [shows no percentage](frontend.md#context-use).

The fallback [size list](../../src/providers/model_sizes.json) ships with Mote; only Go fetches model-size metadata while running. It comes from [models.dev](../../third_party/models.dev/README.md), and a script there refreshes it. models.dev does not cover ChatGPT accounts, so [`model_sizes.rs`](../../src/providers/model_sizes.rs) holds the sizes Pi lists for them. A model absent from both discovery and the size list gets 100,000 until it is added or set by hand. No size has been checked against a live service.

## Choosing a model

The route comes from the first of these that is set: the command line, the session's saved choice, the default in `settings.json`. The command line counts for every session of the run until the user picks a model. A refused selection is not a pick, and neither is signing in or out.

A route is used only while its connection has the key or sign-in it needs. Otherwise there is no model, and [no other one stands in](../decisions/0100-require-a-connected-model.md). [`clients/local/connect.rs`](../../src/clients/local/connect.rs) refuses a prompt before the session accepts it, so nothing is saved, and keeps the chosen model to try again. The session still opens, so it can be read, named and resumed.

- In the terminal the draft stays and `/login` opens. It lists the built-in connections and those in `connections.json`, says which are billed per use or by plan, and marks the connected ones. A key from the environment is shown by the variable's name, never its value.
- After signing in, Mote connects the chosen or default model on that connection. If there is neither, it opens `/models` filtered to the connection. It never sends the kept draft by itself.
- Headless says why and exits with an error. `--new ID` has already created its session by then.
- For `api-key`, `anthropic`, `opencode-go` and configured connections, `/models` and `/model` accept a `connection:model-id` that is not listed.

`/models` works only between turns. The [session records the choice](../decisions/0084-host-owned-model-selection.md) as a `mote.model` entry and waits for the save before switching. If that fails, the old route stays. Command-line and default choices are not recorded. Extensions can use models but cannot change the conversation's model.

The model picker filters and groups the list by connection and account to find the selection and scroll position, then styles only the rows in the visible window.

The terminal accepts typing before the provider is ready. Discovery runs in the background, and a prompt sent early waits for it. A cached model list is only for display: it does not prove access.

## Credentials

Rust holds them. Keys and accounts live in the data directory, apart from settings and cached lists, and never reach Lua, history or error messages. A key from a [command](#key-commands) is not stored at all. `/login` hides the key as you type. `/logout` removes the stored access, the cached list and a default that used it, and drops a route that has nothing left to sign with.

## Reasoning effort

[Effort](../decisions/0085-first-class-effort.md) is session state that Rust owns: `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, or the provider's default. Each model lists the levels it supports.

- Shift+Tab, `/effort`, `--effort` and `mote.effort` all go through the same operation. A choice is saved as a `mote.effort` entry before a request uses it. `--effort` is not saved.
- `/reload` keeps the level in use, saved or not, and so does `/rewind`. So does coming back after a `/resume`, `/new` or `/rewind` that failed. `--effort` is [only for the session the launch opens](../decisions/0085-first-class-effort.md), so another session does not get it.
- The level is fixed when a step is prepared. A change during a turn applies from the next step, and a retry keeps the old level.
- Asking for an unsupported level is an error. After a model switch or a resume, a saved level is mapped to the nearest supported one, and the footer shows both.
- Effort counts against the reply's token reserve, so it is settled before the context budget.

Two behaviours to know about. Mote requests encrypted OpenAI continuation items only when effort is set explicitly. Go's DeepSeek models get an empty `reasoning_content` for earlier turns that have none when explicit thinking needs it, which follows Pi and is unverified.

### Readable thinking

When the provider supplies readable thinking, the adapter collects it apart from the answer and continuation data:

| Adapter | Display source |
| --- | --- |
| Anthropic | Readable thinking chunks, never signatures or redacted blocks |
| Chat Completions, including OpenCode Go | Text in `reasoning_content` or `reasoning`, not tags in answer prose |
| OpenAI Responses and ChatGPT | Streamed and completed reasoning summaries, never raw reasoning or encrypted content |

Mote requests automatic Responses summaries on known reasoning routes or when a non-off effort is explicitly set. It does not set an effort just to ask for a summary. A configured endpoint's models are not known routes, so only a set effort asks. A provider that returns no readable thinking leaves nothing to display.

## Requests from extensions

`mote.model.request` [asks a model directly](../decisions/0064-direct-model-requests.md), with the caller's own input. It uses the conversation's route unless the caller names another model. `connection:model-id` for any other model, on any connection, prepares a route of its own as `/model` does, with that connection's endpoint and sign-in, and fails if it cannot. The conversation's route does not change. A name without a connection is looked up on the conversation's route. The reply goes to the caller: no turn, no tools, no history. With `web_search = true` the provider searches the web while it answers, and the reply lists the pages it cites in `sources`. A ChatGPT Responses stream may leave the completed response's `output` array empty after a server tool such as web search; the adapter then takes its items from the complete `response.output_item.done` events and still checks the streamed text against them. Conversation turns never ask for this. Chat Completions connections and OpenCode Go refuse such a request before anything is sent. Cancelling the calling operation cancels the request.

`mote.model.list()` returns the models that `/model` offers for connected connections, preferred ones first, and marks the one in use. It asks no provider. A connection may take other models by name, and accounts are not in the list.
