# Rust audit coverage ledger

Source snapshot `1b6cb09a74fb69b8ab1fce6e5171091ca6751da8`. Physical lines include inline tests, comments, and blanks. The batch ranges cover exactly 282 tracked Rust files and 213,051 lines, with no gaps or overlaps.

**Progress** 41/41 batches reviewed, covering 213,051/213,051 lines. An assignment does not count as coverage.

## Scope and exclusions

- In scope are `src/`, `tests/`, `build.rs`, and standalone Rust experiments. Shared fixture sources are counted once at their physical paths.
- Excluded are compiler/build output such as `target/` and `OUT_DIR`, resolved Cargo dependency sources including vendored Lua, and upstream source trees. No standalone generated or vendored Rust file was found in the tracked inventory.
- Maintained adaptations are part of Mote and remain in the inventory, including terminal drawing, reflow, themes, tool presentation and tool ranking. Audit comments about imported logic focus on the maintained integration. See the [Codex attribution](../../third_party/codex/README.md) and [Pi attribution](../../third_party/pi/README.md).

## Follow-up on closed vocabularies

Three Luna reviewers inspected UI registration and placement, native tools and commands, and provider configuration. The parent checked the source paths, additional notice and status conversions, and the [PR #168 diff](https://github.com/Prometheus1400/Mote/pull/168) at `3a88b55`. A static set comparison confirmed 42 accepted names, 38 names previously tested and 42 unique matching names in the proposed declaration. The initial pass was static. [Task 4.13](rust-audit-implementation-plan.md#4-express-valid-states-and-keep-long-sessions-responsive) records subsequent checks against merged commit `02f7666`. This [targeted review](comprehensive-rust-audit.md#closed-vocabularies-and-duplicated-names) adds V1–V11 to the cited batches without changing the original file coverage. The Lua annotation referenced in the view-area counterexample is outside the Rust inventory.

## Batch status

| Batch | Scope | Lines | Reviewer | Status | Findings citing this batch |
| --- | --- | ---: | --- | --- | --- |
| [B01](#b01) | Session actor, history acceptance, cancellation and writer | 6,704 | Luna A | Reviewed | S4, S5, S2, S3, S6, S7 |
| [B02](#b02) | Agent loop and shared contracts | 7,090 | Luna B | Reviewed | C1, C2, C4, S1, S4, S5, S8, A1, S7, E5, V7 |
| [B03](#b03) | Lua host registration and public API machinery | 5,750 | Luna C | Reviewed | C2, C5, V2, V3, V4 |
| [B04](#b04) | Lua host callbacks, services and tests | 5,743 | Luna C | Reviewed | None |
| [B05](#b05) | Lua callback APIs and host values | 3,706 | Luna C | Reviewed | C4, E1, E2, V2, V4 |
| [B06](#b06) | Extension loading, runtime, processes and settings | 3,485 | Luna C | Reviewed | C2, C3, C5, E1, E2, E3, E4, E5, T2, G1 |
| [B07](#b07) | Tools router, definitions and search | 3,847 | Luna A | Reviewed | C1, C5, T3, V7 |
| [B08](#b08) | Tool execution, child calls and shell | 5,785 | Luna A | Reviewed | C1, C2, T1, T2, T5, V6, V7 |
| [B09](#b09) | MCP client, settings and hub | 3,910 | Luna A | Reviewed | T3, T4, V10 |
| [B10](#b10) | Provider request dispatch and OpenAI | 7,478 | Luna B | Reviewed | C2, C3, P1, P3, P2, P4 |
| [B11](#b11) | Anthropic, configured endpoints and effort | 5,573 | Luna B | Reviewed | C2, C3, P1, V8 |
| [B12](#b12) | Provider accounts, catalog and OpenCode Go | 6,999 | Luna B | Reviewed | P5, P6, V9 |
| [B13](#b13) | Headless session and model routing | 4,928 | Luna A | Reviewed | C1, C3, C4, C5, S8, S6, H1, G1, V7 |
| [B14](#b14) | CLI, launch and commands (1/2) | 3,428 | Luna A | Reviewed | G1, V8 |
| [B15](#b15) | CLI, launch and commands (2/2) | 4,654 | Luna A | Reviewed | H2, V8, V10, V11 |
| [B16](#b16) | Context preparation, storage and session utilities (1/2) | 4,301 | Luna B | Reviewed | C3, C5, S8, S10, S9 |
| [B17](#b17) | Context preparation, storage and session utilities (2/2) | 4,256 | Luna B | Reviewed | C5, S10, S11 |
| [B18](#b18) | Remote JSON protocol, plugins and utilities | 4,635 | Luna A | Reviewed | C4, S1, S7, G1, G2, R1, R3 |
| [B19](#b19) | Terminal state and frontend loop (1/3) | 7,842 | Luna B | Reviewed | F1, F4, F5, F6, V2, V11 |
| [B20](#b20) | Terminal state and frontend loop (2/3) | 4,216 | Luna B | Reviewed | E1, V2, V10 |
| [B21](#b21) | Terminal state and frontend loop (3/3) | 4,177 | Luna B | Reviewed | E2, V4 |
| [B22](#b22) | Composer, input and pickers (1/2) | 4,914 | Luna C | Reviewed | None |
| [B23](#b23) | Composer, input and pickers (2/2) | 3,298 | Luna C | Reviewed | F1, X5 |
| [B24](#b24) | Terminal rendering and Markdown | 6,889 | Luna C | Reviewed | C4, S5, F2, F3, F7 |
| [B25](#b25) | Tool presentation, extension views and UI hooks (1/2) | 4,213 | Luna C | Reviewed | F8, V3 |
| [B26](#b26) | Tool presentation, extension views and UI hooks (2/2) | 6,765 | Luna C | Reviewed | S5, S7, E1, F8, F6, F7, V1, V2, V5 |
| [B27](#b27) | Terminal writer, entry points and appearance (1/2) | 5,677 | Luna C | Reviewed | R2, F2, X1, V1 |
| [B28](#b28) | Terminal writer, entry points and appearance (2/2) | 3,344 | Luna C | Reviewed | S7 |
| [B29](#b29) | Test harness, suite entry points and fixtures (1/2) | 4,970 | Luna A | Reviewed | X2, X3, X5 |
| [B30](#b30) | Test support and first-party research prototypes | 3,813 | Luna A | Reviewed | None |
| [B31](#b31) | Test cases for terminal geometry, modes and appearance (1/3) | 6,731 | Luna B | Reviewed | None |
| [B32](#b32) | Test cases for terminal geometry, modes and appearance (2/3) | 7,217 | Luna B | Reviewed | None |
| [B33](#b33) | Test cases for terminal geometry, modes and appearance (3/3) | 6,232 | Luna B | Reviewed | X3, V1 |
| [B34](#b34) | Test cases for composer, file mentions, markdown and reflow (1/2) | 4,677 | Luna D | Reviewed | X5 |
| [B35](#b35) | Test cases for composer, file mentions, markdown and reflow (2/2) | 3,943 | Luna D | Reviewed | None |
| [B36](#b36) | Test cases for tool and view rendering (1/2) | 5,348 | Luna C | Reviewed | X4, X5 |
| [B37](#b37) | Test cases for tool and view rendering (2/2) | 3,272 | Luna C | Reviewed | None |
| [B38](#b38) | Test cases for extensions, plugins and Lua boundaries | 7,215 | Luna A | Reviewed | X3 |
| [B39](#b39) | Test cases for providers, effort, tools and MCP (1/2) | 4,636 | Luna A | Reviewed | P6 |
| [B40](#b40) | Test cases for providers, effort, tools and MCP (2/2) | 3,799 | Luna E | Reviewed | X2 |
| [B41](#b41) | Test cases for session, persistence and context | 7,591 | Luna F | Reviewed | C1, X3 |

## File inventory

A whole-file assignment lists the full range. `src/extensions/host.rs` is split into two contiguous ranges.

### B01

Session actor, history acceptance, cancellation and writer. **Reviewed**.

Luna reported full coverage of this file, including tests. Membership and traversal findings were independently checked against both consumers.

- [`src/session.rs`](../../src/session.rs#L1) · lines 1–6,704

### B02

Agent loop and shared contracts. **Reviewed**.

Luna reported full coverage of both files, including tests. The parent traced shared-tool attribution and the history and model conversion paths.

- [`src/contracts.rs`](../../src/contracts.rs#L1) · lines 1–3,594
- [`src/agent_loop.rs`](../../src/agent_loop.rs#L1) · lines 1–3,496

### B03

Lua host registration and public API machinery. **Reviewed**.

Luna reported full coverage through line 5,750 and cross-checked refresh generation handling in the frontend. The remainder of the file is assigned to B04.

- [`src/extensions/host.rs`](../../src/extensions/host.rs#L1) · lines 1–5,750

### B04

Lua host callbacks, services and tests. **Reviewed**.

Luna reported full coverage of the remaining host tests, including the separate effort API module.

- [`src/extensions/host.rs`](../../src/extensions/host.rs#L5751) · lines 5,751–11,493

### B05

Lua callback APIs and host values. **Reviewed**.

Luna reported every listed range. The parent traced frontend refresh selection and host invocation cancellation.

- [`src/extensions/host/agent.rs`](../../src/extensions/host/agent.rs#L1) · lines 1–96
- [`src/extensions/host/commands.rs`](../../src/extensions/host/commands.rs#L1) · lines 1–142
- [`src/extensions/host/context.rs`](../../src/extensions/host/context.rs#L1) · lines 1–39
- [`src/extensions/host/extensions.rs`](../../src/extensions/host/extensions.rs#L1) · lines 1–131
- [`src/extensions/host/failure.rs`](../../src/extensions/host/failure.rs#L1) · lines 1–105
- [`src/extensions/host/files.rs`](../../src/extensions/host/files.rs#L1) · lines 1–115
- [`src/extensions/host/models.rs`](../../src/extensions/host/models.rs#L1) · lines 1–49
- [`src/extensions/host/pick.rs`](../../src/extensions/host/pick.rs#L1) · lines 1–257
- [`src/extensions/host/promise.rs`](../../src/extensions/host/promise.rs#L1) · lines 1–88
- [`src/extensions/host/prompt.rs`](../../src/extensions/host/prompt.rs#L1) · lines 1–90
- [`src/extensions/host/prompts.rs`](../../src/extensions/host/prompts.rs#L1) · lines 1–62
- [`src/extensions/host/queue.rs`](../../src/extensions/host/queue.rs#L1) · lines 1–85
- [`src/extensions/host/sessions.rs`](../../src/extensions/host/sessions.rs#L1) · lines 1–355
- [`src/extensions/host/store.rs`](../../src/extensions/host/store.rs#L1) · lines 1–271
- [`src/extensions/host/suggestions.rs`](../../src/extensions/host/suggestions.rs#L1) · lines 1–239
- [`src/extensions/host/tools.rs`](../../src/extensions/host/tools.rs#L1) · lines 1–278
- [`src/extensions/host/ui.rs`](../../src/extensions/host/ui.rs#L1) · lines 1–799
- [`src/extensions/host/validate.rs`](../../src/extensions/host/validate.rs#L1) · lines 1–49
- [`src/extensions/host/values.rs`](../../src/extensions/host/values.rs#L1) · lines 1–297
- [`src/extensions/host/waits.rs`](../../src/extensions/host/waits.rs#L1) · lines 1–159

### B06

Extension loading, runtime, processes and settings. **Reviewed**.

Luna reported every listed range. Process line framing and role uniqueness were checked against their source implementations.

- [`src/extensions.rs`](../../src/extensions.rs#L1) · lines 1–211
- [`src/extensions/assets.rs`](../../src/extensions/assets.rs#L1) · lines 1–358
- [`src/extensions/process.rs`](../../src/extensions/process.rs#L1) · lines 1–394
- [`src/extensions/reply_filter.rs`](../../src/extensions/reply_filter.rs#L1) · lines 1–207
- [`src/extensions/settings.rs`](../../src/extensions/settings.rs#L1) · lines 1–349
- [`src/runtime.rs`](../../src/runtime.rs#L1) · lines 1–1,966

### B07

Tools router, definitions and search. **Reviewed**.

Luna reported every listed range and incidentally covered B08 in the same pass. The parent checked ordered registry precedence and the extra schema serialization.

- [`src/tools.rs`](../../src/tools.rs#L1) · lines 1–2,985
- [`src/tools/discovery.rs`](../../src/tools/discovery.rs#L1) · lines 1–516
- [`src/call_arguments.rs`](../../src/call_arguments.rs#L1) · lines 1–346

### B08

Tool execution, child calls and shell. **Reviewed**.

All four B08 files and exact full ranges are listed in the completed B07 review notes. The parent traced output retention and process cleanup callers.

- [`src/tools/codemode.rs`](../../src/tools/codemode.rs#L1) · lines 1–1,699
- [`src/tools/files.rs`](../../src/tools/files.rs#L1) · lines 1–1,995
- [`src/tools/shell.rs`](../../src/tools/shell.rs#L1) · lines 1–1,927
- [`src/user_shell.rs`](../../src/user_shell.rs#L1) · lines 1–164

### B09

MCP client, settings and hub. **Reviewed**.

Luna reported full coverage of all listed MCP files. The parent checked login replacement, the two redirect inputs and map cleanup.

- [`src/tools/mcp.rs`](../../src/tools/mcp.rs#L1) · lines 1–1,875
- [`src/tools/mcp/config.rs`](../../src/tools/mcp/config.rs#L1) · lines 1–383
- [`src/tools/mcp/hub.rs`](../../src/tools/mcp/hub.rs#L1) · lines 1–1,361
- [`src/tools/mcp/oauth.rs`](../../src/tools/mcp/oauth.rs#L1) · lines 1–291

### B10

Provider request dispatch and OpenAI. **Reviewed**.

Luna reported all four full files including tests. The parent traced retry status mapping, completion contracts and cancellation-wait allocations.

- [`src/providers.rs`](../../src/providers.rs#L1) · lines 1–1,774
- [`src/providers/openai.rs`](../../src/providers/openai.rs#L1) · lines 1–3,108
- [`src/providers/chat_completions.rs`](../../src/providers/chat_completions.rs#L1) · lines 1–1,598
- [`src/providers/transport.rs`](../../src/providers/transport.rs#L1) · lines 1–998

### B11

Anthropic, configured endpoints and effort. **Reviewed**.

Luna reported all three whole files, including tests. These shared findings come from the independent boundary pass.

- [`src/providers/shared_crate.rs`](../../src/providers/shared_crate.rs#L1) · lines 1–4,074
- [`src/providers/endpoints.rs`](../../src/providers/endpoints.rs#L1) · lines 1–1,041
- [`src/effort.rs`](../../src/effort.rs#L1) · lines 1–458

### B12

Provider accounts, catalog and OpenCode Go. **Reviewed**.

Luna reported full coverage of all six files. The parent checked the production discovery caller, byte-limit placement, and partial catalog mutations.

- [`src/providers/auth.rs`](../../src/providers/auth.rs#L1) · lines 1–1,511
- [`src/providers/catalog.rs`](../../src/providers/catalog.rs#L1) · lines 1–681
- [`src/providers/catalog/management.rs`](../../src/providers/catalog/management.rs#L1) · lines 1–2,019
- [`src/providers/opencode_go.rs`](../../src/providers/opencode_go.rs#L1) · lines 1–2,350
- [`src/providers/key_command.rs`](../../src/providers/key_command.rs#L1) · lines 1–273
- [`src/providers/model_sizes.rs`](../../src/providers/model_sizes.rs#L1) · lines 1–165

### B13

Headless session and model routing. **Reviewed**.

All five files and complete ranges are documented across the B08 and B13 notes. The parent traced the model-list consumer and history refresh hooks.

- [`src/headless.rs`](../../src/headless.rs#L1) · lines 1–4,367
- [`src/headless/connect.rs`](../../src/headless/connect.rs#L1) · lines 1–248
- [`src/headless/retry.rs`](../../src/headless/retry.rs#L1) · lines 1–52
- [`src/headless/rewind.rs`](../../src/headless/rewind.rs#L1) · lines 1–188
- [`src/headless/shell.rs`](../../src/headless/shell.rs#L1) · lines 1–73

### B14

CLI, launch and commands (1/2). **Reviewed**.

Luna reported full coverage of both files, including tests.

- [`src/main.rs`](../../src/main.rs#L1) · lines 1–2,717
- [`src/launcher.rs`](../../src/launcher.rs#L1) · lines 1–711

### B15

CLI, launch and commands (2/2). **Reviewed**.

Luna reported the four full files. The parent confirmed both account-matching cases and the guarded consumers.

- [`src/launcher/runtime.rs`](../../src/launcher/runtime.rs#L1) · lines 1–1,900
- [`src/launcher/tests.rs`](../../src/launcher/tests.rs#L1) · lines 1–440
- [`src/commands.rs`](../../src/commands.rs#L1) · lines 1–2,030
- [`src/update.rs`](../../src/update.rs#L1) · lines 1–284

### B16

Context preparation, storage and session utilities (1/2). **Reviewed**.

Luna reported all three files, including tests. The parent separately traced context-adapter effort and host-generation ownership.

- [`src/prepare.rs`](../../src/prepare.rs#L1) · lines 1–2,011
- [`src/context.rs`](../../src/context.rs#L1) · lines 1–1,928
- [`src/context_usage.rs`](../../src/context_usage.rs#L1) · lines 1–362

### B17

Context preparation, storage and session utilities (2/2). **Reviewed**.

Luna reported eight whole files, including tests. The parent checked the shared fork tracker consumers and verified the prompt-history page arithmetic.

- [`src/store.rs`](../../src/store.rs#L1) · lines 1–2,441
- [`src/sqlite.rs`](../../src/sqlite.rs#L1) · lines 1–543
- [`src/session_events.rs`](../../src/session_events.rs#L1) · lines 1–197
- [`src/session_list.rs`](../../src/session_list.rs#L1) · lines 1–196
- [`src/prompt_history.rs`](../../src/prompt_history.rs#L1) · lines 1–118
- [`src/retry.rs`](../../src/retry.rs#L1) · lines 1–341
- [`src/rewind.rs`](../../src/rewind.rs#L1) · lines 1–188
- [`src/paths.rs`](../../src/paths.rs#L1) · lines 1–232

### B18

Remote JSON protocol, plugins and utilities. **Reviewed**.

Luna reported seven complete files. The parent checked both command entry points, filesystem lifetime and the clean dispatch.

- [`src/remote.rs`](../../src/remote.rs#L1) · lines 1–656
- [`src/remote/client.rs`](../../src/remote/client.rs#L1) · lines 1–777
- [`src/plugins.rs`](../../src/plugins.rs#L1) · lines 1–1,774
- [`src/fields.rs`](../../src/fields.rs#L1) · lines 1–30
- [`src/logging.rs`](../../src/logging.rs#L1) · lines 1–1,320
- [`src/lib.rs`](../../src/lib.rs#L1) · lines 1–32
- [`build.rs`](../../build.rs#L1) · lines 1–46

### B19

Terminal state and frontend loop (1/3). **Reviewed**.

Luna reported full coverage of the module, including tests. The parent traced owned snapshot transfer, live/history printing and phase reporting.

- [`src/frontend/core.rs`](../../src/frontend/core.rs#L1) · lines 1–7,842

### B20

Terminal state and frontend loop (2/3). **Reviewed**.

Luna reported every submodule range. The parent traced picker retirement across frontend and host.

- [`src/frontend/core/connect.rs`](../../src/frontend/core/connect.rs#L1) · lines 1–160
- [`src/frontend/core/context.rs`](../../src/frontend/core/context.rs#L1) · lines 1–122
- [`src/frontend/core/mcp.rs`](../../src/frontend/core/mcp.rs#L1) · lines 1–375
- [`src/frontend/core/pick.rs`](../../src/frontend/core/pick.rs#L1) · lines 1–231
- [`src/frontend/core/quit.rs`](../../src/frontend/core/quit.rs#L1) · lines 1–97
- [`src/frontend/core/recall.rs`](../../src/frontend/core/recall.rs#L1) · lines 1–195
- [`src/frontend/core/reflow.rs`](../../src/frontend/core/reflow.rs#L1) · lines 1–2,022
- [`src/frontend/core/retry.rs`](../../src/frontend/core/retry.rs#L1) · lines 1–77
- [`src/frontend/core/rewind.rs`](../../src/frontend/core/rewind.rs#L1) · lines 1–215
- [`src/frontend/core/sessions.rs`](../../src/frontend/core/sessions.rs#L1) · lines 1–286
- [`src/frontend/core/shell.rs`](../../src/frontend/core/shell.rs#L1) · lines 1–353
- [`src/frontend/core/startup.rs`](../../src/frontend/core/startup.rs#L1) · lines 1–83

### B21

Terminal state and frontend loop (3/3). **Reviewed**.

Luna confirmed the two assigned implementation files. The separately read root controls harness is counted in B31 only.

- [`src/frontend/loop.rs`](../../src/frontend/loop.rs#L1) · lines 1–3,821
- [`src/frontend/session_port.rs`](../../src/frontend/session_port.rs#L1) · lines 1–356

### B22

Composer, input and pickers (1/2). **Reviewed**.

Luna reported full coverage of the composer, menu and recall files, including tests.

- [`src/frontend/composer.rs`](../../src/frontend/composer.rs#L1) · lines 1–4,541
- [`src/frontend/composer/menu.rs`](../../src/frontend/composer/menu.rs#L1) · lines 1–83
- [`src/frontend/composer/recall.rs`](../../src/frontend/composer/recall.rs#L1) · lines 1–290

### B23

Composer, input and pickers (2/2). **Reviewed**.

Luna reported every listed range. The parent checked picker window construction and the per-frame caller.

- [`src/frontend/composer_elements.rs`](../../src/frontend/composer_elements.rs#L1) · lines 1–596
- [`src/frontend/input.rs`](../../src/frontend/input.rs#L1) · lines 1–556
- [`src/frontend/external_editor.rs`](../../src/frontend/external_editor.rs#L1) · lines 1–287
- [`src/frontend/list_picker.rs`](../../src/frontend/list_picker.rs#L1) · lines 1–451
- [`src/frontend/picker.rs`](../../src/frontend/picker.rs#L1) · lines 1–1,223
- [`src/frontend/recall.rs`](../../src/frontend/recall.rs#L1) · lines 1–185

### B24

Terminal rendering and Markdown. **Reviewed**.

Luna reported every listed range and traced terminal transfer lookup. The parent independently checked both transfer identity and decoding ownership.

- [`src/frontend/render.rs`](../../src/frontend/render.rs#L1) · lines 1–1,055
- [`src/frontend/render/markdown.rs`](../../src/frontend/render/markdown.rs#L1) · lines 1–304
- [`src/frontend/render/markdown/highlight.rs`](../../src/frontend/render/markdown/highlight.rs#L1) · lines 1–276
- [`src/frontend/render/markdown/render.rs`](../../src/frontend/render/markdown/render.rs#L1) · lines 1–1,055
- [`src/frontend/render/markdown/stream.rs`](../../src/frontend/render/markdown/stream.rs#L1) · lines 1–854
- [`src/frontend/render/report.rs`](../../src/frontend/render/report.rs#L1) · lines 1–306
- [`src/frontend/styled.rs`](../../src/frontend/styled.rs#L1) · lines 1–1,864
- [`src/frontend/spacing.rs`](../../src/frontend/spacing.rs#L1) · lines 1–180
- [`src/frontend/graphics.rs`](../../src/frontend/graphics.rs#L1) · lines 1–295
- [`src/images.rs`](../../src/images.rs#L1) · lines 1–477
- [`src/sanitize.rs`](../../src/sanitize.rs#L1) · lines 1–223

### B25

Tool presentation, extension views and UI hooks (1/2). **Reviewed**.

Luna reported full coverage of all three files, including tests.

- [`src/frontend/tool_presentation.rs`](../../src/frontend/tool_presentation.rs#L1) · lines 1–3,284
- [`src/frontend/tool_presentation/arguments.rs`](../../src/frontend/tool_presentation/arguments.rs#L1) · lines 1–56
- [`src/frontend/tool_presentation/group_context.rs`](../../src/frontend/tool_presentation/group_context.rs#L1) · lines 1–873

### B26

Tool presentation, extension views and UI hooks (2/2). **Reviewed**.

Luna reported every listed range including tests. The parent verified the shared grapheme clipper and the tool/view cap positions.

- [`src/frontend/views.rs`](../../src/frontend/views.rs#L1) · lines 1–3,900
- [`src/frontend/ui.rs`](../../src/frontend/ui.rs#L1) · lines 1–2,594
- [`src/frontend/ui_helpers.rs`](../../src/frontend/ui_helpers.rs#L1) · lines 1–225
- [`src/frontend/action_reply.rs`](../../src/frontend/action_reply.rs#L1) · lines 1–46

### B27

Terminal writer, entry points and appearance (1/2). **Reviewed**.

Luna reported all ten files. The parent separately verified the tmux probe, terminal transfer identity, and color-sensitive fixture.

- [`src/terminal.rs`](../../src/terminal.rs#L1) · lines 1–371
- [`src/frontend/writer.rs`](../../src/frontend/writer.rs#L1) · lines 1–2,571
- [`src/frontend/writer/caret.rs`](../../src/frontend/writer/caret.rs#L1) · lines 1–270
- [`src/frontend/writer/diff.rs`](../../src/frontend/writer/diff.rs#L1) · lines 1–527
- [`src/frontend/writer/frame.rs`](../../src/frontend/writer/frame.rs#L1) · lines 1–49
- [`src/frontend/link.rs`](../../src/frontend/link.rs#L1) · lines 1–142
- [`src/frontend/shell_view.rs`](../../src/frontend/shell_view.rs#L1) · lines 1–245
- [`src/frontend/terminal_modes.rs`](../../src/frontend/terminal_modes.rs#L1) · lines 1–247
- [`src/frontend/theme.rs`](../../src/frontend/theme.rs#L1) · lines 1–826
- [`src/frontend/shown.rs`](../../src/frontend/shown.rs#L1) · lines 1–429

### B28

Terminal writer, entry points and appearance (2/2). **Reviewed**.

Luna reported all six whole files, including tests, and checked the file-search input limit at its Lua caller.

- [`src/frontend/program_status.rs`](../../src/frontend/program_status.rs#L1) · lines 1–662
- [`src/frontend/clock.rs`](../../src/frontend/clock.rs#L1) · lines 1–149
- [`src/frontend/native.rs`](../../src/frontend/native.rs#L1) · lines 1–1,575
- [`src/frontend/mod.rs`](../../src/frontend/mod.rs#L1) · lines 1–53
- [`src/file_index.rs`](../../src/file_index.rs#L1) · lines 1–579
- [`src/file_index/rank.rs`](../../src/file_index/rank.rs#L1) · lines 1–326

### B29

Test harness, suite entry points and fixtures (1/2). **Reviewed**.

Luna reported all 23 ranges. The parent traced the MCP fixture producer/consumer and loopback socket ownership.

- [`tests/suites/agent.rs`](../../tests/suites/agent.rs#L1) · lines 1–115
- [`tests/suites/bench.rs`](../../tests/suites/bench.rs#L1) · lines 1–42
- [`tests/suites/plugins.rs`](../../tests/suites/plugins.rs#L1) · lines 1–66
- [`tests/suites/ui.rs`](../../tests/suites/ui.rs#L1) · lines 1–133
- [`tests/support/anthropic.rs`](../../tests/support/anthropic.rs#L1) · lines 1–267
- [`tests/support/caret.rs`](../../tests/support/caret.rs#L1) · lines 1–34
- [`tests/support/editor_cases.rs`](../../tests/support/editor_cases.rs#L1) · lines 1–211
- [`tests/support/editor_fixtures.rs`](../../tests/support/editor_fixtures.rs#L1) · lines 1–264
- [`tests/support/escapes.rs`](../../tests/support/escapes.rs#L1) · lines 1–365
- [`tests/support/fixture_provider.rs`](../../tests/support/fixture_provider.rs#L1) · lines 1–256
- [`tests/support/gate.rs`](../../tests/support/gate.rs#L1) · lines 1–45
- [`tests/support/jsonl.rs`](../../tests/support/jsonl.rs#L1) · lines 1–41
- [`tests/support/loopback.rs`](../../tests/support/loopback.rs#L1) · lines 1–137
- [`tests/support/lua_driver.rs`](../../tests/support/lua_driver.rs#L1) · lines 1–1,331
- [`tests/support/lua_program.rs`](../../tests/support/lua_program.rs#L1) · lines 1–180
- [`tests/support/mcp.rs`](../../tests/support/mcp.rs#L1) · lines 1–491
- [`tests/support/measure.rs`](../../tests/support/measure.rs#L1) · lines 1–35
- [`tests/support/mod.rs`](../../tests/support/mod.rs#L1) · lines 1–10
- [`tests/support/model.rs`](../../tests/support/model.rs#L1) · lines 1–191
- [`tests/support/plugin_session.rs`](../../tests/support/plugin_session.rs#L1) · lines 1–314
- [`tests/support/plugin_terminal.rs`](../../tests/support/plugin_terminal.rs#L1) · lines 1–159
- [`tests/support/port.rs`](../../tests/support/port.rs#L1) · lines 1–246
- [`tests/support/prepare.rs`](../../tests/support/prepare.rs#L1) · lines 1–37

### B30

Test support and first-party research prototypes. **Reviewed**.

Luna reported all test-support, fixture and experimental file ranges. The proposed gate race was rejected after checking pinned Tokio notification semantics.

- [`tests/support/program.rs`](../../tests/support/program.rs#L1) · lines 1–295
- [`tests/support/pty.rs`](../../tests/support/pty.rs#L1) · lines 1–514
- [`tests/support/replay.rs`](../../tests/support/replay.rs#L1) · lines 1–221
- [`tests/support/rex.rs`](../../tests/support/rex.rs#L1) · lines 1–160
- [`tests/support/runner.rs`](../../tests/support/runner.rs#L1) · lines 1–120
- [`tests/support/saves.rs`](../../tests/support/saves.rs#L1) · lines 1–136
- [`tests/support/scripted.rs`](../../tests/support/scripted.rs#L1) · lines 1–371
- [`tests/support/seeded_store.rs`](../../tests/support/seeded_store.rs#L1) · lines 1–105
- [`tests/support/statuses.rs`](../../tests/support/statuses.rs#L1) · lines 1–41
- [`tests/support/store.rs`](../../tests/support/store.rs#L1) · lines 1–183
- [`tests/support/transport.rs`](../../tests/support/transport.rs#L1) · lines 1–309
- [`tests/support/wait.rs`](../../tests/support/wait.rs#L1) · lines 1–23
- [`tests/support/writer.rs`](../../tests/support/writer.rs#L1) · lines 1–29
- [`tests/fixtures.rs`](../../tests/fixtures.rs#L1) · lines 1–366
- [`tests/bench_fixtures.rs`](../../tests/bench_fixtures.rs#L1) · lines 1–77
- [`tests/suite_layout.rs`](../../tests/suite_layout.rs#L1) · lines 1–214
- [`experiments/04-rust-reuse/interpreters.rs`](../../experiments/04-rust-reuse/interpreters.rs#L1) · lines 1–12
- [`experiments/05-session-loop/handoff.rs`](../../experiments/05-session-loop/handoff.rs#L1) · lines 1–329
- [`experiments/07-vim-editor-contract/contract.rs`](../../experiments/07-vim-editor-contract/contract.rs#L1) · lines 1–79
- [`experiments/07-vim-editor-contract/latency.rs`](../../experiments/07-vim-editor-contract/latency.rs#L1) · lines 1–52
- [`experiments/07-vim-editor-contract/timer.rs`](../../experiments/07-vim-editor-contract/timer.rs#L1) · lines 1–35
- [`experiments/07-vim-editor-contract/undo.rs`](../../experiments/07-vim-editor-contract/undo.rs#L1) · lines 1–30
- [`experiments/08-file-mentions/matcher-compare/src/main.rs`](../../experiments/08-file-mentions/matcher-compare/src/main.rs#L1) · lines 1–112

### B31

Test cases for terminal geometry, modes and appearance (1/3). **Reviewed**.

Luna reported all exact ranges. The root controls harness was read during B21 and is counted only here.

- [`tests/terminal_appearance.rs`](../../tests/terminal_appearance.rs#L1) · lines 1–1,221
- [`tests/terminal_appearance/fixtures.rs`](../../tests/terminal_appearance/fixtures.rs#L1) · lines 1–181
- [`tests/terminal_controls.rs`](../../tests/terminal_controls.rs#L1) · lines 1–1,311
- [`tests/terminal_controls/acceptance.rs`](../../tests/terminal_controls/acceptance.rs#L1) · lines 1–1,391
- [`tests/terminal_controls/context.rs`](../../tests/terminal_controls/context.rs#L1) · lines 1–95
- [`tests/terminal_controls/images.rs`](../../tests/terminal_controls/images.rs#L1) · lines 1–129
- [`tests/terminal_controls/picker.rs`](../../tests/terminal_controls/picker.rs#L1) · lines 1–1,209
- [`tests/terminal_controls/recall.rs`](../../tests/terminal_controls/recall.rs#L1) · lines 1–310
- [`tests/terminal_controls/rewind.rs`](../../tests/terminal_controls/rewind.rs#L1) · lines 1–249
- [`tests/terminal_controls/sessions.rs`](../../tests/terminal_controls/sessions.rs#L1) · lines 1–390
- [`tests/terminal_controls/shell.rs`](../../tests/terminal_controls/shell.rs#L1) · lines 1–245

### B32

Test cases for terminal geometry, modes and appearance (2/3). **Reviewed**.

Luna reported all four complete integration test files.

- [`tests/terminal_geometry.rs`](../../tests/terminal_geometry.rs#L1) · lines 1–3,114
- [`tests/terminal_reflow.rs`](../../tests/terminal_reflow.rs#L1) · lines 1–1,096
- [`tests/appearance_matrix.rs`](../../tests/appearance_matrix.rs#L1) · lines 1–1,392
- [`tests/block_spacing.rs`](../../tests/block_spacing.rs#L1) · lines 1–1,615

### B33

Test cases for terminal geometry, modes and appearance (3/3). **Reviewed**.

Luna reported all seven exact files. The parent cross-checked the shared fixture lifetime in program-terminal tests.

- [`tests/themes.rs`](../../tests/themes.rs#L1) · lines 1–2,294
- [`tests/looks.rs`](../../tests/looks.rs#L1) · lines 1–752
- [`tests/keyboard_appearance.rs`](../../tests/keyboard_appearance.rs#L1) · lines 1–895
- [`tests/startup_dashboard.rs`](../../tests/startup_dashboard.rs#L1) · lines 1–1,098
- [`tests/program_status.rs`](../../tests/program_status.rs#L1) · lines 1–409
- [`tests/program_terminal.rs`](../../tests/program_terminal.rs#L1) · lines 1–551
- [`tests/links.rs`](../../tests/links.rs#L1) · lines 1–233

### B34

Test cases for composer, file mentions, markdown and reflow (1/2). **Reviewed**.

Luna reported every listed range. The parent reproduced the editor fixture failure using a temporary root containing an apostrophe.

- [`tests/composer_appearance.rs`](../../tests/composer_appearance.rs#L1) · lines 1–886
- [`tests/composer_editing.rs`](../../tests/composer_editing.rs#L1) · lines 1–632
- [`tests/composer_editor_contract.rs`](../../tests/composer_editor_contract.rs#L1) · lines 1–405
- [`tests/external_editor.rs`](../../tests/external_editor.rs#L1) · lines 1–638
- [`tests/file_mentions.rs`](../../tests/file_mentions.rs#L1) · lines 1–383
- [`tests/file_mentions_bench.rs`](../../tests/file_mentions_bench.rs#L1) · lines 1–165
- [`tests/markdown_stream.rs`](../../tests/markdown_stream.rs#L1) · lines 1–829
- [`tests/markdown_terminal.rs`](../../tests/markdown_terminal.rs#L1) · lines 1–739

### B35

Test cases for composer, file mentions, markdown and reflow (2/2). **Reviewed**.

Luna reported every assigned range, including both reflow suites and the complete allocation fixture.

- [`tests/reflow_scheduler.rs`](../../tests/reflow_scheduler.rs#L1) · lines 1–1,675
- [`tests/reflow_source.rs`](../../tests/reflow_source.rs#L1) · lines 1–1,104
- [`tests/quit_guard.rs`](../../tests/quit_guard.rs#L1) · lines 1–143
- [`tests/wrap_allocations.rs`](../../tests/wrap_allocations.rs#L1) · lines 1–65
- [`tests/message_prefixes.rs`](../../tests/message_prefixes.rs#L1) · lines 1–140
- [`tests/group_trace.rs`](../../tests/group_trace.rs#L1) · lines 1–445
- [`tests/spinner_trace.rs`](../../tests/spinner_trace.rs#L1) · lines 1–371

### B36

Test cases for tool and view rendering (1/2). **Reviewed**.

Luna reported every assigned range. The parent checked the redraw fixture’s actual lifetime and confirmed the helper already accepts borrowed strings.

- [`tests/tool_backgrounds.rs`](../../tests/tool_backgrounds.rs#L1) · lines 1–280
- [`tests/tool_describe.rs`](../../tests/tool_describe.rs#L1) · lines 1–240
- [`tests/tool_detail_rendering.rs`](../../tests/tool_detail_rendering.rs#L1) · lines 1–263
- [`tests/tool_display.rs`](../../tests/tool_display.rs#L1) · lines 1–282
- [`tests/tool_presentation.rs`](../../tests/tool_presentation.rs#L1) · lines 1–2,030
- [`tests/tool_row_bench.rs`](../../tests/tool_row_bench.rs#L1) · lines 1–112
- [`tests/running_tool_rows.rs`](../../tests/running_tool_rows.rs#L1) · lines 1–744
- [`tests/transcript_expansion.rs`](../../tests/transcript_expansion.rs#L1) · lines 1–1,089
- [`tests/transcript_expansion_terminal.rs`](../../tests/transcript_expansion_terminal.rs#L1) · lines 1–308

### B37

Test cases for tool and view rendering (2/2). **Reviewed**.

Luna reported every assigned range, including the ignored preview benchmark.

- [`tests/transcript_replay.rs`](../../tests/transcript_replay.rs#L1) · lines 1–1,071
- [`tests/view_layout.rs`](../../tests/view_layout.rs#L1) · lines 1–732
- [`tests/ui_hooks.rs`](../../tests/ui_hooks.rs#L1) · lines 1–814
- [`tests/stream_position.rs`](../../tests/stream_position.rs#L1) · lines 1–245
- [`tests/stream_preview_bench.rs`](../../tests/stream_preview_bench.rs#L1) · lines 1–410

### B38

Test cases for extensions, plugins and Lua boundaries. **Reviewed**.

Luna reported every exact file range, including extensions_storage. The parent confirmed temporary handles in the child-session fixtures.

- [`tests/extensions_storage.rs`](../../tests/extensions_storage.rs#L1) · lines 1–3,499
- [`tests/plugin_install.rs`](../../tests/plugin_install.rs#L1) · lines 1–102
- [`tests/plugin_manifest.rs`](../../tests/plugin_manifest.rs#L1) · lines 1–58
- [`tests/plugin_picker.rs`](../../tests/plugin_picker.rs#L1) · lines 1–215
- [`tests/plugin_sessions.rs`](../../tests/plugin_sessions.rs#L1) · lines 1–701
- [`tests/plugin_tests.rs`](../../tests/plugin_tests.rs#L1) · lines 1–282
- [`tests/lua_native.rs`](../../tests/lua_native.rs#L1) · lines 1–109
- [`tests/writing_extensions.rs`](../../tests/writing_extensions.rs#L1) · lines 1–120
- [`tests/action_conditions.rs`](../../tests/action_conditions.rs#L1) · lines 1–369
- [`tests/background_work.rs`](../../tests/background_work.rs#L1) · lines 1–717
- [`tests/notice_replay_bench.rs`](../../tests/notice_replay_bench.rs#L1) · lines 1–53
- [`tests/notices.rs`](../../tests/notices.rs#L1) · lines 1–125
- [`tests/doc_examples.rs`](../../tests/doc_examples.rs#L1) · lines 1–299
- [`tests/readme_turn.rs`](../../tests/readme_turn.rs#L1) · lines 1–524
- [`tests/escape_injection.rs`](../../tests/escape_injection.rs#L1) · lines 1–42

### B39

Test cases for providers, effort, tools and MCP (1/2). **Reviewed**.

Luna reported all six files and traced offline transport barriers.

- [`tests/provider_management.rs`](../../tests/provider_management.rs#L1) · lines 1–2,557
- [`tests/provider_roles.rs`](../../tests/provider_roles.rs#L1) · lines 1–92
- [`tests/provider_startup.rs`](../../tests/provider_startup.rs#L1) · lines 1–523
- [`tests/provider_tools.rs`](../../tests/provider_tools.rs#L1) · lines 1–1,124
- [`tests/effort_contract.rs`](../../tests/effort_contract.rs#L1) · lines 1–132
- [`tests/effort_routes.rs`](../../tests/effort_routes.rs#L1) · lines 1–208

### B40

Test cases for providers, effort, tools and MCP (2/2). **Reviewed**.

Luna reported all four complete integration files and traced the shared fixture startup and cancellation paths.

- [`tests/custom_endpoints.rs`](../../tests/custom_endpoints.rs#L1) · lines 1–849
- [`tests/nested_tools.rs`](../../tests/nested_tools.rs#L1) · lines 1–1,199
- [`tests/mcp_startup.rs`](../../tests/mcp_startup.rs#L1) · lines 1–235
- [`tests/reasoning_effort.rs`](../../tests/reasoning_effort.rs#L1) · lines 1–1,516

### B41

Test cases for session, persistence and context. **Reviewed**.

Luna reported all 19 complete test files. No additional candidate was retained.

- [`tests/session_launch.rs`](../../tests/session_launch.rs#L1) · lines 1–349
- [`tests/session_resume_bench.rs`](../../tests/session_resume_bench.rs#L1) · lines 1–553
- [`tests/seed_session.rs`](../../tests/seed_session.rs#L1) · lines 1–15
- [`tests/sqlite_bundled.rs`](../../tests/sqlite_bundled.rs#L1) · lines 1–655
- [`tests/sqlite_store.rs`](../../tests/sqlite_store.rs#L1) · lines 1–1,004
- [`tests/context_overflow.rs`](../../tests/context_overflow.rs#L1) · lines 1–34
- [`tests/context_usage.rs`](../../tests/context_usage.rs#L1) · lines 1–405
- [`tests/infinite_context_bench.rs`](../../tests/infinite_context_bench.rs#L1) · lines 1–295
- [`tests/infinite_context_window_bench.rs`](../../tests/infinite_context_window_bench.rs#L1) · lines 1–268
- [`tests/system_prompt.rs`](../../tests/system_prompt.rs#L1) · lines 1–107
- [`tests/tail_message_wire.rs`](../../tests/tail_message_wire.rs#L1) · lines 1–130
- [`tests/turn_events.rs`](../../tests/turn_events.rs#L1) · lines 1–288
- [`tests/event_order.rs`](../../tests/event_order.rs#L1) · lines 1–77
- [`tests/agent_messages.rs`](../../tests/agent_messages.rs#L1) · lines 1–44
- [`tests/json_session.rs`](../../tests/json_session.rs#L1) · lines 1–578
- [`tests/interactive_resume_bench.rs`](../../tests/interactive_resume_bench.rs#L1) · lines 1–113
- [`tests/tracing_spans.rs`](../../tests/tracing_spans.rs#L1) · lines 1–1,586
- [`tests/xdg_paths.rs`](../../tests/xdg_paths.rs#L1) · lines 1–170
- [`tests/release_contracts.rs`](../../tests/release_contracts.rs#L1) · lines 1–920

## Structural screening

The [structural review](comprehensive-rust-audit.md#module-structure-and-size) uses the same 282 files. All parsed with Syn 2.0.119. This second pass measured every file and targeted the source reading at responsibility boundaries. The earlier 41 batches describe the idiomatic review.

For the source ranking, subtract the inclusive attribute-to-end spans of directly marked `#[cfg(test)]` items and `#[test]` functions, counting overlapping lines once. Keep comments and blanks outside those spans. Ignore the standalone launcher test file for ranking. This estimates implementation size without expanding macros or evaluating every configuration. In particular, test-only helpers without direct markers can remain. Function spans run from `fn` through the closing brace, including comments, nested closures and macro invocations. Fields count named or tuple fields as written.

### All source files over 1,000 remaining lines

| Source | Total | Outside test items | Longest free function or impl method | Lines | Review decision |
| --- | ---: | ---: | --- | ---: | --- |
| [src/extensions/host.rs](../../src/extensions/host.rs) | 11493 | 5542 | [`make_mote_table`](../../src/extensions/host.rs#L3274) | 472 | M1–M3 |
| [src/frontend/core.rs](../../src/frontend/core.rs) | 7842 | 4801 | [`styled_live_frame`](../../src/frontend/core.rs#L4342) | 347 | M4–M5 |
| [src/headless.rs](../../src/headless.rs) | 4367 | 4149 | [`run_driven_turn`](../../src/headless.rs#L2183) | 205 | M9 |
| [src/frontend/composer.rs](../../src/frontend/composer.rs) | 4541 | 3588 | [`styled_frame`](../../src/frontend/composer.rs#L2816) | 456 | M6 |
| [src/session.rs](../../src/session.rs) | 6704 | 3156 | [`inbox_task`](../../src/session.rs#L2395) | 642 | M10 |
| [src/contracts.rs](../../src/contracts.rs) | 3594 | 3067 | [`account_for_children`](../../src/contracts.rs#L584) | 62 | M11 |
| [src/frontend/tool_presentation.rs](../../src/frontend/tool_presentation.rs) | 3284 | 3029 | [`render_page_styled_with_breaks`](../../src/frontend/tool_presentation.rs#L2812) | 178 | M7 |
| [src/frontend/views.rs](../../src/frontend/views.rs) | 3900 | 2576 | [`update`](../../src/frontend/views.rs#L2007) | 241 | M8 |
| [src/frontend/loop.rs](../../src/frontend/loop.rs) | 3821 | 2413 | [`run_terminal_with_editor`](../../src/frontend/loop.rs#L796) | 1617 | M5 |
| [src/frontend/ui.rs](../../src/frontend/ui.rs) | 2594 | 2403 | [`route_input`](../../src/frontend/ui.rs#L1833) | 149 | M8 |
| [src/frontend/writer.rs](../../src/frontend/writer.rs) | 2571 | 2056 | [`transform`](../../src/frontend/writer.rs#L480) | 84 | M7 |
| [src/providers/shared_crate.rs](../../src/providers/shared_crate.rs) | 4074 | 2046 | [`classify_genai_kind`](../../src/providers/shared_crate.rs#L1407) | 108 | M12 |
| [src/launcher/runtime.rs](../../src/launcher/runtime.rs) | 1900 | 1900 | [`prepare_key_route`](../../src/launcher/runtime.rs#L1040) | 146 | M9 |
| [src/providers/openai.rs](../../src/providers/openai.rs) | 3108 | 1741 | [`on_completed`](../../src/providers/openai.rs#L1158) | 389 | M12 |
| [src/main.rs](../../src/main.rs) | 2717 | 1582 | [`run`](../../src/main.rs#L1217) | 204 | M9 |
| [src/frontend/styled.rs](../../src/frontend/styled.rs) | 1864 | 1557 | [`layout`](../../src/frontend/styled.rs#L448) | 110 | M6 |
| [src/commands.rs](../../src/commands.rs) | 2030 | 1449 | [`builtin_definitions`](../../src/commands.rs#L372) | 152 | Keep command resolution together. Effort formatting is a separate candidate at 114–225. |
| [src/agent_loop.rs](../../src/agent_loop.rs) | 3496 | 1380 | [`run_inner`](../../src/agent_loop.rs#L497) | 340 | Keep step order visible in run_inner. See C1–C2. |
| [src/frontend/core/reflow.rs](../../src/frontend/core/reflow.rs) | 2022 | 1365 | [`replay_inner`](../../src/frontend/core/reflow.rs#L339) | 320 | Keep replay planning separate from live state. See M4. |
| [src/tools.rs](../../src/tools.rs) | 2985 | 1347 | [`dispatch_checked`](../../src/tools.rs#L1015) | 168 | Keep dispatch ordering in one place. See M13. |
| [src/providers/chat_completions.rs](../../src/providers/chat_completions.rs) | 1598 | 1318 | [`process_choice`](../../src/providers/chat_completions.rs#L794) | 138 | Keep stream state provider-specific. See P1. |
| [src/store.rs](../../src/store.rs) | 2441 | 1156 | [`fork`](../../src/store.rs#L466) | 59 | Keep validation beside the store contract. See S10. |
| [src/providers/auth.rs](../../src/providers/auth.rs) | 1511 | 1140 | [`credential`](../../src/providers/auth.rs#L523) | 67 | Keep credential renewal and failure classification local. |
| [src/plugins.rs](../../src/plugins.rs) | 1774 | 1086 | [`command`](../../src/plugins.rs#L673) | 74 | Fix transaction ownership before moving commands. See G1–G2. |
| [src/tools/mcp.rs](../../src/tools/mcp.rs) | 1875 | 1083 | [`invoke_inner`](../../src/tools/mcp.rs#L706) | 149 | Keep cancellation beside request dispatch. See T4. |
| [src/providers.rs](../../src/providers.rs) | 1774 | 1082 | [`run_request`](../../src/providers.rs#L835) | 167 | Separate route modeling from transport changes. See P1–P2. |
| [src/frontend/picker.rs](../../src/frontend/picker.rs) | 1223 | 1079 | [`styled_frame`](../../src/frontend/picker.rs#L750) | 257 | Keep picker geometry beside hit testing. |
| [src/frontend/render/markdown/render.rs](../../src/frontend/render/markdown/render.rs) | 1055 | 1055 | [`parse_blocks`](../../src/frontend/render/markdown/render.rs#L88) | 177 | Keep block parsing and rendering together pending a second consumer. |
| [src/providers/catalog/management.rs](../../src/providers/catalog/management.rs) | 2019 | 1022 | [`logout`](../../src/providers/catalog/management.rs#L528) | 113 | Fix atomic config publication first. See P6. |
| [src/tools/shell.rs](../../src/tools/shell.rs) | 1927 | 1019 | [`follow`](../../src/tools/shell.rs#L333) | 82 | Preserve process cleanup ownership. See T2. |

### Functions of 200 lines or more outside that table

- [`src/extensions/host/ui.rs::install`](../../src/extensions/host/ui.rs#L23) spans 777 lines.
- [`src/tools/codemode.rs::run_on_blocking_thread`](../../src/tools/codemode.rs#L423) spans 268 lines.
- [`src/extensions/host/store.rs::install`](../../src/extensions/host/store.rs#L24) spans 248 lines.
- [`src/frontend/tool_presentation/group_context.rs::group_call_context_raw`](../../src/frontend/tool_presentation/group_context.rs#L100) spans 224 lines.
- [`src/extensions/host/tools.rs::install`](../../src/extensions/host/tools.rs#L78) spans 201 lines.
