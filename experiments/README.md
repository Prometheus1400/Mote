# Experiment backlog

Status: Pi reference checks and isolated Rust checks completed, Mote integration prototypes pending · Updated 2026-12-20

Start with [system architecture](../docs/research/system-architecture.md). The candidates below preserve possible validation work; their numbers are identifiers, not an execution order. Select or narrow a prototype when the component design exposes a specific uncertainty. Designing the entire extension API is not a prerequisite for high-level architecture. Create a directory when an experiment starts, with a README covering the hypothesis, exact run commands, environment, results, limitations, and design implications. Keep runnable code and small fixtures beside it; summarize results and link bulky logs rather than committing generated output.

Use [scripts or fixture transports](../docs/decisions/0080-offline-model-tests.md) for every model interaction in unit and integration tests. No test requires or permits real inference.

## 01 Rust-Luau boundary

**Question:** Can the public extension boundary support async streams, cancellation, and reload with predictable ownership?

**Nested Luau calls (proposed).** In a minimal Rust host with mlua, register a reviewer and reader in the same extension. Have the reviewer await the reader. Hold the native read until the trace shows both callbacks have started, then release it. Check that the reader finishes first and the reviewer resumes exactly once. Repeat with a second plugin supplying the reader. Give both plugins a global of the same name and check that each retains its own value.

**Cooperative execution (proposed).** Request a review followed by a direct edit. Start a plugin counter at zero. Have the nested reader increment it before returning. Check that the resumed reviewer sees one, then increments it to two. Verify the direct edit starts only after the review finishes. See [decision 0017](../docs/decisions/0017-cooperative-luau-callbacks.md).

**Module lookup (proposed).** Give two plugins different local modules named `helpers`. Load them in both orders and check which module each plugin receives. Change one helper, reload and check for stale values. The [Neovim example](../docs/research/references/lua-plugin-hosts.md#neovim--one-main-editor-state) explains why private globals alone cannot settle this.

**Cleanup (proposed).** Cancel while the reviewer and reader wait on a fake native stream. Verify that Rust signals the stream and both callbacks receive a [cancellation error](../docs/decisions/0018-rust-owned-cancellation.md). Have the reviewer catch the error and return normally, then repeat with cleanup that throws. In both runs, check that Rust releases the native handles, the next direct edit never starts and a late stream result cannot resume either callback again.

**Failed registration (proposed).** Load a plugin that registers a tool and a listener, then throws. Verify that the error names the plugin, neither registration takes effect and the next plugin loads. Repeat on reload.

**Reload during a turn (proposed).** Request `/reload` while the reviewer waits on a read. Verify that Mote immediately asks the user to retry, the read completes normally and the original reviewer finishes once. Let the turn end and confirm that the VM stays in place until the user [explicitly retries while idle](../docs/decisions/0015-idle-only-reload.md).

**Full reload (proposed).** Load two extensions with private counters and a listener each. Change only one extension and reload at idle. Verify both counters reset, then emit one event and verify each new listener runs once and neither old listener runs. Measure startup and reload cost for the [shared VM](../docs/decisions/0014-shared-luau-runtime.md).

**Code Mode feasibility (proposed).** Test [decision 0013](../docs/decisions/0013-in-process-code-mode.md) with [rquickjs](../docs/research/references/code-mode.md#rust-bindings-for-javascript). Run two reads through JavaScript promises and check that they overlap. Verify that the chosen allocator enforces the memory limit. Cancel during a CPU loop and while waiting on tools. After success, failure and cancellation, start a new runtime in the same process and verify that it cannot see prior globals or extension APIs. Record startup cost, responsiveness and resource cleanup.

Comparing model familiarity with JavaScript and Luau would be a separate research study outside these tests and delivery criteria.

**Evidence to produce:** Reproducible traces showing completion/cancellation and cleanup of old tasks and subscriptions, initialization/reload timing, crossing overhead, and a proposed ownership/error contract. Link conclusions to the [boundary investigation](../docs/research/rust-luau-boundary.md).

## 02 Replaceable services

[Experiment 05](05-session-loop/README.md) covers ordering with scripted reports. The checks below still need an integrated loop and replaceable services.

The [Pi event checks](02-replaceable-services/README.md) cover delayed replies, competing providers, failed listeners and runtime replacement. The [Pi cancellation checks](02-replaceable-services/cancellation.md) compare an abort before and during a write. Mote checks below remain proposed.

**Question:** Can bundled and user implementations replace context policy, tools, and session storage through the same public contracts?

Build a Rust-native fake-model loop with lifecycle and interception hooks. Swap Luau implementations without rebuilding Rust. Start with in-memory and JSONL stores; add SQLite if needed to challenge the contract. Exercise steering/follow-ups, continuation, cancellation, registration conflicts, errors, and reload. Compare headless and terminal-client behavior once the rendering prototype is available.

**MCP tools (proposed).** Have a local test server advertise an issue lookup. Invoke it directly and from Code Mode without a Luau MCP plugin. Verify one server request per allowed call, then install a Luau check blocking the lookup. Verify both paths report the reason and neither sends a lookup request. See [decision 0033](../docs/decisions/0033-native-mcp-client.md).

**Recovery after completion.** With the first persistent backend, exit immediately after normal completion. Reopen the session and check that the edit outcome and final answer are available without repeating the edit. See [decision 0035](../docs/decisions/0035-confirm-save-before-completion.md).

**Queue check.** Hold the fake model mid-turn, queue a follow-up and stop the process before delivery. Reopen the saved session. Verify that earlier saved messages remain and the queued request neither appears nor triggers a new turn. See [decision 0005](../docs/decisions/0005-queued-follow-ups.md).

**Turn control checks (proposed).** Use the [two-edit scenario](../docs/research/turn-control.md) with deterministic pauses.

- Hold the first edit while the second waits. Steer, then release the first edit. Verify both tools run once and the next model request includes both results followed by the correction exactly once. Repeat with parallel tools and preserve their actual outcomes. See [decision 0006](../docs/decisions/0006-steering-after-tool-batches.md).
- Pause after the loop proposes completion. Verify the session alone checks pending input and publishes the terminal outcome ([decision 0007](../docs/decisions/0007-session-turn-ownership.md)). Send steering on each side of closure. Under the proposed delivery policy it should reach that turn once or return as undelivered. Queue a follow-up separately and check that it starts a new turn after normal completion.
- Have an extension request continuation while steering is pending. Expect one next model call. Repeat with cancellation before dispatch and expect no new call. Check for a single terminal notification and keep late results associated with the original turn.

**Turn closure after cancellation (proposed).** Hold a write, cancel and submit an inspection request. With a controlled clock, release the write before and after the [grace period](../docs/decisions/0032-cancellation-grace-period.md). Verify that the next turn can start as soon as the write settles or the deadline passes, whichever happens first. Check that unresolved work is reported and Rust continues cleanup.

**Fork check.** Fork before an edit, append different results to the parent and child, then reopen both. Verify the parent identity and fork position, shared entries through that position, and isolation of later results. Check that a parent checkpoint containing the edit cannot supply the child’s context. See [decision 0003](../docs/decisions/0003-linear-history-and-forks.md).

**Extension history check.** Have two extensions append values under the same key in distinct namespaces. Fork before one marks a task complete. Reopen both sessions and check each extension recovers its own values. Only the parent should see the completion. Verify a context manager that omits both extensions’ entries can still prepare model input. See [decision 0004](../docs/decisions/0004-extension-history-entries.md).

**Recovery check.** Use the [checklist example](../docs/research/event-sourcing.md). Compare rebuilding from entries with loading a compatible checkpoint and applying later entries. Both paths should recover the same checklist at each position. Simulate a crash after writing the file but before saving the result. Verify that reopening reports an unknown outcome and makes zero tool or model calls.

**Missing store (proposed).** Create two sessions using different stores. Make one store extension fail to load. Verify that opening its session identifies the missing store and never invokes a fallback. The other session should still open. See [decision 0016](../docs/decisions/0016-extension-load-failures.md).

**Custom events (proposed).** Have an extension publish a job completion to two subscribers in a headless session. Remove one subscriber, then repeat after an idle reload. Check for stale or duplicate listeners. Compare with a Vim mode change observed by a footer widget. Exercise a failing listener and record how it affects the publisher and the other subscriber.

**Queued delivery (proposed).** Trace a Vim callback that emits a mode change, updates the cursor and returns. Check that the widget listener starts only after the return. Repeat with a pending Rust operation after the cursor update. Check that the listener cannot start before the yield and can run while the publisher waits. See [decision 0029](../docs/decisions/0029-queued-custom-events.md).

**Session isolation (proposed).** Register the same event and export names in a parent and a fork, with distinct rows for each. Verify that each lookup and notification reaches only the intended session and that reusing names causes no conflict warning. Hold a parent reply until the child view is active and check that the child’s rows stay unchanged. See [decision 0028](../docs/decisions/0028-session-local-communication.md).

**Provider discovery (proposed).** Load a test runner and a subagent provider without Work Dock. Have a headless consumer look up the activity capability. Open the dock, then try a replacement dashboard. Check that each consumer finds both providers without a conflict warning and can address each separately. Reverse the load order and repeat the lookup after registration. See [decision 0030](../docs/decisions/0030-host-managed-provider-discovery.md).

**Provider calls (proposed).** Open Work Dock after two agents start. Exercise [exported functions](../docs/decisions/0027-extension-communication.md) with a missing provider, an empty snapshot, a slow reply and conflicting registrations. Verify that stopping one row reaches only its owner. Switch sessions while a request waits. Release the old reply after switching, then repeat across an idle reload. Check that the new view sees only its own rows and callbacks.

**Conflict check.** On load and reload, have two extensions claim the same active context manager role. Verify the warning names the role and both extensions. Check that replacing a bundled default or adding a second event listener produces no warning.

**Extension roles check (proposed).** Use the [edit example](../docs/research/replaceable-services.md#follow-one-edit). Swap the editor while keeping the generated-file check and counter installed. Verify both editors skip a blocked call, perform an allowed edit once and produce one success for the counter.

**Tool execution check.** Hold the first of two direct reads and verify the second waits. Run the same reads concurrently inside Code Mode and verify both start before either finishes. A subsequent top-level edit should wait for Code Mode. Swap the reader and block a path to check that both routes use the same implementation and checks. See [decision 0009](../docs/decisions/0009-code-mode-and-sequential-calls.md).

**Nested calls (proposed).** Replace `read` once with a Luau tool. Have both Code Mode and a plugin’s `review_changes` tool request the same file. Verify that the replacement runs while each parent waits and that each receives its result. Block the path and verify that both parents receive the denial without the reader running. See [decision 0010](../docs/decisions/0010-nested-tool-calls.md).

**Tool availability (proposed).** Check the [three availability settings](../docs/decisions/0012-tool-availability.md) against the direct and script tool lists. Invoke the tool by name from both settings. Verify that excluded calls never reach the implementation and that available calls still pass through the usual checks.

**Code Mode results (proposed).** Run two concurrent reads. Block one and let the script catch the error. Verify that the model gets one result identifying the incomplete comparison, the frontend receives both outcomes linked to the parent and resume restores both outcomes without storing the full intermediate read. Cancel a separate run with both reads pending and check that both see cancellation. See [decision 0011](../docs/decisions/0011-code-mode-results.md).

**Cancellation check (proposed).** Cancel during the first of two sequential edits after a progress update but before write confirmation. Check for an uncertain first outcome and a second call that never ran.

**Evidence to produce:** A contract sketch, equivalent behavior with replacements, lifecycle/failure traces, and resume/next-turn preparation measurements across growing histories, including an external-context test backend. Feed results into [service replacement](../docs/research/replaceable-services.md) and [session/context research](../docs/research/session-and-context.md).

## 03 Inline terminal rendering

**Question:** Can a small inline renderer preserve native scrollback and keep routine update work independent of finalized history length?

**Composer (proposed).** Repeat the [Pi reference cases](03-inline-terminal-rendering/composer.md) with a Luau extension using only the public editor contract. Check grouped undo with an attachment in the draft, motion over wrapped Unicode text and a pending delete followed by Enter. Open a picker mid-command, change focus and verify that a stale key cannot edit another draft. Test typed `jj`, a literal paste of `jj`, Escape with suggestions visible and a failing handler during an edit. Check that unrelated decorators and prompt recall still work.

**Ranking (proposed).** With two file providers and a filter active, open `@config` using the bundled default. Replace only the [ranking extension](../docs/decisions/0031-autocomplete-ranking.md) with one that reverses the order. Verify that the same suggestions and annotations appear in reverse, filtered files stay hidden and choosing the same file still applies the same edit. Check that two competing replacements trigger a warning naming both.

**Autocomplete (proposed).** Try command argument completion and an independent issue provider with both default editing and Vim. Combine file suggestions from two providers. Hide generated files from both with a separate filter. Disable the filter and verify that both providers still contribute. Accept a suggestion in the middle of a draft and undo it. Check that surrounding text and attachments survive. Delay a response, move the cursor or change the draft, then check that the stale suggestion cannot appear or overwrite newer input.

**Widget placement (proposed).** Repeat the [Pi replacement check](03-inline-terminal-rendering/widget-order.md) in Mote. Register an independent PR widget with no knowledge of the layout extension. Place it between the goal and working indicator. Verify it appears once and retains focus when another widget updates. Keep the queue next to the draft while updating the goal, hiding the working line and resizing to eight rows. Confirm the draft stays usable, mouse selection matches the displayed rows and widgets never enter scrollback. Switch to the stock Pi order without changing any plugin or delivering a queued message.

**Component boundary (proposed).** Use the [same public interface](../docs/research/ui-components.md) for a checklist, a grouped tool summary and a sparkline inside a standard panel. Test 160, 64 and 24 columns with wide characters and a failed child. Verify that the failure stays visible as timing disappears and counts move to a second line. Try a plugin that returns oversized content or throws. Check the boundaries of adjacent components and the default tool view.

**Bundled widgets (proposed).** Run a fixed tool call with one queued follow-up. Compare the default widgets, a custom progress view with the queue hidden, and both widgets absent. Check for the same tool outcome and exactly one delivery of the follow-up in each run. Restore the queue preview before delivery in one run and after delivery in another. Expect one pending item before and none afterward.

**Action scope (proposed).** Use a global action to open Work Dock from the composer. Verify that the dock receives the action and cannot observe other keys typed in the composer. Give two separately focused lists the same local shortcut and expect no warning. Add a global binding from another extension for that shortcut. Verify that the warning identifies the key and the competing extensions.

**Shortcut precedence (proposed).** Bind `Ctrl+F` to global search and a local Work Dock filter. Expect the filter in the dock and search in the composer. Add a second local binding in the dock. Check for a warning and verify that pressing the key in the dock invokes neither local action nor global search. Search should still work from the composer. Reverse plugin load order and repeat. Remap the second local binding and verify that the filter works again.

**Input and redraw (proposed).** Bind inspection to `i`. Type it in a custom filter and the composer, checking that each receives one character and neither starts inspection. Focus the list, select a task and press `i`. Resize and repaint while inspection is pending. Expect a single inspection, then restore focus to the composer with its draft intact. Verify that an unrelated spinner tick does not call the list renderer. Reopen a recorded tool result without the original plugin and check the fallback.

**Live tool groups (proposed).** Request five reads across three model responses in one turn, split 2, 2 and 1. With grouping enabled, verify the live count reaches five without writing intermediate summaries. Repeat with each [group boundary](../docs/decisions/0020-live-tool-groups.md) in turn. Check that visible text, a separately displayed edit, completion and cancellation each commit a single summary in order. Verify the viewer retains five distinct calls and later work leaves the committed summary untouched.

The [Pi reference check](03-inline-terminal-rendering/README.md) counted unchanged component renders and terminal bytes. It did not time Mote. Repeat with committed history outside the live component tree. A spinner tick should visit zero committed entries and invoke no settled tool renderers.

**Transcript viewer (proposed).** Commit a compact tool group, open the [separate viewer](../docs/decisions/0019-immutable-scrollback-and-transcript-viewer.md), search, expand the group and resize. Let another tool finish while the viewer is open. On close, check that the new result appears once, no tools ran again and Mote never cleared or replayed the earlier inline rows. Repeat the resize inline. Distinguish terminal rewrapping from application writes. Measure entries fetched and laid out on open, then while scrolling.

**Checklist check (proposed).** Replay the same tool outcomes in terminal and headless modes. Verify that both observe the same accepted results. Update the live count, then disable the custom view or make it fail. Check that the tool still works, a default result remains available and earlier rows stay unchanged.

Begin with upstream Ratatui/Crossterm inline viewport and history insertion APIs. Test incomplete Markdown tables, late definitions, resize/reflow, Unicode, and the composer. Compare spinner ticks and streaming updates across history sizes. Exercise Rex, tmux, SSH, and common terminals; document exact terminal environments. Adapt Codex fixes only where a reproduced deficiency warrants them.

**Evidence to produce:** Startup-phase timings, first interactive frame, update cost, live-tree size, memory, and compatibility results. Evaluate the sub-50-ms startup target against declared hardware and a defined measurement boundary. Feed results into the [rendering investigation](../docs/research/terminal-rendering.md).

## 04 Rust reuse and dependency compatibility

[Results and reproduction](04-rust-reuse/README.md) cover the Codex head-tail buffer and stream parser, the [proposed Rust stack](../docs/design/source-map.md#rust-stack) and a small interpreter test. Full Mote behavior and performance remain unmeasured. The [edit comparison](04-rust-reuse/edit-matching.md) checks duplicate targets, whitespace and punctuation.

## 05 Session and loop handoff

[Five tests passed](05-session-loop/README.md) with a Tokio session task and scripted step reports. They cover a three-step turn, steering during a held batch, input arriving either side of closure a workflow requesting continuation alongside steering and delayed save confirmation.

## 07 Vim editor contract

[Results and reproduction](07-vim-editor-contract/README.md) show what a Lua editor could not do for Vim motions before [Decision 0093](../docs/decisions/0093-editor-contract.md), and what the finished plugin costs per key.

## Further implementation candidates

The [delivery plan](../docs/implementation-plan.md) starts with a scripted model and native `read` and `edit`. Use [the dedicated OpenAI adapter](../docs/decisions/0066-openai-responses-adapter.md) for API keys and subscription sign-in. Evaluate a shared crate for other providers. Test tool-call deltas, cancellation, reasoning replay and model switches before selecting a transport library.

The [source map](../docs/design/source-map.md) distinguishes candidate libraries from accepted behavior and links the isolated checks.
