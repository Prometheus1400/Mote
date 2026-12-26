-- File, shell, and codemode previews use the shared Rust row/preview layout.
return function(mote, options, helpers)
    options = type(options) == "table" and options or {}
    local tool_options = type(options.tools) == "table" and options.tools or {}
    local function span(text, token, attributes)
        return { text = text or "", token = token or "text.primary", attributes = attributes }
    end
    local function width(value, fallback)
        local n = tonumber(value)
        if n == nil or n ~= n then return fallback end
        return math.max(0, math.floor(n))
    end
    local function header(call, kind, shell, icon_override, content)
        local icon, style_token = helpers.tool_style(kind)
        icon = icon_override or icon
        local state = helpers.status_of(call)
        local success, failed = state == "success", state == "error"
        local lead = span(icon, helpers.status_token(call, style_token))
        local label = helpers.tool_label(call, kind)
        local title = span(label, failed and "tool.error" or (success and style_token or "warning"), { bold = true })
        local suffix = {}
        if shell then
            if failed and call.exit and call.exit ~= "" then
                suffix[#suffix + 1] = span("  · " .. helpers.one_line(call.exit), "error")
            elseif not success then
                suffix[#suffix + 1] = span(" · " .. (helpers.status_label(call) or "unknown"), "warning")
            end
            local children = tonumber(call.children_count) or 0
            if children > 0 then suffix[#suffix + 1] = span(" → " .. children .. (children == 1 and " child" or " children"), "text.muted", { dim = true }) end
            local failed_children = tonumber(call.children_failed) or 0
            if failed_children > 0 then suffix[#suffix + 1] = span(" · " .. helpers.fail_icon .. " " .. failed_children .. " failed", "error") end
        elseif success then
            suffix[#suffix + 1] = span("  +" .. (tonumber(call.added) or 0), "success")
            local removed = tonumber(call.removed) or 0
            if removed > 0 then suffix[#suffix + 1] = span(" -" .. removed, "error") end
        end
        local prefix = { lead, span(" "), title }
        local right_parts = {}
        if shell and success then
            local count = tonumber(call.output_nonempty_line_count)
            if count and count > 0 then right_parts[#right_parts + 1] = tostring(math.floor(count)) .. (count == 1 and " line" or " lines") end
        end
        local duration = tool_options.show_duration ~= false and helpers.format_duration(call.elapsed_ms) or nil
        if duration then right_parts[#right_parts + 1] = duration end
        local right = #right_parts > 0 and span(table.concat(right_parts, " · "), "text.muted", { dim = true }) or nil
        return { prefix = prefix, content = content, suffix = suffix, right = right, min_left = 10, gap = 2, content_gap = 2 }
    end
    local function file(call, w, icon_override)
        local kind = helpers.kind_key(call)
        local rows = type(call.diff) == "table" and call.diff or {}
        if #rows == 0 and kind == "write" and type(call.code) == "string" and call.code ~= "" then
            rows = {}
            for i, text in ipairs(helpers.split_lines(call.code)) do
                rows[#rows + 1] = { number = i, sign = "+", spans = { span(text, "text.primary") } }
            end
        end
        local limit = width(tool_options.diff_rows, 8)
        local more = math.max(0, math.floor(tonumber(call.more) or 0))
        ---@type MoteUiPreviewBody[]
        local body = {}
        if helpers.status_of(call) ~= "success" then
            local text = helpers.status_of(call) == "error" and helpers.error_line(call.output or "") or ""
            if text == "" then text = helpers.status_label(call) or "failed" end
            body[1] = { type = "text", text = text, token = helpers.status_of(call) == "error" and "error" or "warning", max_rows = 1, overflow = "head" }
        elseif #rows > 0 then
            body[1] = { type = "diff", rows = rows, max_rows = limit, omitted_rows = more }
        end
        local spec = {
            header = header(call, kind, false, icon_override,
                { type = "path", path = helpers.path_text(call.path or call.argument or ""), overflow = "start" }),
            body = body, gutter = "│ ", final_gutter = "╰ ", gutter_token = "text.muted", show_omitted = true,
        }
        local lines = mote.ui.preview(spec, w)
        for i = 1, #lines do lines[i].padding = { left = 1 } end
        return lines
    end
    local function shell(call, w, codemode, icon_override)
        local kind = codemode and "codemode" or "shell"
        local spans = codemode and (call.code_spans or {}) or (call.command_spans or {})
        if #spans == 0 then
            local text = codemode and call.code or call.command or call.summary or ""
            if text ~= "" then spans = { span(text, codemode and "text.primary" or "text.secondary") } end
        end
        ---@type MoteUiPreviewBody[]
        local body = {}
        if codemode then
            body[#body + 1] = { type = "code", spans = spans, max_rows = width(tool_options.code_rows, 5) }
        else
            body[#body + 1] = { type = "code", spans = spans, max_rows = width(tool_options.command_rows, 2), first_line = "inline" }
        end
        local output = call.output or ""
        if output ~= "" or call.output_truncated then
            body[#body + 1] = {
                type = "text", text = output,
                token = helpers.status_of(call) == "error" and "error" or "text.muted",
                max_rows = 5, overflow = "tail",
                truncated = call.output_truncated == true,
                total_lines = call.output_line_count,
                omitted_bytes = call.output_omitted_bytes,
                recorded_omitted_bytes = call.output_recorded_omitted_bytes,
            }
        end
        local lines = mote.ui.preview({
            header = header(call, kind, true, icon_override, nil), body = body,
            gutter = "│ ", final_gutter = "╰ ", gutter_token = "text.muted",
            tab_width = 2, show_omitted = true,
        }, w)
        for i = 1, #lines do lines[i].padding = { left = 1 } end
        return lines
    end
    return { file = file, shell = shell }
end
