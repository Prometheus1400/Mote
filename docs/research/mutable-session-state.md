# Do extensions need a mutable session store?

**In-memory follow-ups accepted · Mutable extension storage open · 2026-12-16**

[Decision 0004](../decisions/0004-extension-history-entries.md) already lets extensions save changing values. A plugin can append a new checklist and read the latest version visible to the session. The question is whether Mote should also offer every extension a place to overwrite a value outside that history.

**I’d defer the general API.** Queued follow-ups can stay in memory. The remaining examples have different owners and persistence needs.

## A follow-up waiting to run

While Mote edits README.md, you queue “Run the tests afterward.” [Decision 0005](../decisions/0005-queued-follow-ups.md) makes the agent process lifetime the boundary for pending input.

- Reattach in Rex while the agent is running. The request can still run as usual.
- Quit while the request is waiting. Reopening the session drops the pending request, so you would need to ask again.
- Let Mote accept the request into the conversation. It now follows the same persistence rules as other messages.

[Pi Durable](references/session-values.md#pi-durable) persists its queue and can continue after reopening. Mote avoids the need to coordinate durable queue removal with writing a new message. What happens to pending input during a live fork remains open.

## Which other cases change the answer?

| Example | What it needs | Candidate owner |
| --- | --- | --- |
| [Tool selection](references/session-values.md#pi-cli-examples) | Recover the selection at the fork point. | Extension history entries |
| Preset definitions or preferred panel width | Share a preference across conversations. | User or project configuration |
| Spinner or live progress animation | Disappear when the process ends. | Frontend memory |
| [Token usage](references/session-values.md#pi-durable) | Count just this session’s work, including requests without messages. | Usage records attributed to the session that incurred them |
| [An active goal](references/session-values.md#codex) | Possibly copy current progress while keeping execution paused. | The workflow that owns the goal |
| Unsent prompt draft | If autosaved, restore only in the original session without retaining every keystroke in history. | Frontend draft storage |

The draft is the strongest candidate for a simple mutable value. If several independent extensions need that same behavior, a shared facility could keep them from building their own storage. Autosave is hypothetical for Mote.
