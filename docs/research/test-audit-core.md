# Core test audit

Status: Complete for the non-UI tests; open findings listed below · 2026-12-26

Question: which non-UI tests repeat each other, and which promises in the [engineering specification](../engineering-spec.md) could break without a test failing?

Scope: everything outside `src/frontend/` and the terminal tests. Method: read every test in scope, map it to the contract it protects, remove a test only where a named survivor covers the same behaviour, then break the product code by hand to check the survivors ([probes](#mutation-probes)). Paths are relative to the repository root; unit tests live in the `tests` module of the file named.

| | Before | After |
| --- | --- | --- |
| Tests run by the full suite, UI included | 1,114 | 1,053 |
| Distinct tests | 1,099 | 1,059 |

73 tests were removed or merged; 23 new tests and 10 merged ones replaced them. Another 20 fewer runs come from launcher tests that ran three times. Three full runs gave the same result: everything passes except `src/extensions/assets.rs::specs_for_filters_in_argument_order_and_covers_every_owner`, which already failed before the audit.

## Bugs fixed

| Bug | User effect | Fix | Test |
| --- | --- | --- | --- |
| A crashed MCP server was never replaced; `is_closed()` only reports a local close | Every later call to that server failed until restart | `src/tools/mcp.rs` `is_dead` also checks the transport | `src/tools/mcp.rs::crashed_stdio_server_fails_that_call_and_is_restarted_for_the_next` |
| Two processes on one JSONL session: the second writer's duplicate reached disk before the error | Session could no longer be opened | `src/store.rs` `append_sync` checks the length, writes and flushes under one file lock | `tests/sqlite_bundled.rs::second_process_cannot_overwrite_or_duplicate_a_record` |
| Two first launches raced to create the SQLite tables | One of them failed to start | `bundled/store/sqlite.lua` `init` uses `IF NOT EXISTS` | `tests/sqlite_bundled.rs::first_launch_race_does_not_fail_on_existing_tables` |
| A call with blank arguments passed validation as `{}` but was forwarded blank | MCP rejected it as `null`; plugin callbacks got `""` | `src/tools.rs` `dispatch_checked` normalises once | `src/tools.rs::call_without_arguments_reaches_mcp_and_plugins_as_an_empty_object` |
| A cancelled MCP call was recorded as `Cancelled`, even after its request was sent | The model could assume nothing had happened and repeat a change | `src/tools/mcp.rs` `invoke_inner`: sent calls tell the server to stop and keep the answer for half of `CANCEL_GRACE`; otherwise `Unresolved` | `tests/nested_tools.rs::cancelled_direct_mcp_call_keeps_its_own_unknown_outcome`, `tests/nested_tools.rs::cancellation_gated_child_attaches_cancelled` |
| One failing MCP server aborted launch; a server that never listed its tools hung it | Mote did not open | `src/main.rs` `discover_mcp_servers`: servers start together; a failed one is left out with a `mote: skipped:` line; `tools/list` shares the 10 s bound; Ctrl+C or SIGTERM during startup stops the servers | `tests/mcp_startup.rs`, `src/main.rs::broken_mcp_servers_are_left_out_and_the_rest_keep_their_order` |
| Images in a mixed MCP result vanished; an image alone reached the model as base64 | The model was not told about the image, or got its raw data | `src/tools/mcp.rs` `translate_call_result`: each non-text block becomes a short note; base64 is never sent | `src/tools/mcp.rs::blocks_keep_their_order_and_non_text_becomes_notes` |
| `write` and `edit` replaced a file in place | A full disk left the file cut off | `src/tools/files.rs` `replace_file` writes a temporary file and renames it, or writes in place and restores the original | `src/tools/files.rs::failed_write_keeps_the_original_and_removes_its_temporary_file` |
| `read` had no size limit and waited on a named pipe | A huge file filled memory; a pipe could not be cancelled | `src/tools/files.rs` `read_whole`: 10 MiB, regular files only | `src/tools/files.rs::named_pipe_is_refused_promptly_by_every_tool` |
| The shell had no time limit, and stopping a command missed children in their own group or session | They kept running | `src/tools/shell.rs`: optional `timeout_seconds`; `kill_tree` | `src/tools/shell.rs::cancel_kills_descendant_in_a_new_session` |
| Code Mode had no memory limit | A script could fill memory | `src/tools/codemode.rs`: 256 MiB per script | `src/tools/codemode.rs::script_that_exhausts_memory_fails_and_the_next_call_works` |
| Steering waiting when a turn stopped or failed was dropped | Typed text was lost, and the queue still showed it | `src/session.rs` `take_undelivered`: it goes back into the composer | `tests/terminal_controls/acceptance.rs::terminal_escape_returns_undelivered_steering_to_composer` |
| A failed turn did not hold queued follow-ups | Adding one started an older one | `src/session.rs` `finish_failed` pauses them | `tests/terminal_controls.rs::port_failed_turn_holds_followups_until_resume` |

The first three tests failed before their fixes. The JSONL lock was added later; `src/store.rs::jsonl_two_processes_race_one_saves_and_session_reopens` covers two writers at the same moment. A filesystem without lock support keeps only the length check.

## Open findings

Not fixed: each needs a decision or a larger change.

| Finding | Where | Note |
| --- | --- | --- |
| A shell call cancelled in flight is recorded as `Cancelled` | `src/tools/shell.rs` | [Decision 0032](../decisions/0032-cancellation-grace-period.md) asks for an unknown outcome when a write may have started. MCP calls are fixed; see the bugs fixed above |
| `StepBuilder` and its helpers have no callers | `src/prepare.rs` | Left for the owner to delete; [the first-turn contract](../implementation/first-turn-contracts.md) still names it |

## Added

| Area | Tests |
| --- | --- |
| Session | `src/session.rs`: `steering_at_the_answer_boundary_continues_the_turn`, `stopping_turn_ends_interrupted_at_any_boundary_and_refuses_steering`, `follow_ups_resumed_while_stopping_start_after_the_interruption`; steering refusal added to `cancel_ignored_once_final_saving_begins` |
| Agent loop and cancellation | `src/agent_loop.rs::cancel_during_a_failing_attempt_prevents_the_retry`, `src/contracts.rs::linked_token_wakes_for_any_ancestor_and_never_cancels_upwards` |
| Providers | `src/providers/shared_crate.rs::connection_lost_mid_stream_is_transient_and_yields_no_reply` (clean close, short body, broken chunk) |
| Stores | `tests/sqlite_bundled.rs`: the two tests above and `unusable_database_is_reported_and_left_untouched` (newer schema, corrupt file) |
| Files | `src/tools/files.rs`: `edits_without_one_exact_match_fail_and_write_nothing` (gains CRLF and Unicode rows), `edit_leaves_every_other_byte_unchanged`, `unreadable_targets_fail_with_the_path`, `absolute_and_parent_paths_reach_outside_the_session_directory` |
| Shell | `src/tools/shell.rs`: `command_killed_by_a_signal_fails_and_names_it`, `background_job_neither_hangs_the_call_nor_outlives_it`, `truncation_inside_multibyte_output_stays_valid_text` |
| MCP and dispatch | `src/tools/mcp.rs`: `image_only_result_becomes_a_note_without_its_payload`, `cancelling_a_hung_handshake_settles_without_waiting_for_the_timeout`, and the crash test above; `src/tools.rs`: the blank-argument test above |
| Context budget | `src/prepare.rs`: `manager_budget_excludes_tools_framing_and_the_larger_reserve`, `fixed_costs_above_the_window_fail_before_the_manager_runs`, `input_must_fit_the_budget_including_guidance`, `unreadable_history_fails_the_step_with_the_read_fault` |

## Removed or merged

"Merged" means the assertions moved into the survivor.

| File | Removed or merged | Surviving coverage |
| --- | --- | --- |
| `src/launcher.rs` | 10 tests that ran three times, because two integration tests include the module | `src/launcher/tests.rs`, run once in the `mote` binary |
| `src/tools/files.rs` | `definitions_are_ordered_read_edit_write_shell` | `tests/readme_turn.rs` (exact order) |
| | `relative_paths_resolve_from_the_supplied_root` | the edit and write success tests in the same file |
| | `absolute_and_parent_paths_stay_inside_tempdir` | replaced: it never left the directory |
| | `missing_match_fails…`, `ambiguous_and_overlapping…` | merged into `edits_without_one_exact_match_fail_and_write_nothing` |
| `src/tools/shell.rs` | `pre_cancelled_shell_never_spawns` | merged into `src/tools/files.rs::cancelled_context_runs_no_tool` |
| `src/tools/mcp.rs` | `qualified_name_round_trips…`, `parse_rejects…` | merged into `only_a_fully_qualified_name_parses_back_to_its_identity` |
| | `unknown_tool_error…`, `fixed_text_outcome…`, `local_duplex_without_constructor_end…` | the RPC-error, `duplex_discover_and_invoke…` and `duplex_end_is_consumed_after_close` tests |
| `src/tools.rs` | `scoped_listing_never_invokes_action_checks` (could not fail), `dynamic_filter_recheck_at_dispatch_runs_no_check_after_denial` | merged into `action_checks_run_only_for_calls_the_filter_allows` |
| | `dispatch_rechecks_availability…` | `configured_availability_restricts…`, `codemode_indirect_recursion_is_rejected` |
| | two `real_lua_*` check tests | merged into `real_lua_check_blocks_only_its_tool_before_any_side_effect` |
| `src/store.rs` | `bundled_reads_disk_source` | `tests/release_contracts.rs::bundled_status_disk_edit_vs_embedded_copy` |
| `src/sqlite.rs` | the timed-abort half of `concurrent_calls_serialize_and_paths_are_scoped` | `interrupted_transaction_rolls_back_and_connection_is_reusable` |
| `src/prepare.rs` | 10 tests of the unused `StepBuilder` or of accessors | `adapter_collects_contributions_once_and_budgets_with_tools` (now checks the model passed to plugins); the four context-budget tests above; exact requests in `tests/readme_turn.rs`, which now uses the production `ContextAdapter` |
| `src/context.rs` | `bundled_sources_cover_all_owners` | restated a list |
| | `turn_appender_records_through_turn` | `tests/extensions_storage.rs::automatic_compaction_summarizes_older_history` |
| | whitespace and oversized summary tests | merged into `unusable_automatic_summary_is_never_saved_and_history_stays_whole` |
| `src/session.rs` | `invalid_acknowledgement…`, `stale_acknowledgement_fails_save` | merged into `wrong_acknowledgement_fails_the_save_and_the_held_answer` |
| `src/agent_loop.rs` | `tool_ignoring_cancel_becomes_unresolved_after_grace` | `cancel_during_second_edit_keeps_first_and_unresolved_second` |
| `src/contracts.rs` | `outcome_children_serde_default…` | merged into `record_data_roundtrip_preserves_tool_children…` |
| | `cancel_token_reports_and_waits` | the linked-token test above |
| `src/effort.rs` | `validates_order_and_duplicates`, `explicit_is_strict…` | merged into `tests/effort_contract.rs` |
| `src/runtime.rs` | `tool_context_shape` | restated a struct |
| | two retired-generation tests | merged into `retired_generation_cancels_callback_and_discards_a_late_result` |
| `src/headless.rs` | two alias tests | merged into `direct_requests_without_a_model_use_the_conversation_alias_if_any` |
| `src/extensions.rs` | `command_resolution_retains_builtin_on_conflict` | `src/extensions/host.rs::conflicting_fork_registrations_retain_the_builtin` |
| `src/extensions/host.rs` | three native-baseline tests | merged into `native_tools_survive_competing_plugins_and_yield_to_a_sole_one` |
| | `events_delivered_after_return` | merged into `no_event_delivery_before_yield` |
| | `entry_data_shapes_round_trip` | `history_record_model_and_json_services` |
| | `failed_setup_is_transactional` | `failed_setup_leaks_no_events` |
| | `completion_checks_collect_independently` | `tests/extensions_storage.rs::checks_listeners_nested_tools_and_completion_feedback` |
| `tests/extensions_storage.rs` | `ambiguous_read_candidates_keep_native_tool` | the merged native-baseline test |
| `src/main.rs` | `chatgpt_idle_quit_while_discovery_held…` | `chatgpt_turn_cancel_and_idle_quit_while_discovery_held_cancel_background` |
| `src/providers/catalog.rs` | `multiple_models_on_one_connection…` | merged into `same_model_on_two_connections…` |
| `src/providers/auth.rs` | `discovery_builds_a_catalog_for_the_account`, `production_backend_constructs_offline…` | discovery tests in `tests/provider_management.rs` and the `from_discovered` test in `src/providers/catalog.rs`; the second merged into `siwc_sign_out…` |
| `src/providers/transport.rs` | `constructor_builds_client_without_network` | every transport test builds a client |
| `src/providers/openai.rs` | `truncated_cancelled_or_failed_streams_produce_no_replay`, `stream_context_overflow…`, `malformed_completion_arguments…` | `stream_failure_classifies…` and `earlier_valid_call_plus_malformed_second…`, with the unique cases moved in |
| `src/providers/opencode_go.rs` | five tests of credentials, routes and reasoning replies | the credential checks in `src/providers.rs`; remaining decoder tests in the same file |
| `tests/provider_tools.rs` | two failure tests | merged into `truncation_and_context_overflow_are_specific_and_dispatch_nothing` |
| `tests/provider_management.rs` | `saved_default_survives_restart…` | merged into `launch_key_uses_explicit_route…` |
| | `cli_list_models_test_is_isolated…` (a test of a test) | `tests/xdg_paths.rs` |
| `tests/fixtures.rs` | five tests that the test doubles work when used correctly | `tests/readme_turn.rs` uses them; the strictness tests stay |

## Mutation probes

Each row broke the product code, ran the library tests plus the relevant integration tests, and restored the file.

| Break | Failing test |
| --- | --- |
| Abandon a cancelled tool without its grace period | `src/agent_loop.rs::cooperative_tool_settles_within_grace_keeps_real_outcome` (strengthened) |
| Report an unsettled tool as cancelled instead of unresolved | `src/agent_loop.rs::cancel_during_second_edit_keeps_first_and_unresolved_second` |
| Retry without checking that the turn is active | `src/agent_loop.rs::cancel_during_a_failing_attempt_prevents_the_retry` |
| Skip the availability check at dispatch | `src/tools.rs::configured_availability_restricts_never_widens_and_hidden_hides` |
| Skip the Code Mode recursion check at dispatch | `src/tools.rs::lua_codemode_replacement_excluded_inside_and_forced_inside_scope` |
| Advertise `codemode` everywhere | `src/tools/codemode.rs::definition_is_outside_code_mode_only` (removed, then restored) |
| Skip dynamic filters at dispatch | `src/tools.rs::action_checks_run_only_for_calls_the_filter_allows` |
| Forward blank arguments | `src/tools.rs::call_without_arguments_reaches_mcp_and_plugins_as_an_empty_object` |
| Swap `edit` and `write` in the tool list | `tests/readme_turn.rs::confirmed_edit` |
| Send host control records to the model | `tests/reasoning_effort.rs::effort_records_are_never_model_input` |
| Ignore the effort's output reserve, or the tool definitions, in the budget | `src/prepare.rs::manager_budget_excludes_tools_framing_and_the_larger_reserve` |
| Pass the wrong model to prompt plugins | `src/prepare.rs::adapter_collects_contributions_once_and_budgets_with_tools` (strengthened) |
| Accept another connection's credential, or the wrong kind | `src/providers.rs::credential_for_another_connection_never_reaches_transport`, `credential_of_wrong_kind_never_reaches_transport` |
| Drop each OpenCode Go provider, connection and kind check | `src/providers/opencode_go.rs::encode_rejects_unsupported_connections_and_invalid_inputs` |
| Leave out missing reasoning (OpenCode Go) | `src/providers/opencode_go.rs::explicit_effort_fills_unreplayable_turns_with_empty_reasoning` |
| Treat an early stream end as permanent (OpenAI, OpenCode Go) | `src/providers/openai.rs::explicit_completion_only_eof_is_transient_never_success`, `src/providers/opencode_go.rs::interrupted_tool_stream_releases_no_calls` |
| Treat a dropped Anthropic stream as permanent | `src/providers/shared_crate.rs::connection_lost_mid_stream_is_transient_and_yields_no_reply` |
| Lose `read` or `shell` as a native baseline | `src/extensions/host.rs::native_tools_survive_competing_plugins_and_yield_to_a_sole_one` (strengthened) |
| Always claim a built-in for an ambiguous command | `src/extensions.rs::ambiguity_is_order_independent_and_retains_builtin` |
| Rename `entry_kind` in the Lua record shape | `src/extensions/host.rs::history_record_model_and_json_services` |
| Accept a later, or an earlier, store acknowledgement | `src/session.rs::wrong_acknowledgement_fails_the_save_and_the_held_answer` |
| Ignore steering at the answer boundary | `src/session.rs::steering_at_the_answer_boundary_continues_the_turn` |
| Forget a resume requested while stopping | `src/session.rs::follow_ups_resumed_while_stopping_start_after_the_interruption` |
| Do not wake a linked token when its ancestor is cancelled | `src/contracts.rs::linked_token_wakes_for_any_ancestor_and_never_cancels_upwards` (strengthened) |
| Keep a crashed MCP server | `src/tools/mcp.rs::crashed_stdio_server_fails_that_call_and_is_restarted_for_the_next` |
| Skip the JSONL length check | `tests/sqlite_bundled.rs::second_process_cannot_overwrite_or_duplicate_a_record` |
| Drop the saved choice when effort support is unknown | `tests/effort_contract.rs::explicit_resolution_is_strict_and_restoration_falls_up_then_down` |

Six probes initially survived. They showed that one removed test and one removed assertion were still needed, and that three tests could pass with the behaviour broken. All five were repaired and the probes repeated. The merges and removals not listed here rest on reading alone.

## Left alone

- `interactive_resume_bench`, `memory_bench`, `session_resume_bench` and the startup timing in `provider_startup` measure and are already `#[ignore]`.
- `tests/release_contracts.rs::bundled_memory_modules_are_present…` partly restates a file list. Kept: a missing bundled module breaks every install.
- Not covered: power loss during a write, a shell descendant that fully detaches (double fork) while holding the output pipe, and simultaneous JSONL writes on a filesystem without lock support. Full disks are covered by a child-process test; a shell descendant that leaves its group or session is now stopped on cancel and timeout.
