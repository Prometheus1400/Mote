# How should the frontend catch up with a running session?

**[Decision 0046 accepted](../decisions/0046-frontend-snapshot-and-subscription.md) · 2026-12-18** · [Source walkthrough](references/frontend-session.md) · [Frontend draft](../design/frontend.md)

Suppose the terminal asks what Mote is doing. The session answers “editing README.” The edit finishes before the terminal starts listening for updates. What clears the spinner?

This can happen inside one process. The question is whether an update can slip between reading the current state and subscribing to changes.

| Approach | How the frontend starts | What happens to the edit? |
| --- | --- | --- |
| A. Replay events | Rebuild the view from the beginning, then follow new events. | A complete event log can reconstruct the edit. Mote’s saved entries omit transient progress and queued input, so live work still needs another source. |
| **B. Get current state and subscribe together** | The session returns a small snapshot and a receiver for everything that changes afterward. Fetch transcript pages separately. | The result is already in history or arrives through the receiver. The session must keep current progress available while work runs. |
| C. Query state when it changes | Each view requests what it needs and refreshes when notified. | A tool row can ask for the latest status. Coordinating the row, queue and transcript across separate reads takes more care. |

**Mote uses B for the frontend as a whole.** The [session task](../decisions/0034-session-task.md) already orders commands and results. It can capture state and start delivery in one pass. The terminal can take its time loading a page without holding up the agent.

C still fits an independent widget like [Work Dock](../decisions/0030-host-managed-provider-discovery.md), which asks providers for current rows. A transcript viewer can also request older pages on demand. Neither needs a permanent log of every progress update.

[Codex and Pi](references/frontend-session.md) suggest two useful patterns. Codex coordinates active work with resume in one listener. Pi updates a tool’s existing component by call ID. Mote can use both within its local executable.

## What the session keeps in memory

The session must be able to describe unfinished work, including partial assistant text and active child calls, even if the terminal missed their starts. That costs memory during an active turn. The frontend still owns the draft, layout, tool grouping and what it has already printed.

The [worked example](../design/frontend.md#an-edit-finishes-while-the-first-page-loads) shows the handoff. A fresh process cannot recover live state that was never saved. Opening the transcript viewer in an existing frontend needs no new subscription. Remote clients, persistent event replay and a particular channel implementation remain outside this decision.
