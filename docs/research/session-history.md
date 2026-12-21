# What should a Mote session remember?

**Linear history and extension entries accepted · Mutable storage open · 2026-12-16**

[Decision 0003](../decisions/0003-linear-history-and-forks.md) gives each session one append-only timeline. Use `/fork` to try an alternative in a new session. The child records the parent session and fork position.

A sequence or tree describes **which entries belong together**. An event log describes **which changes Mote can replay to reconstruct state**. Either shape can use replay. See the [source comparison](references/logical-history.md) for the upstream evidence.

## One edit, two possible conversations

You ask Mote to find a typo in README.md. It reads the file and reports the typo. You then ask it to fix the typo. Later you return to the original finding and ask for an explanation instead. You want to keep both answers.

### A. One path per session (accepted)

```text
Session 1   Find typo → Read → Finding → Fix it → Edit → Fixed
                                  │
Session 2                         └─ Fork → Explain it → Explanation
```

The second session inherits everything through the finding. Each session has its own identity and one continuation. A store can copy the shared history or reference it at a fixed position. A reference-based store needs a retention policy for shared history.

This keeps resume and extension state simple. Exploring five variations gives the user five sessions to organize.

### B. Multiple paths within a session (alternative considered)

```text
Session 1
                            ┌─ Fix it → Edit → Fixed
Find typo → Read → Finding ─┤
                            └─ Explain it → Explanation
```

Both paths live in one session. The frontend can show them together. The runtime must track the selected path and tell context and extension code when it changes. A separate fork could still create a new session.

The difference becomes visible on restart. If you switch back to “Fixed” and quit without sending another message, should Mote reopen there or at the newer “Explanation”? [Pi’s entry tree](references/logical-history.md#pi-cli--a-tree-within-a-session) illustrates why the latest entry written and the last one viewed can differ.

## What replay adds to either design

Imagine a checklist extension marks “Fix typo” complete after the edit. Under [decision 0004](../decisions/0004-extension-history-entries.md), a fork at the earlier finding inherits the open task. Only the parent has the later entry marking it complete.

The extension can read the most recent complete list or replay individual changes through the fork point. A checkpoint saves the result of earlier replay so the next load can start there.

[Pi Durable](references/logical-history.md#pi-durable--history-and-working-state-have-different-lifetimes) makes this distinction explicit for extension data. [Codex](references/logical-history.md#codex--selected-records-drive-replay) uses selected records to restore conversation state. For Mote, I’d replay recorded outcomes where useful and keep transient display updates out of history. Reopening a session should never rerun an edit just to reconstruct the transcript. The file on disk may already have changed.

## Proposed history contract

| Concept | Meaning for Mote |
| --- | --- |
| Session | One identity and one ordered history. Forks inherit entries through a fixed parent position. |
| Turn and step | A turn covers one user request. Each model response and the tools it requests form a step. The read and edit above each stand for a call and its result. |
| Entry and message | An entry records a fact at a stable position. A message is one kind of entry. Turn outcomes and extension data can be recorded without sending them to the model. |
| Tool call and result | A call ID connects the two even if parallel tools finish out of order. If an edit has no confirmed result after interruption, its effect is unknown. |
| Immutability and compaction | Treat accepted entries as immutable. Append a correction or summary that identifies what it covers. Leave prior entries intact so another path can still use them. |
| Extension state | Namespaced entries follow the same fork boundary as messages. Separate mutable values remain open. |

## Still open

[Which state should Mote rebuild on resume?](event-sourcing.md) asks whether extensions also need a separate mutable store for current session values.
