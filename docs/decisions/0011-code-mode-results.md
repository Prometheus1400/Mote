# 0011. Give Code Mode one result and keep child calls inspectable

Status: Accepted
Date: 2026-12-17
Decision maker: Kaleb

## Context

When a script compares ten files, the model needs the comparison. The user may need to know which files the script actually read and whether any reads failed. Returning ten separate results spends model context on intermediate data. Saving only the comparison loses the evidence needed to inspect it later.

## Decision

Keep one Code Mode call with three views of its work.

| Consumer | Contract |
| --- | --- |
| Model | One result with the script’s selected output and relevant failures or interruptions. |
| Frontend | Receive each child call’s identity, progress and outcome, linked to its Code Mode parent. A successful script can still have failed children. |
| Session history | Save the parent result with a compact record of child calls and outcomes. Omit full intermediate outputs by default. |

## Consequences

The [tool system](0010-nested-tool-calls.md) knows which calls actually ran. The frontend can inspect them independently of the script’s output, as [the Pi example](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/code-mode.md#configured-pi-transcript) illustrates. After resume, a user can inspect recorded outcomes, but the record alone cannot reconstruct every file the script read.

Presentation, saved fields and how to classify a failure the script handled remain open. [Experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services) will check the split.
