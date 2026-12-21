# What still needs design before we build Mote?

**Architecture review · 2026-12-20 · Recommendations and follow-up**

**Keep the eight components.** The [engineering spec](../engineering-spec.md#follow-one-request) explains enough to build a first turn with a scripted model. Direct Luau requests and command replacement rules are settled. Recovery after cancellation now has a [simple recommendation](interrupted-batches.md), not an accepted decision.

I checked the [brief](../brief.md), [decisions 0001–0063](../decisions/README.md) and component drafts against a working session. The [earlier review](architecture-review.md) asked when a streamed tool can run and when a turn can finish. [Whole-response dispatch](../decisions/0036-whole-response-before-dispatch.md) and [save confirmation](../decisions/0035-confirm-save-before-completion.md) now answer those questions. This review adds no decisions.

A later [DeepSeek Flash specification review](specification-gap-review.md) examines the combined contracts rather than these three questions alone. It preserves the eight components and identifies remaining ownership, identity and failure-handling gaps.

## 1. How does a Luau extension use a model?

Start Mote in a repo and work until the conversation needs compaction. The [model layer](../design/model-layer-and-loop.md#component-contract) takes a prepared request from the loop. The [bundled context manager](../design/context-and-session-store.md#bundled-compaction-policy) must decide when to summarize and produce that summary. At that point the loop is still waiting for the manager to prepare its input.

[Decision 0064](../decisions/0064-direct-model-requests.md) lets Luau send explicit input to the active model or another configured model for a single request. If the model is unavailable, the caller decides whether to fall back. The request creates no turn, tool calls or history entries.

[Decision 0065](../decisions/0065-provider-authentication.md) assigns API keys and subscription sign-in to Rust for both the loop and direct requests.

[Decision 0066](../decisions/0066-openai-responses-adapter.md) selects one OpenAI Responses adapter for API keys and Sign in with ChatGPT. If the plan reaches a limit, [the user decides whether to switch to API billing](../decisions/0067-explicit-billing-switch.md).

The [ChatGPT investigation](chatgpt-plan.md) recommends calling the Responses API directly so Mote retains control over tool dispatch and history.

**The remaining questions** cover provider support, sign-in flows, credential storage, model configuration, how extensions learn about capabilities and input budgets, and how direct requests handle retries.

The [direct model request](model-access.md) lets Luau choose what to summarize and what to save. A replacement can use its own index without making that request. Keep the [provider crate](../design/source-map.md#rust-stack) provisional until we can exercise both paths.

## 2. What happens to a command before it becomes a prompt?

Type `/compact`, then `/fork`. The [session contract](../design/session-runtime-and-agent-loop.md#frontend-to-session) explains submitting text, steering, queuing and cancelling. [Compaction](../decisions/0044-bundled-compaction.md) belongs to the selected context manager. [Forking](../decisions/0003-linear-history-and-forks.md) creates a new session. The spec describes the effects but leaves the route from input to owner unclear.

The [command investigation](command-routing.md) follows these operations alongside two Luau examples. [Decision 0068](../decisions/0068-shared-command-registry.md) puts built-in and extension session commands in one Rust registry shared by terminal and headless clients. [Decision 0069](../decisions/0069-command-replacements.md) applies existing replacement rules to built-in names. Frontend actions remain local.

## 3. What does the next request see after cancellation?

The model requests edits to README and CHANGELOG in one response. The session records both requests. README succeeds. You cancel before CHANGELOG starts, then ask “What changed?”

[Cancellation](../decisions/0032-cancellation-grace-period.md) stops dispatch and bounds the wait. The [loop](../design/session-runtime-and-agent-loop.md#loop-to-session) records outcomes by call ID. The contract must represent the second request in history and the next model input, including after resume or fork.

The [Pi and Codex comparison](interrupted-batches.md) finds the same essential pattern in both: preserve real results and pair cancelled calls with ordinary cancellation results.

**Recommendation.** Keep the assistant message and README’s successful result. Add a synthetic result saying CHANGELOG was cancelled before execution. The next request contains both calls, both outcomes and the new prompt; ordinary history propagation covers resume and fork. Distinguish that from a running write whose outcome is unknown. Do not add a separate interruption marker or special recovery projection for this path. Exercise both cancellation positions with the same follow-up and keep [failed saves](../decisions/0035-confirm-save-before-completion.md) visible in the recovery check.

## What can wait?

| Area | What to verify during implementation |
| --- | --- |
| Extension workflows | Build a test-and-fix workflow using [independent completion checks](../decisions/0053-independent-completion-checks.md). Identify a concrete workflow they cannot express before expanding control over the loop. |
| Slow clients | Hold a terminal update while a tool finishes. Check that [the subscriber](../design/frontend.md#what-crosses-the-boundary) can catch up without losing the accepted result or blocking cancellation. Buffer limits and the catch-up policy remain open. |
| Startup and long sessions | Measure first frame, first model request and warm updates separately. [Pi’s rendering results](../../experiments/03-inline-terminal-rendering/README.md) and the [isolated Rust checks](../../experiments/04-rust-reuse/README.md) establish no Mote performance figures. |

The [five scripted session tests](../../experiments/05-session-loop/README.md) exercised ordering with simulated reports. The next useful integration check is the [same README turn in terminal and headless modes](../engineering-spec.md#what-to-build-and-verify-first), with a replacement reader, manager and store tested one at a time.
