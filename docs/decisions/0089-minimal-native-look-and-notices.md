# 0089. Draw a minimal native look and route notices through one path

Status: Accepted (2026-12-26)
Date: 2026-12-26
Decision maker: Kaleb

## Context

The native look drew several things by default: a working row while a turn ran, a footer under the composer, and a free-text status row for outcomes such as "saved", "loading" and "/help". The working row and the status row came and went with the turn, so the composer moved up and down. Outcomes went to the status row and vanished with the next keystroke, so they were easy to miss. Extensions had no shared way to tell the user something. See [visual language](../design/visual-language.md) for the principles and [0086](0086-required-components-and-plugins.md) for the plugin load policy.

## Decision

1. **Minimal native default.** With no plugin loaded, the native look draws no activity row and no footer. Idle activity hooks return one blank row, so the composer keeps its place. the `mote-status` look (OptIn) offers the working indicator and the footer. The other looks bring their own.
2. **One notice path.** Everything the user is told about an outcome is a notice. Rust commits it to the transcript as a recorded block and draws it through the registered notifier when there is one. A notice has a level (`info`, `warning`, `error`) and an owner (`nil` for Mote).
   - `mote.ui.notify(text, { level, persist })` posts a notice from an extension. Per owner it is rate limited to 8 notices in 5 s. Further notices in that window are dropped, and Mote posts one warning.
   - `persist = true` saves the original text, level and owner with the session as an extension record of kind `notice`. The record is never sent to the model or counted in its context, and sessions without it are unaffected. Resume and fork draw it again through the notifier with `ctx.replay = true`. Without an open session the notice is shown for this run only, and the owner gets a diagnostic.
   - `mote.ui.after(key, delay_ms, fn)` runs `fn` once on the frontend clock. A later call with the same key replaces the pending one, so it works as a debounce. The bundled effort plugin uses it so a burst of Shift+Tab presses posts one notice. Timers belong to their owner, apart from the action registry and the export table. An owner may hold 32 pending; one more raises an error. Delays are at most one day, as for `request_refresh`. A reload or shutdown cancels them. A failing callback records the owner's diagnostic and posts an error notice. Headless runs have no frontend clock, so nothing fires there.
   - `mote.register_ui_notice(fn(notice, ctx))` draws notices. Rows draw them. `nil` uses the native look. `false` hides the notice. An error or invalid value falls back to the native look and posts the owner's diagnostic.
   - Replay calls the same hook with `ctx.replay = true`.
3. **Free-text status removed.** Progress text ("loading", "queueing", "stopping") is gone. Outcomes are notices.
4. **Reserved refresh target.** `mote.ui.request_refresh(view_id, delay_ms?)` accepts `"<status>"`, which recomputes the footer. Delayed requests run on the frontend clock. A reload cancels them.
5. **Escape stops a turn.** Escape closes the topmost menu, picker, masked prompt or collecting prompt first. Otherwise it interrupts an active turn and keeps the draft. When idle it clears a non-empty draft and never quits. See [0051](0051-interrupt-shortcut.md).
6. **Composer stability.** Mote's own UI does not move the composer up. See [visual language](../design/visual-language.md#activity-queue-status).
   - A blank activity row keeps the gap, so turn start and end change only the rows above it.
   - Once the reply is committed and no live content or open tool group is under it, the running line takes no gap of its own, so the turn ends without removing a row.
   - When live content goes away and less is committed than was removed (a discarded preview after a retry, failure or cancel, or a queue row), blank rows hold the composer in place until later commits absorb them. Resize, a redrawn transcript, the startup view going away and a plugin action release the hold.
   - **Known exception.** A turn whose reply has no text commits nothing. On looks with a gap above the running line (the `quiet` and `codex` looks) the composer moves up one row when it ends. Holding it would leave two blank rows above the idle composer.

## Command feedback

A command that succeeds posts a notice only when it has something to say. Silence is the default; `/<name> done` is gone.

| Command | Success shows | Error shows |
| --- | --- | --- |
| `/reload` | `reloaded` (info), then the transcript is redrawn | its fault |
| `/compact` | `history compacted` (info) | its fault |
| `/fork` | the session banner `── session … ──`, which the switch posts | its fault |
| `/models`, `/model` (no argument), `/theme`, `/login` | the picker or login flow, which is the feedback; a selected model or saved theme posts its own notice | its fault |
| `/logout`, `/effort`, `/interrupt`, `/remove-followup`, `/resume-followups` | the command's own message (for example `/effort` status, `interrupted`, `removed follow-up 2: <message>`) | its fault or usage |
| `/history` | the redrawn older history | its usage or cap message |
| `/steer`, `/followup` | the queued row in the activity area | its usage or fault |
| `/help`, `/commands` | the help report | none |
| `/editor` | the edited text replaces the draft | `editor: …; draft kept` |
| `/preset` (presets plugin) | `preset: <name>` or the list | its own warning |

A plugin command that succeeds without a message posts nothing either.

## Status mapping

| Old status | New behaviour |
| --- | --- |
| `loading`, `queueing`, `steering`, `stopping`, `cycling`, `switching`, `connecting`, `signing out`, `submitting`, `saving`, `retrying`, effort progress | removed (progress only) |
| `saved`, `selected and saved as default`, `theme saved: …`, `/reload` success | notice `reloaded` (info) |
| `/compact` success | notice `history compacted` (info) |
| `/fork` success | none: the session banner `── session … ──` it switches to is the feedback |
| `/name` success, and `/<name> done` for any other command with no message of its own | removed: a silent success posts nothing |
| `interrupted` (turn ended) | notice (info); a discarded preview also gets `[interrupted]` |
| `/steer needs text`, `/steer needs an active turn`, `/name needs arguments`, `no matching themes`, `/history` usage | notice (warning) |
| `/history` cap message, `/help` report, usage line | notice (info) |
| `X is unavailable`, `history read failed`, `model refresh failed`, provider errors | notice (error) |
| `theme: …` errors, editor errors | notice (error) |
| session switch banner `── session … ──` | notice (info), recorded and replayed |
| footer text (cwd, branch, model, effort, context) | footer from the `mote-status` look only; none by default |
| working indicator, queue preview | the `mote-status` look views only; none by default |

## Replay cost

Measured 2026-12-26. One replay (what a resize, Ctrl+O or theme change redraws) of a resumed jsonl session holding 512 saved notices, 80 columns, one owner. The time is the replay pass itself (`ReplayStats::elapsed_nanos`): history page reads, notifier calls and layout, without the terminal write.

| Notifier | Median of 21 | Range over 3 invocations |
| --- | --- | --- |
| none (native) | 6.3 ms | 6.1 to 10.1 ms |
| trivial (`return { lines = { notice.text } }`) | 15.1 ms | 14.8 to 19.7 ms |
| `codex` look | 21.2 ms | 20.8 to 26.8 ms |

Environment: Apple M3 (8 cores, 24 GiB), macOS 27.2.1, rustc 1.97.0-nightly (d7f14d3d8 2026-05-15), release build, one-minute load average about 8. Command:

```sh
cargo test --release --locked --features bench --test bench notice_replay -- --ignored --nocapture
```

A notifier adds about 9 to 15 ms, under the 50 ms at which a cache of drawn rows would be worth its invalidation rules. **Mote caches no notice rows.** The result does not cover a slow notifier, long multi-line notices or slower hardware.

## Consequences

- **Benefit.** The composer no longer moves because of Mote's own UI. Outcomes stay in the transcript where they can be read and copied.
- **Cost.** Notices add committed rows. Tests that counted committed rows now count notices too, and each one says so.
- **Limits.** Notices are display-only and are not sent to the model. A redraw shows the newest history within the replay budgets of [0088](0088-in-place-expansion.md), so a long session hides older notices with everything else, says so, and `/history all` shows them again. A notice posted with `persist = true` is accepted by the session at once but written in the background, like other records, so another process reads it only after it is flushed; a normal exit flushes first.
- **Bounded memory.** Mote keeps at most 512 notices (64 KiB of text) for redraws, newest first. A notice still waiting to be drawn or saved is never dropped by that bound. A dropped unsaved notice is gone from later redraws.
- **Warnings.** A view or autocomplete warning is posted once per loaded host, however often it repeats.
- **Checks.** `tests/block_spacing.rs` and, for the presets, `plugins/presets/tests/spacing.lua` check one blank row between blocks and, on all four looks, that the composer does not move up during normal, queued, failed, cancelled, retried and empty turns (except the case above). `tests/terminal_geometry.rs` checks that toggling an expansion matches a fresh render. Host tests cover notice validation, the per-owner rate limit, delayed refresh timers and the ownership, replacement, limit and retirement of `mote.ui.after`. `tests/extensions_storage.rs` covers persisted notices across resume and fork on the jsonl and sqlite stores, that a model request never contains them, a notifier that shows notices in the footer, with an injected clock, and the notifier's rows, nil, false, error, invalid value, nested notice and override rules. `tests/reasoning_effort.rs` checks that a Shift+Tab burst and `/effort <level>` each post one notice. `tests/extensions_storage.rs` also checks `mote.ui.after` through the loop, and that Mote's own notices reach a notifier with no owner.
