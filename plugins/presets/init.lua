-- mote.ui.presets: `/preset` switches between looks, which are files such as
-- those in looks/. Copy one, change it, and add it with `opts.looks`:
--
--     { "mote.ui.presets", opts = { looks = { calm = require("./calm.lua") } } }
--
-- A look is a function of this plugin's `mote`. It registers the composer, the
-- messages and whatever else belongs to no plugin, and returns options for the
-- plugins that draw the rest, under their full names, or without `mote.` for
-- Mote's own. `margin` is how many blank columns all of them have at the sides. A switch goes through
-- `mote.ui.set_look`, so the registrations of the look before are dropped as
-- one. `mote`, the native look, has none of either.
--
-- `opts.preset` names the look to start with. Without it, the choice saved by
-- `/preset` is used, and `mote` without one. Other plugins add looks with the
-- `add` export, which takes a name and the function.

local NATIVE = "mote"
local SETTING = "preset"
local MAX_NAME = 32

local BUILT_IN = {
    { name = NATIVE, build = function() return {} end },
    { name = "quiet", build = require("./looks/quiet.lua") },
    { name = "codex", build = require("./looks/codex.lua") },
    { name = "claude-code", build = require("./looks/claude-code.lua") },
}

return {
    setup = function(opts)
        if type(opts) ~= "table" then opts = {} end

        ---@type string[]
        local order = {}
        ---@type table<string, MotePresetLook>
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
            local ok, err = pcall(mote.ui.set_look, function() returned = make(mote) end)
            if not ok then return false, tostring(err) end
            current, drawn = name, returned or {}
            return true
        end

        ---@param name string
        ---@param build MotePresetLook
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

        local own = {}
        for name in pairs(type(opts.looks) == "table" and opts.looks or {}) do own[#own + 1] = name end
        table.sort(own)
        for _, name in ipairs(own) do add(name, opts.looks[name]) end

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

        mote.commands.register("preset", function(call)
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

        mote.extensions.export("add", add)
        -- Mote's own plugins go by their short names in a look.
        mote.extensions.export("ui.options", function(owner)
            local options, short = drawn[owner], owner:match("^mote%.(.+)$")
            if options == nil and short then options = drawn[short] end
            return options
        end)
        mote.extensions.export("ui.margin", function() return { margin = drawn.margin } end)
    end,
}
