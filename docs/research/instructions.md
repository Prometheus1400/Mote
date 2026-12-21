# Who prepares the model’s instructions?

**[Independent builder](../decisions/0059-independent-prompt-builder.md) and [extension contributions](../decisions/0060-prompt-contributions.md) accepted · 2026-12-20** · [Pi and Codex sources](references/instructions.md)

Suppose a repo asks the agent to run `cargo test` after edits. You replace `edit` with a tool that accepts a patch. Then you switch to a context manager that retrieves only the relevant parts of a long conversation.

The new manager knows how to retrieve history. Should it have to know where Mote gets project instructions and how to describe the replacement editor?

## Two ways to divide the work

The [context contract](../design/context-and-session-store.md#what-crosses-each-boundary) gives the selected manager both current instructions and a history reader.

| | A · The context manager gathers instructions | B · The session supplies instructions |
| --- | --- | --- |
| After switching managers | The new manager can call a shared Luau helper or bring its own sources. | The session gives the new manager the same base guidance, project instructions and selected tool guidance. |
| Changing how project instructions load | Each manager opts into the shared behavior. | Change one Luau function independently of history retrieval. |
| Cost | A replacement that skips the helper can silently lose the project’s test command. | A manager with its own strategy may receive guidance it does not use. |

**Why B won.** Changing how Mote retrieves history should preserve access to project and tool guidance. The session calls a configurable Luau function and passes its output to the selected manager alongside the history reader. The manager can use, adapt or omit that guidance when [preparing model input](../decisions/0043-bundled-context-summaries.md). No bundled history processing needs to run first.

In the example, the bundled function supplies the test command and the patch editor’s guidance. The tool system supplies the actual callable definitions to the loop. Both reflect the [same selected editor](../decisions/0042-select-replacements.md). Guidance should describe a tool [restricted to Code Mode](../decisions/0012-tool-availability.md) as available only within a script.

## How do extensions add instructions?

**A · Contribute guidance (accepted).** A planner supplies its own instruction. The builder can include it alongside guidance from a reviewer. Both plugins work with the same builder.

**B · Also allow prompt rewrites.** A plugin could inspect and change the assembled text, as [Pi permits](references/instructions.md#pi). Each rewrite would need to preserve earlier changes. Mote already lets users replace the builder for that level of control.

[Decision 0060](../decisions/0060-prompt-contributions.md) keeps assembly with the builder. [Two Luau extensions](../decisions/0061-project-guidance.md) discover project instructions and skills. The [bundled defaults](project-guidance.md#what-loads-when) cover discovery and refresh. Prompt wording and provider formatting remain open.

## When should a contribution change?

Suppose a review plugin asks the model to run tests after an edit. When a test fails, it can replace that advice with “Explain the failing assertion before editing again.” Waiting for a new user turn would miss the chance to influence the fix. Running the plugin again after a connection drop could change an otherwise identical request.

[Decision 0079](../decisions/0079-prompt-timing.md) collects contributions once per agent step. The [Pi and Codex comparison](references/instructions.md#when-instructions-change) shows which parts can stay stable across those steps.
