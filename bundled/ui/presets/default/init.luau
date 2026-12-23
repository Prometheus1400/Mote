-- The bundled preset is an ordinary plugin collection. setup registers
-- its surfaces through the same public mote.ui APIs available to user
-- plugins. Each surface returns structured component data or styled lines;
-- Rust owns measurement, layout, input and terminal writes.

local function line(text, token)
    return {
        spans = {
            { text = text or "", token = token or "text.primary" },
        },
    }
end

local function style(token, attributes)
    return { token = token, attributes = attributes or {} }
end

return {
    setup = function()
        mote.ui.composer(function(_ctx)
            return {
                prompt = "",
                placeholder = "Write a message…",
                cursor = "▏",
                border = false,
                max_rows = 6,
                menu_rows = 5,
                background = "message.userBackground",
                padding = { top = 1, right = 1, bottom = 1, left = 1 },
            }
        end)
        mote.ui.messages(function(ctx)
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
        end)
        mote.ui.tools(function(ctx)
            local glyphs = {
                running = "▸",
                success = "▸",
                error = "✗",
                interrupted = "⊘",
                unresolved = "?",
            }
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
        end)
        mote.ui.status(function(_ctx)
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
        end)
        mote.ui.picker(function(ctx)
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
        end)
        mote.ui.markdown(function(_ctx)
            return {
                body = style("message.assistant"),
                heading = style("markdown.heading", { bold = true }),
                strong = { bold = true },
                emphasis = { italic = true },
                strikethrough = { dim = true },
                inline_code = style("markdown.code"),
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
        end)
    end,
}
