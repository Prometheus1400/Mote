-- What keys do to the text of the composer in the Vim plugin.
--
-- `|` marks the cursor. In Normal mode it is on the character after the mark.
-- Keys are typed as written; `<Esc>`, `<CR>`, `<C-r>` and other names in angle
-- brackets are single keys.

local cases = {}

local NAMES = { Esc = "escape", CR = "enter", ["C-r"] = "ctrl+r", BS = "backspace", Del = "delete", Tab = "tab" }

local function split_keys(text)
	local keys = {}
	local at = 1
	while at <= #text do
		local name = text:match("^<([%w%-+]+)>", at)
		if name then
			keys[#keys + 1] = (name == "timers" or name == "submit") and "<" .. name .. ">" or NAMES[name] or name
			at = at + #name + 2
		else
			local char = text:match("^" .. utf8.charpattern, at)
			keys[#keys + 1] = char
			at = at + #char
		end
	end
	return keys
end

local function split_cursor(text)
	local at = assert(text:find("|", 1, true), "no cursor in " .. text)
	return text:sub(1, at - 1) .. text:sub(at + 1), utf8.len(text, 1, at - 1)
end

---@param name string
---@param from string the draft with its cursor
---@param keys string|string[]
---@param to string? the draft and cursor afterwards
---@param extra table? further case fields; `want` is merged in
local function add(name, from, keys, to, extra)
	local case = { name = name, want = {} }
	for key, value in pairs(extra or {}) do
		case[key] = value
	end
	local want = {}
	for key, value in pairs(case.want) do
		want[key] = value
	end
	case.want = want
	case.draft, case.cursor = split_cursor(from)
	case.keys = type(keys) == "table" and keys or split_keys(keys)
	if to then
		want.draft, want.cursor = split_cursor(to)
	end
	cases[#cases + 1] = case
end

---A case that starts in Normal mode, with the cursor on the marked character.
local function normal(from, keys, to, extra)
	local draft, cursor = split_cursor(from)
	local offset = utf8.offset(draft, cursor + 1)
	local here = draft:sub(offset, offset)
	-- Escape steps back, so start Insert mode one character further on.
	if here ~= "" and here ~= "\n" then
		local after = utf8.offset(draft, cursor + 2)
		from = draft:sub(1, after - 1) .. "|" .. draft:sub(after)
	end
	local list = split_keys(keys)
	table.insert(list, 1, "escape")
	add(from:gsub("\n", "⏎") .. "  " .. keys, from, list, to, extra)
end

local NORMAL = { want = { shape = "block", label = "NORMAL" } }
local VISUAL = { want = { shape = "block", label = "VISUAL" } }
local V_LINE = { want = { shape = "block", label = "V-LINE" } }
local INSERT = { want = { shape = "bar", label = false } }

-- Modes.
add("typing starts in Insert", "|", "hi", "hi|", INSERT)
add("Escape enters Normal and steps back", "|", "hi<Esc>", "h|i", NORMAL)
add("Escape at a line start stays", "a\n|b", "<Esc>", "a\n|b", NORMAL)
normal("ab|c", "i", "ab|c", INSERT)
normal("ab|c", "a", "abc|", INSERT)
normal("  a|b", "I", "  |ab", INSERT)
normal("|ab", "A", "ab|", INSERT)
normal("a|b\nc", "ox<Esc>", "ab\n|x\nc", NORMAL)
normal("a\nb|c", "Ox<Esc>", "a\n|x\nbc", NORMAL)
normal("|abc", "v", nil, { want = { label = "VISUAL", selection = { 0, 1 }, cursor = 0 } })
normal("a|bc\nd", "V", nil, { want = { label = "V-LINE", selection = { 0, 3 }, cursor = 1 } })
normal("|abc", "vV", nil, V_LINE)
normal("|abc", "Vv", nil, VISUAL)
normal("|abc", "vlv", "a|bc", NORMAL)
normal("|abc", "vl<Esc>", "a|bc", NORMAL)

local LABELS = { labels = { normal = "N", visual = false } }
normal("|abc", "", "|abc", { opts = LABELS, want = { label = "N" } })
normal("|abc", "v", nil, { opts = LABELS, want = { label = false } })
normal("|abc", "V", nil, { opts = LABELS, want = { label = "V-LINE" } })

-- Insert mode bindings. There are none by default.
local JJ = { keys = { insert = { jj = "normal_mode" } } }
local NORMAL_JJ = { opts = JJ, want = NORMAL.want }
local INSERT_JJ = { opts = JJ, want = INSERT.want }
add("jj leaves Insert", "|", "abjj", "a|b", NORMAL_JJ)
add("jj after a pause is text", "|", "aj<timers>j", "ajj|", INSERT_JJ)
add("a key between is text", "|", "jkj", "jkj|", INSERT_JJ)
add("a third j after a pause pair starts again", "|", "j<timers>jj", "|j", NORMAL_JJ)
add("pasted jj is text", "|", { "paste:jj" }, "jj|", INSERT_JJ)
add("j then a pasted j is text", "|", { "j", "paste:j" }, "jj|", INSERT_JJ)
add("jj in the middle", "a|b", "jj", "|ab", NORMAL_JJ)
add("jj undoes with the text typed before it", "|", "abjju", "|", { opts = JJ })
local TWO = { keys = { insert = { jk = "normal_mode", kj = "normal_mode" } } }
add("two bindings: jk", "|", "ajk", "|a", { opts = TWO, want = NORMAL.want })
add("two bindings: kj", "|", "akj", "|a", { opts = TWO, want = NORMAL.want })
add("two bindings: jj is text", "|", "ajj", "ajj|", { opts = TWO, want = INSERT.want })
add("a second key can start another binding", "|", "ajjk", "a|j", { opts = TWO, want = NORMAL.want })
add("jj is text by default", "|", "jj", "jj|", INSERT)
add("jj is text with no Insert bindings", "|", "jj", "jj|", { opts = { keys = {} }, want = INSERT.want })

-- Escape and Enter.
normal("|ab", "<Esc>", "|ab", { want = { last = "handled", label = "NORMAL" } })
normal("|ab", "<Esc>", "|ab", { turn_active = true, want = { last = "unhandled" } })
normal("|", "<Esc>", "|", { want = { last = "unhandled" } })
normal("|ab", "d<Esc>", "|ab", { turn_active = true, want = { last = "handled" } })
normal("|ab", "v<Esc>", "|ab", { turn_active = true, want = { last = "handled" } })
add("Escape in Insert keeps the turn", "ab|", "<Esc>", "a|b", { turn_active = true, want = { last = "handled" } })
normal("|ab", "<CR>", "|", { want = { last = "submit", shape = "bar", label = false } })
normal("|ab", "d<CR>", "|ab", { want = { last = "handled", label = "NORMAL" } })
normal("|ab", "d<CR>w", "a|b", NORMAL)
normal("|ab", "v<CR>", "|ab", { want = { last = "handled", label = "VISUAL" } })
normal("|ab", "<CR>dw", "dw|", INSERT)
normal("|ab", "d<submit>w", "w|", INSERT)
normal("|ab", "yw<submit>x<Esc>p", "xa|b")

-- Keys left to Mote, and keys that must not type.
add("Ctrl+T goes to the terminal in Insert", "a|b", "<ctrl+t>", "a|b", { want = { last = "unhandled", label = false } })
normal("|ab", "<ctrl+t>", "|ab", { want = { last = "unhandled", label = "NORMAL" } })
normal("|ab", "<ctrl+g>", "|ab", { want = { last = "unhandled", label = "NORMAL" } })
normal("|ab", "<shift+tab>", "|ab", { want = { last = "unhandled" } })
normal("|ab", "<ctrl+c>", "|ab", { want = { last = "unhandled" } })
normal("ab |cd", "<ctrl+w>", "ab |cd", { want = { last = "handled" } })
normal("a|bcd", "<ctrl+f>x", "ab|d", NORMAL)
normal("ab|cd", "<ctrl+b>x", "a|cd", NORMAL)
normal("a.b |cd", "i<ctrl+w>", "|cd", INSERT)
normal("ab |cd", "<shift+enter>", "ab |cd", { want = { last = "handled" } })
normal("ab |cd", "<Tab>", "ab |cd", { want = { last = "handled" } })
normal("ab |cd", "zQ&", "ab |cd", { want = { last = "handled" } })

-- Left, right and line motions.
normal("ab|cd", "h", "a|bcd")
normal("ab|cd", "9h", "|abcd")
normal("a\n|b", "h", "a\n|b")
normal("a|bcd", "2l", "abc|d")
normal("a|b\nc", "l", "a|b\nc")
normal("|abc", " ", "a|bc")
normal("ab|c", "<BS>", "a|bc")
normal("ab|c", "<left>", "a|bc")
normal("|abc", "<right>", "a|bc")
normal("a|bc", "<Del>", "a|c")
normal("  ab|c", "0", "|  abc")
normal("  ab|c", "<home>", "|  abc")
normal("  ab|c", "^", "  |abc")
normal("|abc\nd", "$", "ab|c\nd")
normal("|abc\ndef", "2$", "abc\nde|f")
normal("|abc\nd", "<end>", "ab|c\nd")

-- Words.
normal("|foo bar", "w", "foo |bar")
normal("|foo.bar baz", "w", "foo|.bar baz")
normal("|foo.bar baz", "W", "foo.bar |baz")
normal("|a b c d", "3w", "a b c |d")
normal("fo|o", "w", "fo|o")
normal("|foo\n\nbar", "w", "foo\n|\nbar")
normal("|foo\n\nbar", "ww", "foo\n\n|bar")
normal("|foo\n  bar", "w", "foo\n  |bar")
normal("foo ba|r", "b", "foo |bar")
normal("foo |bar", "b", "|foo bar")
normal("foo.|bar", "b", "foo|.bar")
normal("a foo.|bar", "B", "a |foo.bar")
normal("a\n\n|b", "b", "a\n|\nb")
normal("|foo bar", "e", "fo|o bar")
normal("fo|o bar", "e", "foo ba|r")
normal("|foo.bar x", "E", "foo.ba|r x")
normal("|a b c", "2e", "a b |c")
normal("|é ü", "w", "é |ü")

-- Lines and paragraphs.
normal("a\nb\n|c", "gg", "|a\nb\nc")
normal("|a\nb\n  c", "G", "a\nb\n  |c")
normal("|a\nb\nc", "2G", "a\n|b\nc")
normal("|a\nb\nc", "2gg", "a\n|b\nc")
normal("|a\nb\nc", "9G", "a\nb\n|c")
normal("|a\nb\n\nc\n\nd", "}", "a\nb\n|\nc\n\nd")
normal("|a\nb\n\nc\n\nd", "2}", "a\nb\n\nc\n|\nd")
normal("|a\nbc", "}", "a\nb|c")
normal("a\n\nb\nc|d", "{", "a\n|\nb\ncd")
normal("a|b", "{", "|ab")

-- Find and match.
normal("|abcabc", "fc", "ab|cabc")
normal("|abcabc", "2fc", "abcab|c")
normal("|abcabc", "tc", "a|bcabc")
normal("abcab|c", "Fa", "abc|abc")
normal("abcab|c", "Ta", "abca|bc")
normal("|abcabc", "fz", "|abcabc")
normal("|ab\nc", "fc", "|ab\nc")
normal("|a.b.c.d", "f.;", "a.b|.c.d")
normal("|a.b.c.d", "f.;;,", "a.b|.c.d")
normal("|a.b.c.d", "t.;", "a.|b.c.d")
normal("|a👍🏽b", "f👍", "|a👍🏽b")
normal("|(a(b)c)", "%", "(a(b)c|)")
normal("(a(b)c|)", "%", "|(a(b)c)")
normal("|x = [1]", "%", "x = [1|]")
normal("|(a", "%", "|(a")

-- Rows as drawn, and the kept column.
normal("abc|d\nx\nabcd", "j", "abcd\n|x\nabcd")
normal("abc|d\nx\nabcd", "jj", "abcd\nx\nabc|d")
normal("abc|d\n\nabcd", "jj", "abcd\n\nabc|d")
normal("abcd\nab|cd", "k", "ab|cd\nabcd")
normal("|ab\ncdef\ngh", "$jj", "ab\ncdef\ng|h")
normal("ab\ncd|ef", "3k", "a|b\ncdef")
normal("a|bcdefghij", "j", "abcde|fghij", { width = 4 })
normal("a|bcdefghij", "2j", "abcdefghi|j", { width = 4 })
normal("abcdefghi|j", "k", "abcde|fghij", { width = 4 })
normal("abc|d\n漢字漢", "j", "abcd\n漢|字漢")
normal("a|bcd\nabcd", "<down>", "abcd\na|bcd")
normal("abcd\na|bcd", "<up>", "a|bcd\nabcd")

-- Delete.
normal("a|bcd", "x", "a|cd")
normal("a|bcd", "2x", "a|d")
normal("abc|d", "x", "ab|c")
normal("a|bcd", "9x", "|a")
normal("ab|cd", "X", "a|cd")
normal("|", "x", "|")
normal("a👍🏽|b", "X", "a|b")
normal("|a👍🏽b", "lx", "a|b")
normal("|e\u{301}a", "x", "|a")
normal("|foo bar", "dw", "|bar")
normal("|a b c d", "2dw", "|c d")
normal("|a b c d", "d2w", "|c d")
normal("|a b c d e f g", "2d3w", "|g")
normal("foo |bar\nbaz", "dw", "foo| \nbaz")
normal("|foo\nbar baz", "d2w", "|baz")
normal("foo |bar", "dw", "foo| ")
normal("|foo bar", "de", "| bar")
normal("foo |bar", "db", "|bar")
normal("|foo.x bar", "dW", "|bar")
normal("ab|cd\ne", "D", "a|b\ne")
normal("ab|cd\ne", "d$", "a|b\ne")
normal("ab|cd", "d0", "|cd")
normal("|a.b.c", "df.", "|b.c")
normal("|a.b.c", "dt.", "|.b.c")
normal("|a.b.c", "f.d;", "a|c")
normal("a|(b)c", "d%", "a|c")
normal("a|b", "dfz", "a|b")
normal("a\nb|b\nc", "dd", "a\n|c")
normal("a\n  |b", "dd", "|a")
normal("|a", "dd", "|")
normal("|a\nb\nc", "2dd", "|c")
normal("|a\nb\nc", "dj", "|c")
normal("a\nb\n|c", "dk", "|a")
normal("|a\nb", "dk", "|a\nb")
normal("|a\nb\nc", "dG", "|")
normal("a\nb\n|c", "dgg", "|")
normal("|a\nb\n\nc", "d}", "|\nc")
normal("a|b\nc\n\nd", "d}", "|a\n\nd")

-- Change.
normal("|foo bar", "cwx<Esc>", "|x bar")
normal("fo|o bar", "cwx<Esc>", "fo|x bar")
normal("foo| bar", "cwx<Esc>", "foo|xbar")
normal("|foo bar baz", "c2wx<Esc>", "|x baz")
normal("|foo bar", "cw", "| bar", INSERT)
normal("ab|cd", "Cx<Esc>", "ab|x")
normal("a|bcd", "sx<Esc>", "a|xcd")
normal("|", "sx<Esc>", "|x")
normal("a\n|\nb", "Cx<Esc>", "a\n|x\nb")
normal("a\nb|b\nc", "ccx<Esc>", "a\n|x\nc")
normal("a\nb|b\nc", "Sx<Esc>", "a\n|x\nc")
normal("|a\nb\nc", "2ccx<Esc>", "|x\nc")

-- Text objects.
normal("foo b|ar baz", "diw", "foo | baz")
normal("foo b|ar baz", "daw", "foo |baz")
normal("foo b|ar", "daw", "fo|o")
normal("foo|  bar", "diw", "foo|bar")
normal("foo|  bar baz", "daw", "foo| baz")
normal("|a b c d", "d2aw", "|c d")
normal("x f|oo.bar y", "diW", "x | y")
normal("x f|oo.bar y", "daW", "x |y")
normal('say "h|i" ok', 'di"', 'say "|" ok')
normal('say "h|i" ok', 'da"', "say |ok")
normal('|say "hi" ok', 'ci"x<Esc>', 'say "|x" ok')
normal('"a\\"|b" c', 'di"', '"|" c')
normal("f(a, |b)", "di(", "f(|)")
normal("f(a, |b)", "dib", "f(|)")
normal("f(a, |b)x", "da)", "f|x")
normal("f(a(|b))", "d2i(", "f(|)")
normal("f(|)", "ci(x<Esc>", "f(|x)")
normal("[a|b]", "di[", "[|]")
normal("<a|b>", "di<", "<|>")
normal("{\n  a|b\n  c\n}", "di{", "{\n|}")
normal("{\n  a|b\n}", "ciBx<Esc>", "{\n|x\n}")
normal("a|b", "di(", "a|b")

-- Yank and put.
normal("|foo bar", "yw$p", "foo barfoo| ")
normal("|ab", "ylp", "a|ab")
normal("|ab", "yl3p", "aaa|ab")
normal("a|b", "ylP", "a|bb")
normal("|ab\nc", "yyp", "ab\n|ab\nc")
normal("ab\n|c", "yyP", "ab\n|c\nc")
normal("|a\nb", "yyjp", "a\nb\n|a")
normal("|a\nb", "Yjp", "a\nb\n|a")
normal("|a\nb", "ddp", "b\n|a")
normal("|a\nb\nc", "2yyGp", "a\nb\nc\n|a\nb")
normal("|ab", "xp", "b|a")
normal("ab |cd", "yb", "|ab cd")
normal("a\n|b", "yk", "|a\nb")
normal("|a", "p", "|a")
normal("|", "p", "|")

-- Small edits.
normal("|abc", "rx", "|xbc")
normal("|abc", "2rx", "x|xc")
normal("|abc", "9rx", "|abc")
normal("a|bc", "r<CR>", "a\n|c")
normal("|abc", "r<Esc>x", "|bc")
normal("|aBc", "~", "A|Bc")
normal("|aBc", "3~", "Ab|C")
normal("|ab\n  cd", "J", "ab| cd")
normal("|ab\n)", "J", "ab|)")
normal("|a\nb\nc\nd", "3J", "a b| c\nd")
normal("|ab", "J", "|ab")

-- Undo and redo.
normal("|foo bar", "dwu", "|foo bar", NORMAL)
normal("|foo bar", "dwu<C-r>", "|bar", NORMAL)
normal("|a b c d", "dwdw2u", "|a b c d")
normal("|foo bar", "dwu<alt+->", "|bar", NORMAL)
normal("|foo bar", "cwxyz<Esc>u", "|foo bar")
normal("|foo bar", "cwxy<BS>z<Esc>u", "|foo bar")
normal("|foo bar", "cwone two<ctrl+w>x<Esc>u", "|foo bar")
normal("|foo", "Abar<left>x<Esc>u", "|foo")
normal("|a\nb", "ox<Esc>u", "|a\nb")
normal("|foo bar", "vlldu", "fo|o bar", NORMAL)
add("undo takes back a first insert", "|", "abc<Esc>u", "|")

-- Repeat.
normal("|abcd", "x.", "|cd")
normal("|abcdef", "2x.", "|ef")
normal("|abcdef", "x3.", "|ef")
normal("|a b c d", "dw.", "|c d")
normal("|foo bar baz", "cwx<Esc>w.", "x |x baz")
normal("|a\nb\nc", "dd.", "|c")
normal("|a", "ax<Esc>..", "axx|x")
normal("|a", "ox<Esc>.", "a\nx\n|x")
normal("|a.b.c.d", "df..", "|c.d")
normal("|foo bar", "cwab<BS>c<Esc>w.", "ac a|c")
normal("|abab", "rx..", "|xbab")
normal("|abcd", "vld.", "|")
normal("|a\nb\nc\nd", "Vjd.", "|")
normal("|foo bar", "yww.", "foo |bar")
normal("(a|b) (cd)", "ci(x<Esc>f(.", "(x) (|x)")

-- Counts on inserts.
normal("|", "3iab<Esc>", "ababa|b")
normal("|a", "2ox<Esc>", "a\nx\n|x")
normal("|a", "2Ox<Esc>", "x\n|x\na")
normal("|", "2iab<Esc>u", "|")

-- Visual mode.
normal("|foo bar", "vey$p", "foo barfo|o")
normal("|foo bar", "ved", "| bar")
normal("foo ba|r", "vbd", "foo| ")
normal("|foo bar", "vwo", nil, { want = { cursor = 0, selection = { 0, 5 } } })
normal("|abcd", "vlcx<Esc>", "|xcd")
normal("|abcd", "vlrx", "|xxcd")
normal("|abcd", "vl~", "|ABcd")
normal("|abcd", "vlU", "|ABcd")
normal("|ABcd", "vlu", "|abcd")
normal("|a\nb\nc", "vjJ", "a| b\nc")
normal("a|b\ncd", "vjd", "|a")
normal("|a\nb\nc", "Vd", "|b\nc")
normal("|a\nb\nc", "Vjd", "|c")
normal("a|b\nc", "vD", "|c")
normal("a|b\nc", "Vcx<Esc>", "|x\nc")
normal("|a\nb", "Vyjp", "a\nb\n|a")
normal("|foo bar", "yewvep", "foo fo|o")
normal("|foo bar", "yewvep0P", "ba|rfoo foo")
normal("|a\nb\nc", "yyjVp", "a\n|a\nc")
normal("a b|c d", "viwd", "a | d")
normal("f(a |b)", "vi(d", "f(|)")
normal("f(a |b)", "va(d", "|f")
normal("|a\n\nb", "vjd", "|b")
normal("|a👍🏽b", "vld", "|b")
normal("|a👍🏽b", "vl", nil, { want = { selection = { 0, 3 }, cursor = 1 } })
normal("|abcd\nab", "v$", nil, { want = { selection = { 0, 4 }, cursor = 3 } })
normal("ab|cd", "v<ctrl+a>x", "|bcd", { want = { label = "NORMAL" } })

-- Paste outside Insert mode.
add("paste in Normal", "ab|c", { "escape", "paste:x\r\ny" }, "ax\n|ybc", NORMAL)
add("paste at a line end in Normal", "abc|", { "escape", "paste:xy" }, "abcx|y", NORMAL)
add("paste over a selection", "ab|cd", { "escape", "v", "l", "paste:x" }, "a|xd", NORMAL)
add("a paste is one undo step", "ab|c", { "escape", "paste:xy", "u" }, "a|bc", NORMAL)

-- Mote hands a collapsed paste over as one character, so it is one to Vim too.
-- Pasting such a character makes one, without any plugin that collapses.
local P = utf8.char(0x10F000)
local CHIP = "paste:" .. P
add("x removes a collapsed paste", "ab |", { CHIP, "escape", "x" }, "ab| ")
add("dw removes a collapsed paste", "ab |", { CHIP, "escape", "0", "w", "d", "w" }, "ab| ")
add("u restores a collapsed paste", "ab |", { CHIP, "escape", "x", "u" }, "ab |" .. P)
add("p puts a collapsed paste back", "|", { CHIP, "escape", "x", "p" }, "|" .. P)
add("yanking a collapsed paste copies it", "|", { CHIP, "escape", "y", "l", "p" }, P .. "|" .. P)

return cases
