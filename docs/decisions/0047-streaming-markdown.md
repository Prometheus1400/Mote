# 0047. Print stable Markdown blocks as the reply streams

Status: Accepted
Date: 2026-12-18
Decision maker: Kaleb

## Context

A user should be able to scroll back through a long reply while the model is still writing. Printing each line as it arrives can freeze a table before the widest row arrives. Waiting for the entire response keeps earlier paragraphs out of [native scrollback](0019-immutable-scrollback-and-transcript-viewer.md).

## Decision

Show a live preview immediately. Move stable blocks into scrollback once, in order. A finished paragraph can enter scrollback while a table below it keeps growing. Literal code can advance line by line when later input cannot change its layout or styling. On success, print any remaining text once.

If generation stops prematurely, discard the unfinished preview. Leave printed rows untouched and mark the interruption below them. Start each [retry](0037-bounded-model-retries.md) with a fresh preview. If the attempt printed nothing, a live retry indicator is enough. On cancellation or final failure, show how the attempt ended.

## Consequences

The terminal can contain part of an interrupted attempt. Only the [successful assistant response](0036-whole-response-before-dispatch.md) enters conversation history, so the transcript viewer can differ from the terminal. The [retry example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/streaming-markdown.md#if-the-model-retries) illustrates this tradeoff.

The frontend must track what it has already printed across resize and retries. The [implementation checks](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/design/frontend.md#checks-for-implementation) cover changing table widths, unfinished lines and interrupted output.
