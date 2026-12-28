//! Test-only Lua fixture plugins for Phase 6B editor/input +
//! autocomplete tests (ADR 0080: offline, scripted sources only).
//!
//! Shared by the composer unit tests in `src/frontend/composer.rs`
//! (included there via `#[cfg(test)] #[path = ...] mod
//! editor_fixtures;`) and by integration tests through
//! `tests/support/extensions.rs`. Kept out of production code:
//! none of this is compiled into the shipped binary.

pub const VIM_EDITOR_OWNER: &str = "vim-fixture";

/// A small deterministic Vim-mode editor in Lua, exercising the
/// real host contract: one table argument
/// `{key, text, draft, cursor, selection, menu_open, ...}` and
/// `{handled, ops, undo_group, menu}` results. Insert mode starts
/// active; `escape` leaves it (moving the cursor left) and
/// dismisses the menu in the same handled key; normal mode covers
/// `h/l/0/$/w/b/e`, pending `d` (`dd`/`dw`), `x`, insert entries
/// `i/a/A` and `u` (an `undo` op). Word motions are ASCII-oriented
/// (the fixture's documented limit); all indices are
/// Unicode-scalar based via the Rust-supplied cursor.
pub const VIM_EDITOR_SOURCE: &str = r##"
local mode = "insert"
local pending = nil
local group_open = false

local function chars(s)
    local a = {}
    for _, cp in utf8.codes(s) do
        a[#a + 1] = utf8.char(cp)
    end
    return a
end

local function is_word(c)
    return c ~= nil and c:match("[A-Za-z0-9_]") ~= nil
end

local function w_target(a, i)
    local j = i
    if j < #a and is_word(a[j + 1]) then
        while j < #a and is_word(a[j + 1]) do j = j + 1 end
    end
    while j < #a and not is_word(a[j + 1]) do j = j + 1 end
    return j
end

local function b_target(a, i)
    local j = i
    while j > 0 and not is_word(a[j]) do j = j - 1 end
    while j > 0 and is_word(a[j]) do j = j - 1 end
    return j
end

local function e_target(a, i)
    local j = i + 1
    if j > #a then return #a end
    while j <= #a and not is_word(a[j]) do j = j + 1 end
    while j < #a and is_word(a[j + 1]) do j = j + 1 end
    return j - 1
end

local function handled(ops, extra)
    local r = { handled = true, ops = ops or {} }
    if extra then
        for k, v in pairs(extra) do r[k] = v end
    end
    return r
end

local function input(t)
    local key = t.key
    local text = t.text
    local cursor = t.cursor or 0
    local a = chars(t.draft or "")
    local len = #a

    if mode == "insert" then
        if key == "escape" then
            mode = "normal"
            pending = nil
            local dir = nil
            if group_open then dir = "end" end
            group_open = false
            local target = cursor
            if target > 0 then target = target - 1 end
            return handled({ { op = "set_cursor", index = target } },
                { menu = "dismiss", undo_group = dir })
        end
        if key == "ctrl+f" then
            return { handled = false }
        end
        if text ~= nil then
            local dir = "begin"
            if group_open then dir = "continue" end
            group_open = true
            if t.selection then
                return handled({ { op = "replace_selection", text = text } },
                    { undo_group = dir })
            end
            return handled({ { op = "insert", text = text, at = cursor } },
                { undo_group = dir })
        end
        if key == "backspace" and cursor > 0 then
            local dir = "begin"
            if group_open then dir = "continue" end
            group_open = true
            return handled({ { op = "delete_range", start = cursor - 1, ["end"] = cursor } },
                { undo_group = dir })
        end
        if key == "left" then
            return handled({ { op = "set_cursor", index = math.max(0, cursor - 1) } })
        end
        if key == "right" then
            return handled({ { op = "set_cursor", index = math.min(len, cursor + 1) } })
        end
        return { handled = false }
    end

    if pending == "d" then
        pending = nil
        if key == "d" then
            return handled({ { op = "delete_range", start = 0, ["end"] = len } },
                { undo_group = "begin_end" })
        end
        if text == "w" then
            local target = w_target(a, cursor)
            if target <= cursor then target = math.min(len, cursor + 1) end
            return handled({ { op = "delete_range", start = cursor, ["end"] = target } },
                { undo_group = "begin_end" })
        end
    end

    if key == "escape" then
        return handled({})
    end
    if key == "ctrl+f" then
        return handled({})
    end
    if text == nil then
        return { handled = false }
    end

    if text == "i" then
        mode = "insert"
        group_open = true
        return handled({}, { undo_group = "begin" })
    end
    if text == "a" then
        mode = "insert"
        group_open = true
        return handled({ { op = "set_cursor", index = math.min(len, cursor + 1) } },
            { undo_group = "begin" })
    end
    if text == "A" then
        mode = "insert"
        group_open = true
        return handled({ { op = "set_cursor", index = len } },
            { undo_group = "begin" })
    end
    if text == "h" then
        return handled({ { op = "set_cursor", index = math.max(0, cursor - 1) } })
    end
    if text == "l" then
        return handled({ { op = "set_cursor", index = math.min(len, cursor + 1) } })
    end
    if text == "0" then
        return handled({ { op = "set_cursor", index = 0 } })
    end
    if text == "$" then
        return handled({ { op = "set_cursor", index = len } })
    end
    if text == "w" then
        return handled({ { op = "set_cursor", index = w_target(a, cursor) } })
    end
    if text == "b" then
        return handled({ { op = "set_cursor", index = b_target(a, cursor) } })
    end
    if text == "e" then
        return handled({ { op = "set_cursor", index = e_target(a, cursor) } })
    end
    if text == "x" then
        if cursor < len then
            return handled({ { op = "delete_range", start = cursor, ["end"] = cursor + 1 } },
                { undo_group = "begin_end" })
        end
        return handled({})
    end
    if text == "d" then
        pending = "d"
        return handled({})
    end
    if text == "u" then
        return handled({ { op = "undo" } })
    end
    return handled({})
end

return {
    setup = function()
        mote.ui.register_editor(input)
    end,
}
"##;

pub const WORDS_CONTRIBUTOR_OWNER: &str = "words-fixture";

/// An independent autocomplete contributor returning
/// `alpha`/`alpine`/`beta` matching the one-table `prefix`.
pub const WORDS_CONTRIBUTOR_SOURCE: &str = r##"
return {
    setup = function()
        mote.autocomplete.register_contributor("words", function(t)
            local prefix = t.prefix or ""
            local out = {}
            for _, word in ipairs({ "beta", "alpha", "alpine" }) do
                if word:sub(1, #prefix) == prefix then
                    out[#out + 1] = word
                end
            end
            return out
        end)
    end,
}
"##;

pub const DROP_BETA_FILTER_OWNER: &str = "drop-beta-fixture";

/// An independent filter removing the `beta` suggestion.
pub const DROP_BETA_FILTER_SOURCE: &str = r##"
return {
    setup = function()
        mote.autocomplete.register_filter(function(t)
            local out = {}
            for _, item in ipairs(t.suggestions or {}) do
                local label = item.label or item.text or item
                if label ~= "beta" then
                    out[#out + 1] = item
                end
            end
            return out
        end)
    end,
}
"##;

pub const REVERSE_RANKER_OWNER: &str = "reverse-ranker-fixture";

/// The one selected ranker reversing contributor order, proving
/// ranking (not contributor order) decides the final menu.
pub const REVERSE_RANKER_SOURCE: &str = r##"
return {
    setup = function()
        mote.autocomplete.register_ranker(function(t)
            local items = t.suggestions or {}
            local out = {}
            for i = #items, 1, -1 do
                out[#out + 1] = items[i]
            end
            return out
        end)
    end,
}
"##;
