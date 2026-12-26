# 0025. Show working status and queued input as ordinary widgets

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

Partly superseded by [0086](0086-required-components-and-plugins.md): the working indicator and queue preview are no longer default widgets. They are an opt-in look in `mote.ui.presets` (`mote-status`).

## Context

A user may want queued input next to the draft or a custom progress view in place of the working indicator. Reserving fixed rows for those views would prevent the [layout extension](0024-widget-ordering.md) from arranging them alongside other widgets. The [local Pi layout](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/ui-layout.md#local-pi-extensions) illustrates both needs.

## Decision

Ship the working indicator and queue preview as separate Luau widgets above the composer by default. They use the same registration and ordering rules as third-party widgets. Users can reorder, replace or hide either one independently.

The working indicator reflects turn progress. The queue preview reflects pending input held by the session. Changing a view has no effect on [execution or message delivery](0007-session-turn-ownership.md).

## Consequences

A custom progress widget can take the place of the bundled indicator without duplicating it. Hiding the queue removes a reminder that follow-ups are waiting. The session still owns the [in-memory queue](0005-queued-follow-ups.md), and showing the preview again reflects what is pending then.

[Experiment 03](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#03-inline-terminal-rendering) will compare a turn with the bundled widgets, replacements and neither widget present. The exact default order remains open.
