# mote.usage

Shows Codex and OpenCode Go limits in the footer and on demand with `/usage`. Each check is a single **read-only `GET`** to the provider's usage endpoint: it sends no model prompt and spends no tokens. The API key or sign-in token stays in Mote and never enters Lua.

Parts are ported from [pi-usage](https://github.com/mtrojnar/pi-usage) (MIT; see [`third_party/pi-usage/`](../../third_party/pi-usage/)).

## Install

```lua
{ "Prometheus1400/Mote", plugins = { "mote.usage" } }
```

The footer entry is drawn by `mote.line`, so enable `"mote.line"` too if it is not already in your plugin list (the `mote.ui.presets` looks `codex`, `claude-code` and `mote-minimal` all draw `mote.line` and style `mote.usage`).

## What is read

| Sign-in | Endpoint | Shown |
| --- | --- | --- |
| `chatgpt` (`/login chatgpt`) | `https://chatgpt.com/backend-api/wham/usage` | 5-hour, weekly and code review windows, plan and credits |
| `opencode-go` (`/login opencode-go` or `OPENCODE_GO_API_KEY`) | `https://opencode.ai/inference/go/v1/usage` | 5-hour, weekly and monthly windows |

A provider that you are not signed in to is left out.

OpenCode Go [documents](https://opencode.ai/docs/console/go/) its endpoint. ChatGPT's is the one Codex reads, and OpenAI does not document it for other apps: if it refuses your sign-in, `/usage` says so and the footer shows nothing for Codex.

## Footer and `/usage`

With `mote.line` loaded, `mote.usage` exports one line item, `mote.usage/limits`. Looks include `*` in their line rows, so it shows once data arrives; before the first reading the footer is unchanged. Placement options belong to `mote.line` (for example `lines` and `items["mote.usage/limits"]`), or use `line = false` to hide it.

A footer entry looks like `⚡ Codex:17%/4.9h,42%/3.8d │ Go:36%/2h,12%/3d,5%/20d`. Each window is `used%/until-reset`, with `--` once the reset time has passed. Below `thresholds.accent` (51) it uses `tokens.dim`, from there `tokens.accent`, from 81 `tokens.warning` and at 100 `tokens.error`.

`/usage` posts the report, and reads the limits first when nothing has been read. `/usage refresh` reads them again. While a check runs, the report follows when it ends. When a provider cannot be reached (a network error, HTTP 429 or 5xx), its last reading stays and the report says why it was not refreshed.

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
| `refresh_minutes` | `30` | interval between automatic checks (`0` disables) |
| `ui_refresh_seconds` | `60` | footer countdown redraw interval (`0` disables); also rechecks windows whose reset time has passed |
| `expired_debounce_seconds` | `300` | minimum time between expired-window rechecks |
| `thresholds` | `{ accent = 51, warning = 81, error = 100 }` | rounded percent thresholds for footer colors |
| `tokens` | `dim = "text.muted"`, `accent = "accent"`, `warning = "warning"`, `error = "error"` | semantic span tokens |
| `providers` | `{ "chatgpt", "opencode-go" }` | which to check, in the order shown |
| `words` | see below | override any word or phrase |
| `render` | `nil` | `fun(snapshot, opts, now)` returning footer spans instead of the default ones |

`words` keys: `codex`, `opencode_go`, `opencode_go_short` (names), `five_hour`, `weekly`, `monthly`, `primary`, `secondary`, `code_review`, `unlimited_credits`, `credits` (windows and details), `title`, `resets_in`, `reset_passed`, `no_data`, `no_providers`, `checking`, `stale`, `refused`, `denied`, `unexpected` (report).

## Preset looks

`mote.ui.presets` looks `codex`, `claude-code` and `mote-minimal` restyle `usage` options:

- `codex` and `claude-code` separate footer entries with `" · "` instead of `" │ "`. `codex` also mutes normal and accent spans to `text.muted`, keeping warning and error colors for high usage.
- `mote-minimal` drops the `⚡` icon and keeps footer spans muted until the error threshold.

## Exports and events

- `mote.extensions.get("mote.usage", "get")()` returns the cached snapshot (`{ checked_at, providers = { … } }`).
- `mote.extensions.get("mote.usage", "refresh")()` runs a check now and returns the new snapshot, or the cached one while a check is already running.
- Event `usage.changed` fires with `{ loading = boolean, checked_at = number }` when a check starts and when it finishes.

Option and snapshot shapes are annotated in [`types.lua`](types.lua).
