# Phase 7 · Provider management, model selection and instant startup

**Complete · 2026-12-22 · Offline verification** · [Delivery order](../implementation-plan.md#7-configure-providers-once-and-start-without-waiting-for-the-network) · [Provider authentication](../decisions/0065-provider-authentication.md) · [Pi comparison](../research/references/model-access.md#pi)

Sign in once, choose a default in `/models`, then run `mote` without flags. The composer must accept input even when the provider never answers. Interactive ChatGPT launches use `build_pending_chatgpt_launcher` in `src/launcher.rs`. Headless launches await validation. The [Phase 6 probe](extensions-and-release.md#exit-evidence) measured the scripted route, which skips that request.

## User-visible behavior

- `/login` connects a provider. `/logout` removes its stored access and invalidates the account’s catalog and default. Show when an environment variable still supplies credentials. Never expose tokens in the draft, transcript, diagnostics or extension callbacks.
- `/models` and `/model` open the same searchable picker. Show provider, account label, model ID and availability. Enter and Ctrl+S select the highlighted model. `/model <id>` switches directly when unambiguous. Show qualified choices on a collision. Ctrl+P cycles through preferred models. A successful selection appends and confirms a `mote.model` session entry before switching the active route. Saving as default is separate; changing the default does not append a session entry. Moving the highlight or closing the picker changes nothing.
- `mote --list-models` lists configured models without opening a session. Accept `--models` as a listing alias. Keep `--login`, `--account`, `--connection` and `--model`. Route precedence is explicit CLI model, saved session selection, configured default, then unconfigured. CLI/default route choice does not append a session record. No separate history confirmation is required to activate a session.
- With no configured route, retain the labeled scripted mode and show how to connect. A missing or revoked selected account must not silently switch providers, spend API credit or return scripted answers. Keep the draft editable and offer `/login` or `/models`.

### Connecting a provider

Run `mote`, then `/login chatgpt` for browser sign-in or `/login opencode-go` for a masked Console key prompt. Never put a key on the command line. Open `/models` and press Enter to select a model and remember it for new sessions. Use `/logout chatgpt ACCOUNT` or `/logout opencode-go` to disconnect that provider.

OpenCode Go supports `deepseek-v4.1-flash`. Mote only uses the Go endpoint. To stop at the subscription limit, turn off **Use balance** in Console. See [Go routing and tool support](../research/opencode-go.md) for the billing policy and unverified gateway behavior.

For `/login api-key` and `/login anthropic`, supply a known model ID on the first launch with `mote --connection api-key --model ID` or `mote --connection anthropic --model ID`. Use `/models` to save it. `mote --list-models` lists configured choices, not the provider’s entire inventory.

## Delivery order

Astra 6.3 reviews the interfaces and verifies each gate. Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for each worker. Land 7A first. Freeze its interfaces before running 7B–7D in parallel. Give 7E sole ownership of final wiring once those workers hand off.

### 7A · Make input independent of discovery

Own `src/main.rs`, `src/launcher.rs` and the readiness contract in `src/contracts.rs`. Separate local model selection from asynchronous account validation and discovery. Start the interactive session with a local selection and an editable draft. Run discovery outside the terminal event loop. Validate before dispatch, including direct Lua 5.4 requests and summaries. Keep explicit headless failures deterministic.

**Verified:** `cargo test --locked --bin mote` passed 24 tests. With fixture discovery held, the terminal echoed a draft and accepted submission without dispatch. Release triggered one request. Denial, cancellation and idle quit sent none. The full offline suite passed 558 tests.

### 7B · Remember connections, defaults and catalogs

Own `src/providers/auth.rs`, `src/providers/catalog.rs` and user settings persistence. Reuse ChatGPT sign-in. Keep secrets in the credential backend, separate from nonsecret user preferences and cached model metadata. Key catalogs by connection and account. Load locally, refresh in the background after login, on startup and when the picker opens. Coalesce concurrent refreshes and discard stale results after logout or account changes. Cached availability is not authorization.

**Gate:** Run `cargo test --locked --lib providers::` with isolated temporary homes. Cover restart, expired credentials, corrupt cache, offline refresh, two accounts offering the same ID and logout during refresh. Verify no secrets in settings or cache.

### 7C · Select models without restarting

Own `src/commands.rs`, `src/headless.rs`, `src/session.rs` and frontend picker code. Use the [shared command registry](../decisions/0068-shared-command-registry.md) and existing view and focus contracts. Keep authentication in Rust. Preserve the draft on dismissal and selection. Reject switches during an active turn so retries retain the same route. On an idle switch, update model identity and context limits together. Persist a changed session choice as an immutable `mote.model` extension entry with `payload.selection = ModelKey`. Wait for its confirmation before installing the new route; on failure retain the prior route. On legacy JSONL open, migrate matching ID-and-store-root settings only if no saved selection exists, then clear the legacy setting after confirmation.

**Gate:** Run `cargo test --locked --test ui terminal_controls::` and focused picker tests. Cover filtering, duplicate IDs, keyboard navigation, remembered selection versus a one-off launch override, resume, unavailable selections and a refresh that reorders the highlighted row.

### 7D · Connect OpenCode Go

Own the OpenCode Go adapter and synthetic fixtures. Verify the subscription’s documented credential flow, endpoints, model IDs and per-model wire formats before choosing an adapter. Record sources and access dates. Reuse existing transports where compatible. Do not infer compatibility from Pi’s worker model ID or substitute a separately billed endpoint. Surface unsupported subscription paths before implementing them.

**Gate:** Run `cargo test --locked --test agent provider_tools::` and focused adapter fixtures. Check route and credential isolation, streamed tool arguments, call IDs, usage, interruption and quota failures. A failed stream releases no calls.

### 7E · Integrate and measure

Own final CLI and provider wiring, `tests/provider_management.rs` and the startup probe. Exercise login, selection, restart without flags, override, resume, switch and logout across two fixture providers. Repeat 7A through the integrated frontend. Use the [offline test boundary](../decisions/0080-offline-model-tests.md) for every route, including discovery and authentication. Missing fixtures must fail closed.

Run `cargo fmt --check`, `cargo check --locked --all-targets`, `cargo test --locked --test agent provider_management::`, `cargo test --locked` and `cargo build --release --locked`. Report the actual number of tests run.

**Performance evidence:** Compare scripted, configured ChatGPT and OpenCode Go fixture routes with empty and populated caches. Time process spawn to first prompt and to the first echoed keystroke separately from provider readiness. Include a stalled discovery case. Report first launch and repeated runs separately, with terminal, hardware, build, history size and plugins. Compare against the [under-50-ms target](../brief.md#motivation-and-regressions-to-avoid). A cursor glyph alone does not prove the editor works. No live service is required for acceptance.

## Exit evidence

The 7E checks passed: 24 tests in `provider_management`, 631 passing test executions in the full suite (including repeated launcher tests), no failures. The suite skips one PTY-only test. The [probe driver](../../experiments/03-inline-terminal-rendering/provider_probe.py) ran it separately 35 times with outbound networking blocked. No live sign-in or inference was tested.

```sh
export CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true
cargo test --release --locked --test bench --no-run
sandbox-exec -p '(version 1)(allow default)(deny network-outbound)' python3 -B experiments/03-inline-terminal-rendering/provider_probe.py --runs 5 --timeout 30
```

Apple M3, macOS 27.2.1 arm64, Rex, `xterm-256color`, 100×30 PTY, Rust 1.97.0-nightly (`d7f14d3d8`), Python 3.15.3. The release test executable (`2f4b90e2f59c`) used the real terminal and provider runtime with fixture credentials and discovery, ten history entries and bundled plugins. Each cell shows **first launch of a fresh copy / median of four repeats**, in milliseconds from spawn. Ready means local route preparation or fixture ChatGPT discovery, not a model response.

| Route and catalog cache | Prompt | First echoed key | Ready |
| --- | ---: | ---: | ---: |
| Scripted, empty | 266.5 / 18.60 | 269.4 / 20.55 | 257.8 / 14.50 |
| Scripted, populated | 231.8 / 20.55 | 234.8 / 22.80 | 223.3 / 15.60 |
| ChatGPT, empty | 233.7 / 19.65 | 236.7 / 21.90 | 225.9 / 15.85 |
| ChatGPT, populated | 214.5 / 16.20 | 217.1 / 17.90 | 208.2 / 13.35 |
| Go, empty | 223.4 / 19.00 | 226.3 / 21.20 | 215.1 / 15.15 |
| Go, populated | 224.5 / 16.85 | 227.1 / 18.65 | 217.4 / 13.65 |
| ChatGPT, discovery held | 222.7 / 16.90 | 225.6 / 18.60 | Never |

Every repeat echoed the key within 50 ms. Every fresh copy missed the target, including scripted mode. The probe does not isolate the cause of the first-launch delay.
