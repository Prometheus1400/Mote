# mote.usage

Shows subscription limits and API balances in the footer and on demand with `/usage`, using only **read-only GET requests** to provider usage/balance endpoints. Ported from [pi-usage](https://github.com/mtrojnar/pi-usage) (MIT; see [`third_party/pi-usage/`](../../third_party/pi-usage/)).

No check sends a model prompt, runs a probe or spends tokens. Credentials never enter Lua: Rust holds them and answers `mote.http.request` for allowlisted endpoints on the connection's own origin.

## Install

```lua
{ "Prometheus1400/Mote", plugins = { "mote.usage" } }
```

The footer entry is drawn by `mote.line`, so enable `"mote.line"` too if it is not already in your plugin list (the `mote.ui.presets` looks `codex`, `claude-code` and `mote-minimal` all draw `mote.line` and style `mote.usage`).

For the built-in ChatGPT and Anthropic connections nothing else is needed:

- **`chatgpt`** (`/login` ChatGPT): reads `GET https://chatgpt.com/backend-api/wham/usage` (5-hour and weekly windows, plan name, credits).
- **`anthropic`**: `GET https://api.anthropic.com/api/oauth/usage` works only with an Anthropic OAuth token (`sk-ant-oat…`). Mote's `/login anthropic` stores an API key, which has no OAuth usage endpoint — with an API key `mote.usage` quietly skips Claude. This is a Mote limit, not a plugin setting.

Providers without a credential or not configured return `"unavailable"` from `mote.http.request` and are omitted from the footer without noise.

## Other providers

`openrouter`, `deepseek`, `moonshot` and `kimi` are enabled by default and look for a configured endpoint with that connection name in `connections.json` (set `providers.<id> = false` to turn one off, or give a different connection name). Their base URLs in `connections.json` can be the usual provider API roots:

| Provider id | Example `base_url` | Endpoints read (relative to origin) | Shown |
| --- | --- | --- | --- |
| `openrouter` | `https://openrouter.ai/api/v1` | `/api/v1/key`, `/api/v1/credits` | key limit window, credit balance |
| `deepseek` | `https://api.deepseek.com` | `/user/balance` | balance (CNY first, otherwise largest), granted/topped up |
| `moonshot` | `https://api.moonshot.ai/v1` | `/v1/users/me/balance` | available balance (`currency` defaults to `"USD"`) |
| `kimi` | `https://api.kimi.com/coding/v1` | `/coding/v1/usages` | rolling/weekly/monthly windows |

For example in `connections.json` (put keys in with `/login openrouter` or `key_env`, never in this file):

```json
{
  "openrouter": { "api": "openai-chat", "base_url": "https://openrouter.ai/api/v1", "key_env": "OPENROUTER_API_KEY" },
  "deepseek": { "api": "openai-chat", "base_url": "https://api.deepseek.com", "key_env": "DEEPSEEK_API_KEY" }
}
```

For a Moonshot China endpoint set `providers = { moonshot = { currency = "CNY" } }`.

## Footer and `/usage`

With `mote.line` loaded, `mote.usage` exports one line item, `mote.usage/limits`. Looks include `*` in their line rows, so it shows once data arrives; its absence before the first successful reading leaves the footer unchanged. Placement options belong to `mote.line` (for example `lines` and `items["mote.usage/limits"]`), or use `opts.line = false` to hide it.

Footer entries look like `⚡ Codex:17%/4.9h,42%/3.8d │ Claude:36%/2h` — each window is `used%/until-reset` (`--` once a reset time has passed). Colors follow rounded `used_percent`: below `thresholds.accent` (51) uses `tokens.dim`, `51–80` `tokens.accent`, `81–99` `tokens.warning`, and `>=100` `tokens.error`. Balance-only providers show `Label:<money>` in `tokens.dim` (or `tokens.warning` when the balance is unavailable). An entry whose only report is an HTTP error stays out of the footer.

`/usage` refreshes when nothing has been read yet and posts the report; `/usage refresh` forces a fresh read and posts it. All report words are in `opts.words`.

## Options

| Option | Default | Meaning |
| --- | --- | --- |
| `command` | `"usage"` | command name; `false` disables `/usage` |
| `line` | `true` | offer `mote.usage/limits` to `mote.line` |
| `icon` | `"⚡"` | footer prefix (`""` omits it) |
| `separator` | `" │ "` | text between providers in the footer |
| `bar_width` | `20` | progress bar width in the report |
| `refresh_on_start` | `true` | read limits once after startup |
| `startup_delay_ms` | `2000` | delay before that first check |
| `refresh_minutes` | `30` | interval between automatic read-only checks (`0` disables) |
| `ui_refresh_seconds` | `60` | footer countdown redraw interval (`0` disables); also rechecks windows whose reset time has passed |
| `expired_debounce_seconds` | `300` | minimum time between expired-window rechecks |
| `thresholds` | `{ accent = 51, warning = 81, error = 100 }` | rounded percent thresholds for footer colors |
| `tokens` | `dim = "text.muted"`, `accent = "accent"`, `warning = "warning"`, `error = "error"` | semantic span tokens |
| `providers` | all six providers `true` | per-provider `true`, `false`, connection name string, or `{ connection = "…", currency = "…" }` |
| `words` | see below | override any word or phrase in the report |
| `render` | `nil` | `fun(snapshot, opts, now)` returning footer spans instead of `format.footer_spans` |

`words` keys: `title`, `no_data`, `resets_in`, `reset_passed`, `credit_balance`, `daily_spend`, `balance`, `granted`, `topped_up`, `voucher`, `cash`, `not_available` (report), plus `five_hour`, `weekly`, `monthly`, `key_limit`, `refused`, `unlimited_credits`, `credits` (provider labels and details).

## Preset looks

`mote.ui.presets` looks `codex`, `claude-code` and `mote-minimal` restyle `usage` options:

- `codex` and `claude-code` separate footer entries with `" · "` instead of `" │ "`. `codex` also mutes normal/accent spans to `text.muted`, keeping warning and error colors for high usage.
- `mote-minimal` drops the `⚡` icon and keeps footer spans muted until the error threshold.

## Exports and events

- `mote.extensions.get("mote.usage", "get")()` returns the cached snapshot (`{ checked_at, providers = { … } }`).
- `mote.extensions.get("mote.usage", "refresh")()` runs a fresh check now and returns the new snapshot. It calls read-only GET endpoints only.
- Event `usage.changed` fires with `{ loading = boolean, checked_at = number }` when a check starts and when it finishes.

Option and snapshot shapes are annotated in [`types.lua`](types.lua).
