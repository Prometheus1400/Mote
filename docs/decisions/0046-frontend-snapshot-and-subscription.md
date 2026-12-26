# 0046. Capture session state and subscribe to updates together

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

An edit can finish between the frontend asking what is running and starting to listen for changes. The terminal could then show a spinner indefinitely. Replaying saved history alone also misses partial replies, active child calls and queued input.

## Decision

The [session task](0034-session-task.md) captures current work and registers the frontend for subsequent updates in one operation. The snapshot identifies the accepted history position and describes the active turn, pending input, partial reply and tool activity. The frontend can request history pages through that position while later updates arrive in session order.

The frontend matches requests, progress and results by identity. It owns presentation, including tool grouping and which rows have entered scrollback. Opening the [transcript viewer](0019-immutable-scrollback-and-transcript-viewer.md) keeps the existing subscription.

## Consequences

In the [edit example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/frontend.md#an-edit-finishes-while-the-first-page-loads), result 103 belongs either to the initial history or to the live updates. The frontend shows it once, even when the first page arrives late.

The session keeps enough live state to describe unfinished work. A process restart restores saved history only. This decision leaves channel choice, buffering limits and the initial page size open. The [comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/frontend-session.md) explains the alternatives.
