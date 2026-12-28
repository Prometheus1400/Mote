-- One file change, command or script by itself: its header, what of it fits the
-- row limits, and a rail on the left that closes on the last row.
return function(mote, options, helpers)
    local sp, dim = helpers.sp, helpers.dim
    local function width(value, fallback)
        local n = tonumber(value)
        if n == nil or n ~= n then return fallback end
        return math.max(0, math.floor(n))
    end
    local function note(text) return { sp("… " .. text, "text.muted", dim) } end
    local function is_blank(row)
        for _, span in ipairs(row) do
            if span.text:find("%S") then return false end
        end
        return true
    end
    local function text_rows(text, token)
        text = mote.ui.strip_ansi(text):gsub("%s+$", "")
        if text == "" then return {} end
        return mote.ui.split_span_lines({ sp(text, token) })
    end
    -- Rows in the rail. `open` leaves the last one open.
    local function add_rows(lines, rows, w, open)
        for index, row in ipairs(rows) do
            lines[#lines + 1] = helpers.rail(row, index == #rows and not open, w)
        end
        return lines
    end

    local function header(call, kind, shell, content)
        local icon, style_token = helpers.tool_style(kind)
        local state = helpers.status_of(call)
        local success, failed = state == "success", state == "error"
        local lead = sp(icon, helpers.status_token(call, style_token))
        local label = helpers.tool_label(call, kind)
        local title = sp(label, failed and "tool.error" or (success and style_token or "warning"), helpers.bold)
        local suffix = {}
        if shell then
            if failed and call.exit and call.exit ~= "" then
                suffix[#suffix + 1] = sp("  · " .. helpers.one_line(call.exit), "error")
            elseif not success then
                suffix[#suffix + 1] = sp(" · " .. (helpers.status_label(call) or "unknown"), "warning")
            end
            local children = tonumber(call.children_count) or 0
            if children > 0 then suffix[#suffix + 1] = sp(" → " .. children .. (children == 1 and " child" or " children"), "text.muted", dim) end
            local failed_children = tonumber(call.children_failed) or 0
            if failed_children > 0 then suffix[#suffix + 1] = sp(" · " .. helpers.fail_icon .. " " .. failed_children .. " failed", "error") end
        elseif success then
            suffix[#suffix + 1] = sp("  +" .. (tonumber(call.added) or 0), "success")
            local removed = tonumber(call.removed) or 0
            if removed > 0 then suffix[#suffix + 1] = sp(" -" .. removed, "error") end
        end
        local prefix = { lead, sp(" "), title }
        local right_parts = {}
        if shell and success then
            local count = tonumber(call.output_nonempty_line_count)
            if count and count > 0 then right_parts[#right_parts + 1] = tostring(math.floor(count)) .. (count == 1 and " line" or " lines") end
        end
        local duration = options.duration and helpers.format_duration(call.elapsed_ms) or nil
        if duration then right_parts[#right_parts + 1] = duration end
        local right = #right_parts > 0 and sp(table.concat(right_parts, " · "), "text.muted", dim) or nil
        return { prefix = prefix, content = content, suffix = suffix, right = right, min_left = 10, gap = 2, content_gap = 2 }
    end
    local function header_line(spec, w) return helpers.line_obj(mote.ui.row(spec, w).spans) end

    local function file(call, w)
        local kind = helpers.kind_key(call)
        local path = { type = "path", path = helpers.path_text(call.path or call.argument or ""), overflow = "start" }
        local lines = { header_line(header(call, kind, false, path), w) }
        if helpers.status_of(call) ~= "success" then
            local failed = helpers.status_of(call) == "error"
            local text = failed and helpers.error_line(call.output or "") or ""
            if text == "" then text = helpers.status_label(call) or "failed" end
            return add_rows(lines, text_rows(text, failed and "error" or "warning"), w)
        end
        local rows = type(call.diff) == "table" and call.diff or {}
        if #rows == 0 and kind == "write" and type(call.code) == "string" and call.code ~= "" then
            rows = {}
            for i, text in ipairs(helpers.split_lines(call.code)) do
                rows[#rows + 1] = { number = i, sign = "+", spans = { sp(text) } }
            end
        end
        local shown = table.move(rows, 1, math.min(#rows, width(options.diff_rows, 8)), 1, {})
        local cut = #rows - #shown + width(call.more, 0)
        local formatted = #shown == 0 and {} or mote.ui.format_diff_rows(shown, w, {
            final = cut == 0, tab_width = 2, open_gutter = helpers.rails.open, close_gutter = helpers.rails.close,
        })
        for _, spans in ipairs(formatted) do lines[#lines + 1] = helpers.line_obj(spans) end
        return add_rows(lines, cut > 0 and { note("+" .. cut .. " more lines") } or {}, w)
    end

    -- The end of the output. A tool that cut it kept the start, so then that,
    -- and what is known of the rest.
    local function output_rows(call)
        local rows = text_rows(call.output or "", helpers.status_of(call) == "error" and "error" or "text.muted")
        local limit = width(options.output_rows, 5)
        local count = math.min(#rows, limit)
        if call.output_truncated ~= true then
            local shown = table.move(rows, #rows - count + 1, #rows, 1, {})
            if #rows > count then table.insert(shown, 1, note(("%d earlier lines"):format(#rows - count))) end
            return shown
        end
        local shown, rest = table.move(rows, 1, count, 1, {}), {}
        local lines = width(call.output_line_count, #rows) - count
        if lines > 0 then rest[#rest + 1] = ("+%d more lines"):format(lines) end
        local bytes, by_tool = width(call.output_omitted_bytes, 0), width(call.output_recorded_omitted_bytes, 0)
        if bytes > 0 then rest[#rest + 1] = ("+%d more bytes"):format(bytes) end
        if by_tool > 0 then rest[#rest + 1] = ("%d bytes omitted by tool"):format(by_tool) end
        shown[#shown + 1] = note(#rest > 0 and table.concat(rest, " · ") or "output truncated")
        return shown
    end

    -- A command starts in the header and goes on below it.
    local function command_rows(spans)
        local rows, limit = mote.ui.split_span_lines(spans), width(options.command_rows, 2)
        local shown = table.move(rows, 1, math.min(#rows, limit), 1, {})
        if #rows > #shown and #shown > 0 then
            local rest = table.move(rows, #shown + 1, #rows, 1, {})
            local more = #shown > 1
            for _, row in ipairs(rest) do more = more or not is_blank(row) end
            if more then table.insert(shown[#shown], sp(" …", "text.muted", dim)) end
        end
        local first = shown[1] and not is_blank(shown[1]) and table.remove(shown, 1) or nil
        return first, shown
    end
    local function code_rows(spans)
        local rows, shown = {}, {}
        for _, row in ipairs(mote.ui.split_span_lines(spans)) do
            if not is_blank(row) then rows[#rows + 1] = row end
        end
        table.move(rows, 1, math.min(#rows, width(options.code_rows, 5)), 1, shown)
        if #rows > #shown then shown[#shown + 1] = note(("+%d more lines"):format(#rows - #shown)) end
        return shown
    end

    local function shell(call, w)
        local codemode = helpers.kind_key(call) == "codemode"
        local spans = codemode and (call.code_spans or {}) or (call.command_spans or {})
        if #spans == 0 then
            local text = codemode and call.code or call.command or call.summary or ""
            if text ~= "" then spans = { sp(text, codemode and "text.primary" or "text.secondary") } end
        end
        local first, rows
        if codemode then rows = code_rows(spans) else first, rows = command_rows(spans) end
        local lines = { header_line(header(call, codemode and "codemode" or "shell", true, first), w) }
        local output = output_rows(call)
        -- A command that goes on below its header stays open.
        add_rows(lines, rows, w, not codemode or #output > 0)
        return add_rows(lines, output, w)
    end
    return { file = file, shell = shell }
end
