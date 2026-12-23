-- The bundled preset is an ordinary plugin collection. setup registers
-- its surfaces through the same public mote.ui APIs available to user
-- plugins. Each surface returns structured component data or styled lines;
-- Rust owns measurement, layout, input and terminal writes.

---@class BundledSpanAttributes
---@field dim boolean?
---@field bold boolean?
---@field italic boolean?
---@field underline boolean?

---@class BundledSpan
---@field text string
---@field token string
---@field attributes BundledSpanAttributes?
---@field background string?
---@field changed boolean?

---@class BundledStyle
---@field token string
---@field attributes BundledSpanAttributes

---@class BundledPadding
---@field top number?
---@field right number?
---@field bottom number?
---@field left number

---@class BundledLineObj
---@field spans BundledSpan[]
---@field padding BundledPadding?
---@field tag any?

---@class BundledBlank
---@field type string

---@class BundledDiffRow
---@field number number?
---@field sign string?
---@field spans BundledSpan[]?
---@field text string?
---@field code string?
---@field changed boolean?

---@class BundledCall
---@field name string?
---@field kind string?
---@field path string?
---@field argument string?
---@field status string?
---@field output string?
---@field elapsed_ms number?
---@field added number?
---@field removed number?
---@field children_count number?
---@field children_failed number?
---@field command string?
---@field command_spans BundledSpan[]?
---@field code string?
---@field code_spans BundledSpan[]?
---@field summary string?
---@field exit string?
---@field diff BundledDiffRow[]?
---@field more number?

---@class BundledStatusEntry
---@field label string
---@field count number

---@class BundledComposerConfig
---@field prompt string
---@field placeholder string
---@field cursor string
---@field cursor_blink boolean
---@field border boolean
---@field max_rows number
---@field menu_rows number
---@field gap_above number
---@field background string
---@field padding BundledPadding

---@class BundledMessageView
---@field type string?
---@field spans BundledSpan[]?
---@field background string?
---@field padding BundledPadding?

---@class BundledToolItemView
---@field type string?
---@field spans BundledSpan[]?
---@field padding BundledPadding?

---@class BundledStatusField
---@field field string
---@field token string
---@field label string?

---@class BundledStatusConfig
---@field layout string
---@field separator string
---@field left BundledStatusField[]
---@field right BundledStatusField[]

---@class BundledPickerConfig
---@field title string
---@field query_prefix string
---@field query_cursor string
---@field hint string
---@field markers table<string, string>

---@class BundledMarkdownConfig
---@field body BundledStyle
---@field heading BundledStyle
---@field strong BundledSpanAttributes
---@field emphasis BundledSpanAttributes
---@field strikethrough BundledSpanAttributes
---@field inline_code BundledStyle
---@field code_block BundledStyle
---@field link BundledStyle
---@field link_destination BundledStyle
---@field heading_marker string
---@field quote_marker string
---@field list_bullet string
---@field block_quote BundledStyle
---@field list_marker BundledStyle
---@field table_border BundledStyle
---@field rule BundledStyle
---@field syntax table<string, BundledStyle>
---@field code_indent number

---@class BundledToolGroupContext
---@field calls BundledCall[]?
---@field width number?
---@field preceded_by_prose boolean?

---@class BundledStartupContext
---@field version string?
---@field cwd string?
---@field model string?
---@field provider string?
---@field width number?

---@class BundledMessageContext
---@field role string?

---@class BundledToolItemContext
---@field status string?
---@field name string?
---@field argument string?
---@field summary string?
---@field exit string?
---@field nested boolean?

---@class BundledPickerContext
---@field title string?

---@class BundledFileGroup
---@field path string
---@field add number
---@field rem number

---@class BundledCallGroup
---@field kind string
---@field calls BundledCall[]

---@alias BundledGroupOutput BundledLineObj|BundledBlank

---@param text string?
---@param token string?
---@return BundledLineObj
local function line(text, token)
    return {
        spans = {
            { text = text or "", token = token or "text.primary" },
        },
    }
end

---@param token string
---@param attributes BundledSpanAttributes?
---@return BundledStyle
local function style(token, attributes)
    return { token = token, attributes = attributes or {} }
end

local PAD = 1
---@type BundledSpanAttributes
local DIM = { dim = true }
---@type BundledSpanAttributes
local BOLD = { bold = true }
---@type table<string, string>
local ICONS = {
    shell = "\u{e795}",
    read = "\u{f0219}",
    edit = "\u{f03eb}",
    write = "\u{f0752}",
    codemode = "\u{f031e}",
    skill = "\u{f00ba}",
}
---@type table<string, string>
local TOOL_TOKENS = {
    shell = "tool.shell",
    read = "tool.read",
    edit = "tool.edit",
    write = "tool.write",
    codemode = "tool.codemode",
}
---@type string
local FAIL_ICON = "\u{f0156}"

---@param text string?
---@param token string?
---@param attributes BundledSpanAttributes?
---@param background string?
---@return BundledSpan
local function sp(text, token, attributes, background)
    local item = { text = text or "", token = token or "text.primary" }
    if attributes ~= nil and next(attributes) ~= nil then
        local copy = {}
        for k, v in pairs(attributes) do copy[k] = v end
        item.attributes = copy
    end
    if background ~= nil and background ~= "" then item.background = background end
    return item
end

---@param out BundledSpan[]
---@param items BundledSpan[]
---@return BundledSpan[]
local function append_spans(out, items)
    for i = 1, #items do
        local item = items[i]
        if item ~= nil and item.text ~= nil and item.text ~= "" then out[#out + 1] = item end
    end
    return out
end

---@param item BundledSpan
---@param attributes BundledSpanAttributes?
---@param background string?
---@return BundledSpan
local function copy_span(item, attributes, background)
    local attrs = item.attributes
    if attributes ~= nil then
        attrs = {}
        if item.attributes ~= nil then
            for k, v in pairs(item.attributes) do attrs[k] = v end
        end
        for k, v in pairs(attributes) do attrs[k] = v end
    end
    return sp(item.text, item.token, attrs, background ~= nil and background or item.background)
end

---@param raw any
---@return BundledSpan[]
local function normalize_spans(raw)
    if type(raw) ~= "table" then return {} end
    if raw.spans ~= nil then raw = raw.spans end
    if type(raw) ~= "table" then return {} end
    ---@type BundledSpan[]
    local out = {}
    for i = 1, #raw do
        local item = raw[i]
        if type(item) == "table" then
            local item_raw = item.raw
            local text = item.text ~= nil and item.text or (type(item_raw) == "string" and item_raw or "")
            if text ~= "" then
                local attrs = type(item.attributes) == "table" and item.attributes or nil
                out[#out + 1] = sp(text, item.token or "text.primary", attrs, item.background)
            end
        end
    end
    return out
end

---@param spans BundledSpan[]
---@return number
local function spans_width(spans)
    local total = 0
    for i = 1, #spans do
        local text = spans[i].text or ""
        if text ~= "" then total = total + mote.ui.display_width(text) end
    end
    return total
end

---@param text string
---@param index number
---@return number
local function utf8_step(text, index)
    local byte = string.byte(text, index)
    if byte == nil then return 1 end
    if byte < 0x80 then return 1 end
    if byte >= 0xF0 then return math.min(4, #text - index + 1) end
    if byte >= 0xE0 then return math.min(3, #text - index + 1) end
    if byte >= 0xC0 then return math.min(2, #text - index + 1) end
    return 1
end

---@param text string?
---@param room number
---@return string
local function clip_string(text, room)
    text = text or ""
    if room <= 0 then return "" end
    if mote.ui.display_width(text) <= room then return text end
    if room == 1 then return "…" end
    local limit = room - 1
    local used = 0
    ---@type string[]
    local pieces = {}
    local i = 1
    while i <= #text do
        local step = utf8_step(text, i)
        local ch = string.sub(text, i, i + step - 1)
        local w = mote.ui.display_width(ch)
        if used + w > limit then break end
        pieces[#pieces + 1] = ch
        used = used + w
        i = i + step
    end
    return table.concat(pieces) .. "…"
end

---@param spans BundledSpan[]
---@param room number
---@param ellipsis boolean?
---@return BundledSpan[]
local function clip_spans(spans, room, ellipsis)
    if room <= 0 or #spans == 0 then return {} end
    if spans_width(spans) <= room then return spans end
    local marker = ellipsis ~= false
    local limit = marker and room - 1 or room
    if limit < 0 then limit = 0 end
    ---@type BundledSpan[]
    local out = {}
    local remaining = limit
    for i = 1, #spans do
        if remaining <= 0 then break end
        local item = spans[i]
        local text = item.text or ""
        ---@type string[]
        local pieces = {}
        local used = 0
        local j = 1
        while j <= #text do
            local step = utf8_step(text, j)
            local ch = string.sub(text, j, j + step - 1)
            local w = mote.ui.display_width(ch)
            if used + w > remaining then break end
            pieces[#pieces + 1] = ch
            used = used + w
            j = j + step
        end
        if #pieces > 0 then
            out[#out + 1] = sp(table.concat(pieces), item.token, item.attributes, item.background)
            remaining = remaining - used
        end
    end
    if marker and room >= 1 then
        local last = out[#out]
        local token = last and last.token or "text.muted"
        local attrs = last and last.attributes or nil
        local bg = last and last.background or nil
        out[#out + 1] = sp("…", token, attrs, bg)
    end
    return out
end

---@param out BundledSpan[]
---@param count number
---@param token string?
---@param background string?
---@return BundledSpan[]
local function pad_spans(out, count, token, background)
    if count > 0 then out[#out + 1] = sp(string.rep(" ", count), token or "text.primary", nil, background) end
    return out
end

---@param text any?
---@return string[]
local function split_lines(text)
    if text == nil then return {} end
    text = tostring(text)
    if text == "" then return {} end
    ---@type string[]
    local out = {}
    local start = 1
    local length = #text
    while start <= length do
        local newline = string.find(text, "\n", start, true)
        if newline then
            local row = string.sub(text, start, newline - 1)
            out[#out + 1] = (string.gsub(row, "\r$", ""))
            start = newline + 1
        else
            local row = string.sub(text, start)
            out[#out + 1] = (string.gsub(row, "\r$", ""))
            break
        end
    end
    return out
end

---@param text any?
---@return string
local function trim(text)
    return (string.match(text or "", "^%s*(.-)%s*$"))
end

---@param text string?
---@return string
local function strip_ansi(text)
    text = text or ""
    if text == "" then return text end
    local esc = string.char(27)
    return (string.gsub(text, esc .. "%[[0-9;]*m", ""))
end

---@param text string?
---@return string
local function one_line(text)
    local value = strip_ansi(text or "")
    value = (string.gsub(trim(value), "%s+", " "))
    return value
end

---@param text string?
---@return string
local function trim_end(text)
    return (string.gsub(text or "", "%s+$", ""))
end

---@param input any?
---@return BundledSpan[][]
local function split_span_lines(input)
    ---@type BundledSpan[][]
    local rows = {}
    ---@type BundledSpan[]
    local current = {}
    local input_spans = normalize_spans(input)
    for i = 1, #input_spans do
        local item = input_spans[i]
        local text = (string.gsub(item.text or "", "\r", ""))
        local start = 1
        while true do
            local newline = string.find(text, "\n", start, true)
            local piece = newline and string.sub(text, start, newline - 1) or string.sub(text, start)
            if piece ~= "" then
                current[#current + 1] = sp((string.gsub(piece, "\t", "  ")), item.token, item.attributes, item.background)
            end
            if not newline then break end
            rows[#rows + 1] = current
            current = {}
            start = newline + 1
        end
    end
    if #current > 0 or #rows == 0 then rows[#rows + 1] = current end
    return rows
end

---@param spans BundledSpan[]
---@return string
local function line_plain(spans)
    ---@type string[]
    local pieces = {}
    for i = 1, #spans do pieces[#pieces + 1] = spans[i].text or "" end
    return table.concat(pieces)
end

---@param rows BundledSpan[][]
---@return BundledSpan[][]
local function nonempty_code_rows(rows)
    ---@type BundledSpan[][]
    local out = {}
    for i = 1, #rows do
        if trim(line_plain(rows[i])) ~= "" then out[#out + 1] = rows[i] end
    end
    return out
end

---@param rows BundledSpan[][]
---@param skip_comments boolean?
---@return BundledSpan[]?
local function first_code_row(rows, skip_comments)
    for i = 1, #rows do
        local plain = one_line(line_plain(rows[i]))
        if plain ~= "" and not (skip_comments and string.sub(plain, 1, 2) == "//") then return rows[i] end
    end
    return nil
end

---@param text any?
---@return string
local function error_line(text)
    local fallback = ""
    local rows = split_lines(strip_ansi(text or ""))
    for i = 1, #rows do
        local value = trim(rows[i])
        if value ~= "" then
            fallback = value
            local lower = string.lower(value)
            if string.find(lower, "error", 1, true) or string.find(lower, "fail", 1, true)
                or string.find(value, "✕", 1, true) or string.find(value, "×", 1, true)
                or string.find(lower, "exception", 1, true) or string.find(lower, "denied", 1, true)
                or string.find(lower, "not found", 1, true) then
                return value
            end
        end
    end
    return fallback
end

---@param value any?
---@return string
local function path_text(value)
    local p = one_line(value or "")
    if p == "" then return "" end
    while string.sub(p, 1, 2) == "./" do p = string.sub(p, 3) end
    return p
end

---@param path any?
---@return string dir
---@return string name
local function path_parts(path)
    local p = path_text(path)
    if p == "" then return "", "" end
    if p == "." then return "", "." end
    local dir, name = string.match(p, "^(.*)/([^/]+)$")
    if name == nil then return "", p end
    return dir, name
end

---@param path any?
---@return string[]
local function path_segments(path)
    local p = path_text(path)
    ---@type string[]
    local out = {}
    if p == "" or p == "." then return { "." } end
    for segment in string.gmatch(p, "[^/]+") do out[#out + 1] = segment end
    if #out == 0 then out[1] = "/" end
    return out
end

---@param segments string[]
---@param count number
---@return string
local function tail_of(segments, count)
    local first = math.max(1, #segments - count + 1)
    ---@type string[]
    local out = {}
    for i = first, #segments do out[#out + 1] = segments[i] end
    return table.concat(out, "/")
end

---@param paths string[]
---@return string[]
local function unique_suffixes(paths)
    ---@type string[][]
    local parts = {}
    for i = 1, #paths do parts[i] = path_segments(paths[i]) end
    ---@type string[]
    local out = {}
    for i = 1, #paths do
        local segs = parts[i]
        local n = 1
        while n < #segs do
            local tail = tail_of(segs, n)
            local collision = false
            for j = 1, #paths do
                if j ~= i and tail_of(parts[j], n) == tail then collision = true; break end
            end
            if not collision then break end
            n = n + 1
        end
        out[i] = tail_of(segs, n)
    end
    return out
end

---@param path any?
---@param room number
---@return BundledSpan[]
local function styled_path(path, room)
    if room <= 0 then return {} end
    local p = path_text(path)
    if p == "" then return {} end
    if p == "." then return { sp(".", "text.primary") } end
    local dir, name = path_parts(p)
    ---@param prefix string
    ---@param shown_name string
    ---@return BundledSpan[]
    local function make(prefix, shown_name)
        ---@type BundledSpan[]
        local out = {}
        if prefix ~= "" then out[#out + 1] = sp(prefix, "text.muted") end
        out[#out + 1] = sp(shown_name, "text.primary")
        return out
    end
    local full = make(dir ~= "" and (dir .. "/") or "", name)
    if spans_width(full) <= room then return full end
    local segments = path_segments(dir)
    local chosen = ""
    for i = #segments, 1, -1 do
        chosen = chosen == "" and segments[i] or (segments[i] .. "/" .. chosen)
        local candidate = "…/" .. chosen .. "/" .. name
        if mote.ui.display_width(candidate) <= room then
            local out = make("…/" .. chosen .. "/", name)
            if spans_width(out) <= room then return out end
        end
    end
    local prefix = "…/"
    local prefix_w = mote.ui.display_width(prefix)
    if room > prefix_w then
        return make(prefix, clip_string(name, room - prefix_w))
    end
    return clip_spans(make("", name), room, true)
end

---@param call BundledCall
---@return string?
local function skill_name(call)
    if call.name ~= nil and call.name ~= "" and call.name ~= "read" then return nil end
    if call.kind ~= nil and call.kind ~= "" and call.kind ~= "read" then return nil end
    local path = path_text(call.path or call.argument or "")
    if path == "" or string.sub(path, -1) == "/" then return nil end
    local dir, name = path_parts(path)
    if name ~= "SKILL.md" then return nil end
    local parent = string.match(dir, "([^/]+)$")
    if parent == nil or parent == "" or parent == "." then return nil end
    return one_line(parent)
end

---@param call BundledCall
---@return string
local function kind_key(call)
    if skill_name(call) ~= nil then return "skill" end
    local name = call.name or ""
    local kind = call.kind
    if string.sub(name, 1, 5) == "mcp__" or kind == "mcp" then return "mcp" end
    if kind ~= nil and kind ~= "" and kind ~= "generic" then
        if kind == "shell" then return "shell" end
        return kind
    end
    if name == "shell" or name == "bash" then return "shell" end
    if name == "" then return "generic" end
    return name
end

---@param call BundledCall
---@return string
local function status_of(call)
    local value = call.status
    if type(value) ~= "string" or value == "" then return "unknown" end
    value = string.lower(value)
    if value == "success" or value == "error" or value == "running"
        or value == "interrupted" or value == "unresolved"
        or value == "pending" or value == "skipped" then
        return value
    end
    return "unknown"
end

---@param call BundledCall
---@return boolean
local function is_success(call)
    return status_of(call) == "success"
end

---@param call BundledCall
---@return boolean
local function is_error(call)
    return status_of(call) == "error"
end

---@param call BundledCall
---@return string?
local function status_label(call)
    local state = status_of(call)
    if state == "success" then return nil end
    if state == "error" then return "failed" end
    return state
end

---@param call BundledCall
---@param fallback string
---@return string
local function status_token(call, fallback)
    local state = status_of(call)
    if state == "error" then return "error" end
    if state == "success" then return fallback end
    return "warning"
end

---@param calls BundledCall[]
---@return BundledStatusEntry[]
local function status_breakdown(calls)
    ---@type table<string, number>
    local counts = {}
    ---@type string[]
    local order = {}
    for i = 1, #calls do
        local state = status_of(calls[i])
        if state ~= "success" and state ~= "error" then
            if counts[state] == nil then
                counts[state] = 0
                order[#order + 1] = state
            end
            counts[state] = counts[state] + 1
        end
    end
    ---@type BundledStatusEntry[]
    local out = {}
    for i = 1, #order do
        local state = order[i]
        out[#out + 1] = { label = state, count = counts[state] }
    end
    return out
end

---@param calls BundledCall[]
---@param fallback string
---@return string
local function worst_status_token(calls, fallback)
    local token = fallback
    for i = 1, #calls do
        local state = status_of(calls[i])
        if state == "error" then return "error" end
        if state ~= "success" then token = "warning" end
    end
    return token
end

---@param kind string?
---@return string icon
---@return string token
local function tool_style(kind)
    local icon = ICONS[kind] or "\u{f013}"
    local token = TOOL_TOKENS[kind] or "tool.read"
    return icon, token
end

---@param call BundledCall
---@param kind string?
---@return string
local function tool_label(call, kind)
    if kind == "ask_user_question" then return "ask" end
    if kind == "skill" then return skill_name(call) or "skill" end
    local name = call.name
    if name ~= nil and name ~= "" then return name end
    if kind == "shell" then return "shell" end
    return kind or "tool"
end

---@param spans BundledSpan[]
---@param tag any?
---@return BundledLineObj
local function line_obj(spans, tag)
    local out = { spans = spans, padding = { left = PAD } }
    if tag ~= nil then out.tag = tag end
    return out
end

---@param ms any?
---@return string?
local function format_duration(ms)
    if type(ms) ~= "number" or ms <= 0 then return nil end
    if ms < 1000 then return tostring(math.max(1, math.floor(ms + 0.5))) .. "ms" end
    if ms < 60000 then return string.format("%.1fs", ms / 1000) end
    local total = math.floor(ms / 1000 + 0.5)
    local mins = math.floor(total / 60)
    local secs = total % 60
    return string.format("%dm%02ds", mins, secs)
end

---@param call BundledCall
---@return number?
local function elapsed_of(call)
    local ms = call.elapsed_ms
    if type(ms) == "number" then return ms end
    return nil
end

---@param text any?
---@return number
local function line_count(text)
    local rows = split_lines(text or "")
    local count = 0
    for i = 1, #rows do
        if trim(rows[i]) ~= "" then count = count + 1 end
    end
    return count
end

---@param count number
---@return string
local function line_label(count)
    return tostring(count) .. (count == 1 and " line" or " lines")
end

---@param call BundledCall
---@param count_output boolean
---@param success_only boolean
---@return BundledSpan?
---@return number
local function build_right(call, count_output, success_only)
    local text = ""
    if count_output and (not success_only or is_success(call)) and call.output ~= nil and call.output ~= "" then
        local count = line_count(call.output)
        if count > 0 then text = line_label(count) end
    end
    local ms = elapsed_of(call)
    local duration = format_duration(ms)
    if duration ~= nil then
        text = text == "" and duration or (text .. " · " .. duration)
    end
    if text == "" then return nil, 0 end
    return sp(text, "text.muted", DIM), mote.ui.display_width(text)
end

---@param left BundledSpan[]
---@param right BundledSpan?
---@param right_width number
---@param width number
---@param min_left number
---@return BundledSpan[]
local function with_right(left, right, right_width, width, min_left)
    if right ~= nil and width - right_width - 2 >= min_left then
        local room = math.max(0, width - right_width - 2)
        ---@type BundledSpan[]
        local out = {}
        append_spans(out, clip_spans(left, room, true))
        pad_spans(out, math.max(0, room - spans_width(out)), "text.primary")
        out[#out + 1] = sp("  ", "text.muted")
        out[#out + 1] = right
        return clip_spans(out, width, true)
    end
    return clip_spans(left, width, true)
end

---@param lead BundledSpan
---@param title BundledSpan
---@param inline_spans BundledSpan[]?
---@param stats BundledSpan[]?
---@param right BundledSpan?
---@param right_width number
---@param inner_width number
---@param min_left number
---@param path_spans_room BundledSpan[]?
---@return BundledSpan[]
local function header_line(lead, title, inline_spans, stats, right, right_width, inner_width, min_left, path_spans_room)
    local stats_width = stats ~= nil and spans_width(stats) or 0
    local prefix_width = spans_width({ lead }) + 1 + spans_width({ title })
    local left_room = inner_width
    local fixed_width = prefix_width + stats_width
    if right ~= nil and inner_width - right_width - 2 >= math.max(min_left, fixed_width) then
        left_room = math.max(0, inner_width - right_width - 2)
    else
        right = nil
    end
    ---@type BundledSpan[]
    local prefix = {}
    prefix[#prefix + 1] = lead
    prefix[#prefix + 1] = sp(" ", "text.primary")
    prefix[#prefix + 1] = title
    local remaining = math.max(0, left_room - prefix_width - stats_width)
    ---@type BundledSpan[]
    local content = {}
    if path_spans_room and #path_spans_room > 0 then
        if remaining > 2 then content[#content + 1] = sp("  ", "text.primary") end
        append_spans(content, clip_spans(path_spans_room, math.max(0, remaining - 2), true))
    elseif inline_spans ~= nil and #inline_spans > 0 and remaining > 2 then
        content[#content + 1] = sp("  ", "text.primary")
        append_spans(content, clip_spans(inline_spans, remaining - 2, true))
    end
    append_spans(content, stats or {})
    ---@type BundledSpan[]
    local left = {}
    append_spans(left, prefix)
    append_spans(left, content)
    return with_right(left, right, right_width, inner_width, min_left)
end

---@param details BundledSpan[][]
---@param room number
---@param separator_text string?
---@return BundledSpan[]?
local function fit_details(details, room, separator_text)
    if room <= 0 or #details == 0 then return nil end
    local sep_text = separator_text or ", "
    local sep_w = mote.ui.display_width(sep_text)
    local prefix_w = 0
    local best = 0
    local marker = nil
    for shown = 0, #details do
        if shown > 0 then
            prefix_w = prefix_w + spans_width(details[shown]) + (shown > 1 and sep_w or 0)
        end
        if prefix_w > room then break end
        local omitted = #details - shown
        local marker_text = omitted > 0 and ("+" .. omitted) or nil
        local marker_w = marker_text and mote.ui.display_width(marker_text) or 0
        local needed = prefix_w
        if omitted > 0 then needed = needed + marker_w + (shown > 0 and sep_w or 0) end
        if needed <= room then
            best = shown
            marker = marker_text
        end
    end
    if best == 0 and marker == nil then return nil end
    ---@type BundledSpan[]
    local out = {}
    for i = 1, best do
        if i > 1 then out[#out + 1] = sp(sep_text, "text.muted") end
        append_spans(out, details[i])
    end
    if marker ~= nil then
        if best > 0 then out[#out + 1] = sp(sep_text, "text.muted") end
        out[#out + 1] = sp(marker, "text.muted", DIM)
    end
    return out
end

---@param kind string
---@param calls BundledCall[]
---@return BundledSpan[][]
local function grouped_details(kind, calls)
    if kind == "edit" or kind == "write" then
        ---@type table<string, BundledFileGroup>
        local files = {}
        ---@type BundledFileGroup[]
        local order = {}
        for i = 1, #calls do
            local call = calls[i]
            if is_success(call) then
                local path = path_text(call.path or call.argument or "?")
                local entry = files[path]
                if entry == nil then
                    entry = { path = path, add = 0, rem = 0 }
                    files[path] = entry
                    order[#order + 1] = entry
                end
                entry.add = entry.add + (tonumber(call.added) or 0)
                entry.rem = entry.rem + (tonumber(call.removed) or 0)
            end
        end
        ---@type string[]
        local paths = {}
        for i = 1, #order do paths[i] = order[i].path end
        local suffixes = unique_suffixes(paths)
        ---@type BundledSpan[][]
        local out = {}
        for i = 1, #order do
            local entry = order[i]
            local row = { sp(suffixes[i] or entry.path, "text.secondary") }
            row[#row + 1] = sp(" +" .. entry.add, "success")
            if entry.rem > 0 then row[#row + 1] = sp(" -" .. entry.rem, "error") end
            out[#out + 1] = row
        end
        return out
    end
    if kind == "read" or kind == "ls" then
        ---@type string[]
        local paths = {}
        ---@type table<string, boolean>
        local seen = {}
        for i = 1, #calls do
            local call = calls[i]
            local raw = call.path or call.argument or (kind == "ls" and "." or "")
            local p = path_text(raw)
            if p == "" and kind == "ls" then p = "." end
            if p ~= "" and not seen[p] then
                seen[p] = true
                paths[#paths + 1] = p
            end
        end
        local suffixes = unique_suffixes(paths)
        ---@type BundledSpan[][]
        local out = {}
        for i = 1, #paths do
            local label = suffixes[i] ~= "" and suffixes[i] or "/"
            out[#out + 1] = { sp(label, "text.secondary") }
        end
        return out
    end
    ---@type BundledSpan[][]
    local out = {}
    ---@type table<string, boolean>
    local seen = {}
    for i = 1, #calls do
        local call = calls[i]
        local row = nil
        if kind == "shell" then
            local raw = normalize_spans(call.command_spans)
            if #raw == 0 and call.command ~= nil and call.command ~= "" then raw = { sp(one_line(call.command), "text.secondary") } end
            local rows = split_span_lines(raw)
            row = rows[1]
        elseif kind == "codemode" then
            local raw = normalize_spans(call.code_spans)
            if #raw == 0 and call.code ~= nil and call.code ~= "" then raw = { sp(call.code, "text.secondary") } end
            local rows = nonempty_code_rows(split_span_lines(raw))
            row = first_code_row(rows, true)
        end
        if row == nil then
            local summary = one_line(call.summary or call.argument or "")
            if summary ~= "" then row = { sp(summary, "text.secondary") } end
        end
        if row ~= nil and #row > 0 then
            local key = line_plain(row)
            if not seen[key] then
                seen[key] = true
                out[#out + 1] = row
            end
        end
    end
    return out
end

---@param calls BundledCall[]
---@param field string
---@return number
local function nested_total(calls, field)
    local total = 0
    for i = 1, #calls do
        local value = tonumber(calls[i][field])
        if value ~= nil and value > 0 then total = total + value end
    end
    return total
end

---@param calls BundledCall[]
---@return number total
---@return boolean has
local function elapsed_total(calls)
    local total = 0
    local has = false
    for i = 1, #calls do
        local ms = elapsed_of(calls[i])
        if ms ~= nil then
            has = true
            total = total + ms
        end
    end
    return total, has
end

---@param call BundledCall
---@param fail boolean?
---@return BundledSpan[][]
local function output_entries(call, fail)
    local text = trim_end(strip_ansi(call.output or ""))
    if trim(text) == "" then return {} end
    local rows = split_lines(text)
    local hidden = math.max(0, #rows - 5)
    ---@type BundledSpan[][]
    local entries = {}
    if hidden > 0 then entries[#entries + 1] = { sp("… " .. hidden .. " earlier lines", "text.muted", DIM) } end
    for i = hidden + 1, #rows do
        entries[#entries + 1] = { sp((string.gsub(rows[i], "\t", "  ")), fail and "error" or "text.muted") }
    end
    return entries
end

---@param calls BundledCall[]
---@param width number
---@return BundledLineObj[]
local function error_rail_lines(calls, width)
    ---@type BundledLineObj[]
    local lines = {}
    for i = 1, #calls do
        local call = calls[i]
        if is_error(call) then
            local why = error_line(call.output or "")
            if why ~= "" then
                local spans = { sp("╰ ", "text.muted"), sp(clip_string(why, math.max(0, width - 2)), "error") }
                lines[#lines + 1] = line_obj(clip_spans(spans, width, true))
            end
        end
    end
    return lines
end

---@param calls BundledCall[]
---@param width number
---@return BundledLineObj[]
local function grouped_summary(calls, width)
    ---@type BundledCallGroup[]
    local groups = {}
    ---@type table<string, BundledCallGroup>
    local by_kind = {}
    for i = 1, #calls do
        local key = kind_key(calls[i])
        local group = by_kind[key]
        if group == nil then
            group = { kind = key, calls = {} }
            by_kind[key] = group
            groups[#groups + 1] = group
        end
        group.calls[#group.calls + 1] = calls[i]
    end
    ---@type BundledLineObj[]
    local lines = {}
    for index = 1, #groups do
        local group = groups[index]
        local kind = group.kind
        local group_calls = group.calls
        local first = group_calls[1]
        local icon, style_token = tool_style(kind)
        local icon_token = worst_status_token(group_calls, style_token)
        local title = { sp(icon, icon_token), sp(" " .. tool_label(first, kind), "text.muted") }
        local nested = nested_total(group_calls, "children_count")
        local inline_nested = nil
        if nested > 0 then
            inline_nested = sp(" → " .. nested .. (nested == 1 and " child" or " children"), "text.muted", DIM)
        end
        local tally = sp(" " .. #group_calls, "text.muted", DIM)
        local failures = 0
        for i = 1, #group_calls do
            if is_error(group_calls[i]) then failures = failures + 1 end
        end
        local nested_failures = nested_total(group_calls, "children_failed")
        ---@type BundledSpan[]
        local failure = {}
        if failures > 0 then
            failure[#failure + 1] = sp(" · ", "text.muted")
            failure[#failure + 1] = sp(failures .. " failed", "error")
        end
        if nested_failures > 0 then
            failure[#failure + 1] = sp(" · ", "text.muted")
            failure[#failure + 1] = sp(nested_failures .. " nested failed", "error")
        end
        local states = status_breakdown(group_calls)
        for i = 1, #states do
            failure[#failure + 1] = sp(" · ", "text.muted")
            failure[#failure + 1] = sp(states[i].count .. " " .. states[i].label, "warning")
        end
        local lead = index == 1 and sp("▸ ", "accent") or sp("  ", "text.primary")
        local fixed = spans_width({ lead, tally }) + spans_width(failure)
        local stack_nested = nested > 0 and fixed + spans_width(title) + spans_width({ inline_nested }) > width
        ---@type BundledSpan[]
        local row_title = {}
        append_spans(row_title, title)
        if not stack_nested and inline_nested ~= nil then row_title[#row_title + 1] = inline_nested end
        local total_ms, has_ms = elapsed_total(group_calls)
        local duration = has_ms and format_duration(total_ms) or nil
        ---@type BundledSpan[]?
        local time_spans = nil
        local time_width = 0
        if duration ~= nil then
            time_spans = { sp(duration, "text.muted", DIM) }
            time_width = mote.ui.display_width(duration)
        end
        local show_time = time_spans ~= nil and fixed + spans_width(row_title) + 3 + time_width <= width
        local body_width = show_time and math.max(0, width - time_width - 2) or width
        ---@type BundledSpan[]
        local head = { lead }
        append_spans(head, clip_spans(row_title, math.max(0, body_width - fixed), true))
        append_spans(head, { tally })
        append_spans(head, failure)
        local body = head
        if not stack_nested then
            local details = grouped_details(kind, group_calls)
            if #details > 0 then
                local fitted = fit_details(details, body_width - spans_width(head) - 3, ", ")
                if fitted ~= nil then
                    ---@type BundledSpan[]
                    local combined = {}
                    append_spans(combined, head)
                    combined[#combined + 1] = sp(" · ", "text.muted")
                    append_spans(combined, fitted)
                    body = combined
                end
            end
        end
        body = clip_spans(body, body_width, true)
        if show_time and time_spans ~= nil then
            local target = math.max(0, width - time_width)
            if spans_width(body) < target then pad_spans(body, target - spans_width(body), "text.primary") end
            append_spans(body, time_spans)
            body = clip_spans(body, width, true)
        end
        lines[#lines + 1] = line_obj(body)
        if stack_nested then
            local branch = "    └─ "
            local label = nested .. (nested == 1 and " child" or " children")
            local spans = { sp(branch, "text.muted"), sp(clip_string(label, math.max(0, width - mote.ui.display_width(branch))), "text.muted") }
            lines[#lines + 1] = line_obj(clip_spans(spans, width, true))
        end
    end
    local rails = error_rail_lines(calls, width)
    for i = 1, #rails do lines[#lines + 1] = rails[i] end
    return lines
end

---@param calls BundledCall[]
---@param width number
---@return BundledLineObj[]
local function compact_summary(calls, width)
    ---@type BundledCallGroup[]
    local groups = {}
    ---@type table<string, BundledCallGroup>
    local by_kind = {}
    for i = 1, #calls do
        local key = kind_key(calls[i])
        local group = by_kind[key]
        if group == nil then
            group = { kind = key, calls = {} }
            by_kind[key] = group
            groups[#groups + 1] = group
        end
        group.calls[#group.calls + 1] = calls[i]
    end
    ---@type BundledSpan[][]
    local parts = {}
    for i = 1, #groups do
        local group = groups[i]
        local icon, style_token = tool_style(group.kind)
        local icon_token = worst_status_token(group.calls, style_token)
        local chip = { sp(icon, icon_token), sp(" " .. tool_label(group.calls[1], group.kind), "text.muted") }
        if #group.calls > 1 then chip[#chip + 1] = sp(" " .. #group.calls, "text.muted", DIM) end
        local nested = nested_total(group.calls, "children_count")
        if nested > 0 then
            chip[#chip + 1] = sp(" → " .. nested .. (nested == 1 and " child" or " children"), "text.muted", DIM)
        end
        if group.kind == "read" then
            local paths = {}
            local seen = {}
            for j = 1, #group.calls do
                local item = group.calls[j]
                local _, name = path_parts(item.path or item.argument or "")
                if name ~= "" and name ~= "." and not seen[name] then
                    seen[name] = true
                    paths[#paths + 1] = name
                end
            end
            if #paths > 0 then
                chip[#chip + 1] = sp(" · " .. table.concat(paths, ", "), "text.secondary")
            end
        end
        parts[#parts + 1] = chip
    end
    local failures = 0
    for i = 1, #calls do
        if is_error(calls[i]) then failures = failures + 1 end
    end
    if failures > 0 then parts[#parts + 1] = { sp(FAIL_ICON .. " " .. failures .. " failed", "error") } end
    local nested_failures = nested_total(calls, "children_failed")
    if nested_failures > 0 then parts[#parts + 1] = { sp(FAIL_ICON .. " " .. nested_failures .. " nested failed", "error") } end
    local states = status_breakdown(calls)
    for i = 1, #states do
        parts[#parts + 1] = { sp(states[i].count .. " " .. states[i].label, "warning") }
    end
    local total_ms, has_ms = elapsed_total(calls)
    local duration = has_ms and format_duration(total_ms) or nil
    ---@param include_time boolean?
    ---@return BundledSpan[]
    local function combine(include_time)
        ---@type BundledSpan[]
        local out = { sp("▸ ", "accent") }
        for i = 1, #parts do
            if i > 1 then out[#out + 1] = sp(" · ", "text.muted") end
            append_spans(out, parts[i])
        end
        if include_time then
            out[#out + 1] = sp(" · ", "text.muted")
            out[#out + 1] = sp(duration, "text.muted", DIM)
        end
        return out
    end
    local spans = combine(false)
    if duration ~= nil then
        local with_time = combine(true)
        if spans_width(with_time) <= width then spans = with_time end
    end
    if spans_width(spans) > width then return grouped_summary(calls, width) end
    local lines = { line_obj(clip_spans(spans, width, true)) }
    local rails = error_rail_lines(calls, width)
    for i = 1, #rails do lines[#lines + 1] = rails[i] end
    return lines
end

---@param call BundledCall
---@param width number
---@return BundledLineObj[]
local function build_file_block(call, width)
    local kind = kind_key(call)
    local icon, style_token = tool_style(kind)
    local label = tool_label(call, kind)
    local state = status_of(call)
    local success = state == "success"
    local fail = state == "error"
    local state_token = status_token(call, style_token)
    local lead = sp(icon, state_token)
    local title = sp(label, fail and "tool.error" or (success and style_token or "warning"), BOLD)
    local path = path_text(call.path or call.argument or "")
    local added = tonumber(call.added) or 0
    local removed = tonumber(call.removed) or 0
    ---@type BundledSpan[]
    local stats = {}
    if success then
        stats[#stats + 1] = sp("  +" .. added, "success")
        if removed > 0 then stats[#stats + 1] = sp(" -" .. removed, "error") end
    end
    local right, right_width = build_right(call, false, true)
    local left_room = width
    if right ~= nil and width - right_width - 2 >= 10 then left_room = width - right_width - 2 end
    local prefix_width = spans_width({ lead }) + 1 + spans_width({ title })
    local path_room = math.max(0, left_room - prefix_width - spans_width(stats) - 2)
    local header = header_line(lead, title, nil, stats, right, right_width, width, 10, styled_path(path, path_room))
    ---@type BundledLineObj[]
    local lines = { line_obj(header) }
    if not success then
        local why = fail and error_line(call.output or "") or ""
        if why == "" then why = status_label(call) or "failed" end
        local token = fail and "error" or "warning"
        local spans = { sp("╰ ", "text.muted"), sp(clip_string(why, math.max(0, width - 2)), token) }
        lines[#lines + 1] = line_obj(clip_spans(spans, width, true))
        return lines
    end
    ---@type BundledDiffRow[]
    local rows = type(call.diff) == "table" and call.diff or {}
    if #rows == 0 and kind == "write" and type(call.code) == "string" and call.code ~= "" then
        local code_rows = split_lines(call.code)
        for i = 1, #code_rows do
            rows[#rows + 1] = { number = i, sign = "+", spans = { { text = code_rows[i], token = "text.primary" } } }
        end
    end
    if #rows == 0 then return lines end
    local shown_count = math.min(#rows, 8)
    local more = math.max(0, tonumber(call.more) or 0) + (#rows - shown_count)
    local num_width = 1
    for i = 1, shown_count do
        local number = tostring(math.floor(tonumber(rows[i].number) or rows[i].number or 1))
        if #number > num_width then num_width = #number end
    end
    for i = 1, shown_count do
        local row = rows[i]
        local sign = row.sign
        if sign ~= "+" and sign ~= "-" and sign ~= " " then sign = " " end
        local number = tostring(math.floor(tonumber(row.number) or row.number or 1))
        local pad_num = string.rep(" ", math.max(0, num_width - #number)) .. number
        ---@type BundledSpan[]
        local row_spans = normalize_spans(row.spans)
        if #row_spans == 0 then
            local text = row.text or row.code or ""
            if text ~= "" then row_spans = { sp(text, "text.primary") } end
        end
        local last = i == shown_count and more == 0
        local gutter = sp(last and "╰ " or "│ ", "text.muted")
        if sign == " " then
            local spans = { gutter, sp(pad_num, "text.muted", DIM), sp("   ", "text.muted") }
            for j = 1, #row_spans do
                local item = copy_span(row_spans[j], nil, nil)
                item.text = (string.gsub(item.text or "", "\t", "  "))
                if item.text ~= "" then spans[#spans + 1] = item end
            end
            lines[#lines + 1] = line_obj(clip_spans(spans, width, true))
        else
            local plus = sign == "+"
            local bg = plus and "diff.addedBackground" or "diff.removedBackground"
            local emph = plus and "diff.addedEmphasis" or "diff.removedEmphasis"
            local fg = plus and "diff.added" or "diff.removed"
            ---@type BundledSpan[]
            local raw = {
                gutter,
                sp(pad_num, fg, BOLD, bg),
                sp(" ", fg, nil, bg),
                sp(sign, fg, BOLD, bg),
                sp(" ", fg, nil, bg),
            }
            for j = 1, #row_spans do
                local item = row_spans[j]
                local copied = copy_span(item, nil, item.changed and emph or bg)
                copied.text = (string.gsub(copied.text or "", "\t", "  "))
                if copied.text ~= "" then raw[#raw + 1] = copied end
            end
            local clipped = clip_spans(raw, width, true)
            lines[#lines + 1] = line_obj(clipped)
        end
    end
    if more > 0 then
        local spans = { sp("╰ ", "text.muted"), sp("… +" .. more .. " more lines", "text.muted", DIM) }
        lines[#lines + 1] = line_obj(clip_spans(spans, width, true))
    end
    return lines
end

---@param call BundledCall
---@param width number
---@param codemode boolean?
---@return BundledLineObj[]
local function build_shell_block(call, width, codemode)
    local kind = codemode and "codemode" or "shell"
    local icon, style_token = tool_style(kind)
    local label = tool_label(call, kind)
    local state = status_of(call)
    local success = state == "success"
    local fail = state == "error"
    local state_token = status_token(call, style_token)
    local lead = sp(icon, state_token)
    local title = sp(label, fail and "tool.error" or (success and style_token or "warning"), BOLD)
    local right, right_width = build_right(call, true, true)
    ---@type BundledSpan[]
    local stats = {}
    if fail and call.exit ~= nil and call.exit ~= "" then
        stats[#stats + 1] = sp("  · " .. one_line(call.exit), "error")
    elseif not success then
        stats[#stats + 1] = sp(" · " .. (status_label(call) or "unknown"), "warning")
    end
    local nested = nested_total({ call }, "children_count")
    if nested > 0 then
        stats[#stats + 1] = sp(" → " .. nested .. (nested == 1 and " child" or " children"), "text.muted", DIM)
    end
    local nested_failed = nested_total({ call }, "children_failed")
    if nested_failed > 0 then
        stats[#stats + 1] = sp(" · " .. FAIL_ICON .. " " .. nested_failed .. " failed", "error")
    end
    ---@type BundledSpan[]?
    local inline = nil
    ---@type BundledSpan[][]
    local entries = {}
    local open_entries = 0
    if codemode then
        local raw = normalize_spans(call.code_spans)
        if #raw == 0 and type(call.code) == "string" and call.code ~= "" then raw = { sp(call.code, "text.primary") } end
        local rows = nonempty_code_rows(split_span_lines(raw))
        local shown = math.min(#rows, 5)
        for i = 1, shown do entries[#entries + 1] = clip_spans(rows[i], math.max(0, width - 2), true) end
        if #rows > shown then entries[#entries + 1] = { sp("… +" .. (#rows - shown) .. " more lines", "text.muted", DIM) } end
    else
        local raw = normalize_spans(call.command_spans)
        if #raw == 0 and call.command ~= nil and call.command ~= "" then raw = { sp(call.command, "text.secondary") } end
        if #raw == 0 and call.summary ~= nil and call.summary ~= "" then raw = { sp(one_line(call.summary), "text.secondary") } end
        local rows = split_span_lines(raw)
        inline = rows[1]
        if inline ~= nil and trim(line_plain(inline)) == "" then inline = nil end
        local last_shown = math.min(#rows, 2)
        for i = 2, last_shown do
            local row = rows[i]
            if i == last_shown and #rows > last_shown then
                ---@type BundledSpan[]
                local marked = {}
                append_spans(marked, row)
                marked[#marked + 1] = sp(" …", "text.muted", DIM)
                row = marked
            end
            entries[#entries + 1] = clip_spans(row, math.max(0, width - 2), true)
        end
        open_entries = #entries
    end
    local header = header_line(lead, title, inline, #stats > 0 and stats or nil, right, right_width, width, 10, nil)
    ---@type BundledLineObj[]
    local lines = { line_obj(header) }
    local outputs = output_entries(call, fail)
    for i = 1, #outputs do entries[#entries + 1] = outputs[i] end
    for i = 1, #entries do
        local closed = i == #entries and i > open_entries
        ---@type BundledSpan[]
        local spans = { sp(closed and "╰ " or "│ ", "text.muted") }
        append_spans(spans, clip_spans(entries[i], math.max(0, width - 2), true))
        lines[#lines + 1] = line_obj(clip_spans(spans, width, true))
    end
    return lines
end

---@param ctx BundledToolGroupContext
---@return BundledGroupOutput[]
local function tool_group_lines(ctx)
    ---@type BundledCall[]
    local all_calls = type(ctx.calls) == "table" and ctx.calls or {}
    ---@type BundledCall[]
    local calls = {}
    for i = 1, #all_calls do
        local call = all_calls[i]
        if not (kind_key(call) == "todo" and is_success(call)) then calls[#calls + 1] = call end
    end
    if #calls == 0 then return {} end
    local width = math.max(2, math.floor(tonumber(ctx.width) or 80))
    local inner = math.max(1, width - PAD)
    ---@type table<string, number>
    local kind_counts = {}
    for i = 1, #calls do
        local key = kind_key(calls[i])
        kind_counts[key] = (kind_counts[key] or 0) + 1
    end
    ---@type BundledLineObj[][]
    local units = {}
    ---@type BundledCall[]
    local run = {}
    local function flush()
        if #run > 0 then
            units[#units + 1] = compact_summary(run, inner)
            run = {}
        end
    end
    for i = 1, #calls do
        local call = calls[i]
        local key = kind_key(call)
        if key == "edit" or key == "write" then
            flush()
            units[#units + 1] = build_file_block(call, inner)
        elseif (key == "shell" or key == "codemode") and kind_counts[key] == 1 then
            flush()
            units[#units + 1] = build_shell_block(call, inner, key == "codemode")
        else
            run[#run + 1] = call
        end
    end
    flush()
    ---@type BundledGroupOutput[]
    local out = {}
    if ctx.preceded_by_prose == true then out[#out + 1] = { type = "blank" } end
    for i = 1, #units do
        for j = 1, #units[i] do out[#out + 1] = units[i][j] end
    end
    return out
end

---@param ctx BundledStartupContext
---@return BundledLineObj[]
local function startup_lines(ctx)
    local width = math.max(1, math.floor(tonumber(ctx.width) or 80))
    ---@param value any?
    ---@return string
    local function fact(value)
        if type(value) ~= "string" then return "" end
        local text = (string.gsub(value, "[%z\1-\31\127]", " "))
        return one_line(text)
    end
    ---@param spans BundledSpan[]
    ---@return BundledLineObj
    local function clipped(spans)
        return { spans = clip_spans(append_spans({}, spans), width) }
    end

    ---@type BundledLineObj[]
    local out = {}
    ---@type BundledSpan[]
    local heading = { sp("Mote", "accent", BOLD) }
    local version = fact(ctx.version)
    if version ~= "" then heading[#heading + 1] = sp(" " .. version, "text.muted", DIM) end
    out[#out + 1] = clipped(heading)

    local cwd = fact(ctx.cwd)
    if cwd ~= "" then
        out[#out + 1] = clipped({
            sp("cwd ", "text.muted", DIM),
            sp(cwd, "text.secondary"),
        })
    else
        out[#out + 1] = clipped({
            sp("cwd ", "text.muted", DIM),
            sp("unknown", "text.secondary", DIM),
        })
    end

    local model = fact(ctx.model)
    local provider = fact(ctx.provider)
    out[#out + 1] = clipped({
        sp("model ", "text.muted", DIM),
        sp(model ~= "" and model or "not configured", model ~= "" and "text.primary" or "text.muted"),
        sp(" · connection ", "text.muted", DIM),
        sp(provider ~= "" and provider or "unknown", provider ~= "" and "text.secondary" or "text.muted"),
    })

    if mote.ui.display_width("/model choose model   /help commands") <= width then
        out[#out + 1] = clipped({
            sp("/model", "accent"),
            sp(" choose model   ", "text.muted"),
            sp("/help", "accent"),
            sp(" commands", "text.muted"),
        })
    else
        out[#out + 1] = clipped({
            sp("/model", "accent"),
            sp(" choose model", "text.muted"),
        })
        out[#out + 1] = clipped({
            sp("/help", "accent"),
            sp(" commands", "text.muted"),
        })
    end
    return out
end

return {
    setup = function()
        mote.ui.startup(
            ---@param ctx BundledStartupContext?
            ---@return BundledLineObj[]
            function(ctx)
                return startup_lines(ctx or {})
            end
        )
        mote.ui.composer(
            ---@param _ctx table?
            ---@return BundledComposerConfig
            function(_ctx)
            return {
                prompt = "",
                placeholder = "Write a message…",
                cursor = "▏",
                cursor_blink = true,
                border = false,
                max_rows = 6,
                menu_rows = 5,
                gap_above = 1,
                background = "message.userBackground",
                padding = { top = 1, right = 1, bottom = 1, left = 1 },
            }
            end
        )
        mote.ui.messages(
            ---@param ctx BundledMessageContext
            ---@return BundledMessageView|BundledMessageView[]
            function(ctx)
            -- Display-only role prefix lines; Rust renders the message body.
            if ctx.role == "assistant" then
                return {
                    { type = "blank" },
                    { spans = { { text = " ", token = "message.assistant" } } },
                }
            end
            return {
                spans = {
                    { text = "", token = "message.user" },
                },
                background = "message.userBackground",
                padding = { top = 1, right = 1, bottom = 1, left = 1 },
            }
            end
        )
        mote.ui.tools(
            ---@param ctx BundledToolItemContext
            ---@return BundledToolItemView[]
            function(ctx)
            local glyphs = {
                running = "▸",
                success = "▸",
                error = "✗",
                interrupted = "⊘",
                unresolved = "?",
            }
            ---@type table<string, string>
            local tokens = {
                running = "text.muted",
                success = "text.muted",
                error = "tool.error",
                interrupted = "text.muted",
                unresolved = "text.muted",
            }
            local status = ctx.status or ""
            local glyph = glyphs[status] or "▸"
            local glyph_token = tokens[status] or "text.muted"
            ---@type BundledSpan[]
            local spans = {
                { text = glyph .. " ", token = glyph_token },
                { text = ctx.name or "", token = "tool.name" },
            }
            local argument = ctx.argument or ""
            if argument ~= "" then
                spans[#spans + 1] = { text = " ", token = "text.muted" }
                spans[#spans + 1] = { text = argument, token = "tool.argument" }
            end
            local summary = ctx.summary or ""
            if ctx.name == "shell" then
                summary = ctx.exit or ""
            end
            if summary ~= "" then
                spans[#spans + 1] = { text = " · ", token = "text.muted" }
                spans[#spans + 1] = { text = summary, token = "text.muted" }
            end
            if ctx.nested then
                spans[#spans + 1] = { text = " ⋯", token = "text.muted" }
            end
            -- One grouping separator before the compact header; no box or
            -- bottom padding, and nested child rows stay directly attached.
            return {
                { type = "blank" },
                { spans = spans, padding = { left = 1 } },
            }
            end
        )
        mote.ui.tool_group(
            ---@param ctx BundledToolGroupContext?
            ---@return BundledGroupOutput[]
            function(ctx)
                return tool_group_lines(ctx or {})
            end
        )
        mote.ui.status(
            ---@param _ctx table?
            ---@return BundledStatusConfig
            function(_ctx)
            -- Visible fields and their order belong to the preset; Rust formats
            -- available session facts and aligns/clips them below the composer.
            return {
                layout = "split",
                separator = " · ",
                left = {
                    { field = "cwd", token = "text.secondary" },
                    { field = "branch", token = "accent", label = "on " },
                },
                right = {
                    { field = "provider", token = "text.muted" },
                    { field = "model", token = "text.secondary" },
                    { field = "context", token = "text.muted" },
                    { field = "elapsed", token = "accent" },
                    { field = "queued", token = "warning" },
                },
            }
            end
        )
        mote.ui.picker(
            ---@param ctx BundledPickerContext
            ---@return BundledPickerConfig
            function(ctx)
            return {
                title = ctx.title or "Select model",
                query_prefix = "models> ",
                query_cursor = "▌",
                hint = "Enter/Ctrl+S save default · Ctrl+P cycle · Esc close",
                markers = {
                    selected = "▌",
                    unselected = " ",
                    current = "●",
                    default = "★",
                    unavailable = "⊘",
                },
            }
            end
        )
        mote.ui.markdown(
            ---@param _ctx table?
            ---@return BundledMarkdownConfig
            function(_ctx)
            return {
                body = style("message.assistant"),
                heading = style("markdown.heading", { bold = true }),
                strong = { bold = true },
                emphasis = { italic = true },
                strikethrough = { dim = true },
                inline_code = style("markdown.inlineCode"),
                code_block = style("markdown.code"),
                link = style("markdown.link", { underline = true }),
                link_destination = style("text.muted"),
                heading_marker = "#",
                quote_marker = ">",
                list_bullet = "•",
                block_quote = style("text.secondary"),
                list_marker = style("text.muted"),
                table_border = style("text.muted"),
                rule = style("text.muted"),
                syntax = {
                    keyword = style("syntax.keyword"),
                    string = style("syntax.string"),
                    comment = style("syntax.comment"),
                    ["function"] = style("syntax.function"),
                    type = style("syntax.type"),
                },
                code_indent = 2,
            }
            end
        )
    end,
}
