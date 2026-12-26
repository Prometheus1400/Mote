# UI test audit: cleanup pass

Status: partial cleanup (second pass), 2026-12-26. Recorded in a clone of the working tree (base commit `base`), not committed. Source audit: the read-only inventory `ui-test-audit.md` (2026-12-26), which was written without running any test.

## Method

- Work ran only in the clone. Each claim from sections 2A, 2B and 2C was checked by reading the test and the product path, then by a product mutation.
- Mutation proof: a temporary change to product code or to an embedded Lua plugin, a run of the surviving test binary (`bash <scratchpad>/bin/clonetests.sh <clone> <regex>`), then restoration from saved copies. A removal is justified only if its survivor fails under the mutation.
- Build: `cargo test --locked --no-run` on the base tree compiled without errors before edits.
- No real model, network or provider was used. All tests run offline.
- Test names were used to locate tests because the audit's line numbers had drifted.

## Removed

Each removal below had its survivor run under a product break that fails the removed test. Breaks were temporary edits to product code or to the embedded Lua UI, restored with `git checkout` (product files had no other edits in the clone).

| Test removed | Surviving test | Proof |
| --- | --- | --- |
| `markdown_terminal::retry_discards_unprinted_live_markdown_and_starts_fresh` (audit 2A group 5) | `markdown_stream::retry_and_truncation_start_fresh_geometry` | Mutated `MarkdownStream::reset` to return immediately. The survivor failed. The notice text "discarded below this line" stays covered by `reflow_source` (the notice tests). |
| `stream_position::short_history_stays_committed_when_final_response_fits` (2A group 35) | `stream_position::final_promotion_commits_the_preview_once_without_clearing_or_repainting` (prior pairs {0, 7}; marker once; no `2J`/`3J`) | Break: `RatatuiSink::synchronized` writes `ESC[2J` first. Old test fails; survivor fails. Break: `commit_styled_with_live` queues each commit twice. Old `final_promotion` test fails; survivor fails. |
| `themes::theme_preference_persists_under_config_root_only` (2A group 34) | `themes::preference_round_trips_privately_under_config_root_and_keeps_malformed_file` (round trip, config-root path, no data/cache dirs, mode 0600, malformed file kept) | Break: `save_preference` writes mode 0644. Old test fails; survivor fails. |
| `reflow_source::exact_row_cap_omits_notice_and_one_over_adds_it`, `reflow_source::replay_is_bounded_by_rows_pages_and_keeps_history_notice`, `reflow_source::replay_stats_report_small_and_long_histories` (2A group 16) | `reflow_source::replay_row_cap_is_exact_at_budget_and_bounds_long_histories` (table over 10, 1000, 1001, 1300, 10 000 records) | Break: the notice branch in `core/reflow.rs` is disabled (`if false && history_truncated`). Both old cap tests fail; survivor fails. The old stats test has no notice assertion, so it passes under the break; the survivor covers its checks. |
| The picker reorder check in `composer_appearance::picker_groups_highlights_marks_state_and_preserves_selection_across_updates` (2A group 7, part of 369) | `src/frontend/picker.rs::refresh_reordering_keeps_highlighted_key` (kept, not removed) | Break: `ModelPicker::update` ignores the highlighted key. The composer part failed before removal. After removal, the picker unit test fails under the same break. |
| The user and assistant row checks in `themes::default_style_uses_compact_unboxed_surfaces_and_distinct_role_identity` (2A group 26). The test keeps only the tool-row table and is renamed `default_tool_rows_keep_one_glyph_and_token_per_status`. The survivor gains the three extra checks (user span token, assistant background, assistant padding). | `ui_hooks::default_messages_separate_roles_once_during_streaming_and_keep_tools_grouped` | Break: quiet user message `padding.left` changed from 1 to 2 in `plugins/ui/quiet/init.lua`. Old `themes` test fails; surviving `ui_hooks` test fails. |

Net test count: 1148 to 1144. `reflow_source` goes from 14 to 12 tests because three cap tests become one.
## Not removed, with reason

| Audit item | Decision |
| --- | --- |
| 2A group 6: remove `markdown_terminal::accepted_corrected_tail_consumes_its_preview_by_identity_once` | Kept. Not proven: no product mutation was found that breaks the identity check and fails the loop survivor. |
| 2A group 8: remove `picker::masked_prompt_never_renders_secret_characters` | Kept. Its Debug redaction assertions on `Effect::ProviderSecret` are not in the survivor `composer_appearance::masked_login_secret_never_reaches_draft_or_frame_and_survives_resize`. |
| 2A group 33: remove `themes::...cancel` (1911) | Kept. Its "cancel writes no preference" check needs an intermediate state; `slash_theme_previews_cancels_confirms_persists...` writes the preference on confirm, so a persist-on-cancel break would be overwritten and not seen. Not moved. |
| 2A group 33: cut `themes` 2000 to one theme | Not done. It runs the loop per bundled variant; the cut is a speed change, not a redundancy removal, and it would lose loop coverage for other variants. |
| 2A group 31 (`themes` 338, 438, 839), 32 (564, 1004) | Not done. Each needs a shared table design and a break proof. |
| 2A group 17 (`reflow_source` 762, 808, 630, 689) | Not done. The call-id and retry cases use different snapshot shapes; not merged in this pass. |
| 2A group 2 (`styled.rs` 1512, 1756, 1769, 1781) | Not done. The four tests check different properties (graphemes, layout, block border). |
| 2A group 4 (`markdown_stream` pair, `render.rs` table tests) | Not done. The audit's line numbers for `render.rs` do not match the current file. |
| 2A group 27 (`ui_hooks` 460, 656) | Not merged. Both assert the plain UI with no warnings. A break that makes plain UI show a warning needs a new seam; none was found in the time for this pass. |
| 2A group 28 (`ui_hooks` 526, 593) | Not merged. Different setups (spec order vs init priority); needs a table. |
| 2A group 1, 2 (`terminal_appearance`, out of scope) | Out of scope for this pass. |
## Strengthened or fixed (2B and related)

| Test | Problem | Change | Proof |
| --- | --- | --- | --- |
| `ui_helpers::show_omitted_hides_text_notices_and_final_gutter_closes_visible_content` | The fixture used `"a\\nb\\nc"` in `json!`, a literal backslash-n, so no multi-line text was tested. | Changed to `"a\nb\nc"`. | Mutated `show_omitted` to always be true. The test fails. |
| `quiet_tools::bundled_group_reports_failure_and_optional_elapsed` | `contains("x")` matched `missing.txt` through "txt". | Checks the group header `1 failed` and the detail row `not found: missing.txt`. | Mutated the quiet summary failure label. The test fails. |
| `ui_hooks::bundled_preset_tool_layout_overrides_are_per_tool` | Joined with a literal `\\n`, and checked only that both commands appear, which any layout satisfies. | Joins with real newlines and checks that each shell command has its own row. | Mutated the quiet tool layout to `summary`. The test fails. |
| `startup_dashboard::custom_startup_hook...` | Hard-coded `v=0.0.0`. | Uses `env!("CARGO_PKG_VERSION")`. | Passes at the current version. It is not a mutation test, but the value is no longer a literal. |

## Support and scaffolding (2C)

- `tests/support/wait.rs` (earlier pass): `DEADLOCK` (60 s), `within` and `wait_for`. Used by `startup_dashboard`, `group_trace`, `spinner_trace` and `quiet_transcript`.
- `tests/support/jsonl.rs`: `#![allow(dead_code)]` with a comment (earlier pass).
- `tests/support/writer.rs` (new): `SharedWriter`, the in-memory terminal writer. Now used by `stream_position` and `themes`, replacing their copies (24 and 14 lines).
- `tests/support/scripted.rs` (new): `Gate` (a latch) and `QueueModel`, a scripted `Model`. Builder-style API: `QueueModel::new()`, `QueueModel::gated(gate, attempt)` (holds one zero-based attempt), `QueueModel::gated_every(gate)`, `reply(text, calls)`, `push(Reply)`, `requests()`, `check_exhausted()`. Used by `group_trace`, `quiet_transcript`, `spinner_trace` and `startup_dashboard`, replacing four copies (72, 104, 67 and 101 lines in base, the Gate block included). The `captured` field is public because `group_trace` reads it.
- Net scaffolding: 382 lines of copies removed from the four test files and the two writer copies; 174 lines added in `support/`. Net about 208 lines fewer.
- Not done: `SessionPort` fakes (`ScriptPort`, `LiveSource` in `markdown_terminal` and `stream_position`, `themes`), `Fixture` and `TestResolver`, `UI_OWNERS`, trace helpers, and the VT emulator. The `SessionPort` fakes differ in event source (a vector in `markdown_terminal`, a channel in `stream_position`) and in the `Queued` reply, so a single builder needs its own pass with a break proof.
- Startup dashboard sleeps: unchanged (see below).
## Startup dashboard sleeps (not fixed)

`startup_dashboard::custom_startup_hook_overrides_bundled_and_latches_through_active_work_reload_and_resize` still uses two real sleeps (100 ms and 50 ms) around `/reload`, Escape and Enter. Replacing the Escape sleep with a condition deadlocked: waiting for `/reload` to appear in the live frame, then pushing Escape and Enter, never reloads. Removing Escape also deadlocked. The likely cause is the input layer waiting on a lone Escape, but this was not confirmed. The sleeps stay until someone checks how the input parser buffers Escape (observation, not verified).

## Remaining for the out-of-scope files

Not touched, because another agent is changing them: `terminal_geometry`, `reflow_scheduler`, `keyboard_appearance`, `viewer_navigation`, `tool_detail_rendering`, `tool_backgrounds`, `tool_presentation`, `transcript_spacing`, `terminal_appearance`, `terminal_controls`, `terminal_reflow`, `ui_presets`, and unit tests in `core.rs`, `loop.rs`, `views.rs`.

Items in the audit that involve them and were not done here:
- 2A group 1: remove `terminal_appearance::493`, its survivor is in `styled.rs`.
- 2A group 2: merge `terminal_appearance::354` and `428`, remove `1227`.
- 2A group 11, 12, 14, 18, 19, 20, 21, 22, 23, 24, 25, 29, 30: all span out-of-scope files.
- 2B: `reflow_scheduler` draft checks, `terminal_appearance:1164`, `tool_presentation:751, 1501, 1963`, `keyboard_appearance:854`.
- 2B `composer_appearance:711` (`contains('>')`): not located. The audit's line does not match a `>` lookup in the current file.
- 2B `reflow_source:723` and `reflow_source:756` (`contains("000") || contains("attempt block")`): the OR was left unchanged. A tighter `attempt block 700` assertion passed, but a mutation of the committed preview source did not fail it, so it was reverted.
- 2C: the `SessionPort`, `LiveSource`, `SharedWriter`, `Gate`, `Model` and `Fixture` helpers, and the VT emulator.

## Product findings

None verified in this pass. The audit's section 0 risks (terminal restore without `Drop`, escape injection from tool output, scrollback purge on replay) are not tested here and were not re-checked.

## Counts

- Tests before this pass (base plus the first pass): 1148 passed.
- Tests after this pass: 1144 passed across 56 test binaries (`clonetests.sh`, full run, no failures). Removed: 4 (stream_position 2 to 1, themes preference 2 to 1, reflow_source 3 to 1 for the cap group). Measured with `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_{DEV,TEST}_DEBUG=0` because the disk was full; the counts do not depend on these settings.
- Commands: `bash <scratchpad>/bin/clonetests.sh <clone> [regex]`. Mutation runs used `cargo test --locked --test <name>` and `cargo test --locked --lib <name>` on the mutated tree; every mutation was reverted with `git checkout -- <file>` and `git diff base -- src plugins bundled` shows only the earlier `ui_helpers.rs` test fixture change.
