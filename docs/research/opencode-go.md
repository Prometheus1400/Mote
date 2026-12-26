# How should Mote call OpenCode Go?

**Checked against the documentation 2026-12-22, not against the live service** · [Go](https://opencode.ai/docs/console/go/) · [Harnesses](https://opencode.ai/docs/console/harnesses/) · [Models](https://opencode.ai/docs/console/models/) · [Inference API](https://opencode.ai/docs/console/api/inference) · [Providers](../design/providers.md)

Mote can use a workspace's OpenCode Go subscription through ordinary Chat Completions without reusing the OpenAI API-key endpoint. The 7D adapter supports one verified Go model, `deepseek-v4.1-flash`, on its documented Chat Completions path. Live inference was not run.

## What the official docs establish

All OpenCode pages below were accessed 2026-12-22.

| Topic | Evidence | Adapter consequence |
| --- | --- | --- |
| Credential | External harnesses use a Console API key (`oc_sk_…`) as `Authorization: Bearer <token>`. The docs show no OAuth or device flow for external harnesses. | Use the existing API-key connection kind; do not add a subscription login path. |
| Endpoint and billing | Pay-as-you-go is `https://opencode.ai/inference`; Go is `https://opencode.ai/inference/go`. Chat Completions is `/openai/v1/chat/completions`, so the exact Go endpoint is `https://opencode.ai/inference/go/openai/v1/chat/completions`. | Send only to the Go path. The non-Go endpoint is separately billed and must not substitute for it. |
| Client identity | Go requires a client-specific User-Agent (example `my-coding-agent/1.0`) rather than a generic SDK name, and a stable `x-opencode-session: ses_…` on every request. | Send `mote/<version>` and one stable session header per Mote session. |
| Model | DeepSeek V4.1 Flash 1214 has model ID `deepseek-v4.1-flash` and lists `@ai-sdk/openai-compatible` with the Chat Completions endpoint. Workspace **Privacy › Regions** must allow **Global** for it. The `-free` variant is unavailable to external harnesses (HTTP 403); `-fast` and `-ultra-fast` are separate IDs. | Bind the resolved connection/provider and allow only the exact `deepseek-v4.1-flash` wire ID. Reject prefixed selection names, `-free`, and other models before transport. |
| Streamed usage | Chat Completions reports final usage when `stream_options.include_usage` is set: `prompt_tokens`, `completion_tokens`, `total_tokens`, plus reasoning and cached token details. Cost and `opencode` fields are gateway additions. | Request usage, map standard token fields, and ignore cost/allowance metadata. |
| Errors | `401` is an invalid key, `403` includes the Go entitlement error below, `402` is insufficient balance, `429` is a rate limit, and `502`/`503`/`504` are provider failures or timeouts. | Classify quota/entitlement as limits or denied access, rate limits as transient, and server failures as transient; never expose provider message text to the user. |

The documented entitlement refusal is:

```json
{ "type": "error", "error": { "type": "EntitlementError", "message": "OpenCode Go subscription required." } }
```

`GET https://opencode.ai/inference/go/v1/usage` and `/v1/models` exist for usage and model discovery. Neither is part of the 7D adapter.

### Console Use balance caveat

The Go page says that if the workspace has Console balance, enabling **Use balance** on the **Go subscription** page makes Go fall back to the workspace pay-as-you-go balance after Go limits run out, instead of blocking requests. Go Teams starts with **Use balance** enabled. This is separate from paying for the Go subscription itself with workspace credit. Mote cannot suppress a provider-side fallback; users who want Go requests to stop at the limit must turn **Use balance** off in Console.

## DeepSeek thinking mode with tools

The DeepSeek API docs ([thinking mode](https://api-docs.deepseek.com/guides/thinking_mode) and [tool calls](https://api-docs.deepseek.com/guides/tool_calls), accessed 2026-12-22) say thinking mode is enabled by default and toggled in Chat Completions with `"thinking": {"type": "enabled" | "disabled"}`. When tools are present, every previous assistant turn's `reasoning_content` must be passed back, even turns without a tool call, or the API returns HTTP 400. Without tools, `reasoning_content` need not be returned and is ignored.

Current code (delivery of [reasoning effort](../design/providers.md#reasoning-effort), 2026-12-26): streamed `reasoning_content` is kept as versioned, provider-bound continuation data in `Reply.replay`, not in answer text, and is re-sent on earlier assistant turns whose replay validates for the same provider, connection and model. With effort `Omitted`, a tool-bearing request keeps `"thinking": {"type": "disabled"}` unless every emitted assistant turn carries valid replay. A requested level sends `thinking: enabled` with `reasoning_effort` `low`, `high` or `max`, and an assistant turn without valid replay (an older session, a model switch, or a turn whose reply had no reasoning) is sent with `reasoning_content: ""`. Off sends `thinking: disabled`. Requests without tools and without an explicit level omit the field.

**Departure from the effort research rule.** The effort research said "do not manufacture missing material" in old history. For OpenCode Go with thinking on, the adapter instead sends an empty `reasoning_content` for each assistant turn without valid replay. This follows Pi's DeepSeek handling (Pi commit `f2b1a589b`, `packages/ai/src/api/openai-completions.ts`, around line 1302, as cited in the delivery work order; not re-inspected in this pass). **Unverified against the live service:** whether the Go gateway forwards `thinking`, `reasoning_effort` and `reasoning_content`, and accepts the empty placeholder, has not been tested. No live provider was called.

**Hypothesis, not verified live:** the OpenCode docs do not mention `thinking` or `reasoning_content` forwarding, so the gateway's pass-through of the DeepSeek fields is unverified. An opt-in live check should send a tool request and a non-tool request.

## Implementation and offline checks

`src/providers/opencode_go.rs` implements the encoder and stream decoder on the existing transport contracts. Fixtures under `tests/data/opencode_go/` are synthetic. Focused tests cover request shape, exact route and headers, credential/connection isolation, streamed tool arguments and call IDs, usage, interruption and HTTP/stream quota failures, and that failed streams release no calls. Effort and reasoning-continuation fixtures cover the explicit-effort mapping, the replay rules and a reasoning-to-tool round trip; `tests/effort_routes.rs` encodes every advertised route, model and level offline. No test calls a real provider or uses real credentials.
