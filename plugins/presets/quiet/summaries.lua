-- Shared tool summary model and compact/expanded summary renderers.
return function(mote, options, helpers)
    options = type(options) == "table" and options or {}
    local tool_options = type(options.tools) == "table" and options.tools or {}
    local function model(calls)
        local groups, by_kind = {}, {}
        local failures, children, child_failures, elapsed, has_elapsed = 0, 0, 0, 0, false
        for _, call in ipairs(calls) do
            local kind = helpers.kind_key(call)
            -- Tools of one plugin that share a label make one group.
            local key = call.kind == "generic" and helpers.tool_label(call, "generic") or kind
            local group = by_kind[key]
            if not group then
                group = { kind = kind, calls = {}, failures = 0, children = 0, child_failures = 0, elapsed = 0, has_elapsed = false }
                by_kind[key] = group
                groups[#groups + 1] = group
            end
            group.calls[#group.calls + 1] = call
            if helpers.is_error(call) then group.failures = group.failures + 1; failures = failures + 1 end
            local nested, nested_failed = tonumber(call.children_count) or 0, tonumber(call.children_failed) or 0
            group.children, group.child_failures = group.children + nested, group.child_failures + nested_failed
            children, child_failures = children + nested, child_failures + nested_failed
            local ms = helpers.elapsed_of(call)
            if ms then
                group.elapsed, group.has_elapsed = group.elapsed + ms, true
                elapsed, has_elapsed = elapsed + ms, true
            end
        end
        return { groups = groups, failures = failures, children = children, child_failures = child_failures, elapsed = elapsed, has_elapsed = has_elapsed }
    end
    local function chip(group, policy_for, counts)
        local icon, token = helpers.tool_style(group.kind)
        local policy = type(policy_for) == "function" and policy_for(group.calls[1]) or nil
        if type(policy) == "table" and policy.icon then icon = policy.icon end
        local icon_token = token
        for _, call in ipairs(group.calls) do
            if helpers.status_of(call) == "error" then icon_token = "error"; break end
            if helpers.status_of(call) ~= "success" then icon_token = "warning" end
        end
        local label = helpers.tool_label(group.calls[1], group.kind)
        if counts ~= false and #group.calls == 1 then label = helpers.verb(group.calls[1]) or label end
        local spans = { helpers.sp(icon, icon_token), helpers.sp(" " .. label, "text.muted") }
        if counts ~= false and #group.calls > 1 then spans[#spans + 1] = helpers.sp(" " .. #group.calls, "text.muted", helpers.dim) end
        if counts ~= false and group.children > 0 then spans[#spans + 1] = helpers.sp(" → " .. group.children .. (group.children == 1 and " child" or " children"), "text.muted", helpers.dim) end
        return spans
    end
    local function basename(path)
        path = tostring(path or "")
        path = path:gsub("\\", "/"):gsub("/+$", "")
        return path:match("([^/]+)$") or path
    end
    local function path_details(kind, calls)
        if kind ~= "read" and kind ~= "ls" and kind ~= "edit" and kind ~= "write" then return nil end
        local details, seen, files = {}, {}, {}
        for _, call in ipairs(calls) do
            if (kind == "edit" or kind == "write") and helpers.status_of(call) == "success" then
                local path = tostring(call.path or call.argument or "?"):gsub("\\\\", "/")
                while path:sub(1, 2) == "./" do path = path:sub(3) end
                local file = files[path]
                if not file then file = { path = path, add = 0, rem = 0 }; files[path] = file; details[#details + 1] = file end
                file.add = file.add + (tonumber(call.added) or 0)
                file.rem = file.rem + (tonumber(call.removed) or 0)
            elseif kind == "read" or kind == "ls" then
                local path = tostring(call.path or call.argument or (kind == "ls" and "." or "")):gsub("\\\\", "/")
                while path:sub(1, 2) == "./" do path = path:sub(3) end
                if path ~= "" and not seen[path] then seen[path] = true; details[#details + 1] = { path = path } end
            end
        end
        local labels, segments = {}, {}
        for i, item in ipairs(details) do
            local path = tostring(item.path):gsub("\\\\", "/"):gsub("/+$", "")
            local pieces = {}
            for piece in path:gmatch("[^/]+") do pieces[#pieces + 1] = piece end
            if #pieces == 0 then pieces[1] = kind == "ls" and "." or "/" end
            segments[i] = pieces
        end
        for i, pieces in ipairs(segments) do
            local depth = 1
            local function tail(parts, count)
                return table.concat(parts, "/", math.max(1, #parts - count + 1))
            end
            while depth < #pieces do
                local label, collision = tail(pieces, depth), false
                for j, other in ipairs(segments) do
                    if i ~= j and tail(other, depth) == label then collision = true; break end
                end
                if not collision then break end
                depth = depth + 1
            end
            labels[i] = tail(pieces, depth)
        end
        local out = {}
        for index, item in ipairs(details) do
            local label = labels[index]
            if label ~= "" then
                local spans = { helpers.sp(label, "text.secondary") }
                if item.add then
                    spans[#spans + 1] = helpers.sp(" +" .. item.add, "success")
                    if item.rem > 0 then spans[#spans + 1] = helpers.sp(" -" .. item.rem, "error") end
                end
                out[#out + 1] = spans
            end
        end
        return out
    end
    local function details_for(kind, calls)
        local paths = path_details(kind, calls)
        if paths then return paths end
        local out, seen = {}, {}
        for _, call in ipairs(calls) do
            local spans
            local loose = call.kind == "generic" or call.kind == "mcp" or string.sub(call.name or "", 1, 5) == "mcp__"
            local verb = helpers.verb(call)
            if loose and verb then
                -- The tool's own words: `started web-dev`.
                out[#out + 1] = { helpers.sp(verb, "text.muted"), helpers.sp(" " .. helpers.one_line(call.argument or ""), "tool.argument") }
            elseif loose then
                -- Unknown and MCP tools: identifying argument, then the
                -- summary, then the remaining arguments. Details are dropped
                -- from the end when the row is tight, so `arguments` goes first.
                -- A cancelled call that its tool describes has one text as both.
                local summary = call.summary ~= call.arguments and call.summary or ""
                for _, piece in ipairs({
                    { text = helpers.one_line(call.argument or ""), token = "tool.argument" },
                    { text = helpers.one_line(summary), token = "text.secondary" },
                    { text = helpers.one_line(call.arguments or ""), token = "text.muted" },
                }) do
                    if piece.text ~= "" then out[#out + 1] = { helpers.sp(piece.text, piece.token) } end
                end
            elseif kind == "shell" and type(call.command_spans) == "table" and #call.command_spans > 0 then
                spans = mote.ui.split_span_lines(call.command_spans)[1]
            elseif kind == "codemode" and type(call.code_spans) == "table" and #call.code_spans > 0 then
                for _, row in ipairs(mote.ui.split_span_lines(call.code_spans)) do
                    local plain = ""
                    for _, span in ipairs(row) do plain = plain .. (span.text or "") end
                    if helpers.one_line(plain) ~= "" then spans = row; break end
                end
            end
            if loose then
                spans = nil
            elseif not spans or #spans == 0 then
                local text = helpers.one_line(call.summary or call.argument or (kind == "shell" and call.command) or (kind == "codemode" and call.code) or "")
                if text ~= "" then spans = { helpers.sp(text, "text.secondary") } end
            end
            if spans and #spans > 0 and not loose then
                local key = ""
                for _, span in ipairs(spans) do key = key .. (span.text or "") end
                key = mote.ui.strip_ansi(key)
                if not seen[key] then seen[key] = true; out[#out + 1] = spans end
            end
        end
        return out
    end
    local function fit_details(details, room, separator)
        room = math.max(0, room)
        if room == 0 or #details == 0 then return nil end
        separator = separator or ", "
        local sep_width, prefix_width, best, marker = mote.ui.display_width(separator), 0, 0, nil
        for shown = 0, #details do
            if shown > 0 then prefix_width = prefix_width + helpers.spans_width(details[shown]) + (shown > 1 and sep_width or 0) end
            if prefix_width > room then break end
            local omitted = #details - shown
            local marker_text = omitted > 0 and ("+" .. omitted) or nil
            local needed = prefix_width + (marker_text and mote.ui.display_width(marker_text) + (shown > 0 and sep_width or 0) or 0)
            if needed <= room then best, marker = shown, marker_text end
        end
        if best == 0 and marker == nil then return nil end
        local out = {}
        for i = 1, best do
            if i > 1 then out[#out + 1] = helpers.sp(separator, "text.muted") end
            helpers.append_spans(out, details[i])
        end
        if marker then
            if best > 0 then out[#out + 1] = helpers.sp(separator, "text.muted") end
            out[#out + 1] = helpers.sp(marker, "text.muted", helpers.dim)
        end
        return out
    end
    local function error_rails(calls, width)
        local rows = {}
        for _, call in ipairs(calls) do
            if helpers.is_error(call) then
                local text = helpers.error_line(call.output or "")
                if text ~= "" then rows[#rows + 1] = text end
            end
        end
        if #rows == 0 then return {} end
        local body = {}
        for _, row in ipairs(rows) do body[#body + 1] = { type = "text", text = row, token = "error", max_rows = 1, overflow = "head" } end
        local previews = mote.ui.preview({ body = body, gutter = "╰ " }, width)
        local out = {}
        for _, row in ipairs(previews or {}) do out[#out + 1] = helpers.line_obj(row.spans) end
        return out
    end
    local function expanded(calls, width, summary, policy_for, whole)
        summary = summary or model(calls)
        local lines = {}
        for index, group in ipairs(summary.groups) do
            local title = chip(group, policy_for, false)
            local nested = group.children
            local inline_nested = nested > 0 and helpers.sp(" → " .. nested .. (nested == 1 and " child" or " children"), "text.muted", helpers.dim) or nil
            local tally = helpers.sp(" " .. #group.calls, "text.muted", helpers.dim)
            local failure = {}
            if group.failures > 0 then failure[#failure + 1] = helpers.sp(" · ", "text.muted"); failure[#failure + 1] = helpers.sp(group.failures .. " failed", "error") end
            if group.child_failures > 0 then failure[#failure + 1] = helpers.sp(" · ", "text.muted"); failure[#failure + 1] = helpers.sp(group.child_failures .. " nested failed", "error") end
            for _, state in ipairs(helpers.status_breakdown(group.calls)) do
                failure[#failure + 1] = helpers.sp(" · ", "text.muted")
                failure[#failure + 1] = helpers.sp(state.count .. " " .. state.label, "warning")
            end
            local lead = helpers.sp(index == 1 and "▸ " or "  ", index == 1 and "accent" or "text.primary")
            local fixed = helpers.spans_width({ lead, tally }) + helpers.spans_width(failure)
            local stack_nested = inline_nested ~= nil and fixed + helpers.spans_width(title) + helpers.spans_width({ inline_nested }) > width
            local row_title = {}
            helpers.append_spans(row_title, title)
            if not stack_nested and inline_nested then row_title[#row_title + 1] = inline_nested end
            local duration = group.has_elapsed and tool_options.show_duration ~= false and helpers.format_duration(group.elapsed) or nil
            local time = duration and { helpers.sp(duration, "text.muted", helpers.dim) } or nil
            local show_time = time ~= nil and fixed + helpers.spans_width(row_title) + 3 + helpers.spans_width(time) <= width
            local body_width = show_time and math.max(0, width - helpers.spans_width(time) - 2) or width
            local head = { lead }
            helpers.append_spans(head, helpers.clip_spans(row_title, math.max(0, body_width - fixed), true))
            head[#head + 1] = tally
            helpers.append_spans(head, failure)
            local body = head
            if not stack_nested then
                local details = details_for(group.kind, group.calls)
                local fitted = fit_details(details, body_width - helpers.spans_width(head) - 3, ", ")
                if fitted then
                    body = {}
                    helpers.append_spans(body, head)
                    body[#body + 1] = helpers.sp(" · ", "text.muted")
                    helpers.append_spans(body, fitted)
                end
            end
            if show_time then
                local right = mote.ui.row({ content = body, right = time, min_left = fixed, gap = 2, content_gap = 0 }, width)
                lines[#lines + 1] = helpers.line_obj(right.spans)
            else
                lines[#lines + 1] = helpers.line_obj(helpers.clip_spans(body, width, true))
            end
            if stack_nested then
                local branch = "    └─ "
                local label = nested .. (nested == 1 and " child" or " children")
                lines[#lines + 1] = helpers.line_obj(helpers.clip_spans({ helpers.sp(branch, "text.muted"), helpers.sp(helpers.clip_string(label, math.max(0, width - mote.ui.display_width(branch))), "text.muted") }, width, true))
            end
        end
        for _, row in ipairs(whole and {} or error_rails(calls, width)) do lines[#lines + 1] = row end
        return lines
    end
    -- `whole` leaves errors out, for a caller that shows the output itself.
    local function compact(calls, width, policy_for, whole)
        local summary, parts = model(calls), {}
        for _, group in ipairs(summary.groups) do
            local part = chip(group, policy_for)
            local only = group.calls[1]
            if #group.calls == 1 and only ~= nil and (only.kind == "generic" or only.kind == "mcp") then
                -- One unknown or MCP call: its identifying argument, then the
                -- rest. A row that is too wide falls back to the expanded form,
                -- which drops `arguments` first.
                local argument = helpers.one_line(only.argument or "")
                if argument ~= "" then part[#part + 1] = helpers.sp(" " .. argument, "tool.argument") end
                local rest = helpers.one_line(only.arguments or "")
                if rest ~= "" then part[#part + 1] = helpers.sp((helpers.verb(only) and " · " or " ") .. rest, "text.muted", helpers.dim) end
            end
            if group.kind == "read" then
                local names, seen = {}, {}
                for _, call in ipairs(group.calls) do
                    local name = basename(call.path or call.argument or "")
                    if name ~= "" and name ~= "." and not seen[name] then seen[name] = true; names[#names + 1] = name end
                end
                if #names > 0 then part[#part + 1] = helpers.sp(" · " .. table.concat(names, ", "), "text.secondary") end
            end
            parts[#parts + 1] = part
        end
        if summary.failures > 0 then parts[#parts + 1] = { helpers.sp(helpers.fail_icon .. " " .. summary.failures .. " failed", "error") } end
        if summary.child_failures > 0 then parts[#parts + 1] = { helpers.sp(helpers.fail_icon .. " " .. summary.child_failures .. " nested failed", "error") } end
        for _, state in ipairs(helpers.status_breakdown(calls)) do parts[#parts + 1] = { helpers.sp(state.count .. " " .. state.label, "warning") } end
        local spans = { helpers.sp("▸ ", "accent") }
        for i, part in ipairs(parts) do
            if i > 1 then spans[#spans + 1] = helpers.sp(" · ", "text.muted") end
            helpers.append_spans(spans, part)
        end
        if summary.has_elapsed and tool_options.show_duration ~= false then
            local duration = helpers.format_duration(summary.elapsed)
            if duration then
                local with_time = {}
                helpers.append_spans(with_time, spans)
                with_time[#with_time + 1] = helpers.sp(" · " .. duration, "text.muted", helpers.dim)
                if helpers.spans_width(with_time) <= width then spans = with_time end
            end
        end
        if helpers.spans_width(spans) > width then return expanded(calls, width, summary, policy_for, whole) end
        local lines = { helpers.line_obj(helpers.clip_spans(spans, width, true)) }
        for _, row in ipairs(whole and {} or error_rails(calls, width)) do lines[#lines + 1] = row end
        return lines
    end
    return { model = model, compact = compact, expanded = expanded }
end
