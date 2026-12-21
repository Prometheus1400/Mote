# What does a custom UI component get to control?

**Drawing, refresh, action scope and shortcut precedence accepted · 2026-12-18** · [Frontend architecture](terminal-rendering.md) · [Source examples](references/ui-components.md)

[Decision 0021](../decisions/0021-components-and-styled-lines.md) gives Luau control over the content and line breaks of custom lines within the space Rust assigns. A plugin can mix those lines with built-in components. Rust draws both through the same renderer.

The [layout investigation](ui-layout.md) asks where these components can appear.

## One tool group at two widths

A Code Mode script runs two reads and one search. One read fails. Here are two possible presentations of the same data.

```text
Wide
  Code Mode · read 2 · search 1 · 1 failed · 420 ms

Narrow
  Code Mode · 1 failed
    read 2 · search 1
```

The important choice is what to drop first. A generic layout can wrap text. The extension knows that the failure should stay next to the title and that elapsed time can disappear. [Quiet Transcript](references/ui-components.md#quiet-transcript) makes a similar choice.

## Three ways to build it

| Design | How the plugin handles the narrow case | Cost |
| --- | --- | --- |
| Compose built-ins | Supply a title, counts and time. Use wrapping, priority or alternative layouts supported by the host. | Rust needs rules for each kind of layout the components support. |
| **Compose built-ins and allow custom lines** | Ask Rust how wide the styled summary is. If it will overflow, return two lines and omit the time. | The plugin takes responsibility for fitting those lines. Rust still checks the result. |
| Draw into a rectangle | Place each label at specific coordinates in an assigned grid of terminal cells. | More control for diagrams or overlapping elements. Selection, text extraction and resizing need additional rules. |

The middle option allows mixing both styles in one widget. For example, a plugin could put a hand-drawn sparkline between a standard heading and a standard list. The chart needs a width and a row of characters. The plugin can reuse Mote’s list navigation.

## How a view could work

The [extension view comparison](extension-views.md) follows Quiet Transcript, Work Dock and the footer through this boundary. [Decision 0049](../decisions/0049-declarative-extension-views.md) settles what each widget returns and [Decision 0048](../decisions/0048-reuse-live-views.md) covers refreshes. The exact callback inputs, link support and fallback behavior below are proposals.

| Moment | What crosses the boundary |
| --- | --- |
| A view needs content | Rust supplies a snapshot of the relevant data, the display mode and available space. The extension can measure styled text using Mote’s terminal width rules. |
| The plugin returns a view | Built-in components can contain custom lines. Each line consists of text spans with styles and optional links. The plugin chooses line breaks. Rust clips overflow, places the result and handles terminal output. |
| Something changes | Mote refreshes the view when its supplied inputs change. An extension [requests a refresh](../design/frontend.md#when-your-extension-needs-a-refresh) after changing its own visible state. Slow work happens outside drawing. |
| A plugin fails | Rust can show the default tool result. The session outcome and model input stay the same. |

This allows the public API to stay independent of the Rust UI library. A plugin that returns custom lines gets no terminal handle, cursor control or access to neighboring areas.

## Interaction is a separate choice

[Decision 0022](../decisions/0022-scoped-ui-actions.md) lets extensions register named actions. Actions are local to the focused component by default. Extensions can explicitly register global actions. Only focused components can opt into direct key events.

In [Pi’s Work Dock](references/ui-components.md#work-dock-and-side-questions), the widget checks for Enter and inspects the selected task. A shared keybinding helper could make Enter remappable. Registering the action also gives Mote a way to invoke it by name. A future command palette could offer **Inspect agent** without simulating a keypress.

### Which actions are available?

Suppose you bind **Inspect agent** to `i` in the list and **Open Work Dock** to a global shortcut. The global shortcut opens the dock from the composer. The meaning of `i` depends on focus.

| Focus | Pressing `i` | Why |
| --- | --- | --- |
| Work Dock list with a selected agent | Inspect that agent once | The list’s named action is active. |
| Work Dock list with no selection | No inspection or selection change | Inspect needs a selected agent. |
| A custom filter inside Work Dock | Insert `i` into the filter | The filter has focus. The list shortcut is inactive. |
| Composer | Insert `i` into the draft | Work Dock can stay visible without receiving keystrokes. |

The frontend owns focus and shortcut routing. Luau handles the action or key. A redraw during inspection should never launch a second inspection. [Experiment 03](../../experiments/README.md#03-inline-terminal-rendering) proposes checks for routing and redraw.

### When shortcuts overlap

Two separate lists can both bind Enter because only one has focus. A global **Open search** and a local **Filter tasks** bound to the same shortcut can both apply while Work Dock has focus. Mote warns the user and names both extensions.

[Decision 0023](../decisions/0023-shortcut-precedence.md) gives local bindings priority. If the highest priority has a tie, the shortcut stays inactive in that context until the user resolves it. Extension load order never decides the outcome.

| Bindings on `Ctrl+F` | Work Dock focused | Composer focused |
| --- | --- | --- |
| Global search and a local dock filter | Filter tasks | Open search |
| Add a second local dock binding | Warn and invoke nothing | Open search |
| Remap the second local binding | Filter tasks | Open search |

[Decision 0052](../decisions/0052-input-precedence.md) places direct input between local and global shortcuts. The table assumes the composer defers `Ctrl+F`. [Interrupt](../decisions/0051-interrupt-shortcut.md) follows the ordinary rules for global actions.

## What happens after commit?

A [live tool group](../decisions/0020-live-tool-groups.md) can change shape. Once committed, [the inline summary stays untouched](../decisions/0019-immutable-scrollback-and-transcript-viewer.md). The detailed viewer can request another presentation using recorded calls. The view must work without the original live callback or its in-memory state. If the plugin is gone, use a generic view of the recorded data.
