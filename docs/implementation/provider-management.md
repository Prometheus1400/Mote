# Phase 7 · Provider management, model selection and instant startup

**In progress · 2026-12-22 · 7A complete** · [Delivery order](../implementation-plan.md#7-configure-providers-once-and-start-without-waiting-for-the-network) · [Provider authentication](../decisions/0065-provider-authentication.md) · [Pi comparison](../research/references/model-access.md#pi)

Sign in once, choose a default in `/models`, then run `mote` without flags. The composer must accept input even when the provider never answers. Interactive ChatGPT launches use `build_pending_chatgpt_launcher` in `src/launcher.rs`. Headless launches await validation. The [Phase 6 probe](extensions-and-release.md#exit-evidence) measured the scripted route, which skips that request.

## User-visible behavior

- `/login` connects a provider. `/logout` removes its stored access and invalidates the account’s catalog and default. Show when an environment variable still supplies credentials. Never expose tokens in the draft, transcript, diagnostics or extension callbacks.
- `/models` and `/model` open the same searchable picker. Show provider, account label, model ID and availability. Enter selects for this session; Ctrl+S saves a default for new sessions. `/model <id>` switches directly when unambiguous. Show qualified choices on a collision. Ctrl+P cycles through preferred models.
- `mote --list-models` lists configured models without opening a session. Accept `--models` as a listing alias. Keep `--login`, `--account`, `--connection` and `--model`. An explicit route overrides a resumed session’s selection, then the saved default, without rewriting either preference on launch.
- With no configured route, retain the labeled scripted mode and show how to connect. A missing or revoked selected account must not silently switch providers, spend API credit or return scripted answers. Keep the draft editable and offer `/login` or `/models`.

## Delivery order

Astra 6.3 reviews the interfaces and verifies each gate. Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for each worker. Land 7A first. Freeze its interfaces before running 7B–7D in parallel. Give 7E sole ownership of final wiring once those workers hand off.

### 7A · Make input independent of discovery

Own `src/main.rs`, `src/launcher.rs` and the readiness contract in `src/contracts.rs`. Separate local model selection from asynchronous account validation and discovery. Start the interactive session with a local selection and an editable draft. Run discovery outside the terminal event loop. Validate before dispatch, including direct Luau requests and summaries. Keep explicit headless failures deterministic.

**Verified:** `cargo test --locked --bin mote` passed 24 tests. With fixture discovery held, the terminal echoed a draft and accepted submission without dispatch. Release triggered one request. Denial, cancellation and idle quit sent none. The full offline suite passed 558 tests.

### 7B · Remember connections, defaults and catalogs

Own `src/providers/auth.rs`, `src/providers/catalog.rs` and user settings persistence. Reuse ChatGPT sign-in. Keep secrets in the credential backend, separate from nonsecret user preferences and cached model metadata. Key catalogs by connection and account. Load locally, refresh in the background after login, on startup and when the picker opens. Coalesce concurrent refreshes and discard stale results after logout or account changes. Cached availability is not authorization.

**Gate:** Run `cargo test --locked --lib providers::` with isolated temporary homes. Cover restart, expired credentials, corrupt cache, offline refresh, two accounts offering the same ID and logout during refresh. Verify no secrets in settings or cache.

### 7C · Select models without restarting

Own `src/commands.rs`, `src/headless.rs`, `src/session.rs` and frontend picker code. Use the [shared command registry](../decisions/0068-shared-command-registry.md) and existing view and focus contracts. Keep authentication in Rust. Preserve the draft on dismissal and selection. Reject switches during an active turn so retries retain the same route. On an idle switch, update model identity and context limits together. Persist the session choice for resume; never persist credentials with it.

**Gate:** Run `cargo test --locked --test terminal_controls` and focused picker tests. Cover filtering, duplicate IDs, keyboard navigation, default versus temporary selection, resume, unavailable selections and a refresh that reorders the highlighted row.

### 7D · Connect OpenCode Go

Own the OpenCode Go adapter and synthetic fixtures. Verify the subscription’s documented credential flow, endpoints, model IDs and per-model wire formats before choosing an adapter. Record sources and access dates. Reuse existing transports where compatible. Do not infer compatibility from Pi’s worker model ID or substitute a separately billed endpoint. Surface unsupported subscription paths before implementing them.

**Gate:** Run `cargo test --locked --test provider_tools` and focused adapter fixtures. Check route and credential isolation, streamed tool arguments, call IDs, usage, interruption and quota failures. A failed stream releases no calls.

### 7E · Integrate and measure

Own final CLI and provider wiring, `tests/provider_management.rs` and the startup probe. Exercise login, selection, restart without flags, override, resume, switch and logout across two fixture providers. Repeat 7A through the integrated frontend. Use the [offline test boundary](../decisions/0080-offline-model-tests.md) for every route, including discovery and authentication. Missing fixtures must fail closed.

Run `cargo fmt --check`, `cargo check --locked --all-targets`, `cargo test --locked --test provider_management`, `cargo test --locked` and `cargo build --release --locked`. Report the actual number of tests run.

**Performance evidence:** Compare scripted, configured ChatGPT and OpenCode Go fixture routes with empty and populated caches. Time process spawn to first prompt and to the first echoed keystroke separately from provider readiness. Include a stalled discovery case. Report first launch and repeated runs separately, with terminal, hardware, build, history size and plugins. Compare against the [under-50-ms target](../brief.md#motivation-and-regressions-to-avoid). A cursor glyph alone does not prove the editor works. No live service is required for acceptance.
