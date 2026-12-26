# Phase 6 · Extensions, providers and release

**Complete · 2026-12-22 · 547 offline tests passed, including 7 release contracts repeated in release mode** · [Delivery order](../implementation-plan.md#6-exercise-the-full-extension-and-provider-contracts) · [Extension host](../design/extension-host.md) · [Frontend](../design/frontend.md)

Exercise public Lua 5.4 contracts, add a second provider through the shared Rust crate and package a release that runs outside the source tree. Tests use scripted providers and fixture transports only, with no real model calls, live authentication or external services.

Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for every worker.

Astra 6.3 gives 6A to a setup worker. After its interfaces compile, dispatch 6B and 6C to separate workers. Assign final wiring and packaging to 6D after both patches pass review.

## 6A · Host and release interfaces

Own `src/contracts.rs`, `src/extensions/assets.rs`, the manifests and module declarations. Use phase 2’s plugin loader for both source locations. For each bundled ID, read embedded Lua 5.4 source in release builds and disk source in development. User plugins still load from disk. Verify setup rollback, conflict warnings, cached discovery and a fresh VM after entering a fork.

Expose view registration, refresh requests and named actions through the public extension API. Keep session state in the session and editing state in Rust. Exercise pending callbacks during reload before handing the interface to 6B.

## 6B · Editor and extension views

Own `src/frontend/composer.rs`, `src/frontend/views.rs`, `plugins/presets/` (formerly `bundled/ui/`, see [0086](../decisions/0086-required-components-and-plugins.md)) and `tests/support/extensions.rs`. Route each key through local shortcuts, focused input, global shortcuts and default behavior. Stop on a handled key or binding tie. Expose a shared draft, selection and grouped undo. Implement a fixture Vim plugin in Lua 5.4. Allow independent suggestion contributors and filters, then run one selected ranker.

Use the [view contract](../design/frontend.md#what-a-view-returns). Cache unchanged views, redraw the live area and route actions against the displayed identity. Exercise these cases with captured input.

| Input | Observable result |
| --- | --- |
| Vim motion and grouped edit, then undo | The draft and cursor return to the prior edit boundary. |
| Escape with suggestions open | The selected editor can close suggestions and leave Insert mode without cancelling the tool. |
| Two adjacent tool calls, then assistant text | One group with both inspectable calls closes before text. |
| Remove the selected job and press Enter | No other job runs. If the view disappears, focus returns to a surviving parent or composer. |
| Spinner tick during a long transcript | No unaffected widget callback and zero committed rows redrawn. |

## 6C · Second provider

Own `src/providers/shared_crate.rs` and synthetic provider frames. Build one additional provider using the [candidate shared crate](../design/source-map.md#rust-stack). Preserve tool IDs, streamed arguments, usage when supplied and typed failures. Reuse the [phase 4 offline boundary](providers-and-shell.md#offline-test-boundary). If the crate has no injectable transport, test its request conversion and stream decoding separately and report the unverified transport. Never enable a live fallback.

Check a tool exchange, interrupted stream, truncation, overflow and missing connection. A failed response releases no calls. Compare the same provider-neutral request across both adapters.

## 6D · Package and verify

Own final wiring in `src/main.rs` and `src/providers.rs`, `tests/release_contracts.rs` and any packaging scripts. Run `cargo test --locked --test agent release_contracts::` and `cargo test --release --locked --test agent release_contracts::`. In-process tests use the same fixture plugins against both adapters and both frontends.

Launch the release binary from a fresh temporary directory with an isolated configuration and no credentials. Stop at the first editable frame without submitting a prompt. Check bundled widget availability, plugin diagnostics and startup without the source checkout. Verify that a development reload picks up an edited test asset while the release still uses its embedded copy.

## Exit evidence

The same Lua 5.4 `lookup` tool and widget ran headless and in the captured terminal with OpenAI Responses and Anthropic. Resize committed no extra rows. A broken plugin produced a diagnostic without leaving its tool or view registered. Editing a development asset changed the next VM; the embedded copy stayed fixed.

OpenAI used a fixture transport. `genai` 0.7.7 does not expose an injectable Anthropic transport, so the tests checked request conversion and synthetic stream events separately. [Offline tests](../decisions/0080-offline-model-tests.md) leave the live wire protocol, authentication and service compatibility unverified.

### Startup and redraws · 2026-12-22

Apple M3 (arm64), macOS 27.2.1, rustc 1.97.0-nightly (`d7f14d3d8`), Python 3.15.3. The [release probe](../../experiments/03-inline-terminal-rendering/release_probe.py) used a 100×30 PTY under Rex (`xterm-256color`, no multiplexer). It copied the binary outside the checkout once, then resumed fresh isolated stores of alternating user and assistant entries, short history first. Each launch loaded bundled context, prompt, guidance, store and status plugins plus a disk widget. Timing ended at the first editable cursor, not at history catch-up. The probe verified typing and quit without submitting.

The [startup target](../brief.md#motivation-and-regressions-to-avoid) is under 50 ms. The first launch of the copied binary missed it. The first long-history run reused that copy, so the two first runs are not comparable cold starts.

| Entries | Spawn to editable cursor, five runs (ms) | Live writes over three ticks | Committed lines before → after |
| ---: | --- | --- | --- |
| 10 | 266.0, 21.3, 19.2, 17.4, 16.8 | 16 → 19 | 11 → 11 |
| 10,000 | 50.5, 51.3, 50.6, 50.0, 48.3 | 172 → 175 | 10,001 → 10,001 |

The separate [captured spinner test](../../tests/spinner_trace.rs) held a scripted reply after catch-up. Three manual ticks drew 12 live lines at each history size, with no committed writes and no additional calls to the unrelated widget.

```sh
cargo test --locked --test agent release_contracts::
cargo test --release --locked --test agent release_contracts::
cargo test --locked --test ui -- spinner_trace:: group_trace:: --nocapture
cargo build --release --locked
python3 -B experiments/03-inline-terminal-rendering/release_probe.py --smoke target/release/mote
python3 -B experiments/03-inline-terminal-rendering/release_probe.py target/release/mote
```
