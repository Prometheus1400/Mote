---@meta
-- Options, exports and events of mote.usage. All requests run through
-- `mote.http.request`; Lua never sees an API key or OAuth token.

---@class MoteUsageWindow
---@field label string e.g. `"5-hour"` or `"Weekly"`
---@field used_percent number 0–100
---@field reset_at? number unix seconds

---@class MoteUsageProvider
---@field id string `"chatgpt"` or `"opencode-go"`
---@field label string the name in `/usage`
---@field short string the name in the footer
---@field plan? string
---@field status? "available"|"rate_limited"
---@field windows MoteUsageWindow[] empty when there is no reading
---@field credits? string
---@field error? string why the last check gave no reading
---@field transient? boolean the check failed for now; `windows` are from an earlier one

---@class MoteUsageSnapshot
---@field checked_at number unix seconds, 0 before the first check
---@field providers MoteUsageProvider[] in the order of the `providers` option; one without a sign-in is absent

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
---@field providers? ("chatgpt"|"opencode-go")[] which to check, in the order shown (default both)
---@field words? table<string, string> every label and phrase (see README)
---@field render? fun(snapshot: MoteUsageSnapshot, opts: MoteUsageOptions, now: number): table[] custom footer span renderer (`{{text=..., token=...}}`)

---`mote.usage` exports:
--- - `get() -> MoteUsageSnapshot`
--- - `refresh() -> MoteUsageSnapshot` (runs the checks now; while one runs, gives the cached snapshot)
--- - `line_items()` consumed by `mote.line` as `mote.usage/limits`
---
---`mote.usage` emits `usage.changed` with `{ loading: boolean, checked_at: number }`
---when a check starts and finishes.
return true
