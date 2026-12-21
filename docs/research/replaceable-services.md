# What should a Mote extension be able to change?

**Roles accepted · Component map proposed · Updated 2026-12-17**

Three plugins want to participate in a file edit. One counts successful edits. One blocks writes to generated files. One replaces the editor with a tool that understands Rust syntax. They can all work together because only one of them needs to perform the edit.

[Decision 0008](../decisions/0008-extension-roles.md) gives extensions **three ways to participate**. The same plugin can use any combination.

| Role | What the plugin does | How plugins cooperate |
| --- | --- | --- |
| Observe | React to an outcome, such as a completed edit. | Many listeners can run. Their return values leave the outcome unchanged. |
| Influence | Answer a question Mote asks before a decision, such as “May this edit run?” | The component defines how to use the answers. For an edit, any block stops the call. |
| Implement | Supply a tool, workflow, context manager or session store. | Select one implementation for each responsibility in a session, including one per tool name. |

## Follow one edit

1. The model requests `edit`. The loop passes the request to the tool system.
2. A plugin checks whether the target is generated. If it blocks the call, the loop gets the reason. Otherwise the selected editor runs.
3. The session accepts the result. A counter increments on success. A UI plugin can display the reason for a blocked edit.

Replacing the editor leaves both plugins in place. Bundled and third-party editors use the same [public contracts](../brief.md#goals-and-constraints). The [tool investigation](tool-system.md) follows the edit through execution, progress and the final outcome.

[Pi](references/pi-extension-contracts.md#modifying-and-blocking-calls) also allows plugins to rewrite a tool’s arguments. A later change could invalidate an earlier check. I’d leave argument rewriting open until we find a concrete Mote workflow that needs it.

## Where each decision belongs

This draft maps roles to examples. A dash means we have no proposed use case yet.

| Component | Observe | Influence | Implement |
| --- | --- | --- | --- |
| Session runtime | Accepted results, completed turns | — | — |
| Agent loop | Step progress | [Request another step independently](../decisions/0053-independent-completion-checks.md) | Workflow policy |
| Tool system | Tool outcomes | Block a call | A named tool that can [call other tools](../decisions/0010-nested-tool-calls.md) |
| Context manager | — | — | History selection and model input |
| Session store | — | — | Persistence and retrieval |
| Frontend | Changes in selection | Handle a keyboard shortcut | A checklist display or tool result view |
| Model layer | Usage reported by the model | — | Provider registration remains optional |
| Extension host | [Custom events from another extension](#custom-events-between-extensions) | — | — |

The host coordinates registration across components. The session [closes the turn](../decisions/0007-session-turn-ownership.md), the loop enforces [steering timing](../decisions/0006-steering-after-tool-batches.md), and one plugin can supply both [context and storage](../decisions/0002-separate-context-and-storage.md).

The useful distinction is **when a plugin gets a say**. A workflow can request another step before the loop proposes completion. A listener notified after the session closes the turn cannot reopen it. [Pi’s continuation hooks](references/pi-extension-contracts.md#observing-and-requesting-more-work) illustrate that distinction.

## Custom events between extensions

**Required capability.** Extensions can define and emit custom events and subscribe to events from other extensions. This applies across Mote, including in headless sessions. For example, a background job plugin could announce completion to a reporting plugin. In the [Pi composer](references/composer.md#local-composer-additions), a Vim extension announces mode changes and a separate plugin uses them to interpret a two-key chord.

[Decision 0027](../decisions/0027-extension-communication.md) lets a caller use an exported function when it needs an answer from another extension. Changing how Mote handles input or tools still requires the relevant component contract. [Decision 0030](../decisions/0030-host-managed-provider-discovery.md) lets callers find all providers of a capability through the host. [Decision 0028](../decisions/0028-session-local-communication.md) confines custom events and exported functions to one session. [Decision 0029](../decisions/0029-queued-custom-events.md) queues custom events until the publisher yields or returns.

## UI contributions

A checklist plugin could save tasks as [extension history entries](../decisions/0004-extension-history-entries.md) and show “2 of 3 complete” beside the composer. In a headless session, the same checklist tool should still work. The frontend decides how to redraw the count while keeping earlier output in native scrollback.

The [frontend investigation](terminal-rendering.md#where-should-customization-stop) compares predefined fields, custom components and control over how multiple calls appear together.

## Registration conflicts

The [extension host](../design/diagrams/README.md#mote-replaceable-behavior-draft) should warn when two plugins claim the same active role, naming the role and both plugins. Two listeners, two checks or an intentional replacement of a bundled default should coexist without a warning. Having two stores installed is fine when only one is selected.

[Pi uses registration order](references/pi-extension-contracts.md#replacing-implementations) to resolve duplicate extension tools. [Mote selects a sole replacement automatically](../decisions/0042-select-replacements.md) and uses an explicit owner when several compete. The [editor example](../design/extension-host.md#selecting-a-replacement) illustrates the difference.

[Experiment 02](../../experiments/README.md#02-replaceable-services) would swap the editor while keeping the check and listeners in place. No prototype has run.
