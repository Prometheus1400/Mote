-- Vim editing for the composer.
--
-- It registers one composer editor through the public API and owns everything
-- about Vim: Mote only applies the edits it returns and draws the cursor and
-- label it asks for. See README.md for the keys and options.
--
--   buffer.lua       the draft as graphemes, lines and character classes
--   motions.lua      cursor motions
--   textobjects.lua  `iw`, `a"`, `i{` and the rest
--   commands.lua     operators and commands that change the draft
--   init.lua         modes, key parsing and what Mote gets back

local Buffer = require("./buffer.lua")
local motions = require("./motions.lua")
local objects = require("./textobjects.lua")
local actions = require("./commands.lua")

local MAX_COUNT = 999

-- Keys with a name that act as a Normal-mode command.
local NAMED = {
    left = "h",
    right = "l",
    up = "k",
    down = "j",
    home = "0",
    ["end"] = "$",
    backspace = "h",
    ["ctrl+h"] = "h",
    delete = "x",
}

-- Mote's own editing keys. Outside Insert mode they would type or delete.
local SWALLOWED = {
    tab = true,
    ["ctrl+j"] = true,
    ["shift+enter"] = true,
    ["ctrl+shift+enter"] = true,
    ["ctrl+w"] = true,
    ["ctrl+u"] = true,
    ["ctrl+k"] = true,
    ["ctrl+y"] = true,
    ["ctrl+backspace"] = true,
    ["ctrl+delete"] = true,
    ["alt+backspace"] = true,
    ["alt+delete"] = true,
    ["alt+d"] = true,
}

local ENTER = { enter = true, ["alt+enter"] = true, ["ctrl+enter"] = true, ["meta+enter"] = true }
local FIND = { f = true, F = true, t = true, T = true }
local OPERATORS = { d = true, c = true, y = true }

-- Visual-mode keys and the operator they run. `true` means whole lines.
local VISUAL_OPERATORS = {
    d = { "d" }, x = { "d" }, c = { "c" }, s = { "c" }, y = { "y" },
    D = { "d", true }, X = { "d", true }, C = { "c", true }, S = { "c", true }, R = { "c", true }, Y = { "y", true },
    p = { "p" }, P = { "p" }, J = { "J" }, u = { "u" }, U = { "U" }, ["~"] = { "~" },
}

-- What the composer shows in each mode, unless `opts.labels` says otherwise.
local LABELS = { normal = "NORMAL", visual = "VISUAL", lines = "V-LINE" }

local DEFER = { handled = false }

-- What `opts.keys` can bind, by mode.
local BINDABLE = { insert = { normal_mode = true } }

---@param opts? {keys?: {insert?: table<string, "normal_mode">}, key_timeout_ms?: integer, labels?: table<"normal"|"visual"|"lines", string|false>}
---@return table<string, table<string, string>> bindings by mode, then by keys
---@return integer timeout
---@return table<string, string|false> labels
local function read_options(opts)
    opts = opts or {}
    local bindings = { insert = {} }
    if opts.keys ~= nil and type(opts.keys) ~= "table" then error("vim: keys must be a table of modes") end
    for mode, keys in pairs(opts.keys or {}) do
        local actions_here = BINDABLE[mode]
        if not actions_here then error(("vim: keys has no mode %q; use insert"):format(tostring(mode))) end
        if type(keys) ~= "table" then error(("vim: keys.%s must be a table"):format(mode)) end
        for pair, action in pairs(keys) do
            if type(pair) ~= "string" or not pair:match("^[!-~][!-~]$") then
                error(("vim: keys.%s: %q must be two characters, such as \"jj\""):format(mode, tostring(pair)))
            end
            if not actions_here[action] then
                error(("vim: keys.%s.%s: no action %q; use normal_mode"):format(mode, pair, tostring(action)))
            end
            bindings[mode][pair] = action
        end
    end
    local timeout = opts.key_timeout_ms or 250
    if type(timeout) ~= "number" or timeout < 1 or timeout % 1 ~= 0 then
        error("vim: key_timeout_ms must be a whole number of milliseconds above 0")
    end
    local labels = {}
    for mode, label in pairs(LABELS) do labels[mode] = label end
    if opts.labels ~= nil and type(opts.labels) ~= "table" then error("vim: labels must be a table of modes") end
    for mode, label in pairs(opts.labels or {}) do
        if not LABELS[mode] then error(("vim: labels has no mode %q; use normal, visual or lines"):format(tostring(mode))) end
        if label ~= false and type(label) ~= "string" then error(("vim: labels.%s must be a text or false"):format(mode)) end
        labels[mode] = label
    end
    return bindings, timeout, labels
end

local function setup(opts)
    local bindings, key_timeout, labels = read_options(opts)
    local starts = {} -- first characters of the Insert mode bindings
    for pair in pairs(bindings.insert) do starts[pair:sub(1, 1)] = true end

    ---@type "insert"|"normal"|"visual"|"lines"
    local mode = "insert"
    local epoch = nil ---@type integer?
    local pending = nil ---@type {digits: string, first: string, op: string?, wait: string?, around: boolean?}?
    local registers = {} ---@type {unnamed: VimRegister?}
    local find = nil ---@type {key: string, char: string}?
    local last = nil ---@type VimCommand? for `.`
    local session = nil ---@type {command: VimCommand, before: string, after: string, count: integer, separator: string}?
    local anchor = 0 -- the end of a Visual selection that stays put
    local column = nil ---@type number? the column `j` and `k` aim for
    local first_key = nil ---@type {text: string, draft: string, cursor: integer}? the first key of a binding

    local cached = nil ---@type VimBuffer?
    local function buffer(text)
        if cached == nil or cached.text ~= text then
            cached = Buffer.new(text, mote.text.graphemes)
        end
        return cached
    end

    ---Every reply outside Insert mode: the cursor or selection, and the look.
    local function show(edit, undo_group)
        local buf = edit.buf
        cached = buf
        local ops = edit.ops
        if mode == "normal" then
            ops[#ops + 1] = { op = "set_cursor", index = buf:offset(edit.pos) }
        else
            local from, to = math.min(anchor, edit.pos), math.max(anchor, edit.pos)
            if mode == "lines" then
                from, to = buf:line_start(from), buf:line_end(to)
            else
                to = math.min(to + 1, buf.n)
            end
            ops[#ops + 1] = {
                op = "set_selection",
                anchor = buf:offset(from),
                head = buf:offset(to),
                cursor = buf:offset(edit.pos),
            }
        end
        return {
            ops = ops,
            undo_group = undo_group,
            menu = "dismiss",
            presentation = { cursor = "block", label = labels[mode] or nil },
        }
    end

    -- Insert mode ------------------------------------------------------------

    ---Enter Insert mode with what `edit` did so far as the start of one undo
    ---step, remembering the text around the cursor to see what gets typed.
    local function enter_insert(edit, command)
        local buf = edit.buf
        mode, first_key = "insert", nil
        session = {
            command = command,
            before = buf:sub(0, edit.pos),
            after = buf:sub(edit.pos, buf.n),
            count = edit.insert.count,
            separator = edit.insert.separator,
        }
        edit.ops[#edit.ops + 1] = { op = "set_cursor", index = buf:offset(edit.pos) }
        return { ops = edit.ops, undo_group = "begin", menu = "dismiss", presentation = {} }
    end

    ---What was typed since `enter_insert`, or nil when the text around it
    ---changed too.
    local function typed(text)
        local before, after = session.before, session.after
        if #text < #before + #after or text:sub(1, #before) ~= before then return nil end
        if after ~= "" and text:sub(-#after) ~= after then return nil end
        return text:sub(#before + 1, #text - #after)
    end

    local function leave_insert(ctx, drop_first_key)
        local buf = buffer(ctx.draft)
        local pos = buf:index(ctx.cursor)
        local edit = actions.Edit.new(mote.text.graphemes, buf, pos)
        if drop_first_key then pos = edit:replace(pos - 1, pos, "") end
        if session then
            local text = typed(edit.buf.text)
            local command = session.command
            command.text = text
            last = text and command or nil
            if text and text ~= "" and session.count > 1 then
                local at = edit.buf:index(utf8.len(session.before .. text))
                _, pos = edit:replace(at, at, (session.separator .. text):rep(session.count - 1))
            end
        end
        edit:leave_insert(pos)
        mode, session, first_key, column = "normal", nil, nil, nil
        return show(edit, "end")
    end

    ---What each bindable action does, given that its first key was typed.
    local insert_actions = {
        normal_mode = function(ctx) return leave_insert(ctx, true) end,
    }

    local function insert_key(ctx, key, text)
        if key == "escape" then return leave_insert(ctx, false) end
        local pressed = first_key
        first_key = nil
        if text == nil or ctx.selection then return DEFER end
        if pressed and ctx.draft == pressed.draft and ctx.cursor == pressed.cursor then
            local action = bindings.insert[pressed.text .. text]
            if action then return insert_actions[action](ctx) end
        end
        if starts[text] then
            -- Let it be typed. If the second key follows in time, it is
            -- taken back.
            local at = utf8.offset(ctx.draft, ctx.cursor + 1)
            first_key = { text = text, draft = ctx.draft:sub(1, at - 1) .. text .. ctx.draft:sub(at), cursor = ctx.cursor + 1 }
            mote.ui.after("vim-keys", key_timeout, function() first_key = nil end)
        end
        return DEFER
    end

    -- Commands ---------------------------------------------------------------

    ---Feed one key to the command being typed. Returns the command when it is
    ---complete, "wait" when it needs more, or nil when it is not a command.
    ---@param key string
    ---@param named boolean a key such as Home rather than typed text
    ---@return VimCommand|"wait"|nil
    local function parse(key, named)
        pending = pending or { digits = "", first = "" }
        local state = pending
        local function command(fields)
            pending = nil
            fields.op = fields.op or state.op
            if state.digits ~= "" or state.first ~= "" then
                local product = (tonumber(state.first) or 1) * (tonumber(state.digits) or 1)
                fields.count = math.tointeger(math.min(product, MAX_COUNT))
            end
            return fields
        end
        local wait = state.wait
        if wait then
            if wait == "g" then
                if key == "g" then return command({ key = "gg" }) end
            elseif wait == "object" then
                if objects[key] then return command({ key = key, object = true, around = state.around }) end
            elseif not named then
                return command({ key = wait, arg = key })
            end
            pending = nil
            return nil
        end
        if not named and key:match("^%d$") and (key ~= "0" or state.digits ~= "") then
            state.digits = (state.digits .. key):sub(1, 6)
            return "wait"
        end
        local visual = mode ~= "normal"
        if not visual and OPERATORS[key] then
            if state.op == key then return command({ key = "line" }) end
            if state.op == nil then
                state.op, state.first, state.digits = key, state.digits, ""
                return "wait"
            end
        elseif key == "g" or FIND[key] or key == "r" and state.op == nil then
            state.wait = key
            return "wait"
        elseif (key == "i" or key == "a") and (visual or state.op) then
            state.wait, state.around = "object", key == "a"
            return "wait"
        elseif #key == 1 and motions[key] or key == ";" or key == "," then
            return command({ key = key })
        elseif state.op == nil then
            local short = not visual and actions.shorthand[key]
            if short then return command({ op = short[1], key = short[2] }) end
            return command({ key = key })
        end
        pending = nil
        return nil
    end

    ---`j` and `k`: move by row as drawn, keeping the column.
    local function move_rows(buf, pos, rows, count)
        local offset, row = buf:offset(pos), 1
        while rows[row + 1] and rows[row + 1].start <= offset do row = row + 1 end
        local function width(from, to) return mote.ui.display_width(buf:sub(from, to)) end
        local aim = column or width(buf:index(rows[row].start), pos)
        local target = rows[math.max(1, math.min(row + count, #rows))]
        local at = buf:index(target.start)
        local stop = math.max(at, buf:index(target["end"]) - 1)
        local used = 0
        while at < stop do
            used = used + width(at, at + 1)
            if used > aim then break end
            at = at + 1
        end
        return at, aim
    end

    ---Where a motion goes, for moving the cursor rather than for an operator.
    local function destination(ctx, buf, pos, command)
        if command.key == "j" or command.key == "k" then
            local count = command.count or 1
            pos, column = move_rows(buf, pos, ctx.rows, command.key == "j" and count or -count)
            return pos
        end
        column = command.key == "$" and math.huge or nil
        if FIND[command.key] then find = { key = command.key, char = command.arg } end
        local target = actions.move(buf, pos, command, find)
        return buf:clamp(target or pos)
    end

    ---On the first or last row, `k` and `j` walk earlier prompts, as Up and
    ---Down do in Insert mode. A count stays a motion.
    local function recall_op(ctx, buf, pos, command)
        if command.count then return nil end
        local offset = buf:offset(pos)
        if command.key == "k" and (#ctx.rows < 2 or offset < ctx.rows[2].start) then
            return "history_previous"
        end
        if command.key == "j" and offset >= ctx.rows[#ctx.rows].start then
            return "history_next"
        end
    end

    local function is_motion(command)
        return motions[command.key] ~= nil or command.key == ";" or command.key == ","
    end

    ---Run a command that changes the draft, as typed or for `.`.
    local function change(edit, command)
        if FIND[command.key] then find = { key = command.key, char = command.arg } end
        if not command.size then return actions.run(edit, command, registers, find) end
        local buf, from = edit.buf, edit.pos
        local to = command.lines and buf:line_offset(from, command.size - 1) or math.min(from + command.size, buf.n)
        return actions.run_visual(edit, command, from, to, registers)
    end

    ---The reply for an edit that has been made.
    local function finish(edit, command, repeats)
        local changed = #edit.ops > 0
        if edit.insert then
            if not repeats then return enter_insert(edit, command) end
            edit:type(command.text or "")
            changed = #edit.ops > 0
        elseif changed and not repeats then
            last = command
        end
        return show(edit, changed and "begin_end" or nil)
    end

    local function normal_command(ctx, edit, command)
        local key = command.key
        if command.op == nil then
            if key == "v" or key == "V" then
                mode, anchor = key == "v" and "visual" or "lines", edit.pos
                return show(edit)
            elseif key == "u" or key == "ctrl+r" then
                local ops = {}
                for _ = 1, command.count or 1 do
                    ops[#ops + 1] = { op = key == "u" and "undo" or "redo" }
                end
                ops[#ops + 1] = { op = "clear_selection" }
                return {
                    ops = ops,
                    menu = "dismiss",
                    presentation = { cursor = "block", label = labels.normal or nil },
                }
            elseif key == "." then
                if last then
                    if command.count then last.count = command.count end
                    if change(edit, last) then return finish(edit, last, true) end
                end
                return show(edit)
            elseif is_motion(command) then
                local op = recall_op(ctx, edit.buf, edit.pos, command)
                if op then
                    column = nil
                    return {
                        ops = { { op = op } },
                        menu = "dismiss",
                        presentation = { cursor = "block", label = LABELS.normal },
                    }
                end
                edit.pos = destination(ctx, edit.buf, edit.pos, command)
                return show(edit)
            elseif not actions.commands[key] then
                return show(edit)
            end
        end
        column = nil
        if change(edit, command) then return finish(edit, command, false) end
        return show(edit)
    end

    local function visual_command(ctx, edit, command)
        local key, buf = command.key, edit.buf
        if command.object then
            local from, to, lines = objects[key](buf, edit.pos, command.count or 1, command.around)
            if from and to > from then
                if anchor == edit.pos then anchor = from end
                if lines then mode = "lines" end
                edit.pos = buf:clamp(to - 1)
            end
            return show(edit)
        elseif key == "v" or key == "V" then
            local wanted = key == "v" and "visual" or "lines"
            mode = mode == wanted and "normal" or wanted
            return show(edit)
        elseif key == "o" then
            anchor, edit.pos = edit.pos, anchor
            return show(edit)
        elseif is_motion(command) then
            edit.pos = destination(ctx, buf, edit.pos, command)
            return show(edit)
        end
        local operator = key == "r" and { "r" } or VISUAL_OPERATORS[key]
        if operator == nil then return show(edit) end
        local lines = mode == "lines" or operator[2] or false
        local from, to = math.min(anchor, edit.pos), math.max(anchor, edit.pos)
        local size = 1
        if lines then
            for i = from, to - 1 do
                if buf:is_newline(i) then size = size + 1 end
            end
        else
            to = math.min(to + 1, buf.n)
            size = to - from
        end
        local done = { key = key, op = operator[1], arg = command.arg, lines = lines, size = size }
        mode, column = "normal", nil
        if actions.run_visual(edit, done, from, to, registers) then return finish(edit, done, false) end
        return show(edit)
    end

    ---Text pasted outside Insert mode goes in at the cursor, or replaces the
    ---selection.
    local function paste(edit, text)
        text = text:gsub("\r\n?", "\n")
        local buf = edit.buf
        local from, to = edit.pos, edit.pos
        if mode == "lines" then
            from, to = buf:line_start(math.min(anchor, to)), buf:line_end(math.max(anchor, to))
        elseif mode == "visual" then
            from, to = math.min(anchor, to), math.min(math.max(anchor, to) + 1, buf.n)
        elseif from == buf:last_column(from) then
            from = buf:line_end(from)
            to = from
        end
        mode, column = "normal", nil
        local _, stop = edit:replace(from, to, text)
        edit:leave_insert(stop)
        return show(edit, "begin_end")
    end

    local function command_key(ctx, key, text)
        local buf = buffer(ctx.draft)
        local pos = buf:clamp(buf:index(ctx.cursor))
        -- Something else moved the cursor and dropped the selection.
        if mode ~= "normal" and not ctx.selection then mode = "normal" end
        local edit = actions.Edit.new(mote.text.graphemes, buf, pos)
        local waiting = pending

        if key == "escape" then
            pending = nil
            if waiting == nil and mode == "normal" then
                -- Mote stops a running turn. With no turn it would clear the
                -- draft, so only an empty one is left to it.
                if ctx.turn_active or ctx.draft == "" then return DEFER end
            end
            mode = "normal"
            return show(edit)
        end
        if key == "paste" then
            pending = nil
            return text and paste(edit, text) or DEFER
        end
        if ENTER[key] then
            pending = nil
            if key == "enter" and waiting and waiting.wait == "r" then
                waiting.wait, pending = "r", waiting
                key, text = "\n", "\n"
            elseif waiting or mode ~= "normal" then
                return show(edit)
            else
                return DEFER
            end
        end

        local named = text == nil
        if named then
            if key ~= "ctrl+r" then
                if NAMED[key] == nil then
                    pending = nil
                    if waiting or SWALLOWED[key] then return show(edit) end
                    return DEFER
                end
                key = NAMED[key]
            end
        else
            key = text
        end
        if key == " " and not (waiting and waiting.wait) then key = "l" end

        local command = parse(key, named)
        if command == "wait" or command == nil then return show(edit) end
        if mode == "normal" then return normal_command(ctx, edit, command) end
        return visual_command(ctx, edit, command)
    end

    mote.ui.register_editor(function(ctx)
        if ctx.draft_epoch ~= epoch then
            -- A new draft: start as after a submit. The register, the last
            -- change and the last find carry over.
            epoch = ctx.draft_epoch
            mode, pending, session, first_key, column = "insert", nil, nil, nil, nil
        end
        local key = ctx.key == "ctrl+[" and "escape" or ctx.key
        local text = ctx.text
        if text and key ~= "paste" and key:find("+", 1, true) and key ~= "+" then text = nil end
        if mode == "insert" then
            return insert_key(ctx, key, key ~= "paste" and text or nil)
        end
        return command_key(ctx, key, text)
    end)
end

return { setup = setup }
