-- The filter that takes tags the model copied out of its replies, for every way
-- to split a reply into streamed chunks.

local new_filter = require("../echo.lua")

local function filtered(chunks)
	local filter, out = new_filter(), {}
	for _, chunk in ipairs(chunks) do
		out[#out + 1] = filter.push(chunk)
	end
	out[#out + 1] = filter.flush()
	return table.concat(out)
end

local function check(raw, want)
	local cuts = { 1 }
	for _, code in utf8.codes(raw) do
		cuts[#cuts + 1] = cuts[#cuts] + #utf8.char(code)
	end
	local single = {}
	for index, first in ipairs(cuts) do
		for other = index, #cuts do
			local second = cuts[other]
			local chunks = { raw:sub(1, first - 1), raw:sub(first, second - 1), raw:sub(second) }
			eq(filtered(chunks), want, table.concat(chunks, "|"))
		end
		if cuts[index + 1] then single[index] = raw:sub(first, cuts[index + 1] - 1) end
	end
	eq(filtered(single), want, "one character at a time")
end

local function cases(list)
	return function()
		for _, case in ipairs(list) do
			check(case[1], case[2] or case[1])
		end
	end
end

test(
	"copied tags are removed",
	cases({
		{ '<mem tokens="18" type="assistant">16</mem>\nNo worries.', "No worries." },
		{ 'Hi <mem tokens="2.1K" type="tool:bash">175</mem> there', "Hi there" },
		{ '<mem tokens="9" type="block" range="1-4" depth="1">b3</mem>\nok', "ok" },
		{ '<mem tokens="1" type="user">1</mem>\n<mem tokens="2" type="user">2</mem>\nx', "x" },
		{ '<mem tokens="1" type="user">1</mem>\n    indented', "    indented" },
	})
)

test(
	"broken copies are removed",
	cases({
		{ '<mem tokens="18" type="assistant">16</men>\nHi', "Hi" },
		{ '<men tokens="18" type="assistant">16</men>\nHi', "Hi" },
		{ "<MEM tokens=18 type=assistant>16</MEM>\nHi", "Hi" },
		{ '<mem tokens="18" type="assistant">16\nHi', "Hi" },
		{ '<mem tokens="18" type="assistant">\nHi', "Hi" },
		{ '<mem tokens="18" type="assistant"/>\nHi', "Hi" },
		{ '<mem tokens="18" type="assistant">Hi</mem> you', "Hi you" },
		{ 'Done.\n<mem tokens="18" type="ass', "Done.\n" },
		{ 'Done.\n<mem tokens="18" type="assistant">16</me', "Done.\n" },
	})
)

test(
	"ordinary text is unchanged",
	cases({
		{ "a < b and c > d, 1<2" },
		{ 'Vec<T>, <div class="x">, </div>, <mem>, </mem>' },
		{ '<mem>16</mem> and <token tokens="3">3</token>' },
		{ '<memory type="ddr5">16</memory>' },
		{ "caf\u{e9} <\u{2014} \u{1f600}" },
		{ "ends with <" },
		{ "ends with <me" },
		{ "ends with <mem " },
		{ "" },
	})
)
