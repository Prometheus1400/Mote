# Can we start building Mote?

**Readiness review · 2026-12-20** · [Engineering specification](../engineering-spec.md) · [Implementation plan](../implementation-plan.md)

**Yes, start with one headless turn.** The eight components have enough defined responsibilities to build that path. Assigning eight workers to design their components independently would leave each inventing the other side of the same interfaces. Agree on one example and its observable results first.

I compared the [brief](../brief.md), component drafts, [decisions through 0079](../decisions/README.md) and checked-in experiments against the README edit. The [33 findings](specification-gap-checklist.md) have design answers. The checkout has no application target yet. [Experiment 05](../../experiments/05-session-loop/README.md) establishes ordering for scripted loop reports. It never sends a request or runs an editor.

The review also exposed stale guidance. The session draft let interruption appear as soon as the grace period ended. [Decision 0075](../decisions/0075-turn-boundaries.md) requires a confirmed save first. The experiment backlog still suggested starting with a live provider, and the frontend draft left [slow-client recovery](../decisions/0076-implementation-defaults.md) open. The updated documents now agree on those points.

## What workers need before they split up

| Risk in the README turn | Contract to carry into the first test |
| --- | --- |
| The model appears to fix the typo even when the reader is disconnected. | Have the script inspect the actual read result and call ID before requesting the edit. Inspect the file separately. |
| Different workers budget one tool list, describe another and send a third. | Select tools once for the step. Use that selection for [budgeting](../decisions/0078-request-budget.md), guidance and submission. Recheck availability at dispatch. [Retries](../decisions/0079-prompt-timing.md) reuse the prepared input. |
| Storage latency stalls the loop, or completion gets ahead of storage. | [Acceptance makes an entry readable](../design/session-runtime-and-agent-loop.md#what-completion-guarantees). Hold confirmation and prove the next request sees the edit while completion waits. The same save requirement applies to interruption. |
| A green Rust test hides hardwired behavior. | Before expanding the tool set, run the turn again with a Luau reader, context manager and store, changing one at a time. A replacement manager must be able to read a range without first materializing all history. |

## What to simplify

Keep the component names as responsibilities. Start with one Rust package and local calls. Separate crates, a plugin installer, a general message bus between components and remote clients add no evidence to the first turn. Use the scripted provider and controlled store as test fixtures. Keep the real session, loop and tool execution when connecting the first provider.

The [experiment backlog](../../experiments/README.md) offers test cases. Run them inside the growing agent where possible. Isolate a prototype only when it can answer a specific question faster, such as whether a busy JavaScript engine can be interrupted.

## What could change the sequence

- **Luau scheduling.** A waiting callback must let a second callback use the VM. Prove [one nested read](../decisions/0017-cooperative-luau-callbacks.md) and cleanup on reload before building many plugin APIs. If the binding blocks, resolve scheduling first.
- **Subscription access.** [Synthetic streams](../implementation/providers-and-shell.md) can prove that a plan limit never triggers API billing. They leave real account eligibility and service compatibility unverified. [Automated tests](../decisions/0080-offline-model-tests.md) never call a model.
- **Terminal cost.** The [startup target](../brief.md#goals-and-constraints) lacks a measurement boundary. Record launch to first editable frame, separating initialization and plugin setup, on named hardware when the terminal first works. Compare repaint work as saved history grows.

These are implementation risks. None requires another round of product decisions before the [first assignment](../implementation/first-turn.md).
