# What should Luau return when Rust asks for a view?

**[Decision 0049 accepted](../decisions/0049-declarative-extension-views.md) · 2026-12-18** · [Source evidence](references/extension-views.md) · [Worked contract](../design/frontend.md#what-a-view-returns)

**Mote uses B. A stateful Luau widget returns its current appearance as data.** Rust can reuse that result until the next refresh. A widget can use functions, closures and private child objects internally.

[Decision 0021](../decisions/0021-components-and-styled-lines.md) already allows built-in components alongside custom styled lines. [Decision 0048](../decisions/0048-reuse-live-views.md) makes each registered view the unit of caching. Each widget manages the lifetime of its private children in Luau.

## A footer with three sections

Suppose a footer combines the session row, a Git summary and a context timeline. The terminal gets narrower.

| Approach | What Rust receives | What happens on resize |
| --- | --- | --- |
| A. Live child components | References to individual Luau objects with their own drawing and input methods. | Rust can measure and refresh each child independently. It needs rules for retaining, replacing and disposing of those objects. |
| **B. One description per registered view (accepted)** | The footer’s current arrangement of built-ins, styled lines and references to named actions. | Rust gives the footer its new space. The footer composes its sections and returns a replacement description. |

A is useful if a child needs independent updates or focus managed directly by the host. B makes a composite widget responsible for coordinating its private children. A large footer may rebuild several sections when one value changes. It can reuse expensive work internally, or a section that needs independent placement and refresh can [register as its own widget](../decisions/0024-widget-ordering.md).

## Can B handle the existing Pi setup?

- **Quiet Transcript** can measure nested tool counts, keep the failure visible and return two custom lines when the compact form no longer fits. Rust still has the underlying call IDs for the transcript viewer.
- **Work Dock** can keep its selected job and provider subscriptions while replacing the visible list. Rust routes Inspect to the focused dock. The handler reads the dock’s current selection without changing it. Resizing only rebuilds the display.
- **The footer** can keep its own section registry. A contributed section can produce a view that the footer inserts below the session row. The footer requests a refresh when its private children change.

The [source walkthrough](references/extension-views.md) shows how these cases work today. Pi’s component objects are a useful authoring model inside Luau. Codex’s display tree illustrates the kind of data Rust can own between refreshes.

## What stays open?

The exact Luau constructors, built-in catalog, and how to arrange several independently focusable controls inside a single widget remain open. The [Work Dock example](../design/frontend.md#what-a-view-returns) needs only one focus target with several selectable rows.
