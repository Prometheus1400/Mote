-- Motions. Each takes the buffer, the cursor, a count and an argument, and
-- returns the target with how an operator uses it:
--   "exclusive"  the text up to the target
--   "inclusive"  the text up to and including the target
--   "lines"      whole lines
-- A motion that cannot be made returns nil.

---@alias VimSpan "exclusive"|"inclusive"|"lines"
---@alias VimMotion fun(buf: VimBuffer, pos: integer, count: integer, arg: string?, given: boolean?): integer?, VimSpan?

---@type table<string, VimMotion>
local motions = {}

function motions.h(buf, pos, count)
    local first = buf:line_start(pos)
    if pos == first then return nil end
    return math.max(first, pos - count), "exclusive"
end

function motions.l(buf, pos, count)
    local last = buf:line_end(pos)
    if pos >= last then return nil end
    return math.min(last, pos + count), "exclusive"
end

motions["0"] = function(buf, pos)
    return buf:line_start(pos), "exclusive"
end

motions["^"] = function(buf, pos)
    return buf:first_text(pos), "exclusive"
end

motions["$"] = function(buf, pos, count)
    pos = buf:line_offset(pos, count - 1)
    if buf:is_empty_line(pos) then return pos, "exclusive" end
    return buf:last_column(pos), "inclusive"
end

-- Words. An empty line counts as a word for `w` and `b`, not for `e`.

local function next_word(buf, pos, big)
    local class = buf:class(pos, big)
    if class == "space" then
        pos = pos + 1
    else
        while pos < buf.n and buf:class(pos, big) == class do pos = pos + 1 end
    end
    while pos < buf.n and buf:class(pos, big) == "space" and not buf:is_empty_line(pos) do
        pos = pos + 1
    end
    return math.min(pos, buf.n)
end

local function previous_word(buf, pos, big)
    pos = pos - 1
    while pos > 0 and buf:class(pos, big) == "space" and not buf:is_empty_line(pos) do
        pos = pos - 1
    end
    local class = buf:class(pos, big)
    if class == "space" then return pos end
    while pos > 0 and buf:class(pos - 1, big) == class do pos = pos - 1 end
    return pos
end

local function word_end(buf, pos, big)
    pos = pos + 1
    while pos < buf.n and buf:class(pos, big) == "space" do pos = pos + 1 end
    if pos >= buf.n then return nil end
    local class = buf:class(pos, big)
    while pos + 1 < buf.n and buf:class(pos + 1, big) == class do pos = pos + 1 end
    return pos
end

for key, big in pairs({ w = false, W = true }) do
    motions[key] = function(buf, pos, count)
        if pos >= buf.n then return nil end
        for _ = 1, count do
            if pos >= buf.n then break end
            pos = next_word(buf, pos, big)
        end
        return pos, "exclusive"
    end
end

for key, big in pairs({ b = false, B = true }) do
    motions[key] = function(buf, pos, count)
        if pos == 0 then return nil end
        for _ = 1, count do
            if pos == 0 then break end
            pos = previous_word(buf, pos, big)
        end
        return pos, "exclusive"
    end
end

for key, big in pairs({ e = false, E = true }) do
    motions[key] = function(buf, pos, count)
        local start = pos
        for _ = 1, count do
            local target = word_end(buf, pos, big)
            if target == nil then break end
            pos = target
        end
        if pos == start then return nil end
        return pos, "inclusive"
    end
end

---`cw` on a word changes to the word's end, even from its last character.
---@return integer?, VimSpan?
function motions.change_word(buf, pos, count, big)
    local class = buf:class(pos, big)
    if class == "space" then return motions[big and "W" or "w"](buf, pos, count) end
    while pos + 1 < buf.n and buf:class(pos + 1, big) == class do pos = pos + 1 end
    if count > 1 then pos = motions[big and "E" or "e"](buf, pos, count - 1) or pos end
    return pos, "inclusive"
end

-- Lines.

---`j` and `k` with an operator. Without one the plugin moves by screen row.
function motions.j(buf, pos, count)
    local target, moved = buf:line_offset(pos, count)
    if not moved then return nil end
    return target, "lines"
end

function motions.k(buf, pos, count)
    local target, moved = buf:line_offset(pos, -count)
    if not moved then return nil end
    return target, "lines"
end

function motions.gg(buf, _, count)
    return buf:first_text((buf:line_offset(0, count - 1))), "lines"
end

function motions.G(buf, pos, count, _, given)
    if given then return motions.gg(buf, pos, count) end
    return buf:first_text(buf.n), "lines"
end

---A doubled operator: this line and `count - 1` below it.
function motions.line(buf, pos, count)
    return (buf:line_offset(pos, count - 1)), "lines"
end

-- Paragraphs. A paragraph ends at an empty line.

motions["}"] = function(buf, pos, count)
    if pos >= buf.n then return nil end
    for _ = 1, count do
        while pos < buf.n and buf:is_empty_line(pos) do pos = pos + 1 end
        while pos < buf.n and not buf:is_empty_line(pos) do pos = pos + 1 end
    end
    return pos, "exclusive"
end

motions["{"] = function(buf, pos, count)
    if pos == 0 then return nil end
    for _ = 1, count do
        while pos > 0 and buf:is_empty_line(pos) do pos = pos - 1 end
        while pos > 0 and not buf:is_empty_line(pos) do pos = pos - 1 end
    end
    return pos, "exclusive"
end

-- Find on the line.

local function find(buf, pos, count, char, step)
    while true do
        pos = pos + step
        if pos < 0 or pos >= buf.n or buf:is_newline(pos) then return nil end
        if buf:at(pos) == char then
            count = count - 1
            if count == 0 then return pos end
        end
    end
end

function motions.f(buf, pos, count, char)
    return find(buf, pos, count, char, 1), "inclusive"
end

function motions.F(buf, pos, count, char)
    return find(buf, pos, count, char, -1), "exclusive"
end

function motions.t(buf, pos, count, char)
    local target = find(buf, pos, count, char, 1)
    return target and target - 1, "inclusive"
end

function motions.T(buf, pos, count, char)
    local target = find(buf, pos, count, char, -1)
    return target and target + 1, "exclusive"
end

local OPPOSITE = { f = "F", F = "f", t = "T", T = "t" }

---Repeat the last find, for `;` and `,`. A repeated `t` that is already next
---to its character goes to the following one.
function motions.repeat_find(buf, pos, count, last, reverse)
    if last == nil then return nil end
    local key = reverse and OPPOSITE[last.key] or last.key
    local target, span = motions[key](buf, pos, count, last.char)
    if target == pos and count == 1 then
        target, span = motions[key](buf, pos, 2, last.char)
    end
    return target, span
end

-- Matching bracket.

local PAIRS = { ["("] = ")", ["["] = "]", ["{"] = "}" }
local CLOSERS = { [")"] = "(", ["]"] = "[", ["}"] = "{" }

motions["%"] = function(buf, pos)
    while pos < buf.n and not buf:is_newline(pos) do
        local g = buf:at(pos)
        local other = PAIRS[g] or CLOSERS[g]
        if other then
            local step, depth = PAIRS[g] and 1 or -1, 0
            while pos >= 0 and pos < buf.n do
                local here = buf:at(pos)
                if here == g then depth = depth + 1 end
                if here == other then depth = depth - 1 end
                if depth == 0 then return pos, "inclusive" end
                pos = pos + step
            end
            return nil
        end
        pos = pos + 1
    end
    return nil
end

return motions
