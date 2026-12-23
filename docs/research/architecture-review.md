# Is Mote ready for an engineering specification?

**Architecture review · 2026-12-17 · Recommendations for discussion**

Historical review of decisions 0001–0031. See the [current specification review](spec-review.md) for contracts that need clarification before implementation.

**Start the first draft now.** The [eight components](../design/architecture.md#proposed-components) explain a successful request, who can replace what, and how a conversation survives a fork. The biggest remaining gaps appear when an operation finishes for one component while another is still waiting. Resolve those guarantees before handing the spec to an implementer.

This review compares [decisions 0001–0031](../decisions/README.md) with the [component architecture](../design/architecture.md) and [turn walkthrough](../engineering-spec.md#follow-one-request). It checks ownership, information flow, extension authority and failure behavior. It adds no decisions. At the time of this review the Mote prototypes were unrun. A later [session experiment](../../experiments/05-session-loop/README.md) checked ordering with scripted reports.

## Follow one edit

Ask Mote to fix a typo in README. The frontend submits the prompt. The session starts a turn. The loop gets context and available tools, then calls the model. The tool system checks the requested edit and invokes the selected editor through the extension host. The editor writes the file.

A single “done” indicator can hide three separate milestones.

| What happened | What that tells us | What it leaves open |
| --- | --- | --- |
| The editor changed README. | The workspace has changed. | Has Mote received the result? |
| The session accepted the result. | The context manager can read it for the next step. | Has the store saved the result? |
| The store confirmed the result. | The session can distinguish a confirmed save from a pending one. | What does that backend guarantee after a restart? |

The [turn walkthrough](../engineering-spec.md#follow-one-request) follows success. Three variations expose the decisions that matter most.

### 1. Cancel while the editor is finishing

[Rust stops dispatch and signals outstanding work](../decisions/0018-rust-owned-cancellation.md). A suspended callback gets one cancellation error. A write can still finish. The [session](../decisions/0007-session-turn-ownership.md) decides when the turn closes.

**Resolved after this review.** [Decision 0032](../decisions/0032-cancellation-grace-period.md) gives tracked work a short grace period. The session reports unresolved operations and allows another turn. An old write can still finish.

### 2. Finish the edit while storage is slow

**What must be saved before Mote reports the turn complete?** The next step can use accepted history. Waiting for the store at turn close could give completion a recovery guarantee, at the cost of backend latency. Reporting completion earlier requires a way to surface subsequent save failures.

Test the answer against [a crash after the write](event-sourcing.md#what-if-the-file-changed-before-mote-crashed) and [a fork before it](session-and-context.md#worked-example--resume-and-fork-after-an-edit). A missing outcome leaves the edit uncertain. The child can inherit the earlier conversation while the workspace still contains the change.

**Resolved after this review.** [Decision 0035](../decisions/0035-confirm-save-before-completion.md) lets the next step use accepted results and requires confirmation through the final entry before normal completion.

### 3. Lose the model stream

**When does a streamed tool request become executable, and who may retry it?** Compare a disconnect halfway through the arguments with a disconnect after a complete edit request but before the response ends. The [tool contract](tool-system.md#one-edit-from-request-to-result) covers validation and dispatch. The model layer, loop and session still need a shared rule that prevents a retry from repeating a write. This is the least specified part of the normal turn. It can be designed before choosing a provider crate.

**Resolved after this review.** [Decision 0036](../decisions/0036-whole-response-before-dispatch.md) requires a successful whole response. [Decision 0037](../decisions/0037-bounded-model-retries.md) gives the loop control of bounded retries for transient model failures.

## Other boundaries to carry into the draft

- **Workflow control.** A listener cannot reopen a closed turn. Define when a [continuation request](turn-control.md#where-extensions-participate) can add a step if steering is also pending.
- **Extension selection.** [Warnings](replaceable-services.md#registration-conflicts) identify competing implementations. Decide what remains usable when two extensions claim a required role. Shortcut ties already have a [specific rule](../decisions/0023-shortcut-precedence.md).
- **Tool authority and visibility.** A Code Mode script calls a reviewer that requests a tool excluded from scripts. Which [availability rule](../decisions/0012-tool-availability.md) reaches the last call? Also clarify whether ordinary nested tools get the same [child records](../decisions/0011-code-mode-results.md) as Code Mode.

## What the review clarified

The [component architecture](../design/architecture.md#proposed-components) now shows the extension host alongside the other seven components. The [turn walkthrough](../design/architecture.md#a-normal-turn) explains who supplies callable definitions. The tool system filters them, the context manager prepares the conversation, and the loop brings both to the model layer.

Two apparent conflicts already have answers. [Shortcut precedence](../decisions/0023-shortcut-precedence.md) settles ties between registered shortcuts, leaving popup input open. [Forked history](../decisions/0004-extension-history-entries.md) includes an extension’s saved entries, while [subscriptions and exports](../decisions/0028-session-local-communication.md) belong to the live session.

## What can wait

Keep popup key behavior, ranking algorithms, exact callback signatures, storage formats and crate selection in the [research queue](README.md). Revisit them when they change a component’s obligations. Use [experiments 01–03](../../experiments/README.md) to check cancellation and cleanup, replacement and recovery, and rendering cost as history grows. The existing Pi checks describe the reference setup. Mote’s startup and rendering targets still need measurements.
