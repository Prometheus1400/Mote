# How should extensions talk to each other?

**Session-local communication, queued events and provider discovery accepted · 2026-12-17** · [Source examples](references/extension-communication.md) · [Pi checks](../../experiments/02-replaceable-services/README.md)

[Decision 0027](../decisions/0027-extension-communication.md) lets extensions announce changes through custom events and call exported functions when they need a result. The extension host tracks both in the [shared Luau runtime](../decisions/0014-shared-luau-runtime.md).

## Open Work Dock halfway through a turn

Two subagents are already running. Their start events happened before the dock opened. Here is one proposed way to attach the dock.

1. **Discover.** Work Dock asks the host for all [activity providers](#finding-providers) in this session. The process and subagent plugins can both contribute.
2. **Read.** The dock subscribes to changes and asks each provider for its current rows. It can immediately show both agents. It refreshes again if a change arrives during the read.
3. **React.** A run finishes. Its owner updates the live list and emits a change event. The dock refreshes. A headless extension such as Goal can consult the same source without opening the dock.
4. **Act.** The user selects a row and requests Stop. The dock calls the provider that owns that row and gets a result or an error. Only that provider acts on the request.

The [local Pi setup](references/extension-communication.md#local-pi-extensions) already supports this workflow. Its plugins pass callbacks and provider objects through events. The tradeoff appears when a reply takes time.

## Three ways to ask for an answer

| Choice | How Goal finds active runs | Cost |
| --- | --- | --- |
| A. Events alone | Broadcast a request with a callback for the answer. | Each caller handles missing, duplicate and late replies. |
| **B. Events and named functions** | Look up the subagent provider and call its list function. | The host must track which extension owns each function and when it stops being available. |
| C. Events and a request API | Send a named request through Mote. Mote routes it and manages the reply. | Useful across separate processes. Adds routing and reply tracking inside a single VM. |

In the [Pi checks](../../experiments/02-replaceable-services/README.md), a provider that paused before answering looked absent to Goal’s lookup helper. Two immediate answers produced different winners when registration order changed. Those are properties of the helper. Pi also allows plugins to implement their own asynchronous replies.

With B, a caller can distinguish an unavailable provider, an empty list and a call still in progress. A provider can [yield while waiting for Rust](../decisions/0017-cooperative-luau-callbacks.md). The caller waits for that provider alone. A function exposed to another extension does not automatically become a model tool or a Code Mode binding.

## Proposed component contract

| Owner | Responsibility |
| --- | --- |
| Publishing extension | Own live state. Define the events and functions it shares. Keep private globals private. |
| Consuming extension | Listen for changes, read current state on attachment and handle missing optional providers. A listener may unsubscribe. |
| Extension host | Track subscriptions and providers by owner and session. List providers by capability. Report listener failures with the extension and event name. Keep delivering to other listeners. Return call failures directly to the caller. |
| Session runtime | Own session identity, history and turn control. An event has no automatic effect on model input, saved history or turn completion. |

**One or many.** The dock can enumerate several distinct providers. A request to stop a particular run targets one of them. If two plugins claim the same exclusive role, apply the [conflict warning](../decisions/0008-extension-roles.md). Registration order should never choose a target silently.

## Lifetime and failure

- **Startup.** Only [successfully loaded extensions](../decisions/0016-extension-load-failures.md) contribute registrations. A late subscriber reads current state from its owner. No event replay is required.
- **Session switch or fork.** [Decision 0028](../decisions/0028-session-local-communication.md) keeps subscriptions, events and exported functions within their owning session. A child establishes its own live registrations. A late result from the parent cannot update the child’s view.
- **Idle reload.** [Reload replaces the VM](../decisions/0015-idle-only-reload.md). Discard old subscriptions and references, then register the new set. Check work already in flight separately from future deliveries.
- **Cancellation.** Calls made as part of a turn inherit [turn cancellation](../decisions/0018-rust-owned-cancellation.md). A listener cannot keep a cancelled turn alive. An unrelated session widget can keep listening.

[Decision 0029](../decisions/0029-queued-custom-events.md) queues custom events. The [Pi event bus](references/extension-communication.md#pi-delivers-notifications-and-tracks-subscriptions) starts listeners during emission. Mote lets the publishing callback continue until it yields or returns. If a Vim extension announces a mode change and then updates the cursor before yielding, the widget’s listener can only start after that update.

Listener ordering, failure handling, payload rules and cleanup of suspended work remain open. [Experiment 02](../../experiments/README.md#02-replaceable-services) proposes checks for delivery timing and cleanup.

## Finding providers

[Decision 0030](../decisions/0030-host-managed-provider-discovery.md) puts discovery in the extension host. Consider a test runner that wants to make its jobs visible to other extensions.

- **Direct registration.** The runner could call a function exported by Work Dock. This would make the runner depend on the dock being installed and ready.
- **Host discovery (accepted).** The runner advertises an activity capability. The dock asks the host for every provider of that capability. Goal can do the same in a headless session. The extensions agree on the functions and the meaning of the results.

The dock keeps the provider identity with each row so Stop reaches the right extension. A fresh lookup includes providers registered since the last lookup. How to notify an already open dock about new registrations remains open.
