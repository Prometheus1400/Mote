# 0029. Queue custom events until the publisher yields or returns

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

A Vim extension changes mode, announces the change and finishes handling the key. With immediate delivery, the status widget could run inside that key handler and read the editor while the extension is still updating it.

## Decision

The extension host queues each [session-local custom event](0028-session-local-communication.md). Publishing returns control to the publisher without invoking listeners. Once the publishing callback [yields or returns](0017-cooperative-luau-callbacks.md), the host can start listeners for that event.

An extension that needs an answer before continuing can call an [exported function](0027-extension-communication.md). This decision applies only to custom notifications. It leaves hooks that influence a pending decision unchanged.

## Consequences

The Vim extension can finish related updates before a listener runs, provided it does so before its next yield. If it waits on Rust, a listener may run while the publisher is suspended. The publisher cannot assume that a listener has run when it resumes.

[Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check both the return and yield paths. Listener ordering and failure handling remain open.
