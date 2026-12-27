# 0107. Say once that the context is filling up

Status: Proposed
Date: 2026-12-27
Decision maker: none yet. Proposed by the context usage work

## Context

Providers report token counts with every reply, but nothing showed them. The native look has no footer ([0089](0089-minimal-native-look-and-notices.md)), so putting the number in the footer alone changes nothing for most users. Mote compacts on its own near 85% of its budget, and a user who is told earlier can choose to compact, start fresh or carry on.

## Decision

This adds one notice to 0089's native look; the rest of that record stands.

When the context passes 70% of the window and the look has no footer, Mote posts one notice after the turn ends:

```text
context 72% full (72k of 100k) · /compact shortens it, /new starts fresh
```

It is not repeated until the number has been under 70% again, after a compaction or a model switch. Resuming a session that is past 70% posts it once. Nothing is posted when the count or the window is unknown. `/session` shows the number at any time.

Alternatives:

- **A footer in the native look.** Always visible, but it undoes 0089.
- **Only `/session`.** No change to 0089, but a user has to know to ask.
- **A notice for every look.** Simpler, but a footer already shows the number.
- **Turn it off only for footers that draw the `context` field.** Mote cannot tell what a footer made of plain lines draws.

## Consequences

- A user who writes a footer without the context gets no notice.
- The notice cannot be turned off on its own. A notifier can hide it, by matching its text.
- For built-in connections the 100% is Mote's fixed 100,000-token budget, not the model's window ([context windows](../design/providers.md#context-windows)).
