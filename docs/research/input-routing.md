# Who gets Escape when a tool is running?

**[Menu input accepted](../decisions/0050-composer-menu-input.md) · [Interrupt overridable](../decisions/0051-interrupt-shortcut.md) · [Input order accepted](../decisions/0052-input-precedence.md) · 2026-12-18** · [Source walkthrough and checks](references/input-routing.md) · [Frontend contract](../design/frontend.md#composer-input)

A test run is in progress. You start a follow-up, type `@src/ma` in Vim Insert mode and see `main.rs` highlighted. You press Escape. What should happen to the menu, the draft and the test run?

## Two ways to share the key

| Approach | First Escape | Second Escape, if the tool is still running |
| --- | --- | --- |
| A. Rust gives the completion menu first refusal | Close the menu. Keep typing in Insert mode. | Leave Insert mode. |
| B. The selected editor can handle the menu too | A Vim extension can close the menu and leave Insert mode together. | With nothing local left to dismiss, Escape could interrupt the turn. |

Both preserve `@src/ma` and leave the test run alone on the first press. Whether an otherwise unused Escape interrupts the turn is a separate choice.

**Why we chose B.** A gives every editor the same way to dismiss suggestions. But if Rust always consumes Escape first, the Vim extension cannot make it end Insert mode while the menu is open. With B the extension can still get A by deferring to the menu. The cost is exposing menu state and a few operations to the selected editor.

This matters for [your Pi chord](references/input-routing.md#pi-and-the-local-jj-mapping). Typing `jj` in Insert mode should be able to finish an edit even while suggestions are visible. The extension can invoke its own leave-Insert behavior directly. Sending a synthetic Escape back through global shortcuts risks cancelling a turn. Pasting `jj` should insert text.

## What the components need

- **The Rust frontend** keeps focus on the composer while its suggestions are visible. It exposes whether the menu is open and whether a match is selected. It handles navigation, dismissal and applying the selected edit. A separate view that takes focus, such as Work Dock, takes the composer out of the input path.
- **The selected Luau editor** can consume a key and request local changes, or defer it unchanged. Ending an undo group, leaving Insert mode and dismissing suggestions can be one handled input. Rust needs no knowledge of Vim modes. Providers and rankers never receive raw keys.
- **The session** receives an explicit [cancel command](../design/session-runtime-and-agent-loop.md) for a running turn. Handling a key locally ends dispatch, even if the menu just disappeared.

For example, Vim can consume Enter after a pending `d`. When the editor defers Tab to a visible menu, Rust can apply the selected completion without submitting the prompt. With no selected match, there is nothing to apply.

## Where named shortcuts fit

[Decision 0052](../decisions/0052-input-precedence.md) checks local shortcuts first, then focused input including autocomplete, then global shortcuts, then ordinary typing and submission. Handling a key or reaching a [shortcut tie](../decisions/0023-shortcut-precedence.md) ends dispatch.

In the [Ctrl+F example](../design/frontend.md#input-precedence), the dock’s local binding wins. With the composer focused, Vim can handle the key in Normal mode and let global search use it in Insert mode. An editor that consumes every key can hide all global shortcuts.

## Interrupt during a turn

[Decision 0051](../decisions/0051-interrupt-shortcut.md) selects A. A broken binding is a configuration issue. Reserving a key would restrict every working setup too.

| Choice | What happens when a local binding uses the same key? |
| --- | --- |
| A. Treat Interrupt as an ordinary global action | The local action wins. The user may need to remap Interrupt. |
| B. Reserve one user-configurable shortcut for Interrupt | Rust handles the configured shortcut before extension dispatch. The extension loses that binding while the turn runs. |

The existing warning for conflicting registrations still applies. Whether Escape is bound to Interrupt by default remains open.
