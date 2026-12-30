-- A red square of 32 by 32 pixels, which is 4 by 2 cells.
local PNG =
	"\137\080\078\071\013\010\026\010\000\000\000\013\073\072\068\082\000\000\000\032\000\000\000\032\008\002\000\000\000\252\024\237\163\000\000\000\039\073\068\065\084\120\218\237\205\177\009\000\000\008\192\176\254\255\180\094\225\032\004\178\167\169\083\009\004\002\129\064\032\016\008\004\130\047\193\002\050\195\252\046\112\253\035\061\000\000\000\000\073\069\078\068\174\066\096\130"
local PLACEHOLDER = "\u{10EEEE}"

-- Read the picture in a session, and return the terminal once the turn is over.
local function read(opts, images)
	local s = open({ plugins = ("{ 'mote.image', opts = %s }"):format(opts or "{}") })
	local file = assert(io.open(s:work() .. "/red.png", "wb"))
	file:write(PNG)
	file:close()
	local t = s:terminal({ images = images })
	s:expect_call("read", { path = "red.png" })
	s:expect({ text = "A red square." })
	t:send("look")
	t:printed("A red square.")
	return s, t
end

local function pictures(t)
	local rows = {}
	for _, write in ipairs(t:writes()) do
		if write.kind ~= "live" then
			for _, row in ipairs(write.rows) do
				if row:find(PLACEHOLDER, 1, true) then rows[#rows + 1] = row end
			end
		end
	end
	return rows
end

test("what the model saw shows under the call", function()
	local _, t = read(nil, true)
	local rows = pictures(t)
	eq(#rows, 2)
	eq(rows[1], PLACEHOLDER .. "\u{305}\u{305}" .. PLACEHOLDER:rep(3))
	eq(rows[2], PLACEHOLDER .. "\u{30D}\u{305}" .. PLACEHOLDER:rep(3))
end)

test("a terminal without images shows none", function()
	local _, t = read(nil, false)
	eq(pictures(t), {})
end)

test("its size can be changed, and it can be turned off", function()
	local _, t = read("{ preview = { rows = 1 } }", true)
	eq(#pictures(t), 1)
	local _, off = read("{ preview = false }", true)
	eq(pictures(off), {})
end)

test("render adds to the rows of a picture", function()
	local _, t = read(
		[[{ preview = { render = function(image, rows)
		rows[#rows + 1] = { spans = { { text = image.width .. " by " .. image.height } } }
		return rows
	end } }]],
		true
	)
	t:printed("32 by 32")
end)
