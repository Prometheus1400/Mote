# Where are the remaining gaps in the specification?

**Design review · Updated 2026-12-20** · Four DeepSeek Flash reviewers inspected the [engineering specification](../engineering-spec.md), component drafts and decisions through 0069. This was a static review; no Mote or upstream code was run.

This review preserves the original findings and recommendations. The [checklist](specification-gap-checklist.md) links all 33 findings to their resolutions. Implementation checks are still pending.

## Assessment

The eight-component split remains workable. The largest problems are not missing features or Rust types. They are unclear ownership across **process, session, turn, invocation and view** boundaries, plus a few missing identity and failure contracts.

The items below consolidate overlapping findings and adjust priority to Mote’s current goal: a simple first agent, not a general crash-recovery system. “High” means a stated guarantee can fail or implementers must invent incompatible behavior. “Medium” can be settled inside the named component without changing the overall architecture.

## High-priority contract gaps

### 1. Reload is session-gated, but the VM is process-shared

[Decision 0014](../decisions/0014-shared-luau-runtime.md) replaces one shared VM on reload. [Decision 0015](../decisions/0015-idle-only-reload.md) requires only the requesting session to be idle. An idle session A can therefore replace the VM while session B is suspended in a callback.

**Smallest correction:** declare reload process-global and require every session using the VM to be quiescent. Do not attempt live callback migration. If per-session reload is desired later, it needs separately scoped extension instances.

### 2. Session-local communication does not isolate extension state or invocations

[Decision 0028](../decisions/0028-session-local-communication.md) scopes exports and subscriptions to a session, but the [extension host](../design/extension-host.md) has one setup instance and closure state per extension. A parent’s counter can consequently be visible through the child’s provider binding. Turn cancellation also misses idle widget actions, provider calls, commands and direct model requests.

**Smallest correction:** give each session fresh extension state, either through per-session instances or a host-owned session-state object passed to callbacks; a fork starts with fresh state. Give every host invocation a session, extension epoch, optional turn and cancellation scope. Reload, session close and retirement revoke that scope, including for non-turn work.

### 3. There is no Mote-owned session catalog or workspace binding

An existing session must retain its original store ([0016](../decisions/0016-extension-load-failures.md), [0042](../decisions/0042-select-replacements.md)), but only the replaceable store knows its identity and metadata. After enabling a new default store, Mote has no defined way to find the old one. Separately, guidance depends on a working directory ([0062](../decisions/0062-guidance-defaults.md)), shell exposes one, and the [store contract](../design/context-and-session-store.md#what-the-bundled-store-should-do) records no project root or working directory.

**Smallest correction:** add a small session-runtime-owned catalog outside replaceable stores. Record the session ID, required store owner and backend locator, project root and working directory. Store replacement affects new sessions unless migration is explicit. Ordinary forks inherit the binding; a worktree replacement must deliberately bind the child to its new worktree.

### 4. Save failure has no terminal session transition

[Decision 0035](../decisions/0035-confirm-save-before-completion.md) prevents normal completion after a failed save, but the [loop contract](../design/session-runtime-and-agent-loop.md) can authorize more work before an asynchronous rejection arrives. It then has no defined failure outcome, recovery action or follow-up disposition.

**Smallest correction:** add a latched `SaveFailed` state. Stop authorizing steps and automatic follow-ups, publish one terminal outcome with accepted and confirmed positions, and require an explicit storage retry before more work. Workspace effects remain intact and visible.

Apply the existing save-confirmation barrier to interrupted publication too, or explicitly report that the interruption is not durable. Automatic follow-ups should drain only after confirmed normal completion; cancellation and failure need a defined return-to-client or idle-draft policy. Add a `Finishing` state so cancellation during the last save is either rejected as already finishing or irrevocably suppresses normal completion.

### 5. Steering can miss the next model request

The [session draft](../design/session-runtime-and-agent-loop.md#how-the-session-decides) returns `Continue { through }` after a batch. While context preparation is waiting, a steer can be acknowledged but excluded from the frozen history position. It is not considered again until after another response and tool batch, contrary to the intent of [Decision 0006](../decisions/0006-steering-after-tool-batches.md).

**Smallest correction:** treat `Continue` as permission to prepare. Immediately before sealing model input, atomically drain pending steering and return the actual request boundary. A steer that loses that final handoff applies after the request already underway.

### 6. Replaceable context has no universal tool-exchange and metadata invariant

The [context contract](../design/context-and-session-store.md) permits arbitrary ordered model input. Only bundled compaction is told to keep tool requests with results. A replacement can emit an orphaned result, lose provider reasoning metadata, or carry opaque metadata to the wrong provider.

**Smallest correction:** define typed, provider-neutral model input. Items either reference original history entries or contain synthetic role/content blocks. Treat an assistant call group and all its results as atomic. Give Mote stable call IDs and map provider IDs in adapters. Copy provider-tagged opaque metadata only with the original item and a matching target adapter, and validate final input before sending.

### 7. A configured model is not bound to a connection

[Decision 0067](../decisions/0067-explicit-billing-switch.md) forbids silently switching from a ChatGPT plan to API billing. If the same model ID is configured through both connections, a direct request for “another configured model” cannot reliably preserve that guarantee.

**Smallest correction:** use configured references containing an alias, provider model ID and connection ID. The conversation and direct requests select exact references, with no implicit connection fallback. Expose a read-only catalog containing connection type, capabilities and limits so extensions can choose deliberately.

### 8. Tool identity and MCP exposure are underspecified

The [tool system](../design/tool-system.md) dispatches by bare name while multiple MCP servers can supply colliding names. Replacement rules must not let an MCP server accidentally replace `edit`. [Decision 0033](../decisions/0033-native-mcp-client.md) also promises exposure filtering, but the current checks run only after selection.

**Smallest correction:** separate stable registration identity from a unique model-facing name. Namespace or alias MCP tools deterministically, and bind calls, checks and history to the resolved registration. Add one catalog filter used for both model definitions and Code Mode bindings, then re-enforce availability at dispatch.

### 9. Code Mode can settle its parent before admitted children

A script can start a child write, race it or return without awaiting it. The [Code Mode contract](../decisions/0013-in-process-code-mode.md) says when cancellation cleans up, but not what normal script return means while admitted children remain. The next top-level call could overlap that write and the model could receive a false success.

**Smallest correction:** script return closes child admission, then the host drains every admitted child before settling the parent. At a deadline, cancel the remainder and include unresolved children in the parent outcome. Also make bundled Code Mode outside-Code-Mode-only and add a simple call-chain nesting limit; unrestricted recursion is not a useful first version.

### 10. Slow-client catch-up has no finite-buffer behavior

The [frontend handoff](../design/frontend.md#what-crosses-the-boundary) orders live updates but does not define what happens when a receiver cannot keep up. Blocking can stall the session; dropping updates can lose accepted entries or progress without detection.

**Smallest correction:** coalesce disposable presentation progress, retain recoverable accepted positions and outcomes, and define overflow detection. Reacquire the atomic snapshot-and-subscription after overflow or disconnect, then resume only unprinted accepted entries by stable identity. Apply the same generation and failure rules to stale or failed history-page responses.

### 11. A displayed action can execute against newer, different state

The [view contract](../design/frontend.md#what-a-view-returns) caches a returned description while the action handler reads current Luau selection. If a refresh is pending, Enter can act on a row other than the highlighted one.

**Smallest correction:** bind invocation to the displayed view generation and target. The handler validates that target before acting. Also restrict default typing and submission to composer focus, and reset focus to a declared surviving target when a component retires.

### 12. Resume and fork lack a safe tool-exchange boundary

A process can exit after saving a call but before its result. A fork can select that same position or include accepted entries the store has not confirmed. [Decision 0003](../decisions/0003-linear-history-and-forks.md) permits the position; the current proposal supplies cancellation results only for live cancellation.

**Smallest correction:** keep this simple. On reopening, append one ordinary `outcome unknown; execution ended` result for each saved call without one before model context can use the history. Initially restrict forks to confirmed, complete top-level call groups or turn boundaries rather than building active-batch fork reconciliation.

## Component-level gaps to settle during implementation

| Area | Gap and smallest correction |
| --- | --- |
| Request preparation | The manager budgets before the loop adds the real tool definitions. Prepare from one immutable envelope containing model limits, output reserve, instructions and the exact tool snapshot; validate final fit. Treat context overflow as typed non-transient failure, allowing one deliberate re-preparation rather than an identical retry. |
| Truncation | The [model loop](../design/model-layer-and-loop.md) distinguishes truncation but supplies no behavior for it. Never dispatch its calls or blindly repeat the same capped request; fail clearly or explicitly continue/re-prepare. |
| Compaction | Automatic preparation and `/compact` can invoke the same manager concurrently. Serialize manager operations per session and give each an explicit cutoff. |
| Commands | One execution target cannot both collect an interactive fork position and serve headless calls. Separate client-side argument acquisition from the selected session handler, or require explicit headless arguments. |
| Tool previews | [Decision 0036](../decisions/0036-whole-response-before-dispatch.md) streams previews before calls are executable, while [Decision 0020](../decisions/0020-live-tool-groups.md) groups real calls. Keep failed-attempt previews provisional and out of committed groups. |
| Late tool evidence | After an unknown outcome is accepted, a second result for the same call would violate pairing. Make later native completion cleanup-only, or append separate non-tool-result evidence without rewriting the terminal outcome. |
| History paging | Tag reads with session, boundary and viewer generation. Define unavailable/gap results, retry and stale-response cancellation rather than holding later entries forever. |
| Terminal resize | [Native scrollback](../decisions/0019-immutable-scrollback-and-transcript-viewer.md) must not be rewritten, but terminal reflow can move the live viewport boundary. Specify the supported boundary mechanism and degraded behavior for terminals that cannot preserve it. |
| Session switching | Shared inline output needs an immutable session boundary and per-session printed positions. Define whether missed stable entries print on return or only a count is announced. |
| Replacement conflicts | [Decision 0042](../decisions/0042-select-replacements.md) requires explicit selection when replacements compete; the [host proposal](../design/extension-host.md#selecting-a-replacement) suggests keeping the bundled implementation. Choose one rule and remove the contradiction. |
| Prompt ownership | The engineering overview says replacing the builder controls the whole prompt, but the manager may omit its output. State that the builder assembles guidance while the manager owns final model input; define when ordinary contributions are sampled. |

## Documentation drift

Several accepted records still describe later-settled questions as open. For example, [Decision 0034](../decisions/0034-session-task.md) leaves save confirmation open despite Decision 0035, and [Decision 0010](../decisions/0010-nested-tool-calls.md) leaves general nested visibility open despite Decision 0038. These are not new architecture questions, but they make the specification harder to implement consistently. Update stale consequences when resolving the corresponding gap.

## Suggested order

1. Settle extension-host scope, the session catalog and turn terminal states.
2. Seal the step-start and model-input boundaries, including exact model and tool identities.
3. Define Code Mode settlement and slow-client recovery.
4. Address the remaining component-local interaction and presentation choices during implementation.

This review adds no accepted decisions.
