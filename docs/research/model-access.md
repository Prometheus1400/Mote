# How should a Luau extension call a model?

**Direct Luau model requests accepted · 2026-12-20** · [Implementation defaults](../decisions/0076-implementation-defaults.md) · [Decision 0064](../decisions/0064-direct-model-requests.md) · [Pi, Codex and Rust sources](references/model-access.md) · [Architecture review](spec-review.md#1-how-does-a-luau-extension-use-a-model)

The model is about to edit README. While preparing that request, the [bundled context manager](../decisions/0044-bundled-compaction.md) needs a summary of older messages. Sending “summarize these messages” through the ordinary agent loop would ask the same manager to prepare another turn while it is still busy.

**Decision 0064 accepts B.** Luau can make a direct model request with explicit input. The result goes back to the calling extension. The call does not start an agent turn, dispatch tools or add history automatically.

## Three ways to get the summary

| Option | What the extension controls | What it costs |
| --- | --- | --- |
| A · Purpose-specific helpers | Ask Rust to summarize a range of history or generate a title. | Easy for the bundled manager. New uses such as classifying a test failure may require more Rust helpers. |
| B · One model request | Choose a configured model, instructions and input. Receive the completed answer and usage when available. | The extension must choose the input and decide what to do with the result. |
| C · A separate agent turn | Give another agent a task and let it inspect files, run tools and take several steps. | Requires its own context, tool access, lifetime and history rules. |

[Pi’s custom compaction example](references/model-access.md#pi) is close to B. [Codex’s title generator](references/model-access.md#codex) shows a use for a temporary turn. A reviewer that needs to run tests might eventually justify C. A reviewer handed a diff can already use B.

## Follow one request under B

1. **Luau selects the input.** The manager reads older entries through its [bounded history reader](../design/context-and-session-store.md#entries-and-reads). It supplies a summary prompt and those entries. Rust adds no project prompt, conversation history or tools implicitly.
2. **Rust runs the request.** Rust uses the same provider credentials as the loop for the selected model. It sends the request and accounts for usage separately from the main reply. The call inherits cancellation from the operation that started it. It cannot dispatch tools or trigger completion checks. The model API returns no credentials.
3. **Luau owns the result.** On success, the manager saves the summary under [its own namespace](../decisions/0043-bundled-context-summaries.md) and prepares the original edit request with recent messages. On cancellation, failure or truncation, no partial summary replaces earlier context. The caller receives the outcome. The transcript gains no extra assistant reply.

A replacement manager can retrieve passages from its own index and skip this call entirely. A title extension could use the same operation and save only a title.

## Model selection and authentication

[Decision 0064](../decisions/0064-direct-model-requests.md) settles model selection for direct requests. Luau can use the active conversation model by default or name a configured model for one call. Each model choice identifies a configured connection. Rust exposes catalog metadata, including known limits, and does not change connections implicitly. If unavailable, Rust returns an error and the caller decides whether to select another configured reference.

[Decision 0065](../decisions/0065-provider-authentication.md) puts API keys and subscription sign-in in the Rust model layer. The first subscription target is [ChatGPT](chatgpt-plan.md). The proposed configuration selects a default conversation model. The session tracks the active selection.

For agent steps, [Rust supplies an input budget](../decisions/0078-request-budget.md) and estimator to the manager. The [Pi and provider comparison](references/request-budget.md) separates model limits, optional token counting and reported usage. On truncation or context overflow, [report the specific error](../decisions/0076-implementation-defaults.md), dispatch no tools and never automatically retry the same oversized request.

The [OpenAI adapter](../decisions/0066-openai-responses-adapter.md) handles both API keys and Sign in with ChatGPT. If the plan reaches a usage limit, the extension receives an error. [Switching to API billing](../decisions/0067-explicit-billing-switch.md) requires an explicit user choice, even if both connections offer the same model.

Crate selection, additional providers, credential storage and the estimation method remain open. [Decision 0077](../decisions/0077-context-input.md) covers input prepared by the context manager. [Decision 0037](../decisions/0037-bounded-model-retries.md) covers the agent loop’s retries.

## What would prove this works?

Use two scripted models. Omit the model and check that the active one receives the request. Name an unavailable model and check that the caller receives an error and neither model runs. Then have the second model summarize earlier messages and the first continue the edit. Check the inputs, separate usage, unchanged active model and single saved summary. Cancel during summarization and verify that neither a partial summary nor a new edit request appears. Repeat with an index-based manager and expect zero summary calls.
