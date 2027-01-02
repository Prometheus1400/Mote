# Comprehensive idiomatic Rust audit

Audit snapshot `1b6cb09a74fb69b8ab1fce6e5171091ca6751da8`. The scope includes 282 tracked first-party Rust files and 213,051 physical lines across library and binary sources, integration tests, fixtures, the build script, and experiments. The [coverage ledger](rust-audit-coverage.md) records file ranges, exclusions, reviewer assignments, and completed review coverage. All 41 batches are accounted for.

The idiomatic review contains 64 findings, 24 medium and 40 low, including the [follow-up on closed vocabularies](#closed-vocabularies-and-duplicated-names). The [structural review](#module-structure-and-size) adds 14 recommendations and [prevention guidance](#prevention-and-sequencing), including a [tested Clippy profile](#clippy-policy). **High** identifies a path to incorrect durable state, unintended dispatch, or a comparable failure on a supported path. **Medium** identifies an observable failure under narrower conditions, a repeated production hot-path cost, or an invariant that multiple components must currently enforce. **Low** identifies a localized, worthwhile simplification. Confidence refers to the source evidence. Two fixture issues were reproduced. The remaining findings are based on static review, including a comparison of the accepted and tested token sets for V1. The proposed changes are illustrative.

The [implementation plan](rust-audit-implementation-plan.md) groups these findings into delivery milestones, with dependencies and acceptance checks for each task.

## Cross-module API and lifecycle

The independent pass followed these producer-to-consumer boundaries in addition to validating the batch reports.

| Dimension | Boundary traced | Findings |
| --- | --- | --- |
| Ownership | Session acceptance through model projection, remote serialization and frontend snapshot adoption | S1, S4, S8, F4 |
| State modeling | Tool reports through session merge and tool rows. Queue decisions through remote settle and terminal status | C1, S5, S7 |
| Errors and results | Provider EOF through attempt classification. Saved call metadata through fork validation. Writer and pump results through CLI exit | C3, P1, P3, S10, R1 |
| Async lifecycles | Turn, host and task cancellation through tool dispatch, picker jobs, streaming reads and remote output | C1, C2, C5, E1, E2, T4, T5, R3 |
| API | Error labels across frontend, remote and Lua. Command and verdict variants through their dispatch points | C4, A1, P2, G2, F5, F6 |

### C1. Bind activity reporting to the dispatch lifetime

**Medium · High confidence.** `agent_loop::run_with` sets a mutable callback on a shared `Tools`, awaits the loop, and clears the callback afterward. `CheckedTools::run_ctx` snapshots whichever callback is installed when that call starts. In an overlapping run, B can replace A’s callback before A dispatches or A can clear B’s callback before B dispatches. There is already a two-session integration fixture sharing one `Arc<dyn Tools>`, though it asserts trace ancestry rather than call-report attribution. The persistent headless path serializes its turns, but its save-failure branch explicitly drops `run_with`, bypassing normal cleanup. [Install and clear](../../src/agent_loop.rs#L441) · [Router capture](../../src/tools.rs#L944) · [Native progress capture](../../src/tools/files.rs#L262) · [Overlapping fixture](../../tests/tracing_spans.rs#L1288) · [Save failure](../../src/headless.rs#L2369)

Pass the reporter on the dispatch context, for example `tools.run_ctx(call, ctx.with_report_sink(sink))`, inherited by `child_context` and used by native progress and nested routing. This preserves a dispatched call’s turn even across retirement. It changes several Rust signatures. A cleanup guard alone addresses abandoned runs but leaves overlapping installations ambiguous. The headless operation guard and one-session architecture remain useful and can stay.

### C2. Pin cancellation waits across repeated `select!` calls

**Medium · High confidence in the allocation path.** `CancelToken::cancelled` builds an ancestry vector, clones notify handles, and boxes one waiter per node. Both provider response loops recreate this future for each chunk or event, even when the cancellation token is unchanged. The same pattern appears in the non-success body reader, the Code Mode completion and drain loops, extension process delivery, and extension refresh waiting. [Waiter construction](../../src/contracts.rs#L1549) · [HTTP body](../../src/providers.rs#L909) · [Anthropic events](../../src/providers/shared_crate.rs#L1932) · [Code Mode](../../src/tools/codemode.rs#L569) · [Process delivery](../../src/extensions/process.rs#L382) · [Refresh wait](../../src/extensions/host.rs#L895)

Hoist `let cancelled = cancel.cancelled(); tokio::pin!(cancelled);` before each loop, then poll `&mut cancelled` in `select!`. Each cancellation branch exits, so the completed future is never polled again. Keep branch priority where it decides cancellation versus completion. A later optimization could give a root token a single stack-pinned `Notified`; retain the flag recheck that closes the wakeup race. No allocation benchmark was run.

### C3. Make restored effort resolution infallible in the type system

**Low · High confidence.** The restored mode handles unknown support, unsupported routes, and absent levels by defaulting or selecting a supported level. All error arms of `effort::resolve` are therefore unreachable in restored mode with a validated `SupportedEfforts`. Nevertheless, `ContextAdapter::resolve_for`, `RoutedDirectModel::request`, `HeadlessCore::effort_status`, and `InjectedDirectModel::request` each manufacture the same generic user-visible fault. The separate explicit-selection paths do have meaningful typed errors. [Resolver branches](../../src/effort.rs#L218) · [Route dispatch](../../src/providers.rs#L145) · [Prepare](../../src/prepare.rs#L413) · [Direct headless](../../src/headless.rs#L385) · [Status](../../src/headless.rs#L3311) · [Injected direct model](../../src/runtime.rs#L467)

Expose `resolve_restored(...) -> ResolvedEffort` and retain `resolve_explicit(...) -> Result<ResolvedEffort, EffortResolveError>`. Share native mapping and any common construction. This needs a small signature refactor in the provider layer and should preserve warnings, fallback ordering and the explicit unsupported-level diagnosis. No current user-facing diagnostic failure was observed on the restored path.

### C4. Use one fault category and a shared formatter outside the terminal renderer

**Low · High confidence.** The extension host duplicates the complete mapping already defined by `Fault::category`. The host, headless connection setup, and remote client also import the terminal renderer’s plain-text `fault_label`; it owns no terminal styling. This makes two matches authoritative for identical stable category strings and makes other components use a frontend module for their generic diagnostic label. [Shared category](../../src/contracts.rs#L109) · [Lua category and text](../../src/extensions/host/failure.rs#L18) · [Plain formatter](../../src/frontend/render.rs#L771) · [Headless connection](../../src/headless/connect.rs#L16) · [Remote client](../../src/remote/client.rs#L166)

Use `fault.category()` for the Lua error and make the shared short label a `Display` implementation or a small domain formatter. Keep Lua, provider setup and styled terminal reports free to add their existing context or redact details. Preserve all wire discriminants, diagnostic text, and provider error sanitization. This moves existing logic without changing the runtime component layout.

### C5. Capture host generation and cancellation as a single capability

**Low · High confidence in the split read.** `HostHandle::generation()` and `cancel_token()` lock the same `GenerationState` separately. Refresh waiting, context preparation, idle-action services, completion checks, and tool-result listeners each read the two fields consecutively. A concurrent bump can yield the retired generation with the new token. The callback runtime rejects mismatched requests and refresh waiting independently rechecks the generation, so this is a redundant invalid intermediate state rather than evidence of stale callback execution. [Shared state](../../src/runtime.rs#L206) · [Accessors and retirement](../../src/runtime.rs#L222) · [Context preparation](../../src/prepare.rs#L484) · [Host services](../../src/extensions/host.rs#L538) · [Refresh](../../src/extensions/host.rs#L895) · [Invoke requests](../../src/extensions/host.rs#L918) · [Idle services](../../src/headless.rs#L803) · [Completion checks](../../src/headless.rs#L2085) · [Outcome listeners](../../src/headless.rs#L2262) · [Checked router](../../src/tools.rs#L335) · [Lua store](../../src/store.rs#L332) · [Reply filter](../../src/extensions/reply_filter.rs#L62)

Add one `generation_scope()` snapshot that clones the matching token under one lock. Keep current admission and retirement checks because the snapshot can retire after it is taken. Standalone reads remain appropriate when the caller needs just the epoch or just the current retirement token.

## Session, agent loop and shared contracts

### S1. Project directly into the representation the consumer needs

**Medium · High confidence in the copying.** Three serialization boundaries copy more than they emit. `MessageData::from(&Message)` clones the message to strip thinking or child records, then clones its retained fields into `EntryData`. `shown_record::serialize` copies a full `Record`, drops provider replay and copies it again into `RecordData`; `LiveEvent::Accepted` runs this path when the remote writer serializes a line. `saved_user_text::serialize` makes an owned copy of the prompt and chip list before serialization. The reverse `From<RecordData>` and `From<MessageData>` conversions hold owned DTOs but call the borrowing `entry_from_data`, which clones fields again. [Prompt storage](../../src/contracts.rs#L764) · [Record conversion](../../src/contracts.rs#L1271) · [Live projection](../../src/contracts.rs#L1289) · [Model conversion](../../src/contracts.rs#L1367) · [Live event](../../src/contracts.rs#L2183) · [Remote writer](../../src/remote.rs#L178)

Use a borrowed serde projection for saved user text and construct view-specific DTOs directly from `&Entry`, setting omitted fields before cloning. Consume `EntryData` in conversions whose caller has transferred ownership. Keep the store’s full replay, the model’s provider replay while stripping thinking and children, the shell-record-to-user-message projection, and the remote client’s stripped replay. This makes the intended differences explicit and adds limited conversion code. Validate the same serialized shapes before measuring allocation savings.

### S4. Reuse the accepted assistant entry

**Medium · High confidence.** `run_inner` copies `reply.calls` and `reply.text` before calling `ActiveTurn::record`, then throws away the entry returned in the owned record. The session returns the accepted entry; it only attaches child records to tool outcomes. On tool steps or when no completion hook is installed, the copied proposal text is unused. [Loop](../../src/agent_loop.rs#L724) · [Contract](../../src/contracts.rs#L1880) · [Session acceptance](../../src/session.rs#L2458)

Destructure `Record { pos, entry }`, then take the calls and proposal from `Entry::Assistant(reply)`. Move proposal text only if the completion hook runs. Preserve the pre-acceptance trace count and current failure handling. The pattern relies on the existing guarantee that recording an assistant reply returns an assistant entry.

### S5. Put a settled outcome on the state that requires it

**Medium · High confidence in the expressible states.** `CallActivity` carries independently mutable `state` and `Option<Outcome>`. Session merges set both fields; frontend outcome acceptance does so again. The frontend times a call as settled when either field signals completion, but unresolved-group filtering and rendering consult only the outcome. An inconsistent Rust value or deserialized live event can therefore disagree across consumers. Previews have a separate lifetime and can legitimately survive a transition. [State and payload](../../src/contracts.rs#L2041) · [Session merge](../../src/session.rs#L2362) · [Frontend timer and filter](../../src/frontend/views.rs#L506) · [Frontend transition](../../src/frontend/views.rs#L589) · [Rendering](../../src/frontend/render.rs#L744)

Use data-bearing `CallState::Settled { outcome }` with an `outcome()` accessor and retain the optional preview alongside the state. Use a boundary projection for the existing wire shape if required. This removes paired writes and lets timing and unresolved filtering agree while keeping the persisted tool record separate from active call activity.

### S8. Give the per-turn history cache a retention weight

**Medium · High confidence in what is retained.** `CachedView::read` clones whole records and admits them using `TokenEstimator::entry`. Its default `CharEstimator` counts assistant text and tool arguments but omits assistant thinking and provider replay, which can be larger than the visible reply. User display chips and tool child records are also omitted from the estimator. They still live in the cache until the adapter is released. The estimator correctly addresses prompt cost, but its limit is a weak bound on retained record memory. [Cache and admission](../../src/prepare.rs#L183) · [Estimator wiring](../../src/prepare.rs#L363) · [Token estimate](../../src/contracts.rs#L2457) · [Replay size concern](../../src/contracts.rs#L1305) · [Adapter lifetime](../../src/headless.rs#L2200)

Keep prompt token estimation for admission to the model. Give `RecordCache` a separate retained-byte cost, including uncounted fields, or skip caching records that exceed a conservative byte limit. Avoid serializing each record just to estimate memory. Cached results must remain the full records for history readers and adapter replay. A better memory bound trades some repeat store reads for a smaller peak, so weigh it on long histories.

### S10. Reject duplicate call IDs when validating a fork cut

**Medium · High confidence in the state transition.** `CallTracker::observe_assistant` inserts open IDs without checking whether insertion succeeded. Duplicate IDs collapse to one entry, so one matching outcome can mark an invalid call group complete. The same tracker supplies context boundaries and rewind candidates; `LuaSessionBackend::fork` trusts its validation before asking the store to create the fork. `prepare::check_call_pairs` rejects duplicate IDs later, but backend history and fork metadata have their own admission boundary. [Tracker](../../src/store.rs#L108) · [Context boundaries](../../src/store.rs#L179) · [Fork validation](../../src/store.rs#L233) · [Fork execution](../../src/store.rs#L480) · [Rewind](../../src/rewind.rs#L27) · [Request validation](../../src/prepare.rs#L142)

Check `HashSet::insert` and represent invalid call-group metadata explicitly so one result cannot clear it. Define whether a later valid reply can recover a context boundary independently of the stricter fork contract. This intentionally rejects malformed cuts and should be tested for persisted or custom backend input, while retaining the reuse of an ID in later, complete call groups.

### S2. Walk child calls without repeatedly scanning the full call list

**Low · High confidence in complexity.** `InboxState::descendant_ids` scans every call for each frontier item, uses a linear visited list, and copies the IDs again to restore first-report order. `attach_children` then searches for those IDs in the same call list. Tool outcome acceptance also walks the descendants again to close them to late reports. [Traversal](../../src/session.rs#L1957) · [History](../../src/session.rs#L1984) · [Late-report closure](../../src/session.rs#L2458) · [Recorded-parent update](../../src/session.rs#L2523)

Use a local borrowed parent-to-children index and a visited `HashSet<&str>`. Filter the ordered call list so `self.descendants(root)` returns borrowed activities directly. Copy owned IDs when creating records or retaining them for late-report checks. If reusing the result across acceptance, update suppression only after acceptance succeeds. The map adds a small allocation for short call lists, so measure nested workloads before maintaining an index across reports.

### S3. Store completed call IDs as a set and borrow incoming IDs

**Low · High confidence.** `InboxState::recorded_parents` is only inserted into, cleared, removed from, and searched. Each report checks both its own and its parent’s ID against a linear vector, after cloning both IDs just to test them. The set grows through the turn and is reset on turn transitions. No consumer observes its order. [Field](../../src/session.rs#L1328) · [Rearm and insert](../../src/session.rs#L2498) · [Report filter](../../src/session.rs#L2731)

Use `HashSet<String>` with `remove`, `insert`, and borrowed `contains(&str)`. Match on `&report` to borrow IDs until it is time to merge the report. The hash table has greater overhead for short turns, so the main case for it is that the type expresses the invariant.

### A1. Exhaustively match completion verdicts

**Low · High confidence.** A guarded `Feedback` arm handles nonempty feedback; `Ok(_)` silently accepts `Done`, empty feedback, and any future completion verdict. Adding a verdict can therefore end a turn without changing this decision point. [Verdict](../../src/agent_loop.rs#L37) · [Match](../../src/agent_loop.rs#L773)

Use `Ok(CompletionCheck::Done | CompletionCheck::Feedback(_))` for the catch-through arm after the nonempty guard. The compiler then requires an explicit choice for a new verdict, while the two current outcomes retain their behavior.

### S6. Name the history view as a captured bound

**Low · High confidence.** `Session::live_view` calls `bound_view(..., Pos::MAX)`, which immediately clamps to the current accepted maximum. `BoundView::bound` returns that fixed field. The name and comment say the view grows, yet the headless driver explicitly takes a fresh view after the assistant entry and each tool outcome because it does not. [Constructor](../../src/session.rs#L655) · [Clamp](../../src/session.rs#L1130) · [Bound accessor](../../src/session.rs#L1238) · [Refresh in headless](../../src/headless.rs#L2210)

Rename the method to `accepted_view()` or `view_at_latest_accepted()` and describe the fixed bound. Keep refreshing at the existing boundaries. A dynamically growing view would be a separate semantic change and would have different guarantees for callbacks preparing a model request.

### S7. Represent held input only on follow-ups

**Low · High confidence in the invariant.** `PendingInput.kind` and `held` can encode a held steering entry even though `pending_snapshot` hardcodes `false` on steering. The remote server checks `held` alone to decide when queued work will run, while program status tests both fields. Lua rows serialize both fields. [Contract](../../src/contracts.rs#L2083) · [Producer](../../src/session.rs#L1476) · [Remote readiness](../../src/remote.rs#L361) · [Terminal status](../../src/frontend/program_status.rs#L213) · [Lua adapter](../../src/frontend/ui.rs#L145)

Carry `Steering` and `FollowUp { held }` as the two internal cases and expose a single `will_run()` query where appropriate. Derive the same external `kind` and `held` fields at the wire boundary. The benefit is local clarity. Consider checked construction first if maintaining separate wire DTOs would increase code size substantially.

### S9. Check input tool pairing with keyed state

**Low · High confidence in the repeated scans.** `prepare::check_call_pairs` uses a vector to reject duplicate call IDs, find and remove unanswered results, and then scans the original call slice to distinguish a duplicate result from an orphan. It does this on each model request over the selected history. Diagnostic order matters: the first unanswered call in reply order is reported at a boundary. [Validation](../../src/prepare.rs#L137) · [Preparation caller](../../src/prepare.rs#L787)

Track each borrowed call ID in a map with its answered state. Check membership and update the state without shifting a vector. At each conversation boundary, use the original call order to find the first unanswered item if any remain. Keep support for repeated IDs in separate replies and preserve existing diagnostic precedence. Small call groups can favor the current vector, so this is a scaling opportunity rather than a timing claim.

### S11. Clamp the newest prompt-history page to the remaining budget

**Low · High confidence.** `saved_prompts` checks the 10,000-record limit before each read but then reads up to all 64 positions. When 9,984 have been counted, the last request can take the scan to 10,048. The prompt search is intentionally bounded to stay cheap in tool-heavy sessions. [Bounds](../../src/prompt_history.rs#L12) · [Page calculation](../../src/prompt_history.rs#L85)

Compute `let count = PAGE.min(RECORD_LIMIT - records);` after the stop check and derive the page’s start from the current newest `end`. This preserves newest-first order and leaves the cursor advancing after a partial final page. The only tradeoff is a smaller last store read.

## Extension host and picker lifetimes

### E1. Give picker row loading a cancellation owner

**Medium · High confidence.** `Loaded::load_pick_rows` detaches a task holding `Arc<Loaded>` while awaiting a Lua row callback. Opening another picker or closing the current one drops its state, and the frontend discards late rows by picker ID. A row callback suspended on a promise still runs and holds the host until it completes or the host retires. `HostHandle::invoke` already cancels the owner’s callback when its reply receiver is dropped. [Spawn](../../src/extensions/host/pick.rs#L126) · [Frontend lifetime](../../src/frontend/core/pick.rs#L88) · [Runtime cancellation](../../src/runtime.rs#L291) · [UI dispatch](../../src/frontend/ui.rs#L1262)

Let the picker owner retain one abort handle per outstanding tab, and abort and discard them on replacement or close. The runtime’s existing closed-reply branch can stop the Lua future. Keep ID validation as a race guard. Cancellation can cut short callback side effects, so document the lifetime or explicitly choose to retain effects after dismissal.

### E2. Make an extension wait close with its generation

**Low · High confidence in the parked future.** `Loaded::wait_changed` subscribes to wait open/close notifications. Once the generation differs, it never succeeds, and `HostHandle::bump_generation` only wakes holders of the old cancellation token. The idle frontend also watches refresh retirement and can discard the old wait select branch. That makes a full frontend freeze unproven. [Wait](../../src/extensions/host/waits.rs#L80) · [Retirement](../../src/runtime.rs#L227) · [Callback and idle consumers](../../src/frontend/loop.rs#L655) · [Independent refresh wake](../../src/frontend/loop.rs#L2213)

Capture the generation and its token together. Race the change wait against retirement and return an explicit changed-or-retired result for callers that need to distinguish them. Avoid immediately recreating the wait on a retired host in `telling_waits`. Keep notification registration ahead of the state check. This makes the wait contract self-contained without adding a second retirement registry.

### E3. Apply the process line limit before emitting any piece

**Low · High confidence.** `process::read` emits complete newline-terminated lines before checking `MAX_LINE`. A read can append the end of a line and its newline to an existing partial segment, cross the limit, and bypass the limit branch. Readers use short reads and decoded UTF-8 strings. [Documented limit](../../src/extensions/process.rs#L28) · [Line extraction](../../src/extensions/process.rs#L315)

Send completed lines and partial overflow through the same UTF-8-safe splitter. Preserve CR stripping, ordering, and the remainder until the next chunk or EOF. A long line can produce more listener pieces, which is the documented contract.

### E4. Drop redundant role-candidate deduplication

**Low · High confidence.** `resolve_role` collects from a `BTreeSet` into a sorted vector, then calls `dedup` on the vector. Exclusive command resolution delegates to it as well. [Role resolution](../../src/extensions.rs#L39) · [Command resolver](../../src/extensions.rs#L66)

Remove `.dedup()` and the mutable binding, leaving the sorted set construction as the single owner of uniqueness. For an explicit choice, the existing logic can also check the candidate slice before building any sorted collection if preserving the current diagnostic requires only membership. There is no ordering or behavior change for existing results.

### E5. Poll the already-pinned VM callback directly

**Low · High confidence.** `VmOwner::invoke` returns `Pending`, an alias for a `Pin<Box<dyn Future>>`. The owner task immediately calls `Box::pin(callback)` on that return value before racing it against retirement, request cancellation, and a dropped receiver. This boxes a pinned future handle again for each callback. [Future alias](../../src/contracts.rs#L72) · [Owner trait](../../src/runtime.rs#L176) · [Callback race](../../src/runtime.rs#L347)

Replace `let mut callback = Box::pin(callback);` with `let mut callback = callback;` and poll it by mutable reference in the existing `select!`. Keep the original ordering and cancellation behavior. The boxed trait boundary itself is still useful for the injected owner and Lua callback implementations.

## Tools, Code Mode and process execution

### T1. Bound Code Mode output held outside the runtime

**Medium · High confidence.** QuickJS has a heap limit. `record_output_value` copies each output to a Rust `Vec<String>` that survives until script completion, outside that limit. The task clones the vector at teardown, then joins it into the success or error body. A long output can therefore occupy multiple buffers and total retained output is unbounded. [QuickJS and Rust allocations](../../src/tools/codemode.rs#L451) · [Output callback](../../src/tools/codemode.rs#L740) · [Teardown](../../src/tools/codemode.rs#L671) · [Returned tool result](../../src/tools/codemode.rs#L314)

Keep a byte-budgeted output buffer with a single truncation marker or a typed limit outcome. Take ownership with `mem::take` once callbacks finish instead of cloning every line. Taking the buffer preserves current output. Introducing a limit changes very large output and requires a documented policy and tests. Also account for the final return value if the user-facing promise is a total result bound.

### T2. Make incomplete process cleanup explicit

**Medium · Medium confidence in impact.** Unix `kill_tree` stops and expands a known descendant set in bounded rounds, then signals the original group and known processes. The same owner is used by shell cancellation and extension process retirement. Once the scan budget runs out, the function has no return value that distinguishes an exhausted scan from reaching a fixed point. Descendants outside the original group may remain when cleanup was incomplete. Existing PID identity checks and the documented limitation for detached processes still apply. [Scan](../../src/tools/shell.rs#L586) · [Owner](../../src/tools/shell.rs#L525) · [Extension retirement](../../src/extensions/process.rs#L268)

Report scan exhaustion explicitly and preserve bounded cleanup on the `Drop` path. If the regular async cleanup path can afford more work, let it decide how to spend a time budget and record a diagnostic when cleanup is best effort. Avoid blindly replacing the bound with an unbounded synchronous loop in a destructor. No platform-specific stress test was run.

### T3. Index tool names during registry construction and avoid discarded schema work

**Medium · High confidence in the repeated work.** `CheckedTools::resolved_tools` scans the ordered vector for every MCP entry to prevent shadowing, then creates and discards another `Definition` to read its constant availability. That second construction qualifies the name and serializes the same MCP schema again. `definitions`, `definitions_scoped`, and `dispatch_checked` each rebuild the whole registry; a single-name dispatch pays for other entries’ strings too. [Construction](../../src/tools.rs#L489) · [MCP definition](../../src/tools/mcp.rs#L177) · [Listing](../../src/tools.rs#L786) · [Scoped listing](../../src/tools.rs#L840) · [Dispatch](../../src/tools.rs#L1034)

Keep the ordered vector and an index of already claimed names or positions. Use the MCP availability value directly, and reuse one schema representation for each resolved entry. As a second step, resolve only the selected entry at dispatch if it can share the same precedence rules as listing. Keep plugin replacement in place, never let MCP shadow an existing tool, and maintain fresh discovery snapshots. A retained registry cache would introduce invalidation requirements that a local index avoids.

### T4. Give each pending MCP sign-in its own registration identity

**Medium · High confidence in the race.** `McpHub::login` replaces the sender in a map keyed by server name. An older sign-in can already be handling its browser redirect while the new sender is installed. On success the old future removes the entry by name alone, so the latest sign-in loses its paste path. The failed branch also leaves the current closed sender in the map. [Paste lookup](../../src/tools/mcp/hub.rs#L480) · [Install and remove](../../src/tools/mcp/hub.rs#L538) · [Redirect and token exchange](../../src/tools/mcp/oauth.rs#L203)

Store a registration identity alongside the sender. Clean up on success, failure or drop only when that identity is still current. Keep replacement able to close the older receiver; an extra strong sender captured by the cleanup guard would defeat that behavior. Reconnect policy for an older login that has already finished exchanging credentials should remain explicit. No live sign-in was attempted.

### T5. Settle a script’s child wait when its task exits without a reply

**Medium · High confidence in the abnormal path.** `ToolBinding::admit` starts a child task and only sends to `completion_tx` after `invoke_child` returns. If that task panics or exits abnormally, the JavaScript promise still has a resolver, and the completion channel can remain open through the tool bindings. The driver does not poll task joins while waiting for the script. If the script is awaiting that child, the drain that ignores `JoinError` is reached only after an external interruption. If the script did not await it, the post-script drain can ignore the join failure and report success. [Admission](../../src/tools/codemode.rs#L357) · [Driver](../../src/tools/codemode.rs#L569) · [Drain](../../src/tools/codemode.rs#L646)

Make each admitted child have exactly one completion path, using an owned completion sender or task-result envelope that can signal abnormal exit while the script is waiting. Mark an outcome unresolved if dispatch had started and its effect is unknown. Keep script-side resolver handles out of the worker task and preserve draining for intentionally unawaited calls. This adds error handling at an existing task boundary and needs an offline panic/abort fixture before treating the abnormal path as reproduced.

## Providers and effort

### P1. Use a terminal result for end of stream

**Medium · High confidence.** `DecodeSession::finish` and `AnthropicStreamTranslator::finish` return a type that permits `Pending`. Both transport clients add a defensive EOF-pending branch and handle successful completion in separate chunk and EOF arms. Chat Completions has compatible EOF completion behavior, whereas OpenAI still requires explicit completion evidence. [Decoder contract](../../src/providers.rs#L517) · [HTTP provider loop](../../src/providers.rs#L937) · [Chat completion at EOF](../../src/providers/chat_completions.rs#L1276) · [OpenAI EOF](../../src/providers/openai.rs#L1667) · [Anthropic EOF](../../src/providers/shared_crate.rs#L813)

Return `Result<Reply, ModelError>` from `finish` and use the same finalization path for a terminal update from `push`. Preserve completion criteria at each adapter and the existing transient `early_eof` classification. Separating terminal from incremental results touches the provider decoders and mocks, but needs no new routing abstraction.

### P3. End failed HTTP reads once the diagnostic prefix is full

**Medium · High confidence.** `ProviderClient::run_request` retains at most 64 KiB of a non-success response but continues polling the body until EOF. The transport contract gives the decoder a bounded prefix and the production client only has a per-read timeout. A stream that continues making progress can keep the attempt open after the classifier has all the bytes it will use. A subsequent read error also supersedes the HTTP status at present. [Body loop](../../src/providers.rs#L909) · [Transport contract](../../src/providers/transport.rs#L58) · [Timeout setup](../../src/providers/transport.rs#L467)

Stop reading once the prefix reaches the limit, then classify the status/body and preserve `Retry-After`. This bounds work once the byte cap is reached. A separate deadline would be needed for a slow body below the cap. Early drop may sacrifice connection reuse and intentionally ends the chance of a later read error masking the status. Add a scripted body that stays pending after the prefix to verify the boundary.

### P5. Enforce the Go discovery body limit during the read

**Medium · High confidence.** `HttpGoDiscovery::fetch` calls `response.bytes().await` before checking the 16 MiB limit. Discovery runs during provider refresh; the timeout limits the duration but the client can materialize more than its intended response bound. [Response handling](../../src/providers/opencode_go.rs#L566) · [Refresh caller](../../src/providers/catalog/management.rs#L686)

Reject an oversized known length early and collect chunks only while the remaining budget permits. Keep the existing cancellation select and parse only a fully read acceptable body. Unlike error-prefix handling, a partial catalog cannot be parsed as a successful refresh. The extra loop constrains retained bytes, subject to one incoming chunk and the JSON parser’s allocations.

### P2. Encode effort route kind as a variant

**Low · High confidence.** `EffortRoute` combines public provider and protocol strings, empty-string sentinels, and mutually exclusive endpoint and Go options. Its constructors use coherent combinations, but callers can mutate the tags and `support` and `resolve` decode the conventions separately. [Representation and constructors](../../src/providers.rs#L74) · [Consumers](../../src/providers.rs#L131)

Use an `EffortRoute` enum with `Unknown`, `OpenAiApiKey`, `OpenAiChatGpt`, `Anthropic`, `Configured(Arc<Endpoint>)`, and `OpenCodeGo(GoCatalog)` variants. Built-in variants can project protocol constants at the existing lookup boundary. This changes the Rust representation while keeping configured endpoint identity and provider keys at the wire and settings boundaries.

### P4. Use membership sets for validated provider identities

**Low · High confidence.** Both OpenAI and Chat Completions use a linear list to reject duplicate tool-definition names before writing a request and use linear owned-string lists to reject duplicate completed call IDs. Chat validation can borrow IDs and names from the fragments until constructing the output call. [OpenAI names](../../src/providers/openai.rs#L217) · [OpenAI call IDs](../../src/providers/openai.rs#L1482) · [Chat names](../../src/providers/chat_completions.rs#L109) · [Chat call IDs](../../src/providers/chat_completions.rs#L1160)

Use `if !seen.insert(name)` and keep the ordered output vector. In Chat Completions use `fragment.id.as_deref()` and a borrowed set, then allocate each owned call field once. OpenAI can retain an owned ID set in its consuming loop for a smaller patch, or borrow the finished calls during validation and move them in a second pass. Small call lists may favor the vector in timing; avoid unifying wire encoders whose schemas differ.

### P6. Register a connection config atomically

**Low · High confidence.** `ConfiguredCatalog::add_connection_config` registers the connection before validating its models one by one. An invalid later model returns `Err` with the connection and earlier model entries still installed, and retrying the corrected config can fail on the duplicate connection. The audited callers tend to stop on error, so there is no reproduced recovery failure. [Builder](../../src/providers/catalog.rs#L189) · [Validation](../../src/providers/catalog.rs#L211) · [Fixture caller](../../tests/provider_tools.rs#L108)

Stage the connection and validate each model against both the existing catalog and staged additions, then commit them together. A candidate clone is a simpler alternative for the current small catalogs. Preserve first-error reporting and any default-alias state when committing or rolling back.

## Headless and model listing

### H1. Separate preferred order from catalogue membership

**Low · High confidence in the repeated scans.** `HeadlessCore::usable_models` uses a vector to filter full preferred `ModelKey`s, then uses another linear scan to remove duplicate `(connection, model)` pairs. Comparing against the active address also creates two temporary strings per output item. The output serves the available-models host service, and multiple accounts on the same connection are intentionally collapsed. [Service](../../src/headless.rs#L2587) · [Listing](../../src/headless.rs#L2620)

Build a borrowed set of known full keys for the preferred filter and track address membership separately while collecting the ordered result. Compare current connection/model by reference. Keep the current model first only when absent from the preferred-plus-known list and preserve preferred-first ordering. The sets add a little allocation for small catalogues.

### H2. Keep latest route revocation watermarks instead of every logout

**Low · High confidence.** `RuntimeState::logout_marks` grows for the life of the process. Route preparation, alias resolution, model attempts and credential acquisition scan it to see whether a matching mark is newer than their route snapshot. Only the latest matching mark can affect the answer. [State and predicate](../../src/launcher/runtime.rs#L335) · [Guarded calls](../../src/launcher/runtime.rs#L655) · [Mark append](../../src/launcher/runtime.rs#L1355)

Keep the latest connection-wide and account-specific sequences, plus a connection maximum for keys without an account. Publish the sequence and mark together under the state lock if changing snapshot storage too. Preserve both wildcard rules: logging out the connection invalidates every account and an account-specific logout also invalidates an account-less route. Memory still tracks distinct identities, but repeated logout of one identity has a fixed cost.

## Plugin management

### G1. Own a plugin update from lockfile read through publication

**Medium · High confidence in the race.** `Manager::each` and `clean` take whole lockfile snapshots and publish after operating on checkouts. CLI processes can overlap on the same paths, and interactive `/plugins` reaches the same blocking manager without an operation guard around that call. Atomic rename does not merge stale snapshots. In one process, both `write_lock` and `clone` also use PID-only temporary names, so two operations can interfere with each other’s staging paths. [CLI caller](../../src/main.rs#L1185) · [Interactive caller](../../src/headless.rs#L1024) · [Lock writer](../../src/plugins.rs#L370) · [Clean](../../src/plugins.rs#L891) · [Repository update](../../src/plugins.rs#L925) · [Checkout staging](../../src/plugins.rs#L993)

Use a filesystem-backed operation guard for the shared plugin location spanning checkout mutation and lockfile publication. Stage each operation in a unique path created exclusively and clean up only that staging path. Preserve symlink-aware lockfile updates and parallelism within one operation. Coordination across processes lengthens queue time when operations overlap and deserves a bounded wait policy. The repository’s lock-backed settings update shows the ownership pattern locally. [Settings lock](../../src/extensions/settings.rs#L116)

### G2. Match `clean` explicitly at the plugin command boundary

**Low · High confidence.** `plugins::command` validates action strings against `ACTIONS`, then later dispatches any unmatched string to `Manager::clean`. Today the allowlist makes this equivalent to an explicit clean branch. Updating the list alone can route a new action to checkout deletion. `update` also carries an optional repository argument that the other actions never use. [Parsing](../../src/plugins.rs#L658) · [Dispatch](../../src/plugins.rs#L712)

Parse to an action enum with `Update { only }` and a distinct `Clean` variant. Exhaustively match it when entering blocking work. Preserve the command spelling and completion list, with a single source for the accepted action names if practical. This adds a small enum and makes missing dispatch compiler-visible.

## Remote and terminal

### R1. Preserve the result of joining remote output tasks

**Medium · High confidence in error erasure.** `Pump::finish` changes `JoinError` to `Ok(())`; `serve` uses that result as the one-shot prompt status. The writer thread breaks on write or flush errors and sends the same unit completion as it sends on clean drain. Its oneshot result is ignored on normal completion. The one-shot user can therefore see success without a successful output pipeline. [Writer](../../src/remote.rs#L176) · [Pump](../../src/remote.rs#L247) · [Exit status](../../src/remote.rs#L461)

Use a writer completion result carrying the I/O error and propagate task join failures into the remote command’s existing fault path. Keep the separately bounded cancellation wait and decide explicitly how expected pipe closure should map to CLI status. That policy is observable and should be tested before replacing the success fallbacks.

### R3. Close the JSON outbox when the server future exits early

**Medium · High confidence.** `serve` starts a blocking writer and only signals shutdown near its normal tail. The stop branch can return early if `Server::settled` cannot attach to the session. Dropping the `serve` future has the same ownership gap. The writer owns an `Arc<Outbox>` and can stay parked in `Condvar::wait` even though the server no longer exists. This is distinct from a writer blocked in an external `Write` implementation. [Wait](../../src/remote.rs#L161) · [Writer launch](../../src/remote.rs#L417) · [Fallible attach](../../src/remote.rs#L361) · [Stop and cleanup](../../src/remote.rs#L452)

Own the close signal with the server-side sender or a small drop guard. Close explicitly before awaiting successful drain and let drop cover early error and cancellation. Closing the outbox only wakes the waiting consumer; it cannot interrupt an arbitrary blocked `Write`, so retain the existing bounded shutdown policy for that case.

### R2. Keep the tmux probe’s process deadline with its owner

**Low · High confidence in the ownership gap.** `tmux_key_format` waits at most 250 ms on a channel; the detached worker still runs synchronous `Command::output()` with an unbounded child lifetime. A stalled probe can leave a process and worker behind after the terminal has started. [Probe](../../src/frontend/terminal_modes.rs#L100) · [Caller](../../src/terminal.rs#L122)

Use an async child in the already-asynchronous startup path, keeping its handle across the short timeout so it can be killed and reaped. Preserve the fallback when the probe is unavailable. The timeout is once per startup, so the main benefit is resource lifetime, with a small cost in async plumbing.

## Terminal rendering and input

### F2. Give terminal transfers a collision-aware display identity

**Medium · High confidence in the representable alias.** `graphics::place` uses a 24-bit display key and overwrites the transfer at that key. `RatatuiSink::send_images` remembers only keys already sent. Two different prepared images that receive the same display key can make an older placeholder refer to different content, or cause a later transfer to be skipped. [Image placement](../../src/frontend/graphics.rs#L225) · [Transfer lookup and sent set](../../src/frontend/writer.rs#L1306)

Keep content identity separate from the constrained terminal key. Reuse the existing mapping for the same image and reserve a free key for a different image instead of overwriting a live transfer. Keep the successful assignment stable during rebuilds and preserve scrollback. Allocation within one process addresses its own mapping; cross-process scrollback remains a separate lifetime constraint and cannot be guaranteed from an in-memory registry alone. No collisions were generated or tested.

### F8. Apply extension row budgets during materialization

**Medium · High confidence.** `ViewManager` interprets the whole returned tree into owned rows and targets before `lay_out` obeys `max_height`. Within layout a wide logical row can also be fully wrapped before remaining height is consulted. `drawn_rows` makes every `StyledLine` before checking its byte and row caps. The retained output is bounded, but the allocation and traversal needed to produce it are not. [View interpretation](../../src/frontend/views.rs#L1339) · [Recursive walk](../../src/frontend/views.rs#L1507) · [Layout](../../src/frontend/views.rs#L1644) · [Refresh caller](../../src/frontend/views.rs#L2122) · [Tool row parsing](../../src/frontend/tool_presentation.rs#L1845)

For tool output, thread the cap through row conversion and keep the existing oversized-output diagnostic and fallback. For views, materialize only the reachable rows and targets for the viewport or use a lightweight validation pass where invalid hidden rows must still produce an error. Keep tree and pointer semantics intact for retained rows. This bounds the Rust projection; Lua-to-JSON conversion has its own earlier allocation boundary.

### F1. Style only the displayed model picker window

**Low · High confidence in render work.** `ModelPicker::styled_frame` formats a string grouping key for each visible entry, builds all styled group headers and row spans, then selects the display window. The structured picker calls it on the ordinary live-frame path. Only a few rows may be visible even when the filtered catalogue is large. [Grouping](../../src/frontend/picker.rs#L842) · [Row styling and window](../../src/frontend/picker.rs#L977) · [Frame caller](../../src/frontend/core.rs#L4524)

Group by borrowed `(provider, account_label)` keys with the same empty-label convention. Determine row offsets and the selected window before allocating and styling those rows. Keep group order, keyboard selection, and the reported total row count. This needs a window calculation and still scans the filtered list. Measure before adding persistent render caching.

### F3. Reuse the decoded image on the ordinary preview path

**Low · High confidence in the duplicate decode.** `graphics::place` takes the bytes produced by `images::prepare` and immediately decodes them. `prepare` already fully decodes the input and applies orientation to validate it, even on the branch where it returns the original unmodified bytes. Terminal placement then sizes and encodes PNG to send to the terminal. [Validation and original bytes](../../src/images.rs#L100) · [Terminal placement](../../src/frontend/graphics.rs#L203)

Share a decoded-and-validated result for the unchanged encoded-image path. Then terminal placement can reuse the pixels, while the model path still returns the existing encoded bytes. Preserve the transformed path’s current output where the model preparation changes size or compresses to JPEG. Broader consolidation would need separate byte and pixel policies for the two consumers. The additional retained pixels should only live through the placement operation.

### F4. Move owned frontend state across event boundaries

**Low · High confidence.** `TerminalCore::attach_with` owns a `Snapshot` but copies its pending input, preview reply and call activities even though those fields are unused afterward. Call activities can include full outcomes. `apply_completion` clones the owned candidate vector and its first string, and the missing-argument handler copies pending arguments before clearing the source. [Snapshot](../../src/frontend/core.rs#L1912) · [Preview and calls](../../src/frontend/core.rs#L2015) · [Command reply](../../src/frontend/core.rs#L4093) · [Completion](../../src/frontend/core.rs#L4286)

Move snapshot fields after the relevant prefix and identity checks. Borrow the first completion before moving the vector, and take the matching invocation when resuming argument collection. Preserve the same-attempt rule when the local preview is newer.

### F5. Carry record origin with the metadata that applies to it

**Low · High confidence.** `TerminalCore::buffered` stores `(Record, bool, bool)` for live records, but both insert sites set the third slot to `true`. `print_record_styled` accepts two flags even though history is always `(false, false)` and only live records can be owned by the tool tracker. [Field](../../src/frontend/core.rs#L591) · [History caller](../../src/frontend/core.rs#L2299) · [Live insertion and flush](../../src/frontend/core.rs#L2533) · [Rendering boundary](../../src/frontend/core.rs#L2607)

Use `RecordOrigin::History` or `RecordOrigin::Live { tracker_owned }` for printing, and store only live metadata in the live buffer. Keep tracker ownership captured at arrival so history fetched during catch-up cannot suppress rows it owns. The wire format and scrollback handoff stay the same.

### F6. Keep frontend phase typed until formatting it

**Low · High confidence.** `TerminalCore` stores `phase_label: String`, compares it with `"idle"`, and allocates from a fixed `Phase` mapping on attach and turn end. `attach_with` also has an empty idle branch followed by a condition that assigns the same label already set at the top of the method. [Field](../../src/frontend/core.rs#L605) · [Label fallback](../../src/frontend/core.rs#L1176) · [Attach](../../src/frontend/core.rs#L1977) · [Redundant branch](../../src/frontend/core.rs#L2040) · [Turn end](../../src/frontend/core.rs#L2907) · [UI projection](../../src/frontend/ui.rs#L1367)

Store `Phase` and derive the static label when constructing the UI context, preserving `"working"` for the current idle-with-active-turn display case. Delete the no-op conditional. No public text or phase transition needs to change.

### F7. Clip status footers at grapheme boundaries

**Low · High confidence.** `clip_footer_line` iterates Unicode scalar values and applies each scalar’s width. It can split an emoji sequence or measure it differently from the grapheme-aware styled-line layout. The footer calls it both when reserving width for the right-hand status and when clipping the complete line. [Footer](../../src/frontend/ui.rs#L631) · [Shared clipping](../../src/frontend/styled.rs#L1317)

Use `styled::truncate_spans(&line.spans, width, false)` while retaining the line alignment and no-ellipsis behavior. Verify the way the shared slicer sanitizes control characters and preserves styles for a sequence crossing a span boundary.

## Tests and fixtures

### X1. Make the image-color writer fixture independent of ambient color policy

**Low · Reproduced.** `an_image_is_sent_once_before_its_rows_and_again_after_a_rebuild` expects a specific RGB escape. The initial library run and isolated rerun failed with `NO_COLOR=1`; the Kitty image transmission remained but the RGB sequence was absent. The isolated test and full suite passed with `NO_COLOR` unset. [Fixture and assertion](../../src/frontend/writer.rs#L2294)

Run the color-sensitive byte assertion in a fixture with explicit color policy, or use a test-only subprocess with a controlled environment if the underlying ANSI color setting is process-global. Preserve the separate transmission count, ordering, and rebuild checks. Avoid mutating the test runner’s shared environment while tests run concurrently.

### X2. Synchronize MCP fixture waits on the producer’s event

**Low · High confidence.** `FakeMcpHandle::wait_for_cancelled` and `wait_for_calls` spin via `yield_now()` until the deadline. The cancellation wait also clones the entire notification list each time it tests emptiness. Integration tests use the call-count helper as a gate before cancelling real fixture-backed dispatch. [Helpers](../../tests/support/mcp.rs#L164) · [Producer](../../tests/support/mcp.rs#L294) · [Consumer](../../tests/nested_tools.rs#L971)

Notify after updating the call or cancellation state, then wait with a deadline and an atomic subscribe/recheck pattern or a `watch` count. Preserve a timeout as a deadlock guard and keep assertions on the actual event. This adds two notification paths while removing polling loops and transient clones.

### X3. Give loopback provider fixtures a bounded shutdown

**Low · High confidence.** `FixtureProvider::start` starts a detached thread over `listener.incoming()`, then spawns a detached worker per connection. The setup explicitly serves until the test process exits. `loopback::Endpoint::start` repeats this detached-listener pattern and can also retain a gated worker. Repeated fixtures keep sockets and threads after requests return; a few callers intentionally drop a temporary handle and depend on the detached lifetime. [Fixture lifetime](../../tests/support/fixture_provider.rs#L77) · [Second listener](../../tests/support/loopback.rs#L24) · [Session fixtures](../../tests/session_launch.rs#L128) · [Terminal fixtures](../../tests/program_terminal.rs#L17) · [Early handle drops](../../tests/plugin_sessions.rs#L54) · [Nested child launch](../../tests/plugin_sessions.rs#L638) · [JSON child launch](../../tests/json_session.rs#L471)

Keep a shutdown handle in the fixture owner and wake the listener at teardown. Change temporary-handle callers to retain that owner for the lifetime of their child program. Track outstanding requests or isolate them so teardown cannot wait forever on a deliberately held response. The current test process boundary does release the resources, so the benefit is fixture isolation and bounded usage within a suite rather than production behavior.

### X4. Borrow the tool redraw benchmark fixture

**Low · High confidence.** `cost_of_a_redraw` leaks a formatted output string once per look. The helper `draw` already accepts borrowed `&str` fields, and the calls vector is scoped to that iteration. The fixture is an ignored benchmark and the allocation is outside its timed inner loop. [Draw signature](../../tests/tool_row_bench.rs#L38) · [Fixture construction](../../tests/tool_row_bench.rs#L89)

Keep the output as a local `String` and store `output.as_str()` in each call tuple. The data stays alive for the same draws and is freed at the end of the look iteration. Timed work and output shape stay the same.

### X5. Keep fixture paths out of unescaped command and script strings

**Low · Reproduced for the editor fixture.** `Fixture::editor` inserts the temporary directory into a shell assignment and the editor path into a command line, both between literal single quotes. With an apostrophe in `TMPDIR`, the existing round-trip test kept the original draft where it expected an edit. The same test passed with a plain temporary root. The loopback child fixture uses the same string construction for shell arguments, and three tool-row fixtures interpolate an absolute path into a Lua literal. Those related cases were inspected statically. [Editor fixture](../../tests/external_editor.rs#L61) · [Editor command parser](../../src/frontend/external_editor.rs#L91) · [Round-trip assertion](../../tests/external_editor.rs#L326) · [Loopback command](../../tests/support/loopback.rs#L114) · [Lua paths](../../tests/running_tool_rows.rs#L375) · [Resumed session](../../tests/running_tool_rows.rs#L551) · [Notice fixture](../../tests/running_tool_rows.rs#L586)

Let the editor script derive its directory from its invocation path and escape the editor executable as one argument under the existing parser rules. Pass child configuration paths as argument or environment data where possible, and use relative fixture paths or the Lua fixture builder for plugin files. Preserve the editor test’s coverage of a spaced executable name. Sharing an escaping helper only works where the parser and quoting rules are the same.

## Closed vocabularies and duplicated names

**Review question.** When a maintainer adds one valid case, which other files must they remember to edit? Follow each name from input through storage, dispatch, formatting, help and tests. Parse fixed choices once, keep the typed value and derive the spellings other consumers need. Keep user names open. A simple exhaustive method often suffices. A declaration table earns its place when several consumers need the same complete list.

The targeted follow-up adds 11 findings. V1 tracks work already proposed upstream. V2–V11 are independent of that patch. Existing findings G2, P2, A1 and F6 already cover plugin actions, effort routes, completion verdicts and phase labels. They retain their original IDs.

### V1. Derive semantic token coverage from the accepted set

**Medium · High confidence · Resolved by [PR #168](https://github.com/Prometheus1400/Mote/pull/168) at `02f7666`.** The [validator](../../src/frontend/ui.rs#L79) accepts 42 names. The [theme list](../../src/frontend/theme.rs#L759) used by the [bundled-theme test](../../tests/themes.rs#L138) contains 38. The omission is in coverage. It does not establish that any theme lacks a color.

I compared both sets against [the proposed declaration](https://github.com/Prometheus1400/Mote/blob/3a88b55a9874bde946d52087ac4198293097b6fd/src/frontend/styled.rs#L21). It contains all 42 names exactly once, including `message.userBackground`, `tool.pendingBackground`, `tool.successBackground` and `tool.errorBackground`. The patch replaces validation followed by `String` storage with `SemanticToken` and iterates `SemanticToken::ALL`. The macro adds indirection but derives constants, parsing and enumeration together. Keep general span and palette `Token` values open to custom themes. The [execution plan](rust-audit-implementation-plan.md#4-express-valid-states-and-keep-long-sessions-responsive) records merged verification and a separate color fixture issue.

### V2. Carry notice severity from Lua to the terminal

**Medium · High confidence.** [Lua validation](../../src/extensions/host/ui.rs#L714) checks three names, then [PendingNotice.level](../../src/extensions/host.rs#L1309) stores a string. [Loaded::notice](../../src/extensions/host.rs#L788) can skip validation entirely. [notice_level](../../src/frontend/ui.rs#L772) silently maps other spellings to info. The [hook](../../src/frontend/ui.rs#L796) and [save path](../../src/frontend/core.rs#L1329) spell the levels again.

Move the existing [NoticeLevel](../../src/frontend/core.rs#L444) to a shared boundary. Replace `notify(text, level: String, persist)` with `notify(text, level: NoticeLevel, persist)`. Parse once, use typed native warnings and provide one wire spelling per level. Keep [replay fallback](../../src/frontend/core/reflow.rs#L1279) explicit for malformed external data. This touches native callers but removes the internal fallback. Test invalid Lua levels, the rate-limit warning and all three levels through save, replay and hook delivery.

### V3. Keep tool display hints distinct from arbitrary tool names

**Medium · High confidence.** The host [validates five display kinds](../../src/extensions/host.rs#L1729) but stores [Option<String>](../../src/extensions/host.rs#L1652). The frontend [checks a second list](../../src/frontend/tool_presentation.rs#L126) when [applying a hint](../../src/frontend/tool_presentation.rs#L440). Adding a hint to the host alone would let the frontend silently ignore it.

Use `Option<DisplayKind>` with the five legal cases and an exhaustive conversion into [ToolKind](../../src/frontend/tool_presentation.rs#L88). The narrower type is justified because MCP and generic calls are valid inferred categories but invalid hints. Keep [native role existence](../../src/extensions/host.rs#L3111) independent of display policy, even where the names coincide. Test every hint, incomplete arguments, arbitrary plugin names and qualified MCP calls.

### V4. Distinguish fixed UI hooks from named tool details

**Low · High confidence.** [UI_SURFACES](../../src/extensions/host.rs#L1278) generates [13 Lua registrations](../../src/extensions/host/ui.rs#L368). [PendingUi](../../src/extensions/host.rs#L1623) stores strings, [lookup](../../src/extensions/host.rs#L648) compares two literal names for precedence and [the frontend](../../src/frontend/loop.rs#L483) repeats names at call sites. A misspelled lookup looks like an absent hook.

Prefer `ui_component(UiSurface::Markdown)` and iterate the same surface definitions at registration. Preserve [per-tool keys](../../src/extensions/host.rs#L1740) as a separate open case such as `ToolDetail(String)`. Avoid allocating a fresh tool name per lookup. Test hook installation, precedence between tools and tool groups, look replacement and custom tool details.

### V5. Give footer field names one mapping

**Low · High confidence.** [StatusField::as_str](../../src/frontend/ui.rs#L228) and [parse](../../src/frontend/ui.rs#L245) spell each of 12 names separately. A field can be printable but unavailable to [status configuration](../../src/frontend/ui.rs#L404). PR #168 changes token types, leaving field names separate.

Keep the enum. Replace the reverse literal match with lookup over a single list of fields using their canonical spellings. A linear scan of 12 entries is a small configuration-time cost. Verify unique names, round trips, unknown-field diagnostics and both string and object forms. Keep default layout order independent of the full field list.

### V6. Make file edits an explicit dispatch choice

**Low · High confidence.** [NativeTools::definitions](../../src/tools/files.rs#L232) advertises four names. [dispatch](../../src/tools/files.rs#L93) selects a schema, rejects shell, then [uses the catch-all for edit](../../src/tools/files.rs#L112). Unknown names fail today. Adding a new accepted schema without updating the second match could send it to the edit path.

Parse the native subset once. Let a small native operation type own its name and schema, and replace `_ => self.edit(...)` with an explicit edit arm. Preserve [asynchronous shell execution](../../src/tools/files.rs#L273), definition order and the open outer registry. Check schema and handler agreement for every listed operation and prove unknown names cannot mutate a fixture. Avoid a generic handler framework.

### V7. Reuse tool status and scope spellings

**Low · High confidence.** The same five [Status](../../src/contracts.rs#L511) names appear in [traces](../../src/tools.rs#L150), [Code Mode](../../src/tools/codemode.rs#L702), [listener events](../../src/headless.rs#L2270) and [token estimation](../../src/contracts.rs#L2474). Dispatch [traces](../../src/tools.rs#L177), [Lua filters](../../src/tools.rs#L621) and [listing](../../src/tools.rs#L810) also re-create scope names from a boolean.

Use exhaustive `Status::as_str()` and `ToolScope::as_str()` for borrowed labels. Serialize the enum directly where the existing Serde shape matches. Compare each label against serialized output and exercise nested calls. Preserve the [child summary](../../src/contracts.rs#L616), which deliberately reports a narrower set of outcomes.

### V8. Separate built-in connection identity from input aliases

**Low · High confidence.** [CLI parsing](../../src/main.rs#L58), [login help](../../src/launcher/runtime.rs#L617), [normalization and membership](../../src/launcher/runtime.rs#L1640) and [endpoint configuration](../../src/providers/endpoints.rs#L47) independently describe four built-ins. Their accepted inputs differ on purpose.

Replace repeated membership arrays with a shared `BuiltinConnection` and methods for canonical ID and preferred CLI spelling. Give login its own alias parser. Preserve configured names, [endpoint syntax and reserved names](../../src/providers/endpoints.rs#L412) including `offline`, and [built-in size overrides](../../src/providers/endpoints.rs#L569). A shared parser for all inputs could accidentally broaden the CLI. Check each spelling against each boundary, including underscore aliases and custom endpoints.

### V9. Select a typed protocol during Go model discovery

**Low · High confidence.** [GoModelSpec::from_discovery](../../src/providers/opencode_go.rs#L269) selects a string from an ordered allowlist. [The second match](../../src/providers/opencode_go.rs#L288) treats every other selected key as Messages. Today the list guards that fallback. Extending only the list would silently choose the wrong protocol.

Use ordered [GoProtocol](../../src/providers/opencode_go.rs#L206) values with their API keys and retain the selected variant. Keep the recommended API preference, fallback order and chat-only reasoning-field check. Test unknown recommendations, unsupported-only responses and each valid protocol. Keep configured endpoint semantics separate.

### V10. Derive MCP command completion and usage from actions

**Low · High confidence.** [Command help and completions](../../src/commands.rs#L504), [argument parsing](../../src/tools/mcp/hub.rs#L497) and [usage beside Action](../../src/tools/mcp/hub.rs#L680) repeat six spellings. A new verb can be accepted and still absent from completion.

Let `Action` own an ordered name mapping. Use it for parsing, completions and the shared usage fragment. Keep the [login URL form](../../src/tools/mcp/hub.rs#L484) and [state-dependent picker](../../src/frontend/core/mcp.rs#L176) separate. Check completion order, each accepted verb and existing error text. Avoid coupling translated picker labels to command syntax.

### V11. Classify provider commands once before dispatch

**Low · High confidence.** [is_provider_command](../../src/frontend/core.rs#L4774), the [unregistered fallback](../../src/frontend/core.rs#L3824) and [submit_provider_command](../../src/frontend/core.rs#L3157) each know five names. The final wildcard redraws the screen if a recognized name has no handler.

Use `ProviderCommand::parse(name)` with [existing command constants](../../src/commands.rs#L204), then pass a typed value to the handler. Keep [registered command precedence](../../src/frontend/core.rs#L3776) and the main-session restriction intact. The extra type earns its place only if it eliminates both lists and the wildcard. Test each built-in, empty model arguments, an identically named plugin override and an unknown command.

**Counterexample.** The [Lua view annotation](../../types/mote.lua#L667) suggests three areas, but [registration](../../src/extensions/host/ui.rs#L92) defaults to `main`, a [host test](../../src/extensions/host.rs#L10815) preserves `sidebar`, and [Place::of](../../src/frontend/views.rs#L320) maps other names above the composer. [Reordering](../../src/frontend/views.rs#L1848) still distinguishes exact names. Preserve the raw name and derive placement. Rejecting other areas would change the contract.

## Module structure and size

The [size inventory](rust-audit-coverage.md#structural-screening) covers all 282 files. Of 140 files under `src/`, **30 exceed 1,000 lines, 16 exceed 1,500 and eight exceed 2,500** after excluding directly marked test items. There are 23 free functions or impl methods of at least 200 lines in the source scan. A file cap alone would miss five of them. These are review prompts. A small file can still own too many decisions.

Luna reviewers examined the host, frontend, session, providers, tools, startup and test organization in two waves. I checked the proposed boundaries against definitions, callers and tests. These 14 recommendations are separate from the 64 idiomatic findings. Priority reflects maintenance value. Checks below are proposed for future changes. No behavior change is part of these moves.

### M1. Separate Lua lookup from plugin selection

**High priority · High confidence.** [Module lookup](../../src/extensions/host.rs#L3908) resolves relative names against either embedded assets or caller paths. [Spec expansion](../../src/extensions/host.rs#L4136) merges options and imports before [dependency ordering](../../src/extensions/host.rs#L4678). A change to a cache key currently shares a file with dependency policy and VM setup.

Move lookup, the searcher and the relative cache into private `host/loader.rs`. Move `Spec`, import expansion and ordering into `host/spec.rs` separately. Keep [load_inner](../../src/extensions/host.rs#L5281) in charge of sequencing. Expose resolved specs to the parent without exposing the dependency walk. Preserve caller-relative cache identity, including tail calls. Test [nested paths](../../src/extensions/host.rs#L7093), [package caching](../../src/extensions/host.rs#L7159) and [missing dependencies](../../src/extensions/host.rs#L6588).

### M2. Keep one registration transaction and narrow the process API

**High priority · Medium confidence.** [Shared](../../src/extensions/host.rs#L1815) has 59 fields. [PluginCtx](../../src/extensions/host.rs#L2517) captures a look, stages registrations and publishes them through [apply_pending](../../src/extensions/host.rs#L2002). Splitting those by UI surface would scatter rollback. Process lifetime has a different boundary. [spawn_process](../../src/extensions/host.rs#L2898) creates the registration, [process_listener](../../src/extensions/host.rs#L3752) removes it on exit, [VM dispatch](../../src/extensions/host.rs#L4893) looks up callbacks, [shutdown](../../src/extensions/host.rs#L826) drains processes and [ProcessHandle](../../src/extensions/host.rs#L3839) exposes controls.

Give a private process registry responsibility for insertion, lookup and removal. Keep weak ownership, generation checks and callback delivery order intact. Avoid an extra lock or a reference cycle. If the child would still require arbitrary access to Shared, move only the listener and handle first. Test exit without an exit callback, VM retirement during delivery and [failed look setup](../../src/extensions/host.rs#L6229).

### M3. Make Lua installation order easy to read

**Medium priority · High confidence.** [make_mote_table](../../src/extensions/host.rs#L3274) spans 472 lines. Delegating to [ui::install](../../src/extensions/host/ui.rs#L23) currently leads to another 777 lines. That installer mixes owner-sensitive registration with [text and span operations](../../src/extensions/host/ui.rs#L399), diff formatting and [notifications](../../src/extensions/host/ui.rs#L704).

Start with a private text installer taking Lua and the target table. Keep owner-dependent closures in their existing scope. Group remaining bindings beside existing installers and retain one ordered list of calls. Each helper adds navigation, so keep related bindings together. Check public Lua examples, callback errors and installation order. The smaller store and tool installers each cover a single capability and can stay together.

### M4. Give notices and completions explicit owners inside TerminalCore

**High priority · High confidence.** [TerminalCore](../../src/frontend/core.rs#L566) has 103 fields. [Trimming](../../src/frontend/core.rs#L1033) combines undrawn IDs with the persistence queue. [Recording and acknowledgement](../../src/frontend/core.rs#L1293) change both, and [attachment](../../src/frontend/core.rs#L1912) filters notices and recalculates retained bytes. Move those operations and counters together into a private notice history. Supply the session and boundary explicitly. Keep terminal effects in the core. A passive bag of fields would leave the accounting scattered.

Separately, the same two completion resets occur at [1616](../../src/frontend/core.rs#L1616), [1704](../../src/frontend/core.rs#L1704), [1891](../../src/frontend/core.rs#L1891) and [2995](../../src/frontend/core.rs#L2995). Start with one reset operation shared with [completion handling](../../src/frontend/core.rs#L4189). Check which states can coexist before choosing an enum. Test [notice bursts](../../src/frontend/core.rs#L4905), failed saves, session switches and late completion replies after draft edits.

### M5. Keep terminal scheduling visible and extract bounded work

**High priority · High confidence.** [run_terminal_with_editor](../../src/frontend/loop.rs#L796) spans 1,617 lines. [Attachment](../../src/frontend/loop.rs#L1154), [theme effects](../../src/frontend/loop.rs#L1384) and [event selection](../../src/frontend/loop.rs#L1931) are interleaved in one function. Start with [callback and style validation](../../src/frontend/loop.rs#L421) in a private helper module. Then group preview, cancel and confirm around the same theme state, returning effects to the loop. Stop if a helper needs most loop locals.

Keep selection, editor suspension, EOF drain and cleanup in the outer loop. Keep attachment, live preview and printed-position reconciliation coordinated in the core. [Reflow](../../src/frontend/core/reflow.rs#L339) already has a focused owner. Check theme rollback, cancelled reflow, resize, EOF and [live records arriving during paging](../../src/frontend/core.rs#L5068). Finished output must print once.

### M6. Share geometry between composer editing and rendering

**Medium priority · High confidence.** [Layout](../../src/frontend/composer.rs#L2455) maps cursor offsets to rows and back. [styled_frame](../../src/frontend/composer.rs#L2816) spends 456 lines combining viewport, painting and menus. Move layout and viewport calculations together into a private composer child used by both editor navigation and painting. Let the frame builder borrow editor state. Leave undo, draft mutation and input routing in Composer.

A second wrapping implementation would make vertical navigation disagree with the caret. Keep [styled text primitives](../../src/frontend/styled.rs#L746) shared. Test wide glyphs, multiline drafts, clipping and menu placement in [composer appearance](../../tests/composer_appearance.rs).

### M7. Isolate diff calculation and capture output

**Medium priority · High confidence.** [line_diff](../../src/frontend/tool_presentation.rs#L1065) and [myers_ops](../../src/frontend/tool_presentation.rs#L1174) compute an edit script in the same module as [record pairing](../../src/frontend/tool_presentation.rs#L755) and [page rendering](../../src/frontend/tool_presentation.rs#L2812). Move the algorithm and diff types to a child and retain existing public paths. Keep clipping and style policy with rendering. Check repeated lines, empty edits and bounded diff windows.

Independently, [CaptureSink](../../src/frontend/writer.rs#L194) implements the same [output contract](../../src/frontend/writer.rs#L91) as the [terminal sink](../../src/frontend/writer.rs#L793). Move capture and trace behavior together if editing this area. Preserve its public availability and shared trait defaults. Keep terminal diff logic and imported attribution intact. Compare captured commit/live traces before and after.

### M8. Separate view interpretation from focus and status policy

**Medium priority · High confidence.** [ToolGroupTracker](../../src/frontend/views.rs#L794) tracks open groups. [interpret](../../src/frontend/views.rs#L1339) and [lay_out](../../src/frontend/views.rs#L1635) translate trees into rows and targets. [ViewManager::update](../../src/frontend/views.rs#L2007) then adds gaps and adjusts pointer rows. Move tree interpretation and layout together into a private child returning rows and targets in one coordinate system. Keep the final offset, cache, focus and action routing in the manager. Extract the tracker separately only if its API stays narrow.

Similarly, [status parsing](../../src/frontend/ui.rs#L404) through [footer clipping](../../src/frontend/ui.rs#L650) can operate independently of [UiBridge](../../src/frontend/ui.rs#L855). Preserve existing exports. Test cache hits and misses with a leading gap in [view layout](../../tests/view_layout.rs), plus focus repair and narrow status rendering. Moving the offset twice would break pointer hits without changing the display.

### M9. Separate client adapters from lifecycle decisions

**Medium priority · High confidence.** [PersistentHeadless’s SessionPort implementation](../../src/headless.rs#L3850) adapts attachments, futures and MCP replies in the file that also owns [VM retirement](../../src/headless.rs#L1298), [session switching](../../src/headless.rs#L1688) and [guarded route publication](../../src/headless.rs#L3221). Move the trait implementation to `headless/port.rs` first. Keep the guard, rollback and publication sequence under one owner. The move improves navigation without needing another state object.

Other independent cuts are [help controls and report synthesis](../../src/commands.rs#L529) before [builtin handlers](../../src/commands.rs#L938), [CLI parsing](../../src/main.rs#L232) before startup, and [auth single-flight coordination](../../src/launcher/runtime.rs#L83) with its epoch cancellation. Preserve public imports, signal ownership and serialized updates. Leave the [remote pump and outbox](../../src/remote.rs#L178) together through R1 and R3. Test failed route changes, switching during a turn, help focus and JSON shutdown.

### M10. Separate history reads from inbox ordering

**High priority · High confidence.** [InboxState](../../src/session.rs#L1305) has 42 fields. [inbox_task](../../src/session.rs#L2395) spends 642 lines receiving commands and reports. It synchronizes save failures before dispatch and drains reports after command closure. Moving each command to its own worker would undermine that order.

Move [AcceptedHistory and BoundView](../../src/session.rs#L1088) into a private history child with operations for capturing a bound and reading it. Keep acceptance, acknowledgements and held replies in the inbox. Move [writer_task](../../src/session.rs#L3076) separately only if the report protocol remains clear. Extract synchronous command handlers without moving the select loop. Check old views after new appends, held saves, final save failure on shutdown and S6. Keep [run_inner](../../src/agent_loop.rs#L497) in step order through the cancellation review.

### M11. Give storage mechanics and wire representations a private home

**Medium priority · High confidence.** [FileByteStore](../../src/store.rs#L725) owns file handles, counters and [append locking](../../src/store.rs#L638). The [Lua backend](../../src/store.rs#L248) validates history and calls the extension. Move filesystem machinery to `store/file.rs` behind [ByteStore](../../src/contracts.rs#L2782). Keep fork validation with backend policy and preserve the public store paths. Test reopen, concurrent append and rejected fork cuts.

In [contracts.rs](../../src/contracts.rs#L1093), the data representations and conversions through ItemData are distinct from [live cancellation](../../src/contracts.rs#L1509) and [view contracts](../../src/contracts.rs#L2829). Start with one private data module and explicit re-exports. Keep domain types single-sourced. If the split needs broad internal visibility, defer it. Verify serialized fixtures and downstream imports before considering another partition.

### M12. Shorten provider completion validation within its adapter

**Medium priority · High confidence.** [OpenAiSession::on_completed](../../src/providers/openai.rs#L1158) spans 389 lines. It chooses authoritative output, [collects items](../../src/providers/openai.rs#L1234), [cross-checks fragments](../../src/providers/openai.rs#L1395) and [validates completed calls](../../src/providers/openai.rs#L1477). Extract the latter checks as private functions taking borrowed fragments and completed calls. Keep error ordering, the empty-output fallback and final state change visible in the caller. Avoid cloning the JSON to satisfy a new signature.

Keep [Anthropic translation](../../src/providers/shared_crate.rs#L762) and [error classification](../../src/providers/shared_crate.rs#L1375) provider-specific. Sharing validators across wire formats would obscure different completion rules. Check malformed envelopes, mismatched fragments, duplicate IDs, replay provenance and early EOF.

### M13. Keep one dispatch path and isolate Code Mode bindings

**Medium priority · Medium confidence.** [run_on_blocking_thread](../../src/tools/codemode.rs#L423) combines JS setup and promise settlement with [cancellation and child cleanup](../../src/tools/codemode.rs#L572). Extract catalog and binding installation within the same JS context lifetime. Keep resolver removal, cancellation and child joins together. Avoid extra reference counting or extending the life of JS handles. Address T1 and T5 before moving those lines. Test a failed child, cancellation and discarded script results.

Keep [dispatch_checked](../../src/tools.rs#L1015) shared across tool sources. Preserve the separation between [MCP approval and publication](../../src/tools/mcp/hub.rs#L146) and [client connection ownership](../../src/tools/mcp.rs#L362). Duplicating checks per transport would make cancellation harder to verify.

### M14. Organize tests by behavior without losing discovery

**Medium priority · High confidence.** The trailing test sections occupy 5,947 lines in [host.rs](../../src/extensions/host.rs#L5547) and 3,042 in [core.rs](../../src/frontend/core.rs#L4801). Move topical groups beneath each module’s test namespace. Start with loading, looks and timers in the host, then notices, paging and completion in the core. This improves navigation but leaves runtime coupling unchanged.

[Agent loop tests](../../src/agent_loop.rs#L1395) import controlled-store helpers from [session tests](../../src/session.rs#L3196). Preserve that path or move shared fixtures deliberately in the same change. [Launcher tests](../../src/launcher/tests.rs#L1) intentionally avoid duplicate execution. Keep that arrangement. In [extensions_storage.rs](../../tests/extensions_storage.rs#L917), isolate custom-store fixtures and their save-failure cases from [tool and callback scenarios](../../tests/extensions_storage.rs#L1763). Register any new top-level integration file in exactly one suite. Compare test lists per binary before and after, accounting for intentional module renames, and run the affected suites.

In terminal geometry, [replay](../../tests/terminal_geometry.rs#L1048) and [cell updates](../../tests/terminal_geometry.rs#L1749) could share one emulated sink fixture across two topic modules. Retain the [suite discovery check](../../tests/suite_layout.rs#L51). The [build script](../../build.rs#L10) and [standalone experiments](../../experiments/README.md) already have clear boundaries.

### Prevention and sequencing

1. Start with independent mechanical moves in M1, M6, M8 and M11. Keep behavior fixes in separate changes. Update audit references if moving code before resolving related findings.
2. For state changes such as M2, M4 and M10, pin the guarantee with a regression test first. Write down who owns each transition and which fields can become private. Reject a split that requires pervasive visibility increases or adds a lock solely to move code.
3. In a future change to [Rust guidance](../../src/AGENTS.md), ask reviewers of growing modules to identify one responsibility, one owner and the tests protecting it. Use existing [frontend guidance](../../src/frontend/AGENTS.md) for terminal-specific rules. Keep public paths stable and prefer private children with domain names.
4. Start CI reporting in advisory mode. Show changed files crossing 1,000 implementation lines, growth above 1,500 and new functions over 200 lines. Above 2,500, ask for a concrete split or a cohesion rationale. Report tests separately. Compare against the target branch with the same parser. A file move alone should earn no credit.
5. Adopt the [Clippy profile](#clippy-policy) in stages. Keep rules that change future design decisions even when the initial cleanup is large. Remove rules whose usual fix merely disguises the same behavior.

### Clippy policy

**Recommendation.** Enable 23 named rules in stages, including two currently disabled in [Cargo.toml](../../Cargo.toml#L55). Deny the two exception rules locally and warn on the rest. [CI](../../.github/workflows/rust.yml#L102) already turns warnings into failures. Introduce each rule with its reviewed cleanup. Use a narrow `#[expect(clippy::…, reason = "…")]` for an intentional exception when it fires reliably. For configuration-dependent code, gate the expectation with the matching `cfg_attr` condition. Keep the existing allowances for test module reuse and assignment after defaults.

The trial measured **476 lint and line pairs on 388 distinct source lines**. These are review locations, not a defect count. Some changes resolve several diagnostics. A rule with zero hits provides inexpensive protection for future changes.

| Stage | Rules and all-target location counts | What reviewers should insist on |
| --- | --- | --- |
| 1. Clean baseline | `dbg_macro` 0, `todo` 0, `unimplemented` 0, `unused_result_ok` 0, `fallible_impl_from` 0, `debug_assert_with_mut_call` 0, `path_buf_push_overwrite` 0 | Catch debugging leftovers, fallible conversions, work that disappears in release builds, discarded results and surprising path replacement. A deliberate best-effort result still needs judgment. |
| 2. Safety and exceptions | `undocumented_unsafe_blocks` 13, `allow_attributes` 81, `allow_attributes_without_reason` 84, `significant_drop_in_scrutinee` 17 | State the actual safety or exception rationale. Check the precise lock lifetime before moving a guard. |
| 3. Meaningful types | `type_complexity` 24, `too_many_arguments` 23, `option_option` 8, `match_wildcard_for_single_variants` 8 | Prefer named fields, explicit domain cases and exhaustive transitions. Keep a clear signature when parameters are independent. |
| 4. Ownership | `redundant_clone` 53, `needless_pass_by_ref_mut` 12, `ref_option` 9, `needless_pass_by_value` 88 | Check the caller too. Consume values destined for storage, borrow read-only inputs and retain ownership required by spawned work or callbacks. |
| 5. Return types and async | `unused_async` 4, `unnecessary_wraps` 9, `large_futures` 1 | Check cancellation, error shape and the size of the enclosing future. Keep uniform trait or callback contracts when they serve callers. |
| 6. Function growth | `too_many_lines` 42 | Extract a responsibility with a narrow interface. Keep ordered state machines readable and document justified exceptions. |

#### Exception policy

Proposed Cargo settings after the existing exceptions are reviewed

```toml
[lints.clippy]
allow_attributes = "deny"
allow_attributes_without_reason = "deny"
```

The first rule flagged 81 outer allowances, all on lines already flagged by the second rule. The second also covers reasonless `#[expect]` and inner attributes such as [this test module allowance](../../tests/nested_tools.rs#L13). Remove stale suppressions first. For a genuine exception, constrain it to the item and explain why following the lint would be worse. For example, on [OwnerCommand](../../src/runtime.rs#L185):

```rust
#[expect(clippy::large_enum_variant, reason = "Boxing Invoke would allocate for nearly every command")]
```

A local Clippy probe confirmed that a stale expectation triggers `unfulfilled_lint_expectations`, which CI treats as an error under `-D warnings`. These rules still permit a reasoned inner `#![allow(...)]` and a local override of the policy itself. Review changes to lint settings, broad allowances and exceptions to these two rules explicitly. Reserve `forbid` for individual rules where no local exception is acceptable.

**Proposed rule for the repository [AGENTS.md](../../AGENTS.md)**

> Never suppress a lint or weaken a lint setting solely to make CI pass. Fix the underlying issue first. If following the lint would make the code worse, use `#[expect(..., reason = "...")]` on the smallest applicable item and explain the concrete tradeoff. When an expectation becomes unfulfilled, remove it and rerun Clippy. Do not replace it with `#[allow]` to silence the warning.

**Two settings for the proposed Clippy configuration**

```toml
too-many-lines-threshold = 180
future-size-threshold = 32768
```

The default function limit reported 148 locations. At 180 it reported 42, including the terminal loop, session inbox and agent step. Clippy counted 1,459 lines in [the terminal loop](../../src/frontend/loop.rs#L796) versus 1,617 physical lines in the structural scan. Use the physical inventory for files and Clippy for functions. Raising the argument limit to nine reduced 23 locations to four and missed the shared spec traversal below. Keep the default of seven.

The default future limit reported 163 locations, only six in the separate library and binary run. Those six were on the [terminal startup](../../src/terminal.rs#L56) and [main](../../src/main.rs#L1576) call paths, spanning 29,520–31,528 bytes. At 32 KiB only [one reflow test](../../tests/reflow_scheduler.rs#L890) remained. This is a growth signal. Investigate the largest live locals and where a future is stored before adding allocation. These sizes do not establish stack overflow or runtime cost.

#### Evidence behind the noisy rules

- **Type complexity.** [UI option parsing](../../src/extensions/host/ui.rs#L165) returns a five-element tuple. Registration adds the action name and callback to [PendingRegs.actions](../../src/extensions/host.rs#L1150), then [publication](../../src/extensions/host.rs#L2156) relies on seven positions. Replace `(name, view_id, scope, shortcut, priority, when, value)` with `PendingAction { name, options, callback }` and named option fields. A type alias alone keeps the ordering hazard.
- **Argument count.** [process_spec_value](../../src/extensions/host.rs#L4303), [process_spec_entry](../../src/extensions/host.rs#L4393) and [process_import](../../src/extensions/host.rs#L4739) each take nine arguments. During M1, move the traversal’s stable dependencies, visited set and output into one resolver. Calls become `resolver.process_import(import, base_dir, depth)`. Keep directory and depth per recursion level.
- **Nested options.** [load](../../src/extensions/host.rs#L5079) passes `None` for the process home. [load_with_home](../../src/extensions/host.rs#L5087) passes `Some(None)` to disable home lookup and `Some(Some(path))` for a fixture. Use `HomeSource::Environment` and `HomeSource::Explicit(Option<PathBuf>)` internally. Preserve the no-home case in both [API installations](../../src/extensions/host.rs#L3670). Flattening would accidentally consult the real home.
- **Ownership.** [apply_completion](../../src/frontend/core.rs#L4288) takes a vector by value, clones it into the completion state, then clones its first string. After the existing empty check and notice, call `self.replace_token(token_start, &candidates[0])` and then move `candidates` into the state. [replace_token](../../src/frontend/core.rs#L4323) only edits the composer. Borrowing a slice at the outer API would retain the full copy.
- **Guard lifetime.** [waiting](../../src/extensions/host/queue.rs#L22) matches directly on a cloned value from a mutex. The temporary guard can live through the successful branch while it queries the session. Bind the clone to a local before matching, as [change](../../src/extensions/host/queue.rs#L30) already does. This shortens lock scope. No deadlock was reproduced.
- **Exceptions.** [OwnerCommand](../../src/runtime.rs#L185) already explains why boxing the common variant adds work. Preserve that explanation in the attribute. [UTF-8 decoding](../../src/tools/shell.rs#L999) already documents the valid prefix inside the block. Put the proof immediately above the unsafe expression. These findings concern reviewability, not demonstrated unsoundness.

#### Rules to run selectively

| Rule | All targets | Decision |
| --- | ---: | --- |
| `let_underscore_must_use` | 295 | Enforce first on remote output and Lua export assembly. It finds [discarded writer and pump results](../../src/remote.rs#L466) and a [discarded Lua table write](../../src/extensions/host/extensions.rs#L82). Of 176 library and binary locations, 68 have `.send(` on the flagged line. Review deliberate receiver shutdown separately. Do not rewrite every discard as `drop(result)`. |
| `wildcard_enum_match_arm` | 369 | Use on functions deciding state transitions, such as [begin_turn_with](../../src/session.rs#L1782). An explicit list adds little to [pass-through conversion](../../src/call_arguments.rs#L159). Neither wildcard lint flagged [the nested completion verdict](../../src/agent_loop.rs#L798). Require explicit matches in review for nested decisions. |
| `cast_possible_truncation`, `cast_sign_loss`, `cast_possible_wrap` | 107, 30, 40 | Inspect external sizes, stored positions and platform conversions first. Distinguish [input sizes](../../src/frontend/composer.rs#L2246) from [row indices already bounded by height](../../src/frontend/writer.rs#L1179). Preserve rejection versus saturation semantics. |
| `struct_excessive_bools`, `cognitive_complexity` | 13, 23 | Use for structural reviews. [ActionState](../../src/contracts.rs#L2942) has independent facts. Grouping them into one enum would lose valid combinations. Complexity highlights orchestration too. |
| `significant_drop_tightening`, `map_err_ignore`, `unwrap_in_result` | 415, 96, 71 | Audit lock scopes and lost causes by subsystem. Dropping a guard early can change an atomic operation. Of 37 library and binary unwrap locations, 25 include a mutex lock and unwrap on the flagged line. Decide poisoning policy independently. |

**Leave off globally.** `needless_collect` has only four locations, but [plugin workers](../../src/plugins.rs#L950) deliberately spawn the batch before joining it. A lazy spawn-and-join chain would serialize that work. `clone_on_ref_ptr` has 748 locations and changes spelling without reducing reference counts. `use_self` has 1,256 locations and offers little protection against the failures in this audit. Keep all three lint groups opt-in by individual rule.

#### Measurement

Clippy 0.1.97 on the audit snapshot, offline with the lockfile. The exploratory runs covered pedantic, nursery, the three currently suppressed design/style lints and 27 selected restriction lints. A separate library and binary pass distinguished production paths from test targets. The final trial used the 23 rules above together with a temporary configuration and warning levels. The rule counts were deduplicated by normalized file, primary start line and lint across targets. No Cargo or CI settings changed. To repeat the candidate run with the two settings in a temporary directory, run the following in Bash.

```bash
config_dir=$(mktemp -d)
cat > "$config_dir/clippy.toml" <<'TOML'
too-many-lines-threshold = 180
future-size-threshold = 32768
TOML
rules=(
  allow_attributes allow_attributes_without_reason undocumented_unsafe_blocks dbg_macro
  todo unimplemented unused_result_ok
  fallible_impl_from debug_assert_with_mut_call path_buf_push_overwrite
  significant_drop_in_scrutinee match_wildcard_for_single_variants option_option
  type_complexity too_many_arguments unused_async
  redundant_clone needless_pass_by_ref_mut ref_option
  unnecessary_wraps large_futures too_many_lines
  needless_pass_by_value
)
flags=()
for rule in "${rules[@]}"; do flags+=(-W "clippy::$rule"); done
CLIPPY_CONF_DIR="$config_dir" cargo clippy --locked --offline --all-targets \
  --features bench --message-format=json -- "${flags[@]}"
```

## Verification

Baseline checks ran on macOS arm64 with Rust `1.97.0-nightly`. All reported tests used the pinned source snapshot.

- `cargo clippy --locked --offline --all-targets --features bench -- -D warnings` passed.
- `cargo test --locked --offline --lib early_eof` passed both tests.
- `cargo test --locked --offline --lib agent_loop::tests::completion_check_and_assistant_hook_see_accepted_reply_position` passed.
- `cargo test --locked --offline --lib late_child_reports_after_parent_save_are_dropped` passed.
- The first library test run, with `NO_COLOR=1` inherited, failed the writer’s image-color assertion. An isolated rerun reproduced it. That test passed with `NO_COLOR` unset.
- `env -u NO_COLOR cargo test --locked --offline --quiet` passed the full suite, with 1,927 passed and seven ignored across the reported targets.
- The editor round-trip integration test passed with a plain temporary root and failed with an apostrophe in `TMPDIR`, even with `NO_COLOR` unset. [Fixture](../../tests/external_editor.rs#L61) · [Assertion](../../tests/external_editor.rs#L326)
- A candidate race in the scripted gate was rejected. `Gate::wait` creates `Notified` before reading the release flag, and Tokio 1.54.2 explicitly guarantees a `notify_waiters()` broadcast reaches a `Notified` future from construction onward. It does not need to have been polled. [Fixture](../../tests/support/scripted.rs#L51) · [Pinned Tokio version](../../Cargo.lock#L3765)
