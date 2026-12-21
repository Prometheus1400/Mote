# ChatGPT plan access from a local coding agent

**Source review · 2026-12-20** · [Design options](../chatgpt-plan.md)

Read the linked documentation on 2026-12-20. Inspected the pinned Pi checkout and Codex source, and matched the installed `genai` crate to its recorded Git revision. No authenticated requests or new crate builds.

## What the provider requires

OpenAI’s [quickstart](https://developers.openai.com/siwc/quickstart) and [overview](https://developers.openai.com/siwc/token-sharing-open-source) cover eligible Plus and Pro accounts for open-source and locally hosted apps. Paid or remotely hosted offerings have a separate access process. Verify eligibility again if Mote’s distribution changes.

- **Account.** [Register Mote](https://developers.openai.com/siwc/token-sharing-open-source/sign-in) through the browser and check the granted plan permission separately from identity. Keep the issued registration for later sign-ins. [Serialize refreshes](https://developers.openai.com/siwc/token-sharing-open-source/profiles-and-sessions) for the same session, including across processes.
- **Request.** [Discover models](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference) for the chosen account. Send HTTP requests to the public `/v1/responses` endpoint with streaming enabled and storage disabled. Include the required input on each request. Wait for `response.completed`.
- **Tools.** The [preview restrictions](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations) require namespaces or `additional_tools` input items for function and custom tools. Hosted MCP and Responses tool search are unavailable. Local execution through ordinary functions remains an option.
- **Failures.** A [limit error](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery) can arrive midstream. Preserve the code so the loop can distinguish an exhausted allowance from a temporary availability check failure.

## Pi and Codex

Pi’s [OpenAI provider](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/ai/src/providers/openai.ts#L9-L34) accepts API keys and [ChatGPT sign-in](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/ai/src/auth/oauth/openai-chatgpt.ts#L1-L29). Its [Responses adapter](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/ai/src/api/openai-responses.ts#L344-L382) omits unsupported options for plan requests. The [shared tool converter](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/ai/src/api/openai-responses-shared.ts#L253-L274) illustrates the input-item approach. Follow the current OpenAI guide for returning accounts. The pinned Pi login source describes a fresh registration on every login.

Codex’s [Rust model client](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/client.rs#L362-L373) separates long-lived provider state from per-turn model choice. Its [app-server integration](https://developers.openai.com/siwc/token-sharing-open-source/codex-app-server) takes thread and turn commands. The documented interface does not accept arbitrary Responses parameters. Mote can adopt the client lifetime idea while retaining its own loop.

## Rust candidates

`genai` 0.7.7 already [defaults to no storage and supports streaming](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/openai_resp/adapter_impl.rs#L145-L178). Two gaps matter for the plan route.

1. Its ordinary [function definitions](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/openai_resp/adapter_impl.rs#L750-L767) go in the [top-level tools array](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/openai_resp/adapter_impl.rs#L222-L225) without the required grouping.
2. The [stream handler](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/openai_resp/streamer.rs#L419-L454) reduces `response.failed` to a message and reports incomplete output as an end event. The [end event alone](model-streams.md#what-genai-exposes) cannot authorize tool dispatch.

Two independent libraries merit evaluation. [siwc 0.1.0](https://docs.rs/siwc/0.1.0/siwc/) documents browser sign-in and token renewal. [async-openai 0.43.0](https://docs.rs/async-openai/0.43.0/async_openai/types/responses/enum.Tool.html) represents tool namespaces and [distinct terminal events](https://docs.rs/async-openai/0.43.0/async_openai/types/responses/enum.ResponseStreamEvent.html). Check that the integration preserves plan error codes and leaves retry decisions with Mote. These are documentation findings only.
