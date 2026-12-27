-- quiet: routine tool calls collapse into one summary row.
local activity = require('./activity.lua')
local make_startup = require('./quiet/startup.lua')
local make_tools = require('./quiet/tools.lua')

---@param value table
---@return boolean
local function is_list(value)
    local count = 0
    for key in pairs(value) do
        if type(key) ~= "number" or key < 1 or key % 1 ~= 0 then return false end
        count = count + 1
    end
    return count > 0
end

---@param value any
---@return any
local function copy_table(value)
    if type(value) ~= "table" then return value end
    local out = {}
    for key, item in pairs(value) do out[key] = copy_table(item) end
    return out
end

---@param base any
---@param override any
---@return any
local function merge_table(base, override)
    if type(override) ~= "table" then return copy_table(base) end
    if is_list(override) then return copy_table(override) end
    local out = {}
    if type(base) == "table" and not is_list(base) then
        for key, item in pairs(base) do out[key] = copy_table(item) end
    end
    for key, item in pairs(override) do
        if type(item) == "table" and type(out[key]) == "table"
            and not is_list(item) and not is_list(out[key]) then
            out[key] = merge_table(out[key], item)
        else
            out[key] = copy_table(item)
        end
    end
    return out
end

local BASE_COMPOSER = {
    prompt = "",
    cursor = "▏",
    cursor_blink = true,
    border = false,
    gap_above = 1,
    background = "message.userBackground",
    padding = { top = 1, right = 1, bottom = 1, left = 1 },
}

return function(mote, opts)
        if type(opts) ~= "table" then opts = {} end
        local composer_config = merge_table(BASE_COMPOSER, opts.composer)
        local picker_options = type(opts.picker) == "table" and opts.picker or {}
        local startup_options = type(opts.startup) == "table" and opts.startup or {}
        activity(mote)
        local tool_renderer, helper_exports = make_tools(mote, opts)
        local startup_renderer = make_startup(mote, helper_exports)
        if startup_options.enabled ~= false then
            mote.register_ui_startup(
                ---@param ctx MoteStartupContext?
                ---@return MoteUiLine[]
                function(ctx)
                    return startup_renderer(ctx or {})
                end
            )
        end
        mote.register_ui_composer(composer_config)
        mote.register_ui_messages(
            ---@param ctx MoteMessagesContext
            ---@return MoteUiReturn
            function(ctx)
            -- Display-only role prefix lines; Rust renders the message body.
            if ctx.role == "assistant" then
                -- Separation between blocks is Rust's; this only sets the indent.
                return {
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
        mote.register_ui_tools(
            ---@param ctx MoteToolsContext
            ---@return MoteUiReturn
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
            ---@type MoteStyledSpan[]
            local spans = {
                { text = glyph .. " ", token = glyph_token },
                { text = ctx.verb or ctx.name or "", token = "tool.name" },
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
            -- No box or bottom padding, and nested child rows stay directly
            -- attached. Blank rows between blocks come from the core.
            return {
                { spans = spans, padding = { left = 1 } },
            }
            end
        )
        mote.register_ui_tool_group(
            ---@param ctx MoteToolGroupContext?
            ---@return MoteUiReturn
            function(ctx)
                return tool_renderer(ctx or {})
            end
        )
        mote.register_ui_picker(
            ---@param ctx MotePickerContext?
            ---@return MotePickerStyle
            function(ctx)
                local config = merge_table({}, picker_options)
                if picker_options.title == nil then
                    config.title = (ctx and ctx.title) or "Select model"
                end
                return config
            end
        )
        mote.register_ui_markdown(type(opts.markdown) == "table" and opts.markdown or {})
        return { line = { lines = { {
            left = { "cwd", "branch", "*" },
            right = { "provider", "model", "effort", "context", "elapsed", "queued" },
        } } } }
end
