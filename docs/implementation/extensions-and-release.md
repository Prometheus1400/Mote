# Phase 6 · Extensions, providers and release

**Proposed worker plan · 2026-12-21 · Unrun** · [Delivery order](../implementation-plan.md#6-exercise-the-full-extension-and-provider-contracts) · [Extension host](../design/extension-host.md) · [Frontend](../design/frontend.md)

Exercise public Luau contracts, add a second provider through the shared Rust crate and package a release that runs outside the source tree. Tests use scripted providers and fixture transports only, with no real model calls, live authentication or external services.

Astra 6.3 gives 6A to a DeepSeek V4.1 Flash 1214 high setup worker. After its interfaces compile, dispatch 6B and 6C to separate DeepSeek V4.1 Flash 1214 high workers. Assign final wiring and packaging to 6D after both patches pass review.

## 6A · Host and release interfaces

Own `src/contracts.rs`, `src/extensions/assets.rs`, the manifests and module declarations. Use phase 2’s plugin loader for both source locations. For each bundled ID, read embedded Luau source in release builds and disk source in development. User plugins still load from disk. Verify setup rollback, conflict warnings, cached discovery and a fresh VM after entering a fork.

Expose view registration, refresh requests and named actions through the public extension API. Keep session state in the session and editing state in Rust. Exercise pending callbacks during reload before handing the interface to 6B.

## 6B · Editor and extension views

Own `src/frontend/composer.rs`, `src/frontend/views.rs`, `bundled/ui/` and `tests/support/extensions.rs`. Route each key through local shortcuts, focused input, global shortcuts and default behavior. Stop on a handled key or binding tie. Expose a shared draft, selection and grouped undo. Implement a fixture Vim plugin in Luau. Allow independent suggestion contributors and filters, then run one selected ranker.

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

Own final wiring in `src/main.rs` and `src/providers.rs`, `tests/release_contracts.rs` and any packaging scripts. Run `cargo test --locked --test release_contracts` and `cargo test --release --locked --test release_contracts`. In-process tests use the same fixture plugins against both adapters and both frontends.

Launch the release binary from a fresh temporary directory with an isolated configuration and no credentials. Stop at the first editable frame without submitting a prompt. Check bundled widget availability, plugin diagnostics and startup without the source checkout. Verify that a development reload picks up an edited test asset while the release still uses its embedded copy.

## Exit evidence

Record terminal, multiplexer, hardware, history size, loaded plugins, launch-to-editable-frame timing and spinner row counts. Compare the same workload with short and long histories. Report the under-50-ms target separately from the observed measurements. [Offline tests](../decisions/0080-offline-model-tests.md) leave live service compatibility unverified.
