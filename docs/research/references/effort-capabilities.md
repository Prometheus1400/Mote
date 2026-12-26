# Effort capabilities and continuation evidence

Status: Implementation evidence; live compatibility unverified · 2026-12-25

Purpose: ground the initial exact-model table and adapter fixtures for [first-class effort](../reasoning-effort.md). This is not a promise that every listed model is enabled in Mote; the [delivery report](../../implementation/reasoning-effort.md) records readiness.

## Installed model metadata

Inspected `@earendil-works/pi-ai` **1.10.0** at `/Users/kaleb/.bun/install/global/node_modules/@earendil-works/pi-ai`. Method: parse generated JSON, select exact model IDs and compare API kinds and `thinkingLevelMap`. Generated files are absent from the [commit-pinned source checkout](pi-effort.md); the installed package's source commit is **not established**. Checksums identify the inspected artifacts, not a source revision.

| Artifact under `dist/providers/data/` | SHA-256 |
| --- | --- |
| `openai.json` | `9619636a6169548a555e402058fedfcdfa8b39e618c20fa4fda4ddc0d639f167` |
| `openai-codex.json` | `ec7da388f63e4f0916622d2df98fa3138f5018f5df30f41761dbe7fcebd70ca5` |
| `anthropic.json` | `92dc9019e1043d3581e7eb1ac008ce6cb68191d92e4611017a89256cd4cb7b1a` |
| `opencode-go.json` | `3555ccf50d6f68422e2dede7487a647baded31b9515d766fbeac3623b98cc0f9` |

Observed mappings of interest:

| API/model | Metadata |
| --- | --- |
| OpenAI Responses `gpt-5.1` | off → none; low, medium, high; minimal/xhigh/max excluded. |
| OpenAI Responses `gpt-5.2`, `gpt-5.4` | off → none; low, medium, high, xhigh; minimal/max excluded. |
| OpenAI Responses `gpt-6-luna`, `gpt-6-sol` | off → none; low, medium, high, xhigh, max; minimal excluded. |
| OpenAI Responses `gpt-6.1-sol`, `gpt-6.3-astra` | low, medium, high, xhigh, max; off/minimal excluded. |
| Codex Responses `gpt-6-luna`, `gpt-6-sol`, `gpt-6.1-sol`, `gpt-6.3-astra` | Same levels as above, plus minimal → low. Mote omits a duplicate native behavior from cycling. |
| Go completions `deepseek-v4.1-flash` | low, high, max; other levels excluded. Requires reasoning content on assistant messages; DeepSeek-format thinking. |
| Anthropic `claude-opus-4-6`, `claude-sonnet-4-6` | Force adaptive thinking; map explicitly includes max. Default inclusion rules still apply, so this sparse map alone is not a native support specification. |

Do not infer a new model's support from a similar name. The API-key and subscription catalogs are separate evidence even when mappings agree.

## Provider documentation

Documentation reviewed through web search and URL analysis on **2026-12-25**. These establish native contracts; no authenticated inference was run.

| Source | Finding relevant to implementation |
| --- | --- |
| [OpenAI reasoning guide](https://developers.openai.com/api/docs/guides/reasoning) | Effort values are model/endpoint-specific. Stateless reasoning continuation carries complete reasoning items with encrypted content. Explicit `include: ["reasoning.encrypted_content"]` is accepted; preserve items in order with tool results. |
| [Claude effort](https://platform.claude.com/docs/en/build-with-claude/effort) and [adaptive thinking](https://platform.claude.com/docs/en/build-with-claude/thinking/adaptive) | Native qualitative effort is separate from thinking mode. Adaptive thinking does not take a numeric budget. Effort is not a cross-provider token allocation. |
| [Claude extended thinking](https://platform.claude.com/docs/en/build-with-claude/extended-thinking) and [reference](https://platform.claude.com/docs/en/build-with-claude/extended-thinking/reference) | Legacy explicit budgets require compatible models; minimum 1024 tokens and answer room within the output cap. Newer models reject legacy mode. |
| [Claude blocks](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/blocks) and [tool use](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/tool-use) | Signed and redacted blocks are opaque continuation data. Empty visible thinking can still have a meaningful signature. Preserve the entire assistant content and order through a tool loop. |
| [Claude preserved thinking](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking) | Newer models can bind continuation blocks to preceding messages, tools and instructions. Supporting signed blocks does not alone prove arbitrary context rewriting is safe. |
| [DeepSeek thinking](https://api-docs.deepseek.com/guides/thinking_mode/) and [Chat Completions](https://api-docs.deepseek.com/api/create-chat-completion/) | Native low/high/max effort; none disables. Minimal aliases low; medium/xhigh alias high. An explicit thinking type overrides enablement. With tools, retain reasoning content from all previous assistant turns, not only tool calls. |
| [OpenCode models](https://opencode.ai/docs/console/models/) and [Go](https://opencode.ai/docs/console/go/) | Exact Go model ID and separate billing endpoint are established. The model listing does not independently specify unchanged forwarding of DeepSeek effort controls. |

## Readiness rule

Native API documentation plus the installed Pi mapping guides fixtures; it does not establish current Go gateway or subscription acceptance. Keep connection/account/model origin checks and explicit billing routes. Only advertise routes whose Mote encoder, stream decoder, history round-trip and next-request fixtures agree. For Anthropic, verify the pinned genai 0.7.7 path before enabling capabilities; no dependency upgrade is implied by this evidence.
