-- Agents from Markdown files, without starting one. Runs are tested in Rust.

local function read(files)
	local s = open({ plugins = "", inside = "mote.subagents", files = files })
	return s:inside(
		[[
		local found = require("../agents.lua").loader(mote, true)({ "agents" }, ...)
		local problems = {}
		for _, problem in ipairs(found.problems) do problems[#problems + 1] = problem:match("([^/]+)$") end
		return { names = found.names, by_name = found.by_name, problems = problems }
	]],
		s:work()
	)
end

test("a header with every field", function()
	local found = read({
		["agents/reviewer.md"] = [[
---
name: critic
description: 'Finds: bugs # in it' # really
model: small
effort: high
color: warning
hidden: false
tools:
  - read
  - "shell"
hide: edit, mcp__github__*
---

Review only the diff.
]],
	})
	eq(found.names, { "critic", "general" })
	local agent = found.by_name.critic
	eq(
		{ agent.description, agent.model, agent.effort, agent.color, agent.hidden },
		{ "Finds: bugs # in it", "small", "high", "warning", false }
	)
	eq({ agent.tools, agent.prompt }, { { "read", "shell" }, "Review only the diff." })
	eq(agent.hide, { "edit", "mcp__github__*" })
end)

test("long descriptions, lists on one line and Windows line ends", function()
	local found = read({
		["agents/a.md"] = "---\r\ndescription: >\r\n  one\r\n  two\r\ntools: [read, edit]\r\n---\r\nHi\r\n",
		["agents/b.md"] = "\239\187\191---\ndescription: |\n  one\n  two\n---\nHi",
	})
	eq(found.problems, {})
	eq({ found.by_name.a.description, found.by_name.a.tools }, { "one two", { "read", "edit" } })
	eq(found.by_name.b.description, "one\ntwo")
end)

test(
	"a file of the project replaces the agent that comes with the plugin",
	function()
		eq(
			read({ ["agents/general.md"] = "---\ndescription: mine\n---\nMy words." }).by_name.general.prompt,
			"My words."
		)
	end
)

test("a broken file is named with what is wrong, and the others are there", function()
	local found = read({
		["agents/bare.md"] = "Just text",
		["agents/color.md"] = "---\ndescription: x\ncolor: red\n---\nHi",
		["agents/effort.md"] = "---\ndescription: x\neffort: extreme\n---\nHi",
		["agents/empty.md"] = "---\ndescription:\n---\nHi",
		["agents/field.md"] = "---\ndescription: x\npermissionMode: plan\n---\n",
		["agents/hide.md"] = "---\ndescription: x\nhide: []\n---\nHi",
		["agents/none.md"] = "---\nname: none\n---\nHi",
		["agents/twice.md"] = "---\ndescription: x\ndescription: y\n---\nHi",
		["agents/two words.md"] = "---\ndescription: x\n---\nHi",
		["agents/notes.txt"] = "not an agent",
		["agents/ok.md"] = "---\ndescription: x\n---\nHi",
	})
	eq(found.names, { "general", "ok" })
	eq(found.problems, {
		"bare.md: it must start with a header between two `---` lines",
		"color.md: `color` must be a colour of the theme: accent, success, warning, error or text.*",
		"effort.md: `effort` must be an effort level, such as `high`",
		"empty.md: `description` is empty",
		"field.md: there is no field `permissionMode`",
		"hide.md: `hide` must name at least one tool",
		"none.md: it needs a `description`, which says when to use it",
		"twice.md: `description` is there twice",
		"two words.md: its file name is not one word, so it needs a `name`",
	})
end)

test("the agent that comes with the plugin can be left out, and is marked", function()
	local s = open({
		plugins = "",
		inside = "mote.subagents",
		files = {
			["agents/own.md"] = "---\ndescription: x\nmodel: inherit\n---\nHi",
		},
	})
	local names = s:inside(
		[[
		local files = require("../agents.lua")
		local with, without = files.loader(mote, true)({ "agents" }, ...), files.loader(mote, false)({ "agents" }, ...)
		return { with.names, without.names, with.by_name.general.bundled, with.by_name.own.bundled, with.by_name.own.model }
	]],
		s:work()
	)
	eq(names, { { "general", "own" }, { "own" }, true, false, "inherit" })
end)

test("a call shows the model and effort it has", function()
	local s = open({ plugins = "", inside = "mote.subagents" })
	local details = s:inside([[
		local describe = require("../describe.lua")
		local function detail(args, output)
			args.action, args.title = "start", "Look"
			return describe({ args = args, output = output, status = output and "success" or "running" }).detail
		end
		return {
			detail({ agent = "reviewer" }),
			detail({ model = "luna", effort = "low" }),
			detail({ model = "luna", effort = "default" }),
			detail({ agent = "reviewer" }, "Agent reviewer (a1) started on luna/high: Look on: this\nYou get a message."),
			detail({ agent = "reviewer" }, "Agent reviewer (a1) started: Look on: this\nYou get a message."),
		}
	]])
	eq(details, { "Look", "luna/low · Look", "luna · Look", "luna/high · Look", "Look" })
end)
