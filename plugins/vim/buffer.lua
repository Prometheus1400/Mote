-- The draft as graphemes. Positions are 0-based grapheme indexes; `n` is the
-- position after the last one. Mote's offsets count Unicode scalars, so they
-- are converted at the edges with `offset` and `index`.

---@class VimBuffer
---@field text string
---@field n integer
---@field private g string[]
---@field private offsets integer[]
---@field private bytes integer[]
local Buffer = {}
Buffer.__index = Buffer

---@param text string
---@param graphemes fun(text: string): string[]
---@return VimBuffer
function Buffer.new(text, graphemes)
    local g = graphemes(text)
    local offsets, bytes = { [0] = 0 }, { [0] = 0 }
    for i, grapheme in ipairs(g) do
        offsets[i] = offsets[i - 1] + utf8.len(grapheme)
        bytes[i] = bytes[i - 1] + #grapheme
    end
    return setmetatable({ text = text, g = g, n = #g, offsets = offsets, bytes = bytes }, Buffer)
end

---The grapheme at `pos`, or nil past the end.
function Buffer:at(pos)
    return self.g[pos + 1]
end

---The text in `[from, to)`.
function Buffer:sub(from, to)
    return self.text:sub(self.bytes[from] + 1, self.bytes[to])
end

---The Mote offset of `pos`.
function Buffer:offset(pos)
    return self.offsets[pos]
end

---The position holding a Mote offset.
function Buffer:index(offset)
    local low, high = 0, self.n
    while low < high do
        local middle = (low + high + 1) // 2
        if self.offsets[middle] <= offset then low = middle else high = middle - 1 end
    end
    return low
end

function Buffer:is_newline(pos)
    return self:at(pos) == "\n"
end

function Buffer:is_blank(pos)
    local g = self:at(pos)
    return g == " " or g == "\t"
end

---What word motions group by: "space", "word" or "punct". With `big`, all
---text that is not space is one class.
function Buffer:class(pos, big)
    local g = self:at(pos)
    if g == nil or g:match("^%s") then return "space" end
    if big or g:match("^[%w_]") or g:byte() >= 0x80 then return "word" end
    return "punct"
end

function Buffer:line_start(pos)
    while pos > 0 and not self:is_newline(pos - 1) do pos = pos - 1 end
    return pos
end

---The position of the line's newline, or the end of the draft.
function Buffer:line_end(pos)
    while pos < self.n and not self:is_newline(pos) do pos = pos + 1 end
    return pos
end

---The last character of the line, where Normal mode stops. An empty line has
---only its start.
function Buffer:last_column(pos)
    local first, last = self:line_start(pos), self:line_end(pos)
    return last > first and last - 1 or first
end

---Keep a Normal-mode cursor on a character.
function Buffer:clamp(pos)
    pos = math.max(0, math.min(pos, self.n))
    return math.min(pos, self:last_column(pos))
end

---The first character of the line that is not blank. On a blank line, its
---last character.
function Buffer:first_text(pos)
    local first, last = self:line_start(pos), self:last_column(pos)
    while first < last and self:is_blank(first) do first = first + 1 end
    return first
end

---The start of the line `count` lines below (or above, when negative),
---stopping at the first or last line. Also returns whether it moved that far.
function Buffer:line_offset(pos, count)
    pos = self:line_start(pos)
    for _ = 1, math.abs(count) do
        if count > 0 then
            local last = self:line_end(pos)
            if last == self.n then return pos, false end
            pos = last + 1
        else
            if pos == 0 then return pos, false end
            pos = self:line_start(pos - 1)
        end
    end
    return pos, true
end

function Buffer:is_empty_line(pos)
    return self:line_start(pos) == pos and self:line_end(pos) == pos
end

return Buffer
