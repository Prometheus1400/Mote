-- Startup dashboard renderer for the bundled default preset.
return function(mote, h)
    local bounded_width, one_line = h.bounded_width, h.one_line
    local clip_spans, append_spans, sp = h.clip_spans, h.append_spans, h.sp
    local line_obj, display_width = h.line_obj, mote.ui.display_width
    local BOLD, DIM = h.bold, h.dim
local function render(ctx)
    local width = math.max(1, bounded_width(ctx.width, 80))
    ---@param value any?
    ---@return string
    local function fact(value)
        if type(value) ~= "string" then return "" end
        local text = (string.gsub(value, "[%z\1-\31\127]", " "))
        return one_line(text)
    end
    ---@param spans MoteStyledSpan[]
    ---@return MoteUiLine
    local function clipped(spans)
        return { spans = clip_spans(append_spans({}, spans), width) }
    end

    ---@type MoteUiLine[]
    local out = {}
    ---@type MoteStyledSpan[]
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
    local action, label = "/model", " choose model"
    if model ~= "" then
        out[#out + 1] = clipped({
            sp("model ", "text.muted", DIM),
            sp(model, "text.primary"),
            sp(" · connection ", "text.muted", DIM),
            sp(provider ~= "" and provider or "unknown", provider ~= "" and "text.secondary" or "text.muted"),
        })
    else
        action, label = "/login", " connect a model"
        out[#out + 1] = clipped({ sp("no model connected", "text.muted") })
    end

    if display_width(action .. label .. "   /help commands") <= width then
        out[#out + 1] = clipped({
            sp(action, "accent"),
            sp(label .. "   ", "text.muted"),
            sp("/help", "accent"),
            sp(" commands", "text.muted"),
        })
    else
        out[#out + 1] = clipped({
            sp(action, "accent"),
            sp(label, "text.muted"),
        })
        out[#out + 1] = clipped({
            sp("/help", "accent"),
            sp(" commands", "text.muted"),
        })
    end
    return out
end

    return render
end
