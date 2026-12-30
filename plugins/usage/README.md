# mote.usage

Subscription limits and API balances for the connections Mote is signed in to, ported from [pi-usage](https://github.com/mtrojnar/pi-usage) (MIT; see [`third_party/pi-usage`](../../third_party/pi-usage/README.md)). It shows a compact colored line in the footer, a short block on the startup dashboard and a full report with `/usage`, and can keep the full report above the composer.

```text
 ⚡ Codex:17%/4.9h,42%/3.8d · Claude:36%/2h,3%/6.1d
```

```lua
{ "Prometheus1400/Mote", plugins = { "mote.line", "mote.usage" } }
```

Add `"mote.usage"` to the `plugins` list of an existing `Prometheus1400/Mote` entry, or to `init.lua` with your other plugins. It needs `mote.line` for the footer item and `mote.dashboard` for the startup item; each works alone.

## How requests and credentials work

Lua never sees an API key or OAuth token. Every check calls [`mote.http.request`](../../docs/design/providers.md#provider-usage-and-account-requests), where Rust holds the secret for the named connection, binds it to that connection's origins, writes the authorization header itself and refuses redirects. Responses are capped (512 KiB by default) and requests time out after 15 seconds.

Checks run in the background: once shortly after startup, every 30 minutes after that, again when a visible window's reset time has passed, and whenever you run `/usage` (or `/usage refresh`). Nothing is checked before the first result arrives, so the footer and startup dashboard look unchanged until then.

## Providers and connections

Built-in Mote connections are checked by default; ones with no stored credential are skipped quietly.

| Provider | How it is checked | Default connection |
| --- | --- | --- |
| ChatGPT / Codex | `GET /backend-api/wham/usage` with your ChatGPT sign-in, falling back to a minimal probe and its `x-codex-*` headers | `chatgpt` |
| Anthropic / Claude | OAuth tokens (`sk-ant-oat…`) use `GET /api/oauth/usage`. API keys use a one-token probe reading `anthropic-ratelimit-unified-*` headers | `anthropic` |
| OpenCode Go | One-token probe reading `x-opencode-go-*` quota headers (Go plan limits for rolling, weekly and monthly windows) | `opencode-go` |

Other providers are off by default. Turn one on under `opts.providers` and name the [Mote connection](../../docs/book/providers.md#your-own-endpoint) that holds its key. Add the endpoint to `~/.config/mote/connections.json` with its `base_url` and `key_env` (a `models` list is optional if you only want usage checks):

```json
{
  "openrouter": { "api": "openai-chat", "base_url": "https://openrouter.ai/api/v1", "key_env": "OPENROUTER_API_KEY" },
  "deepseek": { "api": "openai-chat", "base_url": "https://api.deepseek.com/v1", "key_env": "DEEPSEEK_API_KEY" },
  "zai": { "api": "openai-chat", "base_url": "https://api.z.ai/api/coding/paas/v4", "auth": { "header": "authorization" }, "key_env": "ZAI_API_KEY" }
}
```

For providers such as Z.AI that take the raw key in `Authorization` without a `Bearer ` prefix, set `auth` to `{ "header": "authorization" }`. Restart Mote, then reference the name in `opts.providers`:

```lua
{ "mote.usage", opts = {
    providers = {
        openrouter = { connection = "openrouter" },
        deepseek = { connection = "deepseek" },
        ["kimi-coding"] = { connection = "kimi" },
        zai = { connection = "zai" },
    },
} }
```

Supported opt-in keys in `opts.providers` and their default connection names (when `connection` is omitted):

- `opencode` (OpenCode Zen), `kimi-coding` (Kimi Coding, usage endpoint then probe), `zai` and `zai-coding-cn` (quota API, raw or bearer key as configured on the endpoint, then probe).
- `xiaomi-token-plan-ams`, `xiaomi-token-plan-cn`, `xiaomi-token-plan-sgp`, `qwen-token-plan`, `qwen-token-plan-cn`, `qwen-token-plan-individual` (model probes reading quota headers).
- `openrouter` (key daily spend/limit and remaining credits), `deepseek` (account balance), `moonshotai` and `moonshotai-cn` (balance), `minimax` and `minimax-cn` (token plan limits or account balance), `copilot` (probe headers on a configured Copilot endpoint).


## What it draws

- **Footer** (`line_items`): one item named `mote.usage/limits`. Each provider's percentages are colored by use: muted up to 50%, `accent` from 51%, `warning` from 81%, `error` at 100%. A window whose reset time has passed shows `--` until the next refresh. Turn it off with `line = false`, or place it yourself in `mote.line` with `"mote.usage/limits"`.
- **Startup** (`dashboard_items`): item `mote.usage/limits`, one compact row per provider up to `dashboard.max_rows`. Set `dashboard = false` to turn it off (the `mote-minimal` look does this).
- **Widget**: with `widget = true` (or `widget = { area = "below-composer" }`), the full report stays above or below the composer and shows a checking line while refreshing. Run `/usage widget` to toggle it; the choice is saved in plugin settings.

## Options

With a look from `mote.ui.presets`, the look's `usage` options come between the defaults and yours.

```lua
{ "mote.usage", opts = {
    command = "usage",            -- false turns the command off
    refresh_minutes = 30,         -- 0 disables timed refresh
    refresh_on_start = true,
    startup_delay_ms = 2000,
    expired_debounce_seconds = 300,
    ui_refresh_seconds = 60,      -- 0 stops countdown redraws
    timeout_ms = 15000,
    icon = "⚡",
    separator = " │ ",            -- " · " in the presets looks
    bar_width = 20,
    thresholds = { accent = 51, warning = 81, error = 100 },
    tokens = {
        dim = "text.muted", muted = "text.muted", accent = "accent",
        success = "success", warning = "warning", error = "error",
    },
    words = {},                   -- override report words such as title or checking
    line = true,                  -- false hides the footer item
    dashboard = { max_rows = 3, label = nil, icon = "", separator = " · " }, -- or false
    widget = false,               -- true or { area = "below-composer" }
    providers = {
        chatgpt = {},
        anthropic = {},           -- base_url / probe_model / oauth_usage = false
        ["opencode-go"] = {},
        -- openrouter = { connection = "openrouter" }, ...
    },
    subscriptions = {},           -- custom probe specs; see types.lua
    render = {},                  -- { line?, dashboard?, widget? } replace default drawing
} }
```

Each entry in `subscriptions` is a table `{ provider, label, short_label, connection, prefixes?, models = { { id, api, url }, ... }, usage_api? }` for a subscription whose headers carry `x-<prefix>-<window>-used-percent` and friends.

## Commands, exports and events

| What | Name | What it does |
| --- | --- | --- |
| Command | `/usage` | Refreshes if nothing has been checked yet, then shows the full report |
| Command | `/usage refresh` | Checks every enabled provider and shows the report |
| Command | `/usage widget` | Toggles the widget view and saves the choice |
| Export | `get()` | Returns the cached `MoteUsageSnapshot` without fetching |
| Export | `refresh()` | Runs a check and returns the new snapshot (`nil, err` on failure) |
| Export | `set_widget(enabled)` | Sets and saves the widget state; returns the new state |
| Event | `usage.changed` | Fired with `{ loading, checked_at, source? }` when a check starts or finishes |

The types for options, snapshots, exports and the event payload are in [`types.lua`](types.lua).
