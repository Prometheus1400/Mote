# Specification gap checklist

**Open design review · Updated 2026-12-20** · [Consolidated findings and rationale](specification-gap-review.md)

Use this checklist to settle one contract at a time. Each entry has a minimal proposal, not an accepted decision. Mark the checkbox and link the resulting decision record when agreed.

## Extension and session ownership

- [ ] **GAP-01 — Make reload process-global.**
  - **Evidence:** [0014](../decisions/0014-shared-luau-runtime.md), [0015](../decisions/0015-idle-only-reload.md). One idle session can replace the shared VM while another session is using it.
  - **Proposal:** accept reload only when every session using the VM is quiescent. **Decision:** pending.

- [ ] **GAP-02 — Isolate mutable extension state by session.**
  - **Evidence:** [0028](../decisions/0028-session-local-communication.md), [extension host](../design/extension-host.md). Session-local provider discovery can still reach shared closure state.
  - **Proposal:** use per-session extension instances or a host-owned session-state object; a fork starts fresh. **Decision:** pending.

- [ ] **GAP-03 — Give every host invocation a cancellation lifetime.**
  - **Evidence:** [0018](../decisions/0018-rust-owned-cancellation.md), [extension host](../design/extension-host.md#runtime-and-reload). Turn cancellation does not cover idle UI, provider, command or direct-model work.
  - **Proposal:** carry session, extension epoch, optional turn and cancellation identity through every invocation; revoke it on reload, close and retirement. **Decision:** pending.

- [ ] **GAP-04 — Record which store owns each session.**
  - **Evidence:** [0016](../decisions/0016-extension-load-failures.md), [0042](../decisions/0042-select-replacements.md). A newly selected default store cannot locate history owned by another backend.
  - **Proposal:** add a session-runtime-owned catalog containing store owner and backend locator; replacements affect new sessions without explicit migration. **Decision:** pending.

- [ ] **GAP-05 — Bind each session to a workspace.**
  - **Evidence:** [0062](../decisions/0062-guidance-defaults.md), [store contract](../design/context-and-session-store.md#what-the-bundled-store-should-do), [coding tools](coding-tools.md). Guidance and shell depend on a working directory that session metadata does not record.
  - **Proposal:** record project root and working directory in the session catalog; ordinary forks inherit them and worktree replacements change them explicitly. **Decision:** pending.

## Turn and history behavior

- [ ] **GAP-06 — Add a terminal `SaveFailed` state.**
  - **Evidence:** [0035](../decisions/0035-confirm-save-before-completion.md), [session and loop](../design/session-runtime-and-agent-loop.md#what-completion-guarantees). Asynchronous rejection can arrive after more work was authorized, with no terminal transition or retry contract.
  - **Proposal:** stop new steps and automatic follow-ups, publish accepted and confirmed positions, and require explicit storage recovery. **Decision:** pending.

- [ ] **GAP-07 — Define interrupted-turn durability.**
  - **Evidence:** [engineering specification](../engineering-spec.md#change-a-running-agent), [interrupted batches](interrupted-batches.md). Cancellation results may still be unsaved when interruption is published and another turn starts.
  - **Proposal:** wait for confirmation before publishing the terminal interruption and starting more work, or explicitly expose an undurable outcome. **Decision:** pending.

- [ ] **GAP-08 — Define follow-up disposition after cancellation or failure.**
  - **Evidence:** [0005](../decisions/0005-queued-follow-ups.md), [turn control](turn-control.md). Queued work could start, remain stuck or disappear after a non-normal outcome.
  - **Proposal:** drain automatically only after confirmed normal completion; otherwise return prompts to clients or leave idle drafts. **Decision:** pending.

- [ ] **GAP-09 — Define cancellation during final save confirmation.**
  - **Evidence:** [session and loop](../design/session-runtime-and-agent-loop.md#how-the-session-decides), [0035](../decisions/0035-confirm-save-before-completion.md). `Cancel` can be acknowledged while normal completion is awaiting storage.
  - **Proposal:** add `Finishing`; reject cancellation there or make accepted cancellation irrevocably suppress normal completion and follow-ups. **Decision:** pending.

- [ ] **GAP-10 — Seal steering immediately before model submission.**
  - **Evidence:** [session and loop](../design/session-runtime-and-agent-loop.md#how-the-session-decides), [0006](../decisions/0006-steering-after-tool-batches.md). A steer acknowledged during preparation can miss the next request.
  - **Proposal:** atomically drain steering and refresh the history boundary immediately before sealing model input. **Decision:** pending.

- [ ] **GAP-11 — Reconcile unmatched calls on reopen.**
  - **Evidence:** [interrupted batches](interrupted-batches.md), [session and loop](../design/session-runtime-and-agent-loop.md#loop-to-session). A crash can leave saved calls without results and without proving whether writes occurred.
  - **Proposal:** append one ordinary `outcome unknown; execution ended` result per unmatched saved call before context uses reopened history. **Decision:** pending.

- [ ] **GAP-12 — Restrict initial fork boundaries.**
  - **Evidence:** [0003](../decisions/0003-linear-history-and-forks.md), [store contract](../design/context-and-session-store.md#what-the-bundled-store-should-do). A fork can split a call group or select accepted but unconfirmed entries.
  - **Proposal:** initially permit only confirmed, complete top-level call groups or turn boundaries. **Decision:** pending.

## Model and tool contracts

- [ ] **GAP-13 — Define typed, provider-neutral model input.**
  - **Evidence:** [context and store](../design/context-and-session-store.md), [model layer](../design/model-layer-and-loop.md). Replacement context can split call/result pairs or lose or misroute provider metadata.
  - **Proposal:** reference original entries or synthetic content blocks, keep call groups atomic, use Mote-owned call IDs and validate provider-tagged metadata before submission. **Decision:** pending.

- [ ] **GAP-14 — Bind configured models to exact connections.**
  - **Evidence:** [0064](../decisions/0064-direct-model-requests.md), [0067](../decisions/0067-explicit-billing-switch.md). The same model ID can hide separate subscription and API-billing connections.
  - **Proposal:** configure `{alias, model_id, connection_id}` references and expose connection type, capabilities and limits; never fall back implicitly. **Decision:** pending.

- [ ] **GAP-15 — Separate tool registration identity from display name.**
  - **Evidence:** [tool system](../design/tool-system.md), [0033](../decisions/0033-native-mcp-client.md). Local and MCP tools can collide, and a server must not accidentally replace `edit`.
  - **Proposal:** use stable source-qualified registration identities and unique model-facing aliases; bind checks and history to the registration. **Decision:** pending.

- [ ] **GAP-16 — Add an MCP exposure filter.**
  - **Evidence:** [0033](../decisions/0033-native-mcp-client.md), [tool system](../design/tool-system.md). Execution checks cannot remove a definition from model or Code Mode discovery.
  - **Proposal:** filter candidates before both discovery paths and re-enforce availability at dispatch. **Decision:** pending.

- [ ] **GAP-17 — Settle Code Mode only after its children settle.**
  - **Evidence:** [0013](../decisions/0013-in-process-code-mode.md), [0011](../decisions/0011-code-mode-results.md). A returned script can leave admitted writes running under a successful parent.
  - **Proposal:** close admission on script return, drain all children, then produce the parent outcome with any unresolved work explicit. **Decision:** pending.

- [ ] **GAP-18 — Prevent unbounded Code Mode recursion.**
  - **Evidence:** [0012](../decisions/0012-tool-availability.md), [0010](../decisions/0010-nested-tool-calls.md). Default availability allows nested runtimes and cyclic tool calls without a budget.
  - **Proposal:** make bundled Code Mode outside-Code-Mode-only and add a simple call-chain nesting limit. **Decision:** pending.

- [ ] **GAP-19 — Budget against the actual request envelope.**
  - **Evidence:** [context and store](../design/context-and-session-store.md#bundled-compaction-policy), [architecture](../design/architecture.md#a-normal-turn). Tool definitions are added after the manager receives its budget.
  - **Proposal:** use one immutable envelope with model limits, output reserve, instructions and the exact tool snapshot; validate final fit. **Decision:** pending.

- [ ] **GAP-20 — Define truncation and context-overflow behavior.**
  - **Evidence:** [model layer](../design/model-layer-and-loop.md), [0037](../decisions/0037-bounded-model-retries.md). Only transient failure has a loop policy.
  - **Proposal:** never dispatch truncated calls or blindly retry; return typed failure or deliberately re-prepare once after compaction or budget adjustment. **Decision:** pending.

- [ ] **GAP-21 — Serialize context-manager operations per session.**
  - **Evidence:** [context and store](../design/context-and-session-store.md#bundled-compaction-policy), [model layer](../design/model-layer-and-loop.md#direct-requests-from-luau). `/compact` and automatic preparation can mutate manager state concurrently.
  - **Proposal:** queue or reject overlapping operations and give each an explicit cutoff. **Decision:** pending.

## Command and presentation behavior

- [ ] **GAP-22 — Separate command argument acquisition from execution.**
  - **Evidence:** [0068](../decisions/0068-shared-command-registry.md), [command routing](command-routing.md). One target cannot both ask the terminal for a fork position and serve a headless invocation.
  - **Proposal:** use an optional client resolver before the selected session handler, or require explicit headless arguments. **Decision:** pending.

- [ ] **GAP-23 — Keep unaccepted tool previews provisional.**
  - **Evidence:** [0036](../decisions/0036-whole-response-before-dispatch.md), [0020](../decisions/0020-live-tool-groups.md). A failed response can otherwise leave a call that never ran in a committed group.
  - **Proposal:** discard failed-attempt previews; create durable tool groups only after response acceptance and dispatch. **Decision:** pending.

- [ ] **GAP-24 — Define slow-client overflow recovery.**
  - **Evidence:** [frontend](../design/frontend.md#what-crosses-the-boundary), [0046](../decisions/0046-frontend-snapshot-and-subscription.md). Ordered delivery has no bounded-buffer or loss-recovery behavior.
  - **Proposal:** coalesce disposable progress, detect overflow, reacquire snapshot-and-subscription and resume unprinted accepted entries by identity. **Decision:** pending.

- [ ] **GAP-25 — Bind actions to the displayed view generation.**
  - **Evidence:** [frontend](../design/frontend.md#what-a-view-returns), [0048](../decisions/0048-reuse-live-views.md). A cached highlight and newer Luau selection can identify different jobs.
  - **Proposal:** invoke with the displayed generation and target, and validate it before acting. **Decision:** pending.

- [ ] **GAP-26 — Define focus fallback and default-input scope.**
  - **Evidence:** [0052](../decisions/0052-input-precedence.md), [frontend](../design/frontend.md#input-precedence). Default submission can occur outside composer focus, and retired focus targets have no fallback.
  - **Proposal:** reset focus to a surviving target and restrict typing and submission to composer focus. **Decision:** pending.

- [ ] **GAP-27 — Define late native completion after an unknown outcome.**
  - **Evidence:** [0032](../decisions/0032-cancellation-grace-period.md), [interrupted batches](interrupted-batches.md). A second result for the same call breaks provider pairing.
  - **Proposal:** make completion cleanup-only or append separate non-tool-result evidence without replacing the terminal outcome. **Decision:** pending.

- [ ] **GAP-28 — Scope history pages and failures to a viewer generation.**
  - **Evidence:** [frontend](../design/frontend.md#an-edit-finishes-while-the-first-page-loads). Slow pages can arrive at the wrong view or leave later entries waiting forever.
  - **Proposal:** tag session, boundary and viewer generation; define unavailable/gap replies, retry and stale-response cancellation. **Decision:** pending.

- [ ] **GAP-29 — Specify live-viewport behavior across terminal reflow.**
  - **Evidence:** [0019](../decisions/0019-immutable-scrollback-and-transcript-viewer.md), [frontend](../design/frontend.md#streaming-a-reply). Resizing can move the live boundary without permission to rewrite committed rows.
  - **Proposal:** define the supported boundary mechanism and degraded behavior for unsupported terminals. **Decision:** pending.

- [ ] **GAP-30 — Add a native-scrollback session boundary.**
  - **Evidence:** [0019](../decisions/0019-immutable-scrollback-and-transcript-viewer.md), [architecture](../design/architecture.md#resuming-and-forking-a-conversation). Parent and child output can appear as one timeline.
  - **Proposal:** print an immutable session-change marker, track printed positions per session and define catch-up display on return. **Decision:** pending.

## Consistency cleanup

- [ ] **GAP-31 — Resolve the replacement-conflict contradiction.**
  - **Evidence:** [0042](../decisions/0042-select-replacements.md), [extension host](../design/extension-host.md#selecting-a-replacement). One requires explicit selection; the other proposes bundled fallback.
  - **Proposal:** choose one rule and align both documents. **Decision:** pending.

- [ ] **GAP-32 — Clarify prompt-builder versus context-manager authority.**
  - **Evidence:** [engineering specification](../engineering-spec.md#prepare-the-next-model-request), [0059](../decisions/0059-independent-prompt-builder.md). “Control the whole prompt” conflicts with manager omission rights, and contribution refresh timing is undefined.
  - **Proposal:** builder assembles guidance; manager owns final input. Define when contributions are sampled. **Decision:** pending.

- [ ] **GAP-33 — Remove stale “open” statements from accepted decisions.**
  - **Evidence:** [0034](../decisions/0034-session-task.md), [0010](../decisions/0010-nested-tool-calls.md). Later decisions 0035 and 0038 settle questions these records still call open.
  - **Proposal:** update stale consequences when settling the corresponding contract. **Decision:** pending.
