# Context usage

**[Next round](README.md#next-round) · checked against `96ed416`, 2026-12-26** · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0044](../decisions/0044-bundled-compaction.md) and [0078](../decisions/0078-request-budget.md)

**Goal:** a user can tell how full the context is, with or without a footer, and compact, start fresh or carry on by choice.

## Today

Everything except the number is in place:

- Providers report token counts, and each reply saves them in history (`src/contracts.rs:259` `Usage`, `:310` `Reply`).
- The status field can already print `42% context` (`src/frontend/ui.rs:434` `status_field_text`).
- `session_appearance` always sets `context_used: None` (`src/headless.rs`), so a footer shows only `200k window`.
- The native look has no footer ([0089](../decisions/0089-minimal-native-look-and-notices.md)). Only the opt-in looks have one, so filling in the number alone would change nothing for most users.
- The bundled manager compacts by itself near 85% of its budget (`compact_at` in `bundled/context/manager.lua`).

## Behaviour

**Without a footer**, Mote posts one notice when a reply takes the context past 70%:

```text
 · context 72% full (144k of 200k) · /compact to shorten it
```

It appears once, and again only after a compaction or a model switch has brought the number back under 70%. Resuming a session that is already past 70% shows it once. `/session` shows the number at any time. A look that draws the `context` status field turns the notice off, because its footer already says so.

**With a footer:**

| State | Footer |
| --- | --- |
| Before the first reply | `200k window` |
| After a reply | `42% context` |
| 70% or more | Same text in the warning colour |
| 90% or more | `91% context · /compact` in the error colour |
| After compaction, before the next reply | `context compacted` |
| Provider reports no usage | `200k window`, as now |
| Window unknown | `84k used` |

- The number updates after every model reply, including each step of a tool-using turn.
- A resumed session shows its last known value immediately.
- After a model switch, the percentage is recalculated against the new window. The token count stays the same until the next reply.
- Values above 100% show as `100%+`. They can happen after switching to a smaller model.
- Colour is never the only signal: the 90% state adds text.

`/session` shows the name, ID, directory, store and resume command today. Add the totals:

```text
Context   84k of 200k (42%) · reserve 16k
Session   1.2M in (1.0M cached) · 48k out · 37 requests
```

Cost is left out. Mote has no price data, and a wrong price is worse than none.

## What the number means

`used = input_tokens + output_tokens` of the newest assistant reply. That is what the next request will carry, before the next user message and tool results. The provider counted it, so it needs no local estimate.

All three adapters must report `input_tokens` as the whole prompt, cached tokens included.

| Adapter | Source | Finding |
| --- | --- | --- |
| OpenAI Responses | `src/providers/openai.rs` | Copied as sent. `cached_tokens` arrives under `input_tokens_details`, as part of the total. Pin it with a fixture. |
| OpenCode Go | `src/providers/opencode_go.rs` | Copied as sent, with the same nesting. Not confirmed against the live gateway. |
| Anthropic through `genai` | `src/providers/shared_crate.rs` `core_usage` | Settled by reading `genai` 0.7.7: it adds cache reads and writes to `prompt_tokens`, streaming (`merge_usage_snapshot`) and not (`into_usage`). No Mote fixture has cache counts yet. |

Document that meaning on the `Usage` struct. If a fixture or a later live check disagrees, fix the adapter.

## Upstream

- **Pi** shows the percentage, window, token totals and cost. It turns to the warning colour above 70% and the error colour above 90%, and shows `?` after compaction until the next reply (`dist/modes/interactive/components/footer.js`).
- **Codex** offers [context used, context remaining and window size](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/chatwidget/status_surfaces.rs#L908) as status items.
- **Claude Code** has [`/context`](https://code.claude.com/docs/en/sessions#manage-context-within-a-session) for a breakdown.

## Design

The terminal already receives every accepted record, live and during replay. It can work out usage by itself, with no new session event or saved data.

```rust
// src/frontend/usage.rs
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageTracker {
    context_tokens: Option<u64>,   // newest reply, None after compaction
    compacted: bool,
    totals: UsageTotals,           // input, cached, output, requests
    last_pos: Pos,                 // ignore records seen twice during catch-up
}
impl UsageTracker {
    pub fn observe(&mut self, record: &Record);
    pub fn reset(&mut self);       // session switch
}
```

- `TerminalCore` calls `observe` for each record in `on_accepted` and while paging history. `last_pos` prevents double counting after an overflow reattach.
- Detect compaction from an extension record of kind `SUMMARY_KIND`, which Rust appends for any manager (`src/context.rs:405` `append_summary`). A manager that reduces context some other way keeps the last reported number until the next reply.
- `UiBridge` merges `core.usage()` into its `SessionAppearance` where it already merges effort (`src/frontend/ui.rs:626`). Remove the misleading `context_used: None` path once this works.
- `status_field_text` handles the new states, and the field's colour token depends on the percentage.
- **Resume with bounded replay.** If replay stops paging the whole history, seed the tracker with `SessionBackend::read` on the newest page. Totals then cover replayed records only and must be labelled "since resume".

**Lua.** The status and composer contexts already pass `context_window` and `context_used`, and the `codex` and `claude-code` looks already draw them. Add the rest:

```lua
---@class MoteStatusContext            -- existing class, new fields
---@field context_percent integer|nil
---@field context_compacted boolean
---@field usage { input: integer, cached: integer, output: integer, requests: integer }
```

Thresholds and colours in the default footer are presentation. Keep them in the bundled preset if it renders its own status, and in Rust only for the plain fallback.

**Headless.** `PersistentHeadless::usage()` returns the same struct by feeding its own tracker from accepted records.

## Files

| File | Change |
| --- | --- |
| `src/frontend/usage.rs` (new), `src/frontend/mod.rs` | Tracker |
| `src/frontend/core.rs` | Observe records, reset on session change |
| `src/frontend/ui.rs` | Merge, new states, colours, Lua fields |
| `src/headless.rs` | `usage()`; remove the hard-coded `None` |
| `src/providers/**` | Only if a fixture shows a different meaning |
| `types/mote.lua`, `plugins/presets/**` | Types and preset rendering |

No saved format changes. Sessions recorded before usage existed show the window only.

## Work orders

| Order | Work | Needs |
| --- | --- | --- |
| A | One cache-hit fixture per adapter, and the comment on `Usage` | — |
| B | Tracker and unit tests | — |
| C | Core, bridge, 70% notice, footer states, Lua fields | B |
| D | Preset rendering, `/session` totals | C, sessions |

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `input_tokens_include_cached` (one per adapter) | `src/providers/**` | A fixture with cache hits gives the full prompt count |
| `tracker_uses_newest_reply_only` | `usage.rs` | Earlier replies count toward totals, not context |
| `replayed_records_count_once` | `usage.rs` | Same totals after an overflow reattach |
| `compaction_clears_context_until_next_reply` | `usage.rs` | State and text |
| `missing_usage_keeps_last_known_value` | `usage.rs` | A reply without usage does not reset it |
| `notice_once_past_70_without_a_footer` | `core.rs` | One notice across several replies, again only after dropping below; none when a look draws the field |
| `footer_states_at_each_threshold` | `ui.rs` | 0, 69, 70, 89, 90 and over 100 |
| `model_switch_recomputes_percentage` | `tests/provider_management.rs` | New window, same tokens |
| `resumed_session_shows_usage_before_first_prompt` | `tests/terminal_controls.rs` | From saved history, with no model call |
| `custom_status_reads_raw_usage` | `tests/ui_hooks.rs` | Lua receives the numbers |

## Acceptance

1. Run a scripted session whose replies report 10%, 72% and 91% of the window. With no plugin, one notice appears at 72%. With `mote-status`, the footer changes as described.
2. Exit and resume it. The footer shows 91% before any prompt.
3. Compare Mote's number with the provider's own usage for one manual session on each connection. This is a manual check outside the test suite.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| The bundled manager may send less than the last request, for example after memory folding. | The next reply corrects the number. State the meaning in `/help`. |
| Should Mote show the point where automatic compaction starts? | Not yet. The threshold belongs to the Lua manager (`bundled/context/manager.lua:501`), which would have to report it. |
| Should cost be added later? | Only with a maintained price source. Users can build it from the raw fields. |
