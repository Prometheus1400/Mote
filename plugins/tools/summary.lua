-- Routine calls share one row. Edits, and a command by itself, get a preview.
local make_rows = require('./summary/rows.lua')
local make_previews = require('./summary/previews.lua')

return function(mote, kit, options)
    local PAD = 1
    ---@type MoteTextAttributes
    local DIM = { dim = true }
    ---@type MoteTextAttributes
    local BOLD = { bold = true }
    ---@param text string?
    ---@param token string?
    ---@param attributes MoteTextAttributes?
    ---@param background string?
    ---@return MoteStyledSpan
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

    ---@param out MoteStyledSpan[]
    ---@param items MoteStyledSpan[]
    ---@return MoteStyledSpan[]
    local function append_spans(out, items)
        for i = 1, #items do
            local item = items[i]
            if item ~= nil and item.text ~= nil and item.text ~= "" then out[#out + 1] = item end
        end
        return out
    end

    local MAX_WIDTH = 65535

    ---@param value any?
    ---@param default number
    ---@return number
    local function bounded_width(value, default)
        local n = tonumber(value)
        if n == nil or n ~= n then n = default end
        if n <= 0 then return 0 end
        if n >= MAX_WIDTH then return MAX_WIDTH end
        return math.floor(n)
    end

    ---@param spans MoteStyledSpan[]?
    ---@return number
    local function spans_width(spans)
        return mote.ui.spans_width(spans or {})
    end

    ---@param text string?
    ---@param room number?
    ---@return string
    local function clip_string(text, room)
        return mote.ui.truncate_text(text or "", bounded_width(room, 0), true)
    end

    ---@param spans MoteStyledSpan[]
    ---@param room number?
    ---@param ellipsis boolean?
    ---@return MoteStyledSpan[]
    local function clip_spans(spans, room, ellipsis)
        return mote.ui.truncate_spans(spans or {}, bounded_width(room, 0), ellipsis ~= false)
    end

    ---@param text string?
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
        return mote.ui.strip_ansi(text or "")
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

    ---@param call MoteToolGroupCall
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

    ---@param call MoteToolGroupCall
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

    ---@param call MoteToolGroupCall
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

    ---@param call MoteToolGroupCall
    ---@return boolean
    local function is_success(call)
        return status_of(call) == "success"
    end

    ---@param call MoteToolGroupCall
    ---@return boolean
    local function is_error(call)
        return status_of(call) == "error"
    end

    ---@param call MoteToolGroupCall
    ---@return string?
    local function status_label(call)
        local state = status_of(call)
        if state == "success" then return nil end
        if state == "error" then return "failed" end
        return state
    end

    ---@param call MoteToolGroupCall
    ---@param fallback string
    ---@return string
    local function status_token(call, fallback)
        local state = status_of(call)
        if state == "error" then return "error" end
        if state == "success" then return fallback end
        return "warning"
    end

    ---@class DefaultStatusEntry
    ---@field label string
    ---@field count number

    ---@param calls MoteToolGroupCall[]
    ---@return DefaultStatusEntry[]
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
        ---@type DefaultStatusEntry[]
        local out = {}
        for i = 1, #order do
            local state = order[i]
            out[#out + 1] = { label = state, count = counts[state] }
        end
        return out
    end

    ---@param kind string
    ---@return string icon
    ---@return string token
    local function tool_style(kind)
        return options.icons[kind] or options.icons.other, options.tokens[kind] or options.tokens.other
    end

    ---@param call MoteToolGroupCall
    ---@param kind string?
    ---@return string
    local function tool_label(call, kind)
        if kind == "ask_user_question" then return "ask" end
        if kind == "skill" then return skill_name(call) or "skill" end
        if (kind == "mcp" or kind == "generic" or call.kind == "generic") and call.label ~= nil and call.label ~= "" then return call.label end
        local name = call.name
        if name ~= nil and name ~= "" then return name end
        if kind == "shell" then return "shell" end
        return kind or "tool"
    end

    --- What the call does in the words of its tool, in lower case, or nil.
    ---@param call MoteToolGroupCall
    ---@return string?
    local function verb(call)
        local text = one_line(call.verb or "")
        if text == "" then return nil end
        return (text:gsub("^%u", string.lower))
    end

    ---@param spans MoteStyledSpan[]
    ---@param tag any?
    ---@return MoteUiLine
    local function line_obj(spans, tag)
        local out = { spans = spans, padding = { left = PAD } }
        if tag ~= nil then out.tag = tag end
        return out
    end

    -- A row behind the rail that joins a call's rows. The rail keeps its place
    -- when the text has to be cut.
    local RAILS = { open = "│ ", close = "╰ " }
    ---@param spans MoteStyledSpan[]
    ---@param close boolean
    ---@param width integer
    ---@return MoteUiLine
    local function rail(spans, close, width)
        local lead = sp(close and RAILS.close or RAILS.open, "text.muted")
        local room = width - spans_width({ lead })
        if room < 0 then return line_obj(mote.ui.truncate_spans({ lead }, width, false)) end
        return line_obj(append_spans({ lead }, clip_spans(spans, room, true)))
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

    ---@param call MoteToolGroupCall
    ---@return number?
    local function elapsed_of(call)
        local ms = call.elapsed_ms
        if type(ms) == "number" then return ms end
        return nil
    end

    local helpers = {
        kind_key = kind_key, tool_style = tool_style, sp = sp, dim = DIM, bold = BOLD,
        append_spans = append_spans, line_obj = line_obj, rail = rail, rails = RAILS, clip_spans = clip_spans,
        clip_string = clip_string, spans_width = spans_width, status_breakdown = status_breakdown,
        is_error = is_error, is_success = is_success, status_of = status_of,
        status_token = status_token, status_label = status_label, tool_label = tool_label, verb = verb,
        path_text = path_text, fail_icon = options.icons.failed, one_line = one_line,
        split_lines = split_lines, error_line = error_line,
        format_duration = format_duration, elapsed_of = elapsed_of,
        bounded_width = bounded_width,
    }
    local rows = make_rows(mote, options, helpers)
    local previews = make_previews(mote, options, helpers)
    local PREVIEWS = { edit = "file", write = "file", shell = "shell", codemode = "shell" }

    -- One call as a single row.
    local STATES = {
        running = { "▸", "text.muted" }, success = { "▸", "text.muted" }, error = { "✗", "tool.error" },
        interrupted = { "⊘", "text.muted" }, unresolved = { "?", "text.muted" },
    }
    local function single(call)
        local state = STATES[call.status] or STATES.success
        local spans = { sp(state[1] .. " ", state[2]), sp((call.verb or "") ~= "" and call.verb or call.label, "tool.name") }
        if (call.argument or "") ~= "" then append_spans(spans, { sp(" ", "text.muted"), sp(call.argument, "tool.argument") }) end
        local summary = call.kind == "shell" and call.exit or call.kind ~= "shell" and call.summary or ""
        if summary ~= "" then append_spans(spans, { sp(" · ", "text.muted"), sp(summary, "text.muted") }) end
        if call.nested then spans[#spans + 1] = sp(" ⋯", "text.muted") end
        return { line_obj(spans) }
    end

    local function render(ctx)
        local all_calls = type(ctx.calls) == "table" and ctx.calls or {}
        local calls = {}
        for _, call in ipairs(all_calls) do
            if ctx.expanded or not (not options.done_todos and helpers.kind_key(call) == "todo" and helpers.is_success(call)) then
                calls[#calls + 1] = call
            end
        end
        if #calls == 0 then return {} end
        local width = math.max(2, helpers.bounded_width(ctx.width, 80))
        local inner = math.max(1, width - 1)
        local kind_counts = {}
        for _, call in ipairs(calls) do
            local kind = helpers.kind_key(call)
            kind_counts[kind] = (kind_counts[kind] or 0) + 1
        end
        local units, run = {}, {}
        local function flush()
            if #run > 0 then
                units[#units + 1] = rows.compact(run, inner)
                run = {}
            end
        end
        -- One call in full: its row, then all of it.
        local function whole(call)
            local loose = call.kind == "generic" or call.kind == "mcp"
            local lines = loose and rows.compact({ call }, inner, true) or single(call)
            if not loose then lines[1].spans = clip_spans(lines[1].spans, inner) end
            local function add(text, token)
                local split = mote.ui.split_span_lines({ { text = text or "", token = token } })
                while #split > 0 and mote.ui.spans_width(split[#split]) == 0 do table.remove(split) end
                -- Whole rows, however long: nothing is cut in here.
                for _, spans in ipairs(split) do
                    local row = ""
                    for _, span in ipairs(spans) do row = row .. (span.text or "") end
                    repeat
                        local head = mote.ui.truncate_text(row, math.max(inner - 2, 2), false)
                        if head == "" then head = row end
                        lines[#lines + 1] = helpers.line_obj({ sp("  ", "text.muted"), sp(head, token) })
                        row = row:sub(#head + 1)
                    until row == ""
                end
                return #split
            end
            if call.kind == "codemode" then add(call.code, "text.secondary") end
            if kit.applied(call) then
                for _, line in ipairs(kit.diff_lines(call, inner, "  ", nil, nil, { ["+"] = "diff.added", ["-"] = "diff.removed" })) do
                    line.padding = { left = PAD }
                    lines[#lines + 1] = line
                end
            elseif PREVIEWS[call.kind] == "file" and kit.state(call) ~= "running" then
                add("not applied", "text.muted")
            end
            local shown = add(call.output, helpers.is_error(call) and "error" or "text.muted")
            local cut = (tonumber(call.output_lines) or 0) - shown
            if cut > 0 then lines[#lines + 1] = helpers.line_obj({ sp(("  … +%d lines"):format(cut), "text.muted") }) end
            for _, line in ipairs(kit.child_lines(call, inner, "  • ")) do
                line.padding = { left = PAD }
                lines[#lines + 1] = line
            end
            return lines
        end
        for _, call in ipairs(calls) do
            local kind = helpers.kind_key(call)
            local how, preview = options.layouts[kind], PREVIEWS[kind]
            local alone = how == "one" or how == "one_if_alone" and kind_counts[kind] == 1
            if ctx.expanded then
                flush()
                units[#units + 1] = whole(call)
            elseif alone then
                flush()
                units[#units + 1] = preview and previews[preview](call, inner) or rows.compact({ call }, inner)
            else
                run[#run + 1] = call
            end
        end
        flush()
        local out = {}
        for _, unit in ipairs(units) do
            for _, line in ipairs(unit) do out[#out + 1] = line end
        end
        return out
    end
    return { group = render, single = single }
end
