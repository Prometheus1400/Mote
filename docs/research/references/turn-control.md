# Where do the reference agents check for new input?

**Source walkthrough · 2026-12-16** · [Mote turn control options](../turn-control.md)

We traced input, tool dispatch and completion in [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245) and [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7). We read the implementations and tests without running them. The [earlier trace](one-request.md#interrupt-while-the-edit-is-writing) covers cancellation during a file write.

## Pi CLI and agent loop

The [loop](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent-loop.ts#L267-L326) waits for a tool batch, collects results, then calls `finishTurn`. An explicit end exits. Otherwise it checks steering before follow-ups. An extension’s request to continue can be satisfied by a model call already needed for results or user input.

The [sequential tool test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/test/agent-loop.test.ts#L844-L915) makes a steering message available after the first tool starts. Both results precede the message. A [request preparation test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/test/agent-loop.test.ts#L1581-L1623) also shows that steering queued after preparation begins can miss that request.

Pi gives extensions two different opportunities to affect execution. The CLI [routes tool calls to handlers](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L773-L797) and the loop [can block a call before dispatch](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent-loop.ts#L737-L762). Separately, the CLI [translates a turn-end response into a continuation request](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L1002-L1011). Pi calls one model response and its tools a turn. Mote calls that a step in the proposal.

## Pi Durable

A [held-tool test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/test/harness-inbox.test.ts#L214-L240) queues both kinds of input. The expected order is tool result, steering, answer, follow-up, second answer. The [inbox](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/inbox.ts#L95-L137) selects inputs after tools and at the end of a run. [Pending user input takes precedence](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/src/harness/generation.ts#L1184-L1196) over an optional continuation.

A [conversation abort test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/durable/test/harness-input-entries.test.ts#L280-L308) withdraws ordinary queued input and keeps an explicitly marked follow-up until new input arrives. This distinguishes cancellation in a running process from [process exit in Mote](../../decisions/0005-queued-follow-ups.md).

## Codex

[Steering](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn_input.rs#L1128-L1178) checks the active task and expected turn ID before [queueing input](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn_input.rs#L1223-L1249). [Task completion](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tasks/mod.rs#L879-L922) checks the same active turn under a lock. Eligible pending input can keep the turn running. Otherwise the task is removed and the turn enters its finishing phase.

With instant interruption enabled, a [held-tool test](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/tests/suite/pending_input.rs#L2077-L2177) submits two corrections before releasing the result. The replacement request must contain the prompts in order and the real result exactly once. This test covers a running tool. It does not establish a rule for other tools still waiting to start.

[Stop hooks](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L962-L1009) can supply a prompt for another step when the loop would otherwise finish. The active task still has to complete through the session.

## Cancellation and readiness

**Source walkthrough · 2026-12-17.** Inspected the following files at the revisions above. The [offline Pi check](../../../experiments/02-replaceable-services/cancellation.md) uses installed packages. Neither pinned checkout was built or run.

### Pi separates the editor from the active run

[Escape during streaming](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3316-L3323) [moves queued text back into the editor](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L5086-L5105) and requests abort without waiting in the key handler. [AgentSession.abort](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L2721-L2738) signals the agent and waits for idle. The lower-level [Agent](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent.ts#L354-L366) separates those operations and [rejects a direct prompt during a run](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent.ts#L385-L394).

The [editor keeps its file queue](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/tools/edit.ts#L162-L175) during pending I/O and [checks the abort signal again after writing](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/tools/edit.ts#L202-L213). The [regression test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/test/file-mutation-queue.test.ts#L251-L303) expects both edits to survive even though the first reports an abort. This covers that editor. It gives no guarantee about independent processes started by other tools.

### Codex bounds one part of shutdown

[Interrupt](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tasks/mod.rs#L708-L724) takes the active turn out of the slot before asynchronous cleanup. [Tool dispatch](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tools/parallel.rs#L439-L488) can wait for a handler that finishes on cancellation, preserve an established outcome or abort a pending dispatch.

The session [signals the task, coordinates interruption and publication, then waits](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tasks/mod.rs#L1356-L1386) up to [100 ms](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tasks/mod.rs#L88) for the task handle to finish cooperatively. On timeout it aborts and awaits the handle. [Cleanup and interruption reporting](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tasks/mod.rs#L1415-L1474) still follow. That number does not bound total latency or indicate when every client can submit again. The [interruption guidance](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/context/turn_aborted.rs#L10-L14) explicitly accounts for partial execution and surviving processes.

## Input and step handoff

**Source review · 2026-12-18** · Read the pinned Rust and TypeScript implementations and Pi test below. No upstream code was run or imported for this review.

Codex [acknowledges the input decision](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn_input.rs#L1-L10) before later work completes. It [checks the expected turn](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn_input.rs#L1128-L1178) and [checks pending input while protecting task removal](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tasks/mod.rs#L879-L922). A short protected operation is one way to order steering against completion.

Pi [prepares the next request](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent-loop.ts#L193-L250) and [handles tool results, steering and continuation](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent-loop.ts#L267-L326) in its loop. Its [steering test](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/test/agent-loop.test.ts#L844-L915) illustrates the ordering after tools. The [Mote draft](../../design/session-runtime-and-agent-loop.md) carries over the ordering and puts the final closure decision in the session.
