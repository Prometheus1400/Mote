# Errors and retry

**[Next round](README.md#next-round) · checked against `96ed416`, 2026-12-26** · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0037](../decisions/0037-bounded-model-retries.md), [0036](../decisions/0036-whole-response-before-dispatch.md) and [0067](../decisions/0067-explicit-billing-switch.md)

**Goal:** Mote rides out a short provider problem on its own. When it cannot, the transcript says what failed and what to do next, and one command continues.

## Today

- A transient failure is retried once, immediately (`src/agent_loop.rs:388` `attempt`). A rate limit or overload usually lasts longer than that.
- The HTTP client keeps only the `content-type` and `x-request-id` headers (`src/providers/transport.rs:600`), so `Retry-After` never reaches the loop.
- `LiveEvent::Retrying` carries no reason or delay (`src/contracts.rs`).
- `fault_label` prints a category and code (`src/frontend/render.rs:848`). It drops the message, HTTP status and provider. The recovery hint added by `apply_recovery_hint` (`src/launcher/runtime.rs:398`) lives in that message, so users never see it.
- `on_turn_ended` (`src/frontend/core.rs`) always leaves a transcript line, but only that label, at the plain `Info` level. `model: transient failure` does not say what happened or what to do.
- The native look has no activity row and `on_retrying` posts a notice only if reply text had already printed. By default a retry is therefore invisible.
- After a failure, the user must type a new prompt to continue.

## Behaviour

**While waiting:**

```text
openai is rate limiting requests · retrying in 8s · attempt 2 of 5 · Esc to stop
```

The countdown updates each second. Esc or Ctrl+C stops at once and sends no further request.

This is one muted live row where queued messages are drawn (`native::queue_lines`), so it shows with no plugin loaded and leaves nothing in the transcript. A look with its own activity row draws it there instead. [0089](../decisions/0089-minimal-native-look-and-notices.md) removed retry progress text, so this needs an amendment.

**After giving up**, a block stays in the transcript:

```text
✗ openai is overloaded (HTTP 529, overloaded_error)
  Gave up after 5 attempts over 17 seconds.
  /retry to try again · /model to switch
```

| `Stop` | Heading | Next step offered |
| --- | --- | --- |
| `Transient` with 429 | `<provider>` is rate limiting requests | `/retry`, `/model` |
| `Transient` with 5xx | `<provider>` is overloaded, or had a server error | `/retry`, `/model` |
| `Transient`, no status | Lost the connection to `<provider>` | Check the network, `/retry` |
| `Limit` | Usage limit reached on `<connection>` | `/model`. Never suggest a switch that changes billing without saying so. |
| `AuthDenied` | `<provider>` rejected the credential | `/login <connection>` |
| `ContextOverflow` | The conversation is too long for `<model>` | `/compact` |
| `Truncated` | The reply was cut off | `/retry` |
| `Failed` | `<provider>` rejected the request | `/model` |
| `Fault::Budget` | Not enough room for the next request | `/compact` |

**`/retry`** starts a new turn from the saved history without adding a user message. It works after a failed or interrupted turn, and refuses with "nothing to retry" after a normal answer. Tools that already ran are not run again.

**Policy**

| Setting | Value |
| --- | --- |
| Attempts | 5 in total |
| Backoff | 1, 2, 4, 8 seconds, each varied by ±10% |
| Server delay | Use `Retry-After` when present, if it is 60 seconds or less |
| Longer server delay | Stop at once and show the time to try again |
| What retries | `Stop::Transient` only |

The attempt counter resets at each step. A long tool-using turn therefore gets a fresh allowance after progress.

**Edge cases**

- A connection that drops partway through a reply discards the partial text, as now, and marks the discarded text in scrollback.
- Sleep or a clock change: use monotonic time. A deadline already past retries immediately.
- Headless: print retry notices and the final error to stderr, and exit 1. `run_headless` currently prints Rust debug output (`src/main.rs:601`).
- Queued follow-ups stay paused after a failure ([interrupt and queue](interrupt-and-queue.md)). `/retry` leaves them paused until it completes, then the usual resume applies.

## Upstream

- **Pi** retries 3 times from a 2 second base with a 60 second cap (`docs/settings.md`), shows a countdown, and lets Esc cancel it (`interactive-mode.js:3229`).
- **Codex** uses [exponential backoff with ±10% jitter](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/codex-client/src/retry.rs#L43), [honours the server's delay and reports "Reconnecting… n/max"](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/core/src/responses_retry.rs#L204), and [writes final errors to history](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/history_cell/notices.rs#L368).
- **Claude Code** makes [up to 10 retries with "retrying in Ns · attempt x/y"](https://code.claude.com/docs/en/errors#automatic-retries) and names the reason.

## Design

```rust
// src/contracts.rs
pub struct ModelError { /* existing fields */ pub retry_after: Option<Duration> }

#[derive(Clone, Debug, PartialEq)]
pub struct RetryNotice {
    pub attempt: u64,        // the attempt about to start
    pub max_attempts: u64,
    pub delay: Duration,
    pub error: ModelError,   // why the last attempt failed
}
// ActiveTurn::retrying(&self, notice: RetryNotice)              contracts.rs:1189
// LiveEvent::Retrying { turn, step, attempt, notice }           contracts.rs:1402

// src/agent_loop.rs
pub struct RetryPolicy { pub max_attempts: u64, pub base: Duration, pub max_server_delay: Duration }
impl RetryPolicy {
    /// None means stop retrying.
    pub fn delay(&self, failed_attempt: u64, error: &ModelError, jitter: f64) -> Option<Duration>;
}
```

- `attempt` computes the delay, calls `turn.retrying(notice)`, then waits with `tokio::select!` on the sleep and `cancel.cancelled()`. The loop's existing `check_active` turns a cancellation into the right fault. It reuses the same `Arc<Request>`.
- Inject the jitter source so tests are exact. Update the comment at `contracts.rs:127`, which promises exactly one retry.
- The transport keeps `retry-after` and `retry-after-ms`. Parse seconds and HTTP dates in `src/providers.rs`, at the one place that calls `session.http_error` (`:661`). This covers the OpenAI and OpenCode Go adapters.
- The Anthropic path goes through `genai`, which keeps the response headers of a failed call: `Error::HttpError { headers, .. }` and `webc::Error::headers()` in 0.7.7. `classify_genai_error` (`src/providers/shared_crate.rs`) drops them today. Read the delay there, through the same parser.
- `fault_report(&Fault) -> FaultReport { heading, detail, next }` goes in `src/frontend/render.rs`. `fault_label` stays for short status text.
- When a turn fails, `on_turn_ended` posts the report as one `NoticeLevel::Error` notice. Notices already survive a resize and keep line breaks, and a notifier plugin can draw them. An interrupted turn keeps its short `interrupted` line.
- Everything shown comes from `ModelError`, whose text is already sanitised and never copied from provider bodies. Keep that rule.
- `Session::retry_turn()` sends `Command::RetryTurn`. It starts a turn like `Submit` but accepts no user entry and uses the current maximum position. Whether there is something to retry comes from history, not memory: the newest entry that is not an extension entry is a user entry or a tool outcome. `/retry` therefore also works after a restart. `HeadlessCore::retry_turn` resolves unfinished calls first through `recover_tail`.

**Lua.** Expose `notice` fields (`reason`, `delay_ms`, `max_attempts`) in the activity data the looks receive (`src/frontend/ui.rs`), so presets can restyle the wait. The retry policy stays in Rust for now.

No saved format changes. Failures are display-only notices, so a resumed session does not show old ones.

## Work orders

| Order | Work | Owns | Needs |
| --- | --- | --- | --- |
| A | Types, policy, wait loop | `contracts.rs`, `agent_loop.rs`, `session.rs` | — ([0097](../decisions/0097-undelivered-input.md) already pauses follow-ups after a failure) |
| B | Header capture and parsing | `providers.rs`, `providers/**` | A's `retry_after` |
| C | `retry_turn` and headless output | `session.rs`, `headless.rs`, `main.rs`, `commands.rs` | A |
| D | Report, countdown, replay | `render.rs`, `core.rs`, `ui.rs`, `plugins/presets/**` | A |

## Tests

Use Tokio's paused clock and scripted or fixture responses. No test waits in real time.

| Test | File | Asserts |
| --- | --- | --- |
| `backoff_waits_then_reuses_identical_request` | `src/agent_loop.rs` | Delays are 1, 2, 4, 8; the request `Arc` is the same |
| `anthropic_retry_after_reaches_the_error` | `src/providers/shared_crate.rs` | Both `genai` error shapes keep the delay |
| `retry_row_shows_without_plugins` | `src/frontend/core.rs` | Native look: the row counts down, then goes, and the composer does not move |
| `server_delay_overrides_backoff` | `src/agent_loop.rs` | `retry_after` of 7 seconds waits 7 |
| `long_server_delay_fails_without_waiting` | `src/agent_loop.rs` | No second attempt; error keeps the delay |
| `cancel_during_wait_sends_no_request` | `src/agent_loop.rs` | One attempt, interrupted outcome |
| `limit_and_auth_errors_never_retry` | `src/agent_loop.rs` | One attempt each |
| `retry_after_seconds_and_date_parse` | `src/providers.rs` | Both forms; bad values ignored |
| `failure_before_text_leaves_transcript_block` | `tests/terminal_controls.rs` | Heading, code and next step in scrollback, also after resize |
| `auth_failure_names_login` | `src/frontend/render.rs` | The hint is visible |
| `retry_command_adds_no_user_entry` | `tests/extensions_storage.rs` | History positions; completed tools ran once |
| `retry_after_answer_is_refused` | `src/session.rs` | Clear message, no turn |

Existing tests around `src/agent_loop.rs:906` assert a single retry. Change them deliberately with order A.

## Acceptance

1. A fixture returning 529 three times and then a reply completes the turn with no user action, and the countdown is visible.
2. A fixture that always fails leaves the error block. `/retry` with a working fixture finishes the task without repeating the earlier `read`.
3. `cargo test --locked --test agent provider_tools::` still passes.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Are 5 attempts right? Decision 0037 leaves this open. | Yes. It covers about 15 seconds. Needs a record that replaces 0037, which settled on one retry. |
| Should compaction and Lua model requests retry too? | Yes, later, using the same policy. First check how a failed compaction ends a turn today. |
| Should the policy be configurable? | Not yet. Add it when someone has a concrete need. |
| Should presets be able to replace the error block? | Later. Ship one clear default first. |
