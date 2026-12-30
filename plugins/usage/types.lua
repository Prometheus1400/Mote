---@meta
-- Options, exports and events of mote.usage, a port of pi-usage's read-only
-- usage and balance limits. All requests run through `mote.http.request`;
-- Lua never sees an API key, OAuth token or response header.

---@class MoteUsageWindow
---@field label string e.g. `"5-hour"` or `"Weekly"`
---@field used_percent number 0–100
---@field reset_at? number unix seconds

---@class MoteUsageBalance
---@field amount number
---@field currency string e.g. `"USD"` or `"CNY"`
---@field available? boolean
---@field granted? number
---@field topped_up? number
---@field voucher? number
---@field cash? number
---@field spent_daily? boolean

---@class MoteUsageProvider
---@field id string `"chatgpt"`, `"anthropic"`, `"openrouter"`, `"deepseek"`, `"moonshot"` or `"kimi"`
---@field label string
---@field plan? string
---@field status? "available"|"rate_limited"
---@field windows MoteUsageWindow[] empty when only a balance is known
---@field credits? string
---@field balance? MoteUsageBalance
---@field error? string set when the provider replied but gave no usable reading

---@class MoteUsageSnapshot
---@field checked_at number unix seconds, 0 before the first check
---@field providers MoteUsageProvider[] providers with a credential or usage error to report; absent providers had no credential

---@alias MoteUsageProviderOption boolean|string|{ connection?: string, currency?: string }
--- false turns a provider off; a string or `connection` names another Mote
--- connection (for example a configured endpoint in `connections.json`).

---@class MoteUsageOptions
---@field command? string|false command name for `/usage` (default `"usage"`; false disables it)
---@field line? boolean offer the `mote.usage/limits` item to `mote.line` (default true)
---@field icon? string prefix before the footer summary (default `"⚡"`; `""` omits it)
---@field separator? string between providers in the footer (default `" │ "`)
---@field bar_width? integer progress bar width in `/usage` (default 20)
---@field refresh_on_start? boolean check once after startup (default true; read-only GETs)
---@field startup_delay_ms? integer delay before the startup check (default 2000)
---@field refresh_minutes? number minutes between automatic read-only checks (default 30; 0 disables)
---@field ui_refresh_seconds? number seconds between footer countdown redraws (default 60; 0 disables)
---@field expired_debounce_seconds? integer minimum seconds between expired-window rechecks (default 300)
---@field thresholds? { accent?: number, warning?: number, error?: number } rounded `used_percent` bounds for tokens (defaults 51, 81, 100)
---@field tokens? { dim?: string, accent?: string, warning?: string, error?: string } semantic tokens for footer spans
---@field providers? table<string, MoteUsageProviderOption> per-provider toggle or connection override; `chatgpt`, `anthropic`, `openrouter`, `deepseek`, `moonshot` and `kimi` are enabled by default using their own connection names
---@field words? table<string, string> every label/phrase drawn in `/usage` (see README)
---@field render? fun(snapshot: MoteUsageSnapshot, opts: MoteUsageOptions, now: number): table[] custom footer span renderer (`{{text=..., token=...}}`)

---`mote.usage` exports:
--- - `get() -> MoteUsageSnapshot`
--- - `refresh() -> MoteUsageSnapshot` (runs read-only GET checks now)
--- - `line_items()` consumed by `mote.line` as `mote.usage/limits`
---
---`mote.usage` emits `usage.changed` with `{ loading: boolean, checked_at: number }`
---when a check starts and finishes.
return true
