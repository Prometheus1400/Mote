# What does Pi know before a request?

**Source review · 2026-12-20** · [Budget decision](../../decisions/0078-request-budget.md)

We traced the TypeScript Pi checkout at [f2b1a58](https://github.com/earendil-works/pi/commit/f2b1a589b0139e2d50bc1c99a1c2d44da393611a) and checked the linked provider documentation on 2026-12-20. This is a separate snapshot from the [earlier model access review](model-access.md). No authenticated requests or benchmarks were run.

## Pi’s approach

1. **Look up limits.** Pi’s [OpenAI catalog](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/catalog/providers/openai.ts#L79-L105) starts with models.dev data and applies its own adjustments. A [model record](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/types.ts#L894-L905) separates context capacity from maximum output.
2. **Use the last applicable measurement.** Pi [reads OpenAI usage](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/openai-responses-shared.ts#L675-L691) and separates cached tokens from other input. The [compaction calculation](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/compaction/compaction.ts#L138-L158) uses the reported total when available. Cached input still occupies context.
3. **Estimate what has changed.** The [session estimate](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/compaction/compaction.ts#L192-L262) adds newer messages to that total. A later context edit or compaction can invalidate the measurement. The fallback [estimates text at roughly four characters per token](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/compaction/compaction.ts#L295-L337) and includes added tool definitions.
4. **Leave room.** With automatic compaction enabled, the [threshold](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/compaction/compaction.ts#L264-L270) is the context window less a [default reserve of 16,384 tokens](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/coding-agent/src/core/settings-defaults.ts#L9-L13). Separately, Pi [bounds requested output](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/simple-options.ts#L15-L35) where supported. Its [Responses adapter](https://github.com/earendil-works/pi/blob/f2b1a589b0139e2d50bc1c99a1c2d44da393611a/packages/ai/src/api/openai-responses.ts#L356-L372) omits `max_output_tokens` for ChatGPT sign-in.

## What providers report

| Question | Evidence |
| --- | --- |
| How large is the window? | [OpenAI model pages](https://developers.openai.com/api/docs/models/gpt-5.4) publish limits. The [model lookup response](https://developers.openai.com/api/reference/resources/models/methods/retrieve/) omits them. [Anthropic’s Models API](https://platform.claude.com/docs/en/models/overview) exposes input and output limits. |
| How large is this proposed request? | The [OpenAI Responses token counter](https://developers.openai.com/api/docs/guides/token-counting) accepts the model, instructions, input and tool definitions. It takes a separate request. Support on the ChatGPT subscription route is unverified. |
| What did the last request use? | [OpenAI response usage](https://developers.openai.com/api/reference/resources/responses/methods/retrieve) breaks down input, cached input, output and total tokens. A changed tool list or a rewritten history can make this a poor estimate for the next request. |

**Implication for Mote.** Keep estimation in Rust. A local estimate can cover the common path without an extra network request. A provider count could improve accuracy near the limit when the selected connection supports it. Never change billing paths to obtain a count.
