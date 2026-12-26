-- Text objects. Each takes the buffer, the cursor, a count and whether it is
-- the "around" form, and returns `[from, to)` with whether it means whole
-- lines, or nil when there is no such object at the cursor.

---@alias VimObject fun(buf: VimBuffer, pos: integer, count: integer, around: boolean): integer?, integer?, boolean?

---@type table<string, VimObject>
local objects = {}

---The run of one class around `pos`, within its line.
local function run(buf, pos, big)
    local class = buf:class(pos, big)
    local first, last = buf:line_start(pos), buf:line_end(pos)
    local from, to = pos, pos
    while from > first and buf:class(from - 1, big) == class do from = from - 1 end
    while to < last and buf:class(to, big) == class do to = to + 1 end
    return from, to
end

local function word(big)
    return function(buf, pos, count, around)
        if buf:is_newline(pos) or pos >= buf.n then return nil end
        local last = buf:line_end(pos)
        local from, to = run(buf, pos, big)
        local on_space = buf:class(pos, big) == "space"
        local spaced = on_space
        -- `aw` is a word and the space beside it, so it takes two runs.
        for step = 2, around and count * 2 or count do
            if to >= last then break end
            spaced = spaced or buf:class(to, big) == "space"
            if around and not on_space and step % 2 == 0 and buf:class(to, big) ~= "space" then
                -- Two words with nothing between them.
            else
                _, to = run(buf, to, big)
            end
        end
        if around and not spaced then
            local first = buf:line_start(pos)
            while from > first and buf:is_blank(from - 1) do from = from - 1 end
        end
        return from, to
    end
end

objects.w = word(false)
objects.W = word(true)

local function quote(char)
    return function(buf, pos, _, around)
        local first, last = buf:line_start(pos), buf:line_end(pos)
        local marks, escaped = {}, false
        for i = first, last - 1 do
            local g = buf:at(i)
            if g == char and not escaped then marks[#marks + 1] = i end
            escaped = g == "\\" and not escaped
        end
        for i = 1, #marks - 1, 2 do
            local from, to = marks[i], marks[i + 1]
            if pos <= to then
                if not around then return from + 1, to end
                to = to + 1
                if buf:is_blank(to) then
                    while to < last and buf:is_blank(to) do to = to + 1 end
                else
                    while from > first and buf:is_blank(from - 1) do from = from - 1 end
                end
                return from, to
            end
        end
        return nil
    end
end

for _, char in ipairs({ '"', "'", "`" }) do
    objects[char] = quote(char)
end

local function block(open, close)
    local function enclosing(buf, pos, count)
        -- On the closing bracket itself, start inside it.
        local depth, from = 0, pos
        if buf:at(from) == close then from = from - 1 end
        while from >= 0 do
            local g = buf:at(from)
            if g == open then
                if depth == 0 then
                    count = count - 1
                    if count == 0 then break end
                else
                    depth = depth - 1
                end
            elseif g == close then
                depth = depth + 1
            end
            from = from - 1
        end
        if from < 0 then return nil end
        depth = 0
        for to = from, buf.n - 1 do
            local g = buf:at(to)
            if g == open then depth = depth + 1 end
            if g == close then
                depth = depth - 1
                if depth == 0 then return from, to end
            end
        end
        return nil
    end
    return function(buf, pos, count, around)
        local from, to = enclosing(buf, pos, count)
        if from == nil then return nil end
        if around then return from, to + 1 end
        from = from + 1
        -- With the brackets on lines of their own, the inside is the lines
        -- between them.
        if buf:is_newline(from) and buf:first_text(to) == to and buf:line_start(to) > from + 1 then
            return from + 1, buf:line_start(to) - 1, true
        end
        return from, to
    end
end

for open, close in pairs({ ["("] = ")", ["["] = "]", ["{"] = "}", ["<"] = ">" }) do
    objects[open] = block(open, close)
    objects[close] = objects[open]
end
objects.b = objects["("]
objects.B = objects["{"]

return objects
