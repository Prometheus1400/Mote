# Can Mote use a ChatGPT subscription and keep its own agent loop?

**Yes, for eligible accounts. Adapter decision accepted · 2026-12-20** · [Authentication decision](../decisions/0065-provider-authentication.md) · [Decision 0066](../decisions/0066-openai-responses-adapter.md) · [Sources and Rust candidates](references/chatgpt-plan.md)

ChatGPT is the first subscription to investigate. Use **Sign in with ChatGPT and the public Responses API**. Mote owns the session, chooses the context and executes tools. OpenAI handles one model request at a time. A user can also select API key access explicitly.

## What happens during an edit?

1. **Connect.** The user signs in to Mote through a browser and grants permission to use their plan. Rust manages the account and asks which models it can use. Signing in alone does not grant permission to run a model.
2. **Prepare.** A Luau context manager can [request a summary](../decisions/0064-direct-model-requests.md) through the same connection. It supplies the input and receives the finished text. Rust consumes the stream internally. No tools or extra turn are involved.
3. **Edit.** The loop sends the prepared context and tools. Rust translates them into the [supported request format](references/chatgpt-plan.md#what-the-provider-requires). Mote can expose Code Mode as a function and run its JavaScript locally. The same applies to local MCP tools.
4. **Finish.** A plan limit can interrupt a response even after the model has proposed an edit. Only a [confirmed completion](../decisions/0036-whole-response-before-dispatch.md) releases the edit for execution. The adapter preserves the reason for the failure.

## Which component should handle OpenAI?

| Approach | Implication for Mote |
| --- | --- |
| A · Extend the shared provider crate | Keeps more code in one library. The reviewed `genai` adapter needs changes for tool declarations and structured plan errors. |
| B · Use an OpenAI Responses adapter inside the Rust model layer | **Accepted in Decision 0066.** One Rust adapter handles OpenAI API keys and ChatGPT sign-in. Keep the shared provider crate for other providers. Mote maintains one additional integration. |
| C · Run Codex app-server | Provides an existing agent runtime. Its thread and turn interface overlaps Mote’s loop and leaves no straightforward way to send the context manager’s exact standalone request. |

Under B, changing providers leaves the loop and Luau contracts intact. [Existing Rust libraries](references/chatgpt-plan.md#rust-candidates) remain candidates for login and Responses events. Crate choices and credential storage remain open.

**[Billing choice](../decisions/0067-explicit-billing-switch.md).** Mote reports a ChatGPT usage limit and keeps the current connection. Only the user can switch to API billing.

**What to verify later.** [Use fixtures](../implementation/providers-and-shell.md) for a tool-free summary, a local tool call followed by its result and a ChatGPT limit after an edit preview. Verify that the limit causes neither tool execution nor API-key retry. These checks have not run. [No unit or integration test calls a live model](../decisions/0080-offline-model-tests.md).
