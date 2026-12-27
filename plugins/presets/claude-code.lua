-- claude-code: the Claude Code look, built from the public UI hooks only.
--
-- Layout: `⏺ ` before assistant text and each call, `Bash(cmd)`,
-- `Update(path)`, `server - tool (MCP)(args)`, results under `  ⎿  `,
-- `… +N lines (ctrl+o to expand)`, `> ` user band, `✻ Working… (3s · esc to
-- interrupt)` activity and a composer between two horizontal rules.
--
-- Provenance: no upstream Claude Code source is available to this preset,
-- so every glyph, verb and wording below is UNVERIFIED against the product.
-- They follow the look named in the preset brief. Only the hook data shapes
-- (group_context.rs) are checked. Mote-specific choices are marked "Mote".
-- The footer line is UNVERIFIED in the same way.
local make_kit = require('./kit.lua')

local OUTPUT_ROWS = 3
local DIFF_ROWS = 6
local RESULT = "  ⎿  "
-- Continuation rows of a notice line up under the text after RESULT.
local CONTINUATION = "       "
local INDENT = "     "
local SUFFIX = " (ctrl+o to expand)"
local SPINNER_FRAMES = { "✻", "✽", "✶", "✳", "✢" }

---@type table<string, string>
local KIND_BY_NAME = { shell = "shell", read = "read", edit = "edit", write = "write", codemode = "codemode" }

return function(mote, opts)
        local kit = make_kit(mote)

        -- Mote: display names for Mote's tool kinds. Claude Code's own names
        -- for them (Bash, Update, ...) are unverified; see the header note.
        ---@param call MoteToolGroupCall
        ---@return string
        local function display_name(call)
            local kind = call.kind
            if kind == "shell" then return "Bash" end
            if kind == "read" then return "Read" end
            if kind == "edit" then return "Update" end
            if kind == "write" then return "Write" end
            if kind == "codemode" then return "Code" end
            if kind == "mcp" then
                local server = kit.clean(call.server)
                local title = kit.title(call)
                if server ~= "" then return server .. " - " .. title .. " (MCP)" end
                return title
            end
            local title = kit.title(call)
            -- Capitalised like the built-in names, when the tool cares how it reads.
            if kit.verb(call) then title = title:gsub("^%l", string.upper) end
            return title
        end

        ---@param call MoteToolGroupCall
        ---@return string
        local function glyph_token(call)
            local state = kit.state(call)
            if state == "running" then return "tool.running" end
            if state == "success" then return "tool.success" end
            if state == "failed" then return "tool.error" end
            return "text.muted"
        end

        ---@param call MoteToolGroupCall
        ---@param width integer
        ---@return MoteStyledSpan[]
        local function header_spans(call, width)
            local bullet = kit.span("⏺ ", glyph_token(call))
            local name = kit.span(display_name(call), "tool.name", { bold = true })
            local argument = kit.argument(call)
            if call.kind == "shell" or call.kind == "codemode" then
                local text = kit.clean(call.command)
                if text == "" then text = kit.clean(call.code) end
                if text == "" then text = argument end
                local full = kit.concat({ bullet, name, kit.span("(", "text.muted"), kit.span(text, "tool.argument"), kit.span(")", "text.muted") })
                return kit.choose(width, full, kit.fit(full, width))
            end
            local args = {}
            if argument ~= "" then
                args = { kit.span("(", "text.muted"), kit.span(argument, "tool.argument") }
            end
            -- A described call says the rest in its result row.
            local rest = kit.verb(call) and "" or kit.rest(call)
            local with_rest = {}
            if rest ~= "" then
                if argument ~= "" then
                    with_rest = { kit.span(", ", "text.muted"), kit.span(rest, "text.muted") }
                else
                    with_rest = { kit.span("(", "text.muted"), kit.span(rest, "text.muted") }
                end
            end
            local closing = {}
            if #args > 0 or #with_rest > 0 then closing = { kit.span(")", "text.muted") } end
            local bare = kit.concat({ bullet, name })
            local plain = kit.concat({ bullet, name }, args, closing)
            local detailed = kit.concat({ bullet, name }, args, with_rest, closing)
            return kit.choose(width, detailed, plain, kit.fit(plain, width), bare)
        end

        ---@param call MoteToolGroupCall
        ---@param width integer
        ---@param expanded boolean
        ---@return MoteUiLine[]
        local function result_lines(call, width, expanded)
            local kind = call.kind
            local state = kit.state(call)
            local rows = kit.output_rows(call)
            ---@type MoteUiLine[]
            local out = {}
            local function push(text, token)
                local lead = #out == 0 and RESULT or INDENT
                out[#out + 1] = kit.line(kit.fit({ kit.span(lead, "text.muted"), kit.span(text, token) }, width))
            end
            local function push_rows(limit, token)
                local shown, hidden = kit.limit_rows(rows, limit, kit.output_total(call))
                for _, row in ipairs(shown) do push(row, token) end
                if hidden > 0 then push(kit.more(hidden, expanded and "" or SUFFIX), "text.muted") end
            end
            local edit_like = kind == "edit" or kind == "write"
            local limit = (not expanded) and OUTPUT_ROWS or nil
            local diff_limit = (not expanded) and DIFF_ROWS or nil

            -- `Started web-dev (npm run dev)`: the tool's own words.
            local verb = kit.verb(call)
            if verb then
                local subject, rest = kit.argument(call), kit.rest(call)
                if subject ~= "" then verb = verb .. " " .. subject end
                if rest ~= "" and state ~= "running" then verb = verb .. " (" .. rest .. ")" end
            end
            if state == "running" then
                push((verb or "Running") .. "…", "text.muted")
            elseif state == "cancelled" then
                push(edit_like and "Cancelled; not applied" or "Cancelled", "text.secondary")
            elseif state == "unresolved" then
                push("Unresolved", "text.muted")
            elseif state == "failed" then
                if verb then
                    push(verb, "tool.error")
                elseif kind == "shell" then
                    -- No exit code: `Error` and the output below it.
                    local code = kit.exit_code(call)
                    push(code ~= nil and ("Error: exit " .. tostring(code)) or "Error", "tool.error")
                elseif edit_like then
                    push("Error; not applied", "tool.error")
                else
                    push("Error: failed", "tool.error")
                end
                push_rows(limit, "text.secondary")
            elseif verb then
                push(verb, "text.secondary")
                push_rows(limit, "text.secondary")
            elseif kind == "read" then
                local count = tonumber(call.output_line_count) or #rows
                push("Read " .. kit.plural(count, "line"), "text.secondary")
            elseif kind == "edit" or kind == "write" then
                local added = kit.plural(tonumber(call.added) or 0, "line")
                local removed = kit.plural(tonumber(call.removed) or 0, "line")
                if kind == "edit" then
                    push("Added " .. added .. ", removed " .. removed, "text.secondary")
                else
                    push("Wrote " .. added .. " to " .. kit.argument(call), "text.secondary")
                end
                for _, line in ipairs(kit.diff_lines(call, width, INDENT, diff_limit, expanded and "" or SUFFIX)) do
                    out[#out + 1] = line
                end
            else
                if #rows == 0 then
                    push(kind == "shell" and "(No output)" or "Done", "text.muted")
                else
                    push_rows(limit, "text.secondary")
                end
            end
            local nested = kit.nested(call)
            if nested ~= nil then
                push(nested, "text.muted")
                -- Mote: child lines use Claude's result indent; unverified.
                for _, line in ipairs(kit.child_lines(call, width, INDENT .. "↳ ")) do
                    out[#out + 1] = line
                end
            end
            if expanded then
                for _, line in ipairs(kit.detail_lines(call.detail, INDENT, width)) do
                    out[#out + 1] = line
                end
            end
            return out
        end

        ---@param ctx MoteToolGroupContext?
        ---@return MoteUiReturn
        local function render_group(ctx)
            ctx = ctx or {}
            local width = kit.width(ctx.width)
            local expanded = ctx.expanded == true
            local calls = type(ctx.calls) == "table" and ctx.calls or {}
            ---@type MoteUiLine[]
            local out = {}
            for index, call in ipairs(calls) do
                -- Each ⏺ block is separated from the one before it by a blank row
                -- (unverified against Claude Code; see the header note).
                if index > 1 then out[#out + 1] = { type = "blank" } end
                out[#out + 1] = kit.line(header_spans(call, width))
                for _, line in ipairs(result_lines(call, width, expanded)) do out[#out + 1] = line end
            end
            return out
        end

        -- Notices sit under the `⎿` result mark, as tool results do.
        mote.register_ui_notice(function(notice, ctx)
            local width = kit.width(ctx and ctx.width)
            local token = "text.muted"
            if notice.level == "error" then token = "text.error" elseif notice.level == "warning" then token = "text.warning" end
            local out = {}
            local lead = RESULT
            -- Rows after the first start at the wider of the two leads, so every row fits.
            local cols = width - mote.ui.spans_width(CONTINUATION)
            for text in tostring(notice.text):gmatch("[^\n]*") do
                for _, row in ipairs(kit.wrap(text, cols)) do
                    out[#out + 1] = kit.line(kit.fit({ kit.span(lead, "text.muted"), kit.span(row, token) }, width))
                    lead = CONTINUATION
                end
            end
            return { lines = out }
        end)

        mote.register_ui_composer({
            prompt = ">",
            cursor = "▏",
            cursor_blink = true,
            border = true,
            border_glyph = "─",
            gap_above = 0,
            padding = { top = 0, right = 1, bottom = 0, left = 0 },
        })

        mote.register_ui_messages(
            ---@param ctx MoteMessagesContext
            ---@return MoteUiReturn
            function(ctx)
                if ctx.role == "assistant" then
                    return {
                        { spans = { kit.span("⏺ ", "text.primary") } },
                    }
                end
                return {
                    spans = { kit.span("> ", "message.user", { bold = true }) },
                    background = "message.userBackground",
                    padding = { top = 1, right = 1, bottom = 1, left = 1 },
                }
            end
        )

        mote.register_ui_tools(
            ---@param ctx MoteToolsContext
            ---@return MoteUiReturn
            function(ctx)
                local name = ctx.name or ""
                ---@type MoteToolGroupCall
                local call = {
                    name = name,
                    label = name,
                    server = "",
                    kind = KIND_BY_NAME[name] or "generic",
                    status = ctx.status,
                    argument = ctx.argument or "",
                    summary = ctx.summary or "",
                    nested = ctx.nested == true,
                    path = "",
                    command = "",
                    code = "",
                    output = "",
                    children_count = 0,
                    children_failed = 0,
                    added = 0,
                    removed = 0,
                    more = 0,
                    diff = {},
                    command_spans = {},
                    code_spans = {},
                    exit = ctx.exit,
                }
                local lines = { kit.line(header_spans(call, 240)) }
                for _, line in ipairs(result_lines(call, 240, false)) do lines[#lines + 1] = line end
                return lines
            end
        )

        mote.register_ui_tool_group(
            ---@param ctx MoteToolGroupContext?
            ---@return MoteUiReturn
            function(ctx)
                return render_group(ctx)
            end
        )

        mote.register_view({
            id = "spinner",
            area = "above-composer",
            focusable = false,
            ---@param arg MoteViewContext
            render = function(arg)
                local data = (arg and arg.data) or {}
                if not kit.draws_working(data) then return { lines = {} } end
                if not data.active then return { lines = { "" } } end
                local width = kit.width(arg.width)
                local frame = math.floor(tonumber(data.frame) or 0)
                local glyph = SPINNER_FRAMES[(frame % #SPINNER_FRAMES) + 1]
                local label = kit.clean(data.label)
                if label == "" then label = "Working" end
                if not data.retry and label:sub(-3) ~= "…" then label = label .. "…" end
                local spans = { kit.span(glyph .. " ", "accent"), kit.span(label, "text.primary"), kit.span(" (", "text.muted") }
                local secs = kit.elapsed(data.elapsed_ms)
                if secs ~= nil and not data.retry then spans[#spans + 1] = kit.span(secs .. " · ", "text.muted") end
                spans[#spans + 1] = kit.span((arg.shown and "ctrl+c" or "esc") .. " to interrupt)", "text.muted")
                if not data.retry and (tonumber(data.attempt) or 0) > 1 then
                    spans[#spans + 1] = kit.span(" · attempt " .. tostring(math.floor(tonumber(data.attempt))), "text.muted")
                end
                return { lines = { kit.line(kit.fit(spans, width)) } }
            end,
        })

        mote.register_view({
            id = "queue",
            area = "above-composer",
            focusable = false,
            ---@param arg MoteViewContext
            render = function(arg)
                local data = (arg and arg.data) or {}
                local pending = type(data.pending_input) == "table" and data.pending_input or {}
                if not kit.draws_queue() then pending = {} end
                local width = kit.width(arg and arg.width)
                local lines = {}
                local held = false
                for _, item in ipairs(pending) do
                    held = held or item.held == true
                end
                if held then
                    lines[#lines + 1] = kit.line(kit.fit({
                        kit.span(RESULT, "text.muted"),
                        kit.span("Paused: /resume-followups runs the queue", "text.muted"),
                    }, width))
                end
                for _, item in ipairs(pending) do
                    -- Steering has no number; follow-ups carry theirs.
                    local label = item.number and ("Queued " .. item.number .. ": ") or "Queued: "
                    lines[#lines + 1] = kit.line(kit.fit({
                        kit.span(RESULT, "text.muted"),
                        kit.span(label .. kit.clean(item.text), "text.secondary"),
                    }, width))
                end
                return { lines = lines }
            end,
        })

        -- Footer: one quiet muted line, `model effort · directory · N% context
        -- left`. UNVERIFIED against Claude Code (see the header note); Mote's
        -- choice of fields and wording. Absent or unknown values are left out.
        return { margin = 0, activity = {
            working = {
                frames = SPINNER_FRAMES, label = "Working", suffix = "…", around = { " (", ")" }, hint = "to interrupt",
            },
            summary = { prefix = "✻ Worked for ", parts = { "elapsed", "status", "input", "output", "cache", "age" } },
        }, subagents = { widget = {
            frames = SPINNER_FRAMES,
            rail = { row = "  ├─ ", last = "  └─ " },
            tokens = { heading = "text.primary" },
        } }, dock = {
            marker = "❯ ",
            tokens = { selected = "text.primary", title = "text.primary" },
        }, ask = { widget = {
            frame = { top = "─", bottom = "─", background = false },
            preview = { border = { "┌", "─", "┐", "│", "└", "┘" } },
            words = { waiting = "Waiting for you" }, tokens = { mark = "text.primary" },
            mark = "⏺ ", marker = "❯ ", icons = { checked = "☒", unchecked = "☐" },
        } }, todo = { widget = {
            heading = "",
            rail = { row = "  ", last = "  " },
            icons = { done = "☒", active = "☐", open = "☐" },
            tokens = { done_icon = "text.muted", active_icon = "text.primary" },
        } }, queue = {
            header = false,
            marker = "❯ ",
            indent = "  ⎿ ",
            words = { steering = "Next: ", follow_up = "Queued: " },
            tokens = { marker = "text.primary", selected = "text.primary" },
        }, line = {
            lines = { { left = { "model", "cwd", "context", "*" } } },
            items = {
                model = { token = "text.muted", render = kit.model_and_effort },
                cwd = { token = "text.muted" },
                context = { render = kit.context_left },
            },
        } }
end
