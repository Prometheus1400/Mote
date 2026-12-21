# What should a spinner tick redraw?

**[Decision 0048 accepted](../decisions/0048-reuse-live-views.md) · 2026-12-18** · [Source walkthrough](references/live-rendering.md) · [Frontend draft](../design/frontend.md#refreshing-live-views)

**Mote reuses unchanged views and lets Rust compose the visible live area each frame.** A spinner tick should refresh the working indicator without invoking an unrelated Luau widget. Rust can still paint both into the next frame and compare it with the previous one.

## Two widgets with different clocks

In the [local Pi setup](references/live-rendering.md#two-widgets-from-the-local-pi-setup), the working row checks for changes every 80 ms. The stock chart defaults to fetching fresh data every minute. Suppose both are visible in Mote. During a spinner tick the prices, theme and available width stay the same.

| Approach | What the spinner causes | Main cost |
| --- | --- | --- |
| A. Rebuild every live view | Ask the chart to format the price and sample the sparkline again. | Simple for authors. Every visible extension gets work at the pace of the busiest one. |
| **B. Reuse unchanged views (accepted)** | Refresh the indicator. Place the chart’s previous lines into the new frame. | A plugin must signal when its private state changes or its view can go stale. |
| C. Track dependencies automatically | The host records which values each view reads. Only readers of the animation clock refresh. | Mote needs observable state and rules for tracking reads across Luau modules, conditionals and callbacks. |

A is viable for a small set of cheap views. It still leaves an unrelated plugin on the path of every keystroke and animation. C helps when many views derive data from shared state. Mote already has [events and exports](../decisions/0027-extension-communication.md) for that coordination. B needs only a way to ask for a refresh.

## How much should Mote cache?

Keep the last result of each independently registered live view. A composite Work Dock can manage its own children. Mote does not need to track every label or styled span. Once a tool group [enters scrollback](../decisions/0020-live-tool-groups.md), remove its live view from the update path.

The [Pi fixture](../../experiments/03-inline-terminal-rendering/README.md) shows why small terminal writes alone are insufficient. Removing old rows from routine rendering addresses growth with conversation length under **all three options**. B addresses a different problem, the cost of rebuilding unrelated views that are still on screen.

## When to revisit the decision

During [implementation checks](../design/frontend.md#checks-for-implementation), hold the live area fixed while growing committed history. Separately vary the cost and number of visible Luau views. Count callbacks, frame time and terminal writes independently. If explicit refresh proves error-prone for real extensions, revisit automatic tracking with those examples. No Mote rendering timings are available yet.
