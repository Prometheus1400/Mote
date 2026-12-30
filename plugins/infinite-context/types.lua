---@meta
-- Exports and events of mote.infinite-context.

---How much of the conversation folds stand for. All sizes are estimates of
---messages, without the system prompt and tools. With `unavailable`, the other
---fields are missing. The figures are those of the last request, fold or
---compaction.
---@class MoteInfiniteContextStatus
---@field folds? integer top-level folds
---@field original_tokens? integer what the folded messages took
---@field summary_tokens? integer what their summaries take
---@field unfolded_tokens? integer messages that are not folded
---@field coverage? number `original / (original + unfolded)`, from 0 to 1. New messages lower it
---@field reduction? number how much smaller the summaries are than their originals, from 0 to 1; absent without a fold
---@field backlog_tokens? integer finished work that could be folded now
---@field cut_messages? integer messages shortened to fit the window, apart from folds
---@field reminder? "suggested"|"paused" a suggestion to fold is unanswered, or suggestions are paused
---@field window_tokens? integer the model's window; absent when its size is unknown
---@field used_tokens? integer what the last request took of it
---@field cut_now? integer messages that the last request shortened for the first time
---@field cache_hit_rate? number the share of input tokens so far that the provider read from its cache, from 0 to 1; absent without such a report
---@field unavailable? string why there are no figures

---Exports: `mote.extensions.get("mote.infinite-context", "status")`
---@class MoteInfiniteContextExports
---@field status fun(): MoteInfiniteContextStatus
---@field line_items fun(): table[] footer items: `reminder`, `cuts` and `folded`, those that have something to say

---The footer items, as the `line` option or a look's `ui.options` sets them.
---A word that is `false` leaves its item out. `%d` is the number.
---@class MoteInfiniteContextLook
---@field words? { paused?: string|false, cutting?: { one: string, many: string }|false, suggested?: string|false, cut?: string|false, folded?: string|false }
---@field tokens? { paused?: string, cutting?: string, suggested?: string, cut?: string, folded?: string }

---Sent as `infinite-context.changed`, with the `MoteInfiniteContextStatus`.

---What `/infinite-context` opens, as the `inspector` option or a look's
---`ui.options` sets it. Spacing and borders are those of the look's lists.
---@class MoteInfiniteContextInspector
---@field title? string
---@field preview_rows? integer
---@field tabs? { overview?: string, blocks?: string, cache?: string }
---@field labels? table<string, string> row titles: `folded`, `window`, `backlog`, `cut`, `reminder`, `summary`, `next_page`, `previous_page`, `back`, `cached`, `repaid`
---@field empty? { blocks?: string, cache?: string }
---@field style? MotePickerStyle
