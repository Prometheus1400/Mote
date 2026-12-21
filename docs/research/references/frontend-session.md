# How Codex and Pi connect history to live work

**Source walkthrough · 2026-12-18** · [Options for Mote](../frontend-session.md)

We traced running-thread resume in openai/codex at `16dc7ef1e1e3` and interactive startup and session switching in earendil-works/pi at `01ff087bc6b8`. The links pin each file to its full revision. We read source without running either client or testing timing.

## Codex orders resume alongside live updates

For an already running thread, the [request processor](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/src/request_processors/thread_processor.rs#L5286-L5313) sends the resume request to the thread listener. The [listener loop](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/src/request_processors/thread_lifecycle.rs#L546-L579) handles those commands alongside conversation events. Its [resume handler](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/src/request_processors/thread_lifecycle.rs#L1101-L1142) reads the active turn and collects in-progress items when the response may omit them.

The handler [filters items already present in the initial page and registers the connection](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/src/request_processors/thread_lifecycle.rs#L1261-L1303). It [sends the response before the remaining item-start notifications](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/app-server/src/request_processors/thread_lifecycle.rs#L1374-L1386). A client can learn about a call that started before it connected.

The TUI also handles local view changes. A [retained view can keep its stream](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app/thread_view_lifecycle.rs#L1-L6). When rebuilding a view, its [snapshot can combine turns, buffered events and active work](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/tui/src/app/thread_events.rs#L580-L631). That client-side buffer serves a different purpose from the server’s resume response.

**Implication for Mote.** Put the handoff in the task that already orders session changes. We can use a local receiver and a history reader without adopting Codex’s transport or replay machinery.

## Pi renders saved entries and subscribes to new events

During [startup](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L1271-L1275), interactive mode binds the session and then [renders entries selected by `buildContextEntries()`](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L4515-L4528). On a [session switch](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L764-L770), the [rebind path](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L2331-L2355) can render current state before subscribing. The [subscription](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L1503-L1517) adds a listener. [Dispatch](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L1154-L1159) visits the current listeners. Subscribing alone supplies no earlier events.

During execution, Pi [looks up pending tool components by call ID](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3866-L3899). That gives each update a place to land. These paths establish how Pi initializes its local UI. They do not establish a general guarantee for attaching mid-turn.

**Implication for Mote.** Use call IDs for live updates. Read the transcript from session history so replacing the context manager cannot hide an earlier exchange from the viewer.
