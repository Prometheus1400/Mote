-- Commands that change the draft. An `Edit` collects what one command does:
-- the edit operations for Mote, and the buffer and cursor as they will be
-- once Mote has applied them, so that a command can build on its own edits.

local Buffer = require("./buffer.lua")
local motions = require("./motions.lua")
local objects = require("./textobjects.lua")

---@class VimRegister
---@field text string
---@field lines boolean

---@class VimCommand
---@field key string the command or motion
---@field op? string "d", "c", "y", or in Visual mode also "~", "u", "U", "p", "r", "J"
---@field arg? string the character for `f`, `t` and `r`
---@field count? integer
---@field object? boolean `key` names a text object
---@field around? boolean
---@field size? integer Visual mode: how much was selected, for `.`
---@field lines? boolean Visual mode: whole lines
---@field text? string what was typed in the Insert mode it started

---@class VimEdit
---@field buf VimBuffer
---@field pos integer
---@field ops MoteEditOp[]
---@field insert? {count: integer, separator: string} set when Insert mode follows
local Edit = {}
Edit.__index = Edit

---@param graphemes fun(text: string): string[]
---@param buf VimBuffer
---@param pos integer
---@return VimEdit
function Edit.new(graphemes, buf, pos)
    return setmetatable({ graphemes = graphemes, buf = buf, pos = pos, ops = {} }, Edit)
end

---Replace `[from, to)`. Returns where the new text starts and ends.
function Edit:replace(from, to, text)
    local buf = self.buf
    local start = buf:offset(from)
    if from == to and text == "" then return from, to end
    self.ops[#self.ops + 1] = {
        op = "replace_range",
        start = start,
        ["end"] = buf:offset(to),
        text = text,
    }
    self.buf = Buffer.new(buf:sub(0, from) .. text .. buf:sub(to, buf.n), self.graphemes)
    return self.buf:index(start), self.buf:index(start + utf8.len(text))
end

function Edit:start_insert(pos, count, separator)
    self.pos = pos
    self.insert = { count = count or 1, separator = separator or "" }
end

---Type `text` as Insert mode would have, and leave Insert mode.
function Edit:type(text)
    local insert = self.insert
    self.insert = nil
    local _, last = self:replace(self.pos, self.pos, text .. (insert.separator .. text):rep(insert.count - 1))
    self:leave_insert(last)
end

---The cursor steps back onto the last typed character.
function Edit:leave_insert(pos)
    self.pos = pos > self.buf:line_start(pos) and pos - 1 or pos
end

local function swap_case(text)
    return (text:gsub("%a", function(c)
        return c == c:upper() and c:lower() or c:upper()
    end))
end

---Apply an operator to `[from, to)`, or to the lines holding `from` and `to`.
---@param registers {unnamed: VimRegister?}
function Edit:operate(op, from, to, lines, registers)
    local buf = self.buf
    if lines then
        from, to = buf:line_start(from), buf:line_end(to)
    end
    if op == "d" or op == "c" or op == "y" then
        registers.unnamed = { text = buf:sub(from, to) .. (lines and "\n" or ""), lines = lines }
    end
    if op == "d" then
        if not lines then
            self.pos = self.buf:clamp((self:replace(from, to, "")))
            self.pos = self.buf:clamp(self.pos)
            return
        end
        -- The last line has no newline of its own, so the one before it goes.
        if to < buf.n then
            to = to + 1
        elseif from > 0 then
            from = from - 1
        end
        local at = self:replace(from, to, "")
        self.pos = self.buf:first_text(at)
    elseif op == "c" then
        self:start_insert((self:replace(from, to, "")))
    elseif op == "~" or op == "u" or op == "U" then
        local text = buf:sub(from, to)
        if op == "u" then text = text:lower() elseif op == "U" then text = text:upper() else text = swap_case(text) end
        self:replace(from, to, text)
        self.pos = from
    end
end

---What an operator covers for a motion.
---@return integer? from, integer? to, boolean? lines
local function motion_range(buf, pos, target, span, key)
    local from, to = math.min(pos, target), math.max(pos, target)
    if span == "lines" then return from, to, true end
    if span == "inclusive" then return from, to + 1, false end
    local line = buf:line_start(to)
    if line > from then
        if key == "w" or key == "W" then
            -- The last word's line end stops `dw`, not the next line's text.
            local text = line
            while text < to and buf:is_blank(text) do text = text + 1 end
            if text == to then to = math.max(from, line - 1) end
        elseif line == to then
            -- Ending before a line's first character means ending on the line
            -- above, or taking whole lines when starting at a line's text.
            if from <= buf:first_text(from) then return from, to - 1, true end
            to = to - 1
        end
    end
    return from, to, false
end

---@type table<string, fun(edit: VimEdit, count: integer, arg: string?, registers: table): boolean?>
local commands = {}

function commands.i(edit, count) edit:start_insert(edit.pos, count) end

function commands.a(edit, count)
    edit:start_insert(math.min(edit.pos + 1, edit.buf:line_end(edit.pos)), count)
end

function commands.I(edit, count) edit:start_insert(edit.buf:first_text(edit.pos), count) end

function commands.A(edit, count) edit:start_insert(edit.buf:line_end(edit.pos), count) end

function commands.o(edit, count)
    local at = edit.buf:line_end(edit.pos)
    local _, last = edit:replace(at, at, "\n")
    edit:start_insert(last, count, "\n")
end

function commands.O(edit, count)
    local at = edit.buf:line_start(edit.pos)
    edit:start_insert((edit:replace(at, at, "\n")), count, "\n")
end

function commands.r(edit, count, char)
    local to = edit.pos + count
    if to > edit.buf:line_end(edit.pos) then return false end
    if char == "\n" then
        local _, last = edit:replace(edit.pos, to, "\n")
        edit.pos = last
    else
        local _, last = edit:replace(edit.pos, to, char:rep(count))
        edit.pos = last - 1
    end
end

commands["~"] = function(edit, count)
    local to = math.min(edit.pos + count, edit.buf:line_end(edit.pos))
    if to == edit.pos then return false end
    local _, last = edit:replace(edit.pos, to, swap_case(edit.buf:sub(edit.pos, to)))
    edit.pos = edit.buf:clamp(last)
end

function commands.J(edit, count)
    for _ = 1, math.max(1, count - 1) do
        local buf = edit.buf
        local at = buf:line_end(edit.pos)
        if at == buf.n then break end
        local to = at + 1
        while buf:is_blank(to) do to = to + 1 end
        local next = buf:at(to)
        local space = " "
        if next == nil or next == "\n" or next == ")" or at == buf:line_start(at) or buf:is_blank(at - 1) then
            space = ""
        end
        edit.pos = edit:replace(at, to, space)
    end
    edit.pos = edit.buf:clamp(edit.pos)
end

local function put(edit, count, register, after)
    if register == nil then return false end
    local text = register.text:rep(count)
    if text == "" then return false end
    local buf = edit.buf
    if register.lines and after then
        local at = buf:line_end(edit.pos)
        local start = edit:replace(at, at, "\n" .. text:sub(1, -2))
        edit.pos = edit.buf:first_text(start + 1)
    elseif register.lines then
        local at = buf:line_start(edit.pos)
        edit.pos = edit.buf:first_text((edit:replace(at, at, text)))
        edit.pos = edit.buf:first_text(at)
    else
        local at = after and math.min(edit.pos + 1, buf:line_end(edit.pos)) or edit.pos
        local first, last = edit:replace(at, at, text)
        edit.pos = text:find("\n", 1, true) and first or last - 1
    end
end

function commands.p(edit, count, _, registers) return put(edit, count, registers.unnamed, true) end

function commands.P(edit, count, _, registers) return put(edit, count, registers.unnamed, false) end

-- Commands that are an operator with a fixed motion.
local SHORTHAND = {
    x = { "d", "l" },
    X = { "d", "h" },
    D = { "d", "$" },
    C = { "c", "$" },
    s = { "c", "l" },
    S = { "c", "line" },
    Y = { "y", "line" },
}

---The target of a motion, and how an operator uses it.
---@param find {key: string, char: string}? the last `f`, `F`, `t` or `T`
---@return integer?, VimSpan?
local function move(buf, pos, command, find)
    local count = command.count or 1
    if command.key == ";" or command.key == "," then
        return motions.repeat_find(buf, pos, count, find, command.key == ",")
    end
    return motions[command.key](buf, pos, count, command.arg, command.count ~= nil)
end

---Run a command that changes the draft or yanks. Returns false when it cannot
---be done, and then nothing has changed.
---@param edit VimEdit
---@param command VimCommand
---@param registers {unnamed: VimRegister?}
---@param find {key: string, char: string}?
---@return boolean
local function run(edit, command, registers, find)
    local buf, pos = edit.buf, edit.pos
    if command.op == nil then
        return commands[command.key](edit, command.count or 1, command.arg, registers) ~= false
    end
    local from, to, lines
    if command.object then
        from, to, lines = objects[command.key](buf, pos, command.count or 1, command.around)
        if from == nil then return false end
    else
        local target, span
        if command.op == "c" and (command.key == "w" or command.key == "W") then
            target, span = motions.change_word(buf, pos, command.count or 1, command.key == "W")
        else
            target, span = move(buf, pos, command, find)
        end
        if target == nil then
            -- `s` on an empty line has nothing to delete but still inserts.
            if command.op ~= "c" or command.key ~= "l" then return false end
            target, span = pos, "exclusive"
        end
        from, to, lines = motion_range(buf, pos, target, span, command.key)
    end
    if from == to and not lines and command.op ~= "c" then return false end
    edit:operate(command.op, from, to, lines, registers)
    if command.op == "y" then
        -- `yy` and `yj` leave the cursor; anything reaching back moves it.
        edit.pos = buf:clamp(lines and from == buf:line_start(from) and from < buf:line_start(pos) and from
            or lines and pos or from)
    end
    return true
end

---Run a Visual-mode operator over `[from, to)`, or the lines holding them.
---@param edit VimEdit
---@param command VimCommand
---@param registers {unnamed: VimRegister?}
local function run_visual(edit, command, from, to, registers)
    local op, lines = command.op, command.lines
    local buf = edit.buf
    if op == "p" then
        local register = registers.unnamed
        if register == nil then return false end
        edit:operate("d", from, to, lines, registers)
        local text = register.text
        if lines then
            -- Put whole lines where the deleted ones were.
            if not register.lines then text = text .. "\n" end
            edit.buf, edit.ops = buf, {}
            local first, last = buf:line_start(from), buf:line_end(to)
            edit.pos = edit:replace(first, last, text:sub(1, -2))
        else
            edit.buf, edit.ops = buf, {}
            if register.lines then text = "\n" .. text end
            local first, last = edit:replace(from, to, text)
            edit.pos = (register.lines or text:find("\n", 1, true)) and first or last - 1
            if register.lines then edit.pos = first + 1 end
        end
        edit.pos = edit.buf:clamp(edit.pos)
        return true
    elseif op == "J" then
        local count = 1
        for i = from, to - 1 do
            if buf:is_newline(i) then count = count + 1 end
        end
        edit.pos = from
        commands.J(edit, count)
        return true
    elseif op == "r" then
        if lines then
            from, to = buf:line_start(from), buf:line_end(to)
        end
        local text = {}
        for i = from, to - 1 do
            text[#text + 1] = buf:is_newline(i) and "\n" or command.arg
        end
        edit.pos = edit:replace(from, to, table.concat(text))
        return true
    end
    edit:operate(op, from, to, lines, registers)
    if op == "y" then edit.pos = lines and buf:line_start(from) or from end
    return true
end

return {
    Edit = Edit,
    commands = commands,
    shorthand = SHORTHAND,
    move = move,
    run = run,
    run_visual = run_visual,
}
