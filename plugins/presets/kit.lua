-- Helpers shared by the codex and claude-code presets (require("./kit.lua")).
-- Text shaping and layout arithmetic only. Glyphs, verbs, spacing and
-- colour choices stay in each preset. Modules have no `mote` global, so
-- this returns a constructor that takes the caller's `mote`.

---@class MoteKitApi
---@field width fun(value: any): integer
---@field span fun(text: any, token?: string, attributes?: MoteTextAttributes, background?: string): MoteStyledSpan
---@field line fun(spans: MoteStyledSpan[], extra?: table): MoteUiLine
---@field fit fun(spans: MoteStyledSpan[], width: integer): MoteStyledSpan[]
---@field choose fun(width: integer, ...: MoteStyledSpan[]): MoteStyledSpan[]
---@field concat fun(...: MoteStyledSpan[]): MoteStyledSpan[]
---@field clean fun(text: any): string
---@field state fun(call: MoteToolGroupCall): string
---@field applied fun(call: MoteToolGroupCall): boolean
---@field title fun(call: MoteToolGroupCall): string
---@field verb fun(call: MoteToolGroupCall): string?
---@field argument fun(call: MoteToolGroupCall): string
---@field rest fun(call: MoteToolGroupCall): string
---@field exit_code fun(call: MoteToolGroupCall): integer?
---@field output_rows fun(call: MoteToolGroupCall): string[]
---@field output_tail fun(call: MoteToolGroupCall): string[]
---@field output_total fun(call: MoteToolGroupCall): integer
---@field limit_rows fun(rows: string[], limit: integer?, total: integer?): string[], integer
---@field plural fun(count: integer, word: string): string
---@field more fun(count: integer, suffix?: string): string
---@field elapsed fun(ms: any): string?
---@field model_and_effort fun(default: table, ctx: MoteStatusContext): string
---@field context_left fun(default: table, ctx: MoteStatusContext): string?
---@field nested fun(call: MoteToolGroupCall): string?
---@field diff_lines fun(call: MoteToolGroupCall, width: integer, indent: string, limit: integer?, suffix?: string): MoteUiLine[]
---@field detail_lines fun(detail: any, indent: string, width: integer): MoteUiLine[]
---@field head_tail fun(rows: string[], limit: integer?, total: integer?, tail: string[]?): string[], string[], integer
---@field draws_queue fun(): boolean
---@field draws_working fun(data: table): boolean
---@field child_lines fun(call: MoteToolGroupCall, width: integer, lead: string): MoteUiLine[]

---@param text any
---@return string
local function clean(text)
    -- JSON null reaches Lua as a table sentinel (truthy, and tostring()
    -- would print "table: 0x..."), so treat tables like missing values.
    if text == nil or type(text) == "table" then return "" end
    local value = tostring(text)
    value = value:gsub("[\r\n\t]+", " ")
    return (value:match("^%s*(.-)%s*$"))
end

---@param count any
---@return string
local function number_text(count)
    local n = tonumber(count) or 0
    return tostring(math.floor(n))
end

---@param rows MoteDiffRow[]
---@param limit integer?
---@return MoteDiffRow[], integer
local function take(rows, limit)
    if limit == nil or #rows <= limit then return rows, 0 end
    local shown = {}
    for index = 1, limit do shown[index] = rows[index] end
    return shown, #rows - limit
end

---@param value string
---@param digits integer
---@return string
local function right_align(value, digits)
    return string.rep(" ", digits - #value) .. value
end

return function(mote)
    ---@type MoteKitApi
    local kit = {}

    ---@param value any
    ---@return integer
    function kit.width(value)
        local n = tonumber(value)
        if n == nil or n ~= n then return 80 end
        if n < 1 then return 1 end
        if n >= 65535 then return 65535 end
        return math.floor(n)
    end

    ---@param text any
    ---@param token string?
    ---@param attributes MoteTextAttributes?
    ---@param background string?
    ---@return MoteStyledSpan
    function kit.span(text, token, attributes, background)
        ---@type MoteStyledSpan
        local item = { text = tostring(text or ""), token = token or "text.primary" }
        if attributes ~= nil then item.attributes = attributes end
        if background ~= nil then item.background = background end
        return item
    end

    ---@param spans MoteStyledSpan[]
    ---@param extra table?
    ---@return MoteUiLine
    function kit.line(spans, extra)
        ---@type MoteUiLine
        local line = { spans = spans }
        for key, value in pairs(extra or {}) do line[key] = value end
        return line
    end

    ---@param spans MoteStyledSpan[]
    ---@param width integer
    ---@return MoteStyledSpan[]
    function kit.fit(spans, width)
        return mote.ui.truncate_spans(spans, width, true)
    end

    --- Footer items of `mote.line`: `gpt-5 medium` and `75% context left`.
    function kit.model_and_effort(_, ctx)
        return clean(clean(ctx.model) .. " " .. clean(ctx.effort_effective or ctx.effort))
    end

    function kit.context_left(_, ctx)
        local window, used = tonumber(ctx.context_window), tonumber(ctx.context_used)
        if not (window and used and window > 0) then return nil end
        local left = math.floor((window - used) / window * 100 + 0.5)
        return math.max(0, math.min(100, left)) .. "% context left"
    end

    --- Concatenate span lists into one list (empty lists are skipped).
    ---@param ... MoteStyledSpan[]
    ---@return MoteStyledSpan[]
    function kit.concat(...)
        local out = {}
        for _, list in ipairs({ ... }) do
            for _, item in ipairs(list) do
                if item.text ~= nil and item.text ~= "" then out[#out + 1] = item end
            end
        end
        return out
    end

    --- The first candidate that fits; otherwise the last one cut to width.
    --- Candidates are ordered from most to least detailed, so presets drop
    --- verbs or trailing arguments before they lose the identifying part.
    ---@param width integer
    ---@param ... MoteStyledSpan[]
    ---@return MoteStyledSpan[]
    function kit.choose(width, ...)
        local candidates = { ... }
        for _, spans in ipairs(candidates) do
            if mote.ui.spans_width(spans) <= width then return spans end
        end
        return mote.ui.truncate_spans(candidates[#candidates], width, true)
    end

    --- Split `text` into rows no wider than `width` columns. Words wrap at
    --- spaces; a word wider than a row is cut between characters. Every
    --- character is kept, so nothing is lost. Always returns one row.
    ---@param text any
    ---@param width integer
    ---@return string[]
    function kit.wrap(text, width)
        local cols = math.max(1, width)
        local function fits(value)
            return mote.ui.spans_width(value) <= cols
        end
        local rows, line = {}, ""
        for word in clean(text):gmatch("%S+") do
            while not fits(word) do
                local head = ""
                for _, code in utf8.codes(word) do
                    local char = utf8.char(code)
                    if head ~= "" and not fits(head .. char) then break end
                    head = head .. char
                end
                if line ~= "" then
                    rows[#rows + 1] = line
                    line = ""
                end
                rows[#rows + 1] = head
                word = word:sub(#head + 1)
            end
            local candidate = line == "" and word or (line .. " " .. word)
            if fits(candidate) then
                line = candidate
            else
                rows[#rows + 1] = line
                line = word
            end
        end
        if line ~= "" or #rows == 0 then rows[#rows + 1] = line end
        return rows
    end

    kit.clean = clean

    --- Single-line state for a recorded call.
    ---@param call MoteToolGroupCall
    ---@return "running"|"success"|"failed"|"cancelled"|"unresolved"
    function kit.state(call)
        local status = call.status
        if status == "running" then return "running" end
        if status == "success" then return "success" end
        if status == "error" then return "failed" end
        if status == "interrupted" then return "cancelled" end
        return "unresolved"
    end

    --- True only for a finished edit or write. A cancelled or failed one
    --- never reads as applied.
    ---@param call MoteToolGroupCall
    ---@return boolean
    function kit.applied(call)
        local kind = call.kind
        return (kind == "edit" or kind == "write") and kit.state(call) == "success"
    end

    --- Declared label, else the tool name (MCP falls back to its tool name).
    ---@param call MoteToolGroupCall
    ---@return string
    function kit.title(call)
        local label = clean(call.label)
        if label == "" then label = clean(call.name) end
        return label
    end

    --- What the call does, in the words of its tool ("Started"), or nil. The
    --- argument and the rest are then the tool's words too.
    ---@param call MoteToolGroupCall
    ---@return string?
    function kit.verb(call)
        local verb = clean(call.verb)
        return verb ~= "" and verb or nil
    end

    --- The identifying argument: path, command or the primary value.
    ---@param call MoteToolGroupCall
    ---@return string
    function kit.argument(call)
        local argument = clean(call.argument)
        if argument == "" then argument = clean(call.path) end
        if argument == "" then argument = clean(call.command) end
        return argument
    end

    --- Remaining `key=value` arguments of an unknown or MCP tool.
    ---@param call MoteToolGroupCall
    ---@return string
    function kit.rest(call)
        return clean(call.arguments)
    end

    --- Exit code from the recorded `exit N` text, when it is numeric.
    ---@param call MoteToolGroupCall
    ---@return integer?
    function kit.exit_code(call)
        local text = type(call.exit) == "string" and call.exit:match("^exit (%-?%d+)$")
        return text and tonumber(text) or nil
    end

    --- Rows of a text: tabs expanded, trailing blank rows removed.
    ---@param text any
    ---@return string[]
    local function text_rows(text)
        local rows = {}
        for row in (tostring(text or "") .. "\n"):gmatch("(.-)\r?\n") do
            rows[#rows + 1] = (row:gsub("\t", "    "))
        end
        while #rows > 0 and rows[#rows] == "" do rows[#rows] = nil end
        return rows
    end

    --- Output split into the rows the context carries (the bounded head).
    ---@param call MoteToolGroupCall
    ---@return string[]
    function kit.output_rows(call)
        return text_rows(call.output)
    end

    --- The last rows of the recorded output, when the context carries them.
    ---@param call MoteToolGroupCall
    ---@return string[]
    function kit.output_tail(call)
        local rows = {}
        if type(call.output_tail) ~= "table" then
            -- No tail sent: the carried rows are the whole output only when
            -- they cover it all; a bounded head is never a tail.
            local head = kit.output_rows(call)
            if #head >= kit.output_total(call) then return head end
            return rows
        end
        for _, row in ipairs(call.output_tail) do rows[#rows + 1] = (tostring(row):gsub("\t", "    ")) end
        return rows
    end

    --- Exact row count of the whole recorded output, which can exceed the
    --- rows the context carries.
    ---@param call MoteToolGroupCall
    ---@return integer
    function kit.output_total(call)
        local total = tonumber(call.output_lines)
        if total == nil then return #kit.output_rows(call) end
        return math.max(math.floor(total), #kit.output_rows(call))
    end

    --- Head and tail of `limit` rows each, with the middle counted, as
    --- upstream Codex does (exec_cell/render.rs output_lines): the first
    --- `limit` rows, then up to `limit` of the last rows. `total` is the exact
    --- row count; `tail` carries the last rows when the head is bounded.
    --- Every hidden row is counted from `total`. Nil `limit` shows all.
    ---@param rows string[]
    ---@param limit integer?
    ---@param total integer?
    ---@param tail string[]?
    ---@return string[], string[], integer
    function kit.head_tail(rows, limit, total, tail)
        local count = math.max(tonumber(total) or #rows, #rows)
        if limit == nil or count <= limit then return rows, {}, count - #rows end
        local head = {}
        for index = 1, math.min(limit, #rows) do head[index] = rows[index] end
        local carried = tail or {}
        local tail_len = math.min(limit, count - limit)
        local shown = {}
        if #carried >= tail_len then
            for index = 1, tail_len do shown[index] = carried[#carried - tail_len + index] end
        else
            tail_len = 0
        end
        return head, shown, count - #head - tail_len
    end

    --- Keep the first `limit` rows (all when limit is nil) and count the rest
    --- from `total`, the exact row count when given.
    ---@param rows string[]
    ---@param limit integer?
    ---@param total integer?
    ---@return string[], integer
    function kit.limit_rows(rows, limit, total)
        local count = math.max(tonumber(total) or #rows, #rows)
        if limit == nil or count <= limit then return rows, count - #rows end
        local shown = {}
        for index = 1, math.min(limit, #rows) do shown[index] = rows[index] end
        return shown, count - #shown
    end

    ---@param count integer
    ---@param word string
    ---@return string
    function kit.plural(count, word)
        local n = math.floor(tonumber(count) or 0)
        return tostring(n) .. " " .. word .. (n == 1 and "" or "s")
    end

    --- `… +N lines` with an optional hint after it.
    ---@param count integer
    ---@param suffix string?
    ---@return string
    function kit.more(count, suffix)
        return "… +" .. number_text(count) .. " " .. (tonumber(count) == 1 and "line" or "lines") .. (suffix or "")
    end

    ---@param ms any
    ---@return string?
    function kit.elapsed(ms)
        local n = tonumber(ms)
        if n == nil then return nil end
        return number_text(n / 1000) .. "s"
    end

    --- `2 nested calls, 1 failed`, or nil when the call has no children.
    ---@param call MoteToolGroupCall
    ---@return string?
    function kit.nested(call)
        local count = tonumber(call.children_count) or 0
        if count == 0 then return nil end
        local text = kit.plural(count, "nested call")
        local failed = tonumber(call.children_failed) or 0
        if failed > 0 then text = text .. ", " .. number_text(failed) .. " failed" end
        return text
    end

    --- Diff rows as lines: right-aligned line numbers, sign, then the
    --- row's own spans. Changed spans get the emphasis background.
    --- `limit` caps the rows shown (nil shows all); `suffix` is appended
    --- to the omitted-row text.
    ---@param call MoteToolGroupCall
    ---@param width integer
    ---@param indent string
    ---@param limit integer?
    ---@param suffix string?
    ---@return MoteUiLine[]
    function kit.diff_lines(call, width, indent, limit, suffix)
        local rows = type(call.diff) == "table" and call.diff or {}
        local shown = take(rows, limit)
        local total = tonumber(call.diff_rows) or (#rows + (tonumber(call.more) or 0))
        local digits = 1
        for _, row in ipairs(shown) do
            digits = math.max(digits, #number_text(row.number))
        end
        local out = {}
        for _, row in ipairs(shown) do
            local sign = row.sign
            if sign ~= "+" and sign ~= "-" then sign = " " end
            local background = nil
            if sign == "+" then background = "diff.addedBackground" end
            if sign == "-" then background = "diff.removedBackground" end
            local emphasis = sign == "+" and "diff.addedEmphasis" or "diff.removedEmphasis"
            local spans = {
                kit.span(indent .. right_align(number_text(row.number), digits) .. " " .. sign .. " ", "text.muted", nil, background),
            }
            for _, part in ipairs(row.spans or {}) do
                if type(part) == "table" then
                    spans[#spans + 1] = kit.span(part.text, part.token or "text.primary", nil,
                        part.changed and emphasis or background)
                end
            end
            out[#out + 1] = kit.line(kit.fit(spans, width), background and { background = background } or nil)
        end
        local omitted = math.max(0, math.floor(total) - #shown)
        if omitted > 0 then
            out[#out + 1] = kit.line(kit.fit({ kit.span(indent .. kit.more(omitted, suffix), "text.muted") }, width))
        end
        return out
    end

    --- One line per recorded child (name, and status unless it succeeded),
    --- each starting with `lead`, plus `… +N more` when the call recorded more
    --- children than the bounded list carries.
    ---@param call MoteToolGroupCall
    ---@param width integer
    ---@param lead string
    ---@return MoteUiLine[]
    function kit.child_lines(call, width, lead)
        local words = { running = "running", error = "failed", interrupted = "cancelled", unresolved = "unresolved" }
        local out = {}
        local children = type(call.children) == "table" and call.children or {}
        for _, child in ipairs(children) do
            local spans = { kit.span(lead, "text.muted"), kit.span(clean(child.name), "tool.name") }
            local word = words[child.status]
            if word ~= nil then
                spans[#spans + 1] = kit.span(" · " .. word, child.status == "error" and "tool.error" or "text.muted")
            end
            out[#out + 1] = kit.line(kit.fit(spans, width))
        end
        local hidden = (tonumber(call.children_count) or 0) - #children
        if hidden > 0 then
            out[#out + 1] = kit.line(kit.fit({ kit.span(lead .. "… +" .. number_text(hidden) .. " more", "text.muted") }, width))
        end
        return out
    end

    --- Expanded detail rows from a `tool_detail` renderer, indented and fit.
    ---@param detail any
    ---@param indent string
    ---@param width integer
    ---@return MoteUiLine[]
    function kit.detail_lines(detail, indent, width)
        local out = {}
        if type(detail) ~= "table" then return out end
        for _, item in ipairs(detail) do
            local spans = { kit.span(indent, "text.muted") }
            if type(item) == "string" then
                spans[#spans + 1] = kit.span(item, "text.secondary")
            elseif type(item) == "table" and type(item.spans) == "table" then
                for _, part in ipairs(item.spans) do
                    if type(part) == "string" then
                        spans[#spans + 1] = kit.span(part, "text.secondary")
                    elseif type(part) == "table" then
                        spans[#spans + 1] = kit.span(part.text or part.content or "", part.token or "text.secondary")
                    end
                end
            elseif type(item) == "table" and item.text ~= nil then
                spans[#spans + 1] = kit.span(item.text, item.token or "text.secondary")
            else
                spans = nil
            end
            if spans ~= nil then out[#out + 1] = kit.line(kit.fit(spans, width)) end
        end
        return out
    end

    -- Whether the look draws the working row. mote.activity does when it is
    -- there, except for the wait before a failed request is sent again.
    ---@param data table
    ---@return boolean
    function kit.draws_working(data)
        if data.active and data.retry then return true end
        local activity = mote.extensions.exports()["mote.activity"]
        return not (activity and mote.extensions.get("mote.activity", "draws_working")())
    end

    -- Whether the look draws the queue itself. mote.queue does it when it is
    -- there, with the options the look offers as `queue`.
    ---@return boolean
    function kit.draws_queue()
        for _, owner in ipairs(mote.extensions.owners()) do
            if owner == "mote.queue" then return false end
        end
        return true
    end

    return kit
end
