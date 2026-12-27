-- codex: the Codex CLI look, built from the public UI hooks only.
--
-- Upstream reference: codex-rs/tui at the snapshot inspected for this
-- preset (scratchpad upstream/codex-src). Sources for each detail:
--   history_cell/messages.rs     user `› ` marker, assistant `• ` marker
--   exec_cell/render.rs          `• Ran`, `• Running`, `• Explored`,
--                                `  └ ` output rows, `… +N lines`,
--                                `Exited (status N)` in exec_cell snapshots
--   diff_render.rs               `• Edited <path> (+a -r)`, indented diff rows
--   status_indicator_widget.rs   `Working (3s • esc to interrupt)`
--   chatwidget snapshots         `› ` composer prompt
-- Wording tagged "Mote" below is chosen here, not taken from upstream.
-- Tool shapes come from src/frontend/tool_presentation/group_context.rs.
local make_kit = require('./kit.lua')

local OUTPUT_ROWS = 5
local DIFF_ROWS = 8
local BRANCH = "  └ "
local CONT = "    "

---@type table<string, table<string, string>>
local VERBS = {
    shell = { running = "Running", success = "Ran", failed = "Failed", cancelled = "Cancelled", unresolved = "Ran" },
    codemode = { running = "Running", success = "Ran", failed = "Failed", cancelled = "Cancelled", unresolved = "Ran" },
    read = { running = "Reading", success = "Read", failed = "Read failed", cancelled = "Cancelled read", unresolved = "Read" },
    edit = { running = "Editing", success = "Edited", failed = "Edit failed", cancelled = "Cancelled edit", unresolved = "Edit unresolved" },
    write = { running = "Writing", success = "Wrote", failed = "Write failed", cancelled = "Cancelled write", unresolved = "Write unresolved" },
    generic = { running = "Calling", success = "Called", failed = "Call failed", cancelled = "Cancelled call", unresolved = "Call unresolved" },
}

---@type table<string, string>
local KIND_BY_NAME = { shell = "shell", read = "read", edit = "edit", write = "write", codemode = "codemode" }

return function(mote, opts)
        local kit = make_kit(mote)

        ---@param call MoteToolGroupCall
        ---@return string
        local function verb_of(call)
            local state = kit.state(call)
            if call.kind == "shell" and state == "failed" then
                local code = kit.exit_code(call)
                if code ~= nil then return "Exited (status " .. tostring(code) .. ")" end
            end
            local table_ = VERBS[call.kind] or VERBS.generic
            return table_[state] or table_.unresolved
        end

        ---@param call MoteToolGroupCall
        ---@param width integer
        ---@return MoteStyledSpan[]
        local function header_spans(call, width)
            local kind = call.kind
            local bullet = kit.span("• ", "text.muted")
            local verb = kit.span(verb_of(call), "text.primary", { bold = true })
            local lead = { bullet, verb, kit.span(" ", "text.primary") }
            local described = kit.verb(call)
            if described then
                -- `Started web-dev (npm run dev)`: the tool's own words.
                local argument, rest = kit.argument(call), kit.rest(call)
                local short = kit.concat({ bullet, kit.span(described, "text.primary", { bold = true }) },
                    argument ~= "" and { kit.span(" " .. argument, "tool.argument") } or {})
                return kit.choose(width,
                    kit.concat(short, rest ~= "" and { kit.span(" (" .. rest .. ")", "text.muted") } or {}),
                    short)
            end
            if kind == "read" or kind == "edit" or kind == "write" then
                local path = { kit.span(kit.argument(call), "tool.argument") }
                local counts = {}
                if kit.applied(call) then
                    counts = {
                        kit.span(" (", "text.muted"),
                        kit.span("+" .. tostring(math.floor(tonumber(call.added) or 0)), "diff.added"),
                        kit.span(" ", "text.muted"),
                        kit.span("-" .. tostring(math.floor(tonumber(call.removed) or 0)), "diff.removed"),
                        kit.span(")", "text.muted"),
                    }
                end
                return kit.choose(width,
                    kit.concat(lead, path, counts),
                    kit.concat(lead, path))
            end
            if kind == "shell" or kind == "codemode" then
                local text = kit.clean(call.command)
                if text == "" then text = kit.clean(call.code) end
                if text == "" then text = kit.argument(call) end
                local full = kit.concat(lead, { kit.span(text, "text.primary") })
                return kit.choose(width, full, kit.fit(full, width))
            end
            -- Unknown and MCP tools: `Called label(argument rest)`, every
            -- argument inside the parentheses.
            local title = kit.title(call)
            if kind == "mcp" then
                local server = kit.clean(call.server)
                if server ~= "" then title = server .. "." .. title end
            end
            local name = { kit.span(title, "tool.name", { bold = true }) }
            local argument = kit.argument(call)
            local rest = kit.rest(call)
            local function parens(inside)
                if #inside == 0 then return {} end
                return kit.concat({ kit.span("(", "text.muted") }, inside, { kit.span(")", "text.muted") })
            end
            local with_rest = parens(kit.concat(
                { kit.span(argument, "tool.argument") },
                argument ~= "" and rest ~= "" and { kit.span(" ", "text.muted") } or {},
                { kit.span(rest, "text.muted") }))
            local args = parens({ kit.span(argument, "tool.argument") })
            return kit.choose(width,
                kit.concat(lead, name, with_rest),
                kit.concat(lead, name, args),
                kit.concat({ bullet }, name, args),
                kit.concat({ bullet }, name))
        end

        ---@param call MoteToolGroupCall
        ---@param width integer
        ---@param expanded boolean
        ---@param token string
        ---@param first string
        ---@return MoteUiLine[]
        local function output_block(call, width, expanded, token, first)
            -- Head and tail with the middle counted, as upstream exec_cell does.
            local head, tail, hidden = kit.head_tail(kit.output_rows(call), (not expanded) and OUTPUT_ROWS or nil,
                kit.output_total(call), kit.output_tail(call))
            local out = {}
            local function add(row, lead)
                out[#out + 1] = kit.line(kit.fit({ kit.span(lead, "text.muted"), kit.span(row, token) }, width))
            end
            for index, row in ipairs(head) do add(row, index == 1 and first or CONT) end
            if hidden > 0 then
                out[#out + 1] = kit.line(kit.fit({ kit.span(CONT .. kit.more(hidden), "text.muted") }, width))
            end
            for _, row in ipairs(tail) do add(row, CONT) end
            return out
        end

        ---@param call MoteToolGroupCall
        ---@param width integer
        ---@param expanded boolean
        ---@return MoteUiLine[]
        local function entry_lines(call, width, expanded)
            local kind = call.kind
            local state = kit.state(call)
            local rows = kit.output_rows(call)
            local out = { kit.line(header_spans(call, width)) }
            if kind == "edit" or kind == "write" then
                if state == "success" then
                    for _, line in ipairs(kit.diff_lines(call, width, CONT, (not expanded) and DIFF_ROWS or nil)) do
                        out[#out + 1] = line
                    end
                elseif state ~= "running" then
                    out[#out + 1] = kit.line(kit.fit({ kit.span(BRANCH, "text.muted"), kit.span("not applied", "text.secondary") }, width))
                    if state == "failed" then
                        for _, line in ipairs(output_block(call, width, expanded, "text.primary", CONT)) do
                            out[#out + 1] = line
                        end
                    end
                end
            elseif state ~= "running" or #rows > 0 then
                local token = state == "failed" and "text.primary" or "text.secondary"
                for _, line in ipairs(output_block(call, width, expanded, token, BRANCH)) do
                    out[#out + 1] = line
                end
            end
            local nested = kit.nested(call)
            if nested ~= nil then
                local lead = #rows > 0 and CONT or BRANCH
                out[#out + 1] = kit.line(kit.fit({ kit.span(lead, "text.muted"), kit.span(nested, "text.muted") }, width))
                for _, line in ipairs(kit.child_lines(call, width, CONT .. "└ ")) do
                    out[#out + 1] = line
                end
            end
            if expanded then
                for _, line in ipairs(kit.detail_lines(call.detail, CONT, width)) do
                    out[#out + 1] = line
                end
            end
            return out
        end

        ---@param run MoteToolGroupCall[]
        ---@param width integer
        ---@return MoteUiLine[]
        local function explored_lines(run, width)
            local busy = false
            for _, call in ipairs(run) do
                if kit.state(call) == "running" then busy = true end
            end
            local verb = busy and "Exploring" or "Explored"
            local out = {
                kit.line(kit.fit({ kit.span("• ", "text.muted"), kit.span(verb, "text.primary", { bold = true }) }, width)),
            }
            for index, call in ipairs(run) do
                local lead = index == 1 and BRANCH or CONT
                out[#out + 1] = kit.line(kit.fit({
                    kit.span(lead, "text.muted"),
                    kit.span("Read ", "text.primary"),
                    kit.span(kit.argument(call), "tool.argument"),
                }, width))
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
            -- Codex separates cells with one blank row inside the group.
            local function block(lines)
                if #out > 0 then out[#out + 1] = { type = "blank" } end
                for _, line in ipairs(lines) do out[#out + 1] = line end
            end
            ---@type MoteToolGroupCall[]
            local run = {}
            for _, call in ipairs(calls) do
                local state = kit.state(call)
                if call.kind == "read" and (state == "running" or state == "success") then
                    run[#run + 1] = call
                else
                    if #run > 0 then
                        block(explored_lines(run, width))
                        run = {}
                    end
                    block(entry_lines(call, width, expanded))
                end
            end
            if #run > 0 then block(explored_lines(run, width)) end
            return out
        end

        -- Notices use Codex's event marks: `• ` for information, `■ ` for errors.
        mote.register_ui_notice(function(notice, ctx)
            local width = kit.width(ctx and ctx.width)
            local mark, token = "• ", "text.muted"
            if notice.level == "error" then mark, token = "■ ", "text.error" end
            local out = {}
            for text in tostring(notice.text):gmatch("[^\n]*") do
                for _, row in ipairs(kit.wrap(text, width - mote.ui.spans_width(mark))) do
                    local spans = { kit.span(mark, token), kit.span(row, "text.primary") }
                    out[#out + 1] = kit.line(kit.fit(spans, width))
                    mark = "  "
                end
            end
            return { lines = out }
        end)

        mote.register_ui_composer({
            prompt = "›",
            cursor = "▏",
            cursor_blink = true,
            border = false,
            gap_above = 1,
            background = "message.userBackground",
            padding = { top = 1, right = 1, bottom = 1, left = 1 },
        })

        mote.register_ui_messages(
            ---@param ctx MoteMessagesContext
            ---@return MoteUiReturn
            function(ctx)
                if ctx.role == "assistant" then
                    return {
                        { spans = { kit.span("• ", "text.muted") } },
                    }
                end
                return {
                    spans = { kit.span("› ", "message.user", { bold = true }) },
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
                return entry_lines(call, 240, false)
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
                local label = kit.clean(data.label)
                if label == "" then label = "Working" end
                if not data.retry and (tonumber(data.attempt) or 0) > 1 then
                    label = label .. " · attempt " .. tostring(math.floor(tonumber(data.attempt)))
                end
                local spans = { kit.span("• ", "text.muted"), kit.span(label, "text.primary", { bold = true }), kit.span(" (", "text.muted") }
                local secs = kit.elapsed(data.elapsed_ms)
                if secs ~= nil and not data.retry then spans[#spans + 1] = kit.span(secs .. " • ", "text.muted") end
                spans[#spans + 1] = kit.span((arg.shown and "ctrl+c" or "esc") .. " to interrupt)", "text.muted")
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
                        kit.span("↳ ", "text.muted"),
                        kit.span("paused · /resume-followups runs the queue", "text.muted"),
                    }, width))
                end
                for _, item in ipairs(pending) do
                    -- Steering has no number; follow-ups carry theirs.
                    local label = item.number and (item.number .. ". ") or ""
                    lines[#lines + 1] = kit.line(kit.fit({
                        kit.span("↳ ", "text.muted"),
                        kit.span(label .. kit.clean(item.text), "text.secondary"),
                    }, width))
                end
                return { lines = lines }
            end,
        })

        -- Footer: `model effort · directory · N% context left`. Shape from the
        -- codex-rs/tui status line and footer (`N% context left`); the joins
        -- and order are Mote's choice. Absent or unknown values are left out.
        return { margin = 0, activity = {
            separator = " • ",
            working = {
                frames = { "•" }, label = "Working", bold = true, around = { " (", ")" }, hint = "to interrupt",
                parts = { "attempt", "elapsed" }, tokens = { icon = "text.muted" },
            },
            summary = { prefix = "─ Worked for ", parts = { "elapsed", "status", "input", "output", "cache", "age" } },
        }, subagents = { widget = {
            frames = { "•" },
            rail = { row = "  ", last = "  " },
            tokens = { heading = "text.primary", mark = "text.muted", open = "text.primary" },
        } }, dock = {
            tokens = { selected = "text.primary", title = "text.primary" },
        }, ask = { widget = { preview = { border = { "┌", "─", "┐", "│", "└", "┘" } }, mark = "• ", marker = "› ", words = { waiting = "Waiting for you" }, tokens = { mark = "text.muted" } } }, todo = { widget = {
            rail = { row = "  ", last = "  " },
            icons = { done = "✔", active = "□", open = "□" },
            tokens = { heading = "text.primary", done_icon = "text.muted", active = "accent", open = "text.muted" },
        } }, queue = {
            header = false,
            marker = "› ",
            words = { steering = "↳ next · ", follow_up = "↳ " },
            tokens = { marker = "text.primary", selected = "text.primary" },
        }, line = {
            lines = { { left = { "model", "cwd", "context", "*" } } },
            items = {
                model = { token = "text.primary", render = kit.model_and_effort },
                context = { render = kit.context_left },
            },
        } }
end
