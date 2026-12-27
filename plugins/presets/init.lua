-- mote.ui.presets: the first-party looks behind one opt-in plugin.
--
-- Enable it in init.lua, optionally naming a look with `opts.preset`:
--
--     return { { name = "mote.ui.presets", opts = { preset = "quiet" } } }
--
-- Without `opts.preset`, the choice saved by `/preset` is used. With neither,
-- the look is `mote`: the native one with a working row and the queue.
--
-- Each look is a function `build(mote, opts)` that makes ordinary UI
-- registrations. A switch goes through `mote.ui.set_look`, so the previous
-- look's registrations are dropped as one unit. `mote` is this plugin's table,
-- so the look belongs to it. The plugin has no names that Rust knows; it uses
-- only the public API, and its modules are requirable from here as "./name.lua".
--
-- Other plugins add looks with the `add` export:
--
--     local add = mote.extensions.get("mote.ui.presets", "add")
--     add("loud", function(mote, opts) ... end)
--
-- Names are lowercase letters, digits and hyphens, and "mote" is reserved.
--
-- `mote.line` draws the footer. A look says how it wants that by returning
-- `{ line = <options of mote.line> }`, and how it wants the rows above the
-- composer with `widgets = <options of mote.widgets>`. `queue`,
-- `history`, `todo`, `ask`, `activity`, `dock` and `subagents` are the same for
-- those plugins, and `margin` is how many blank columns all of them have at the
-- sides, as in `mote.widgets`.

local NATIVE = "mote"
local SETTING = "preset"
local MAX_NAME = 32

local BUILT_IN = {
    { name = NATIVE, build = require("./activity.lua") },
    { name = "quiet", build = require("./quiet.lua") },
    { name = "codex", build = require("./codex.lua") },
    { name = "claude-code", build = require("./claude-code.lua") },
}

return {
    setup = function(opts)
        if type(opts) ~= "table" then opts = {} end

        ---@type string[]
        local order = {}
        ---@type table<string, fun(mote: table, opts: table): { line?: table, widgets?: table, queue?: table, history?: table, todo?: table, ask?: table, activity?: table, dock?: table, subagents?: table, margin?: integer|table }|nil>
        local builds = {}
        ---@type string|nil
        -- The native look is on until a preset is applied.
        local current = NATIVE
        -- What the look that is on returned.
        local drawn = {}
        -- A name from startup that no preset had yet; `add` applies it.
        ---@type string|nil
        local pending = nil

        for _, entry in ipairs(BUILT_IN) do
            order[#order + 1] = entry.name
            builds[entry.name] = entry.build
        end

        local function say(text, level)
            mote.ui.notify(text, { level = level or "info" })
        end

        local function known(name)
            return builds[name] ~= nil
        end

        local function valid()
            return table.concat(order, ", ")
        end

        -- Switch the look. The previous look stays when `set_look` raises.
        local function apply(name)
            local make, returned = builds[name], nil
            local ok, err = pcall(mote.ui.set_look, function() returned = make(mote, opts) end)
            if not ok then return false, tostring(err) end
            current, drawn = name, returned or {}
            return true
        end

        -- Startup choice: init.lua first, then the saved one.
        local origin = "init.lua"
        local wanted = opts.preset
        if wanted == nil then
            origin = "saved choice"
            wanted = mote.settings.get(SETTING)
        end
        apply(NATIVE)
        if wanted ~= nil and wanted ~= NATIVE then
            if type(wanted) ~= "string" or not known(wanted) then
                if type(wanted) == "string" then pending = wanted end
                say(string.format('%s names no preset "%s"; using mote (valid: %s)',
                    origin, tostring(wanted), valid()), "warning")
            else
                local ok, err = apply(wanted)
                if not ok then
                    say(string.format('preset "%s" did not load; using mote: %s', wanted, err), "error")
                end
            end
        end

        mote.register_command("preset", function(call)
            local args = call.arguments or {}
            if #args == 0 then
                local parts = {}
                for _, name in ipairs(order) do
                    parts[#parts + 1] = name == current and (name .. " (current)") or name
                end
                say("presets: " .. table.concat(parts, ", ") .. ". Switch with /preset <name>.")
                return
            end
            if #args > 1 then
                say("usage: /preset [name]", "warning")
                return
            end
            local name = args[1]
            if not known(name) then
                say(string.format('no preset "%s". Valid: %s', name, valid()), "warning")
                return
            end
            if name == current then
                say("preset " .. name .. " is already on")
                return
            end
            local ok, err = apply(name)
            if not ok then
                say(string.format('preset "%s" did not load, the previous look stays: %s', name, err), "error")
                return
            end
            local saved, save_err = mote.settings.set(SETTING, name)
            if saved then
                say("preset: " .. name)
            else
                say(string.format("preset: %s for this session, not saved: %s", name, tostring(save_err)), "warning")
            end
        end, {
            description = "List the UI presets, or switch to one",
            completions = function()
                local names = {}
                for index, name in ipairs(order) do names[index] = name end
                return names
            end,
        })

        ---@param name string
        ---@param build fun(mote: table, opts: table): { line?: table, widgets?: table, queue?: table, history?: table, todo?: table, ask?: table, activity?: table, dock?: table, subagents?: table, margin?: integer|table }|nil
        local function add(name, build)
            if type(name) ~= "string" or name == NATIVE or #name > MAX_NAME or not name:match("^[a-z][a-z0-9%-]*$") then
                error('preset names are lowercase letters, digits and hyphens, starting with a letter; "mote" is reserved', 2)
            end
            if builds[name] then
                error('preset "' .. name .. '" is already defined', 2)
            end
            if type(build) ~= "function" then
                error('preset "' .. name .. '" needs a build function', 2)
            end
            builds[name] = build
            order[#order + 1] = name
            if pending == name then
                pending = nil
                local ok, err = apply(name)
                if ok then
                    say("preset: " .. name)
                else
                    say(string.format('preset "%s" did not load: %s', name, err), "error")
                end
            end
        end
        mote.register_export("add", add)
        for _, name in ipairs({ "line", "widgets", "queue", "history", "todo", "ask", "activity", "dock", "subagents" }) do
            mote.register_export(name .. "_options", function() return drawn[name] end)
        end
        mote.register_export("margin", function() return drawn.margin end)
    end,
}
