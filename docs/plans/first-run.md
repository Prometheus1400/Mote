# First run without a provider

**Proposed · 2026-12-26** · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · [Providers](../design/providers.md) · Builds on decisions [0067](../decisions/0067-explicit-billing-switch.md) and [0084](../decisions/0084-host-owned-model-selection.md)

**Goal:** someone who installs Mote and types a prompt is led to a connected model, and their prompt is still there when they arrive.

## Today

- With no provider, Mote installs a scripted model that answers `(scripted) <your prompt>` (`src/main.rs:402` `scripted_reply`, `:430` `ScriptedModel`).
- The text explaining this is printed in headless mode only (`:932` `startup_lines`), so an interactive user sees an echo with no explanation.
- By default there is no startup screen: only the opt-in `quiet` look draws one. It says "model not configured" and offers `/model` and `/help`, but not `/login` (`plugins/presets/quiet/startup.lua`). The line this plan adds must therefore come from the native look.
- `/login` without an argument prints `usage: /login chatgpt|api-key|anthropic|opencode-go` as a status (`src/launcher/runtime.rs:1218` `login_inner`).
- After signing in, the user must still know to run `/model`.

## Behaviour

**Startup, no model selected:**

```text
Mote 0.1.0
cwd ~/src/app
No model connected. Type /login to connect one.
```

**Enter with a prompt** does not start a turn or save anything. The draft stays, the login picker opens, and the status reads "connect a model to send this".

**`/login` without arguments** opens the picker:

```text
Connect a provider
> ChatGPT           sign in with your browser · uses your plan
  OpenAI API key    billed per use
  Anthropic API key billed per use
  OpenCode Go       API key
Enter connect · Esc close
```

- A connected provider shows "connected". Choosing it again replaces the key or adds an account, as `/login <name>` does now.
- A key found in the environment shows "found OPENAI_API_KEY", using the name from `env_name_for`. Choosing it goes straight to the model picker.
- Each row states how it is billed, in keeping with Decision 0067.

**After login:**

1. If a default model is available on that connection, select it for this session.
2. Otherwise open the model picker filtered to the new connection.
3. When a model is active, the status reads `connected: <model> · Enter to send`. Mote does not send the kept draft by itself.

**Offline echo** becomes explicit: `mote --offline` selects the scripted model, and the footer shows `offline (scripted)`.

**Edge cases**

- Login cancelled or failed: return to the composer with the draft and show the reason.
- Browser cannot open, for example over SSH: show the sign-in URL and keep waiting. Confirm what `BrowserLogin` does today.
- Slash commands work without a model, except those that need one. `/compact` says "connect a model first".
- A saved session whose connection was removed follows the same path, with "connection `<name>` is no longer available" as the reason.
- A model that was selected but whose credential is rejected later is an ordinary error, covered by [retrying](../design/session-runtime-and-agent-loop.md#retrying).

## Upstream

- **Codex** walks through [sign-in](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/onboarding/auth.rs) and [provider setup](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/onboarding/provider_setup.rs) in [onboarding screens](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/onboarding/onboarding_screen.rs) before the first prompt.
- **Pi** starts without a model and documents `/login` as the first step (`docs/quickstart.md`).

Mote should not add a separate onboarding screen. The composer, one picker and the existing masked prompt are enough, and startup stays instant.

## Design

```rust
// src/frontend/session_port.rs
pub enum ModelReadiness {
    Ready,
    Offline,                         // --offline was given
    Missing { reason: Option<String> },
}
fn model_readiness(&self) -> ModelReadiness { ModelReadiness::Ready } // default keeps test doubles working
```

- `HeadlessCore` derives this from its route (`src/headless.rs`, near `active_model_key`) and an `offline` flag in `PersistentConfig`.
- `TerminalCore::submit_draft` (`src/frontend/core.rs:2747`) checks readiness before `take_draft`. When missing, it emits `Effect::LoginOpen`.
- Keep a second guard in `HeadlessCore::submit_and_drive` (`src/headless.rs:1721`): return `Fault::Invalid("no model is connected")` so no caller can start a turn by accident.
- `ProviderActionReply` (`src/frontend/picker.rs`) gains `Choose(Vec<LoginChoice>)`. `login_inner` returns it when no argument is given:

```rust
pub struct LoginChoice {
    pub connection: String,      // argument for /login
    pub title: String,
    pub detail: String,          // how it signs in and bills
    pub connected: bool,
    pub env_key: Option<String>, // variable name only, never its value
}
```

- The picker is the [list picker](README.md#list-picker). A choice emits the existing `Effect::ProviderLogin { arguments: [connection] }`.
- After a successful login reply, the core requests `ProviderOverview`. It then selects the default model or opens the model picker with the connection as its filter.
- `run` in `src/main.rs:750` still builds `ScriptedModel` as the internal placeholder, but readiness stops it from being used unless `--offline` is set.

**Lua.** The startup context gains `readiness` (`"ready"`, `"offline"` or `"missing"`), and each preset renders its own line. `StatusField::Model` shows `no model` or `offline (scripted)`. Update `MoteStartupContext` in `types/mote.lua`.

No saved format changes.

## Work orders

| Order | Work | Owns | Needs |
| --- | --- | --- | --- |
| A | Readiness, `--offline`, session guard | `main.rs`, `headless.rs`, `session_port.rs` | — |
| B | Login choices | `launcher/runtime.rs`, `frontend/picker.rs` | — |
| C | Submit gate, picker, after-login flow | `frontend/core.rs`, `frontend/loop.rs` | A, B |
| D | Startup line, footer, docs | `plugins/presets/**`, `types/mote.lua`, README usage | A |

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `prompt_without_model_keeps_draft_and_opens_login` | `tests/provider_startup.rs` | No turn, no history entry, draft intact |
| `headless_core_refuses_turn_without_model` | `src/headless.rs` | Fault, and the scripted model was not called |
| `offline_flag_allows_scripted_replies` | `tests/provider_startup.rs` | Echo works and is labelled |
| `login_without_argument_lists_connections` | `tests/provider_management.rs` | Four rows, billing text, connected state |
| `environment_key_shows_name_never_value` | `tests/provider_management.rs` | The rendered frame has the variable name only |
| `login_success_opens_model_picker_when_no_default` | `tests/provider_management.rs` | Filter is the new connection |
| `login_success_uses_existing_default` | `tests/provider_management.rs` | Model selected, no picker, nothing sent |
| `cancelled_login_returns_to_draft` | `tests/provider_management.rs` | Draft and cursor unchanged |
| `startup_shows_login_when_missing` | `tests/startup_dashboard.rs` | Line present at 80 and 40 columns |

Tests inject the existing fake login and catalog services. Existing tests that rely on scripted replies must set `offline` in their config; list them in order A.

## Acceptance

1. With an empty config directory and no keys, start `mote`, type a prompt and press Enter. The login picker appears and the prompt is still in the composer.
2. Complete a fixture login, choose a model and press Enter. The original prompt is sent once.
3. `mote --offline` still runs the README demonstration with no network.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Should headless mode without a model fail unless `--offline` is set? Today it echoes and exits 0, which scripts can mistake for success. | Yes. It changes documented behaviour, so make it its own commit and note it in the release notes. |
| Should Mote pick a model automatically when only one key is present? | No. Open the picker. Choosing a model chooses a cost. |
| Should the kept draft be sent automatically after login? | No. Several steps have passed since the user pressed Enter. |
