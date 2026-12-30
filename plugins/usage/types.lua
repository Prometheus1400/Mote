---@meta
-- Options, exports and events of mote.usage, a port of pi-usage's provider
-- limits and balances. Network checks run through `mote.http.request`; Lua
-- never sees an API key or OAuth token.

---@class MoteUsageWindow
---@field used_percent? number
---@field remaining_percent? number
---@field reset_at? integer unix seconds
---@field reset_after_seconds? integer
---@field suffix? string short tag such as `r`, `w` or `m` used by custom renderers

---@alias MoteUsageStatus "available"|"rate_limited"|"credits_error"|"error"|"no_key"

---@class MoteUsageSubscription
---@field provider string
---@field label string
---@field short_label string
---@field available boolean
---@field status MoteUsageStatus
---@field quota_source? string `"usage api"` or `"response headers"`
---@field plan? string
---@field rolling? MoteUsageWindow
---@field weekly? MoteUsageWindow
---@field monthly? MoteUsageWindow
---@field retry_after_seconds? integer
---@field retry_reset_at? integer
---@field error_message? string
---@field working_model? string
---@field rate_limited_model? string
---@field checked_models? integer
---@field total_models? integer
---@field source? string `"usage_api"` or `"probe"`

---@class MoteUsageCodex
---@field plan_type string
---@field active_limit string
---@field rate_limited boolean
---@field primary_used_percent? number
---@field primary_window_minutes? integer
---@field primary_reset_at? integer
---@field primary_reset_after_seconds? integer
---@field secondary_used_percent? number
---@field secondary_window_minutes? integer
---@field secondary_reset_at? integer
---@field secondary_reset_after_seconds? integer
---@field code_review_used_percent? number
---@field code_review_reset_at? integer
---@field code_review_reset_after_seconds? integer
---@field credits_has_credits? boolean
---@field credits_balance? string
---@field error? string
---@field source? string `"usage_api"` or `"probe"`

---@class MoteUsageAnthropic
---@field status MoteUsageStatus
---@field available boolean
---@field auth_type? string `"oauth"` or `"api_key"`
---@field five_hour? MoteUsageWindow
---@field weekly? MoteUsageWindow
---@field working_model? string
---@field rate_limited_model? string
---@field retry_after_seconds? integer
---@field error_message? string
---@field source? string

---@class MoteUsageCopilot
---@field status MoteUsageStatus
---@field available boolean
---@field premium_requests? MoteUsageWindow
---@field requests? MoteUsageWindow
---@field retry_after_seconds? integer
---@field error_message? string

---@class MoteUsageOpenRouterBudget
---@field limit? number
---@field used? number
---@field reset_at? integer

---@class MoteUsageOpenRouter
---@field daily_spend? number
---@field daily_reset_at? integer
---@field budget? MoteUsageOpenRouterBudget
---@field credit_remaining? number
---@field error? string

---@class MoteUsageBalance
---@field amount? number
---@field currency? string
---@field granted? number
---@field topped_up? number
---@field available? boolean
---@field error? string

---@class MoteUsageMoonshot
---@field label string
---@field short_label string
---@field currency string
---@field available_balance? number
---@field voucher_balance? number
---@field cash_balance? number
---@field available? boolean
---@field error? string

---@class MoteUsageMinimax
---@field kind "token-plan"|"account-balance"
---@field label string
---@field short_label string
---@field status? MoteUsageStatus
---@field available? boolean
---@field rolling? MoteUsageWindow
---@field weekly? MoteUsageWindow
---@field currency? string
---@field available_balance? number
---@field cash_balance? number
---@field voucher_balance? number
---@field credit_balance? number
---@field owed_amount? number
---@field error? string

---@class MoteUsageSnapshot
---@field checked_at integer unix seconds of the last completed check, 0 before the first one
---@field chatgpt? MoteUsageCodex
---@field anthropic? MoteUsageAnthropic
---@field copilot? MoteUsageCopilot
---@field go? MoteUsageSubscription
---@field openrouter? MoteUsageOpenRouter
---@field deepseek? MoteUsageBalance
---@field moonshots MoteUsageMoonshot[]
---@field minimax MoteUsageMinimax[]
---@field subscriptions MoteUsageSubscription[]

---@class MoteUsageWords
---@field title? string
---@field checking? string
---@field limited_suffix? string
---@field available? string
---@field rate_limited? string
---@field credits_error? string
---@field no_auth? string
---@field [string] string|nil other words in format.lua

---@class MoteUsageTokens
---@field dim? MoteSemanticToken
---@field muted? MoteSemanticToken
---@field accent? MoteSemanticToken
---@field success? MoteSemanticToken
---@field warning? MoteSemanticToken
---@field error? MoteSemanticToken

---@class MoteUsageProviderOpts
---@field enabled? boolean false disables the provider
---@field connection? string Mote connection name; defaults to the provider's built-in or provider id name
---@field base_url? string overrides the probe base URL (configured endpoint origin must match)
---@field usage_url? string ChatGPT or Anthropic usage endpoint override
---@field probe_url? string ChatGPT probe URL override
---@field probe_model? string preferred probe model
---@field oauth_usage? boolean false skips Anthropic's OAuth usage endpoint
---@field models? table[] probe model list override `{ id, api, url }`
---@field usage_api? table|false dedicated usage endpoint override

---@class MoteUsageSubscriptionSpec
---@field provider string provider id; `x-<provider>-*` headers are read when `prefixes` is unset
---@field label string
---@field short_label? string
---@field connection string configured Mote connection name
---@field prefixes? string[] header prefixes to try in order
---@field models { id: string, api: "openai-chat"|"openai-responses"|"anthropic-messages", url: string }[]
---@field usage_api? { url: string, parse?: fun(payload: table): table } optional GET quota endpoint

---@class MoteUsageDashboardOpts
---@field max_rows? integer default 3
---@field label? string label in the dashboard label column; nil for none
---@field icon? string default `""` (the label or line already says what it is)
---@field separator? string default `" · "`

---@class MoteUsageWidgetOpts
---@field enabled? boolean default true when the table is given
---@field area? "above-composer"|"below-composer" default `"above-composer"`

---@class MoteUsageRender
---@field line? fun(snapshot: MoteUsageSnapshot, opts: table): MoteStyledSpan[] replaces the footer spans
---@field dashboard? fun(snapshot: MoteUsageSnapshot, opts: table): table[] replaces the dashboard rows
---@field widget? fun(snapshot: MoteUsageSnapshot, loading: boolean, opts: table): (string|MoteStyledSpan[])[] replaces the widget rows

---@class MoteUsageOpts
---@field command? string|false command name, `"usage"` by default; false disables the command
---@field refresh_minutes? integer auto refresh period, 30 by default; 0 disables
---@field refresh_on_start? boolean check shortly after startup, true by default
---@field startup_delay_ms? integer delay before the startup check, 2000 by default
---@field expired_debounce_seconds? integer minimum seconds between automatic expired-window rechecks, 300 by default
---@field ui_refresh_seconds? integer redraw period for reset countdowns, 60 by default; 0 disables
---@field timeout_ms? integer per HTTP request timeout, 15000 by default
---@field icon? string footer prefix, `"⚡"` by default
---@field separator? string between providers in the footer, `" │ "` by default
---@field bar_width? integer progress bar cells in the report, 20 by default
---@field margin? integer|{ left?: integer, right?: integer } widget margin, or look margin
---@field thresholds? { accent?: integer, warning?: integer, error?: integer } footer colour thresholds in percent used
---@field tokens? MoteUsageTokens
---@field words? MoteUsageWords
---@field line? boolean false hides the footer item
---@field dashboard? boolean|MoteUsageDashboardOpts false disables the startup dashboard item
---@field widget? boolean|MoteUsageWidgetOpts persistent usage report view, false by default; `/usage widget` toggles and saves it
---@field providers? table<string, boolean|MoteUsageProviderOpts> per-provider settings; chatgpt, anthropic and opencode-go are on by default
---@field subscriptions? MoteUsageSubscriptionSpec[] extra custom subscription probes

---Exports offered by mote.usage (read with `mote.extensions.get("mote.usage", ...)`):
---- `get()` -> `MoteUsageSnapshot`: the latest completed snapshot (never blocks or fetches).
---- `refresh()` -> `MoteUsageSnapshot|nil, string|nil`: runs a check now and returns the new snapshot.
---- `set_widget(enabled: boolean)` -> `boolean`: turns the widget view on or off and saves it.
---
---Exports consumed by other plugins:
---- `line_items` (for `mote.line`): item `mote.usage/limits` with per-span footer colours.
---- `dashboard_items` (for `mote.dashboard`): item `mote.usage/limits`, one row per provider.
---
---Events:
---- `usage.changed` with `{ loading: boolean, checked_at: integer, source?: string }`, emitted whenever a check starts or finishes.
return {}
