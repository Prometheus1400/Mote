# Testing

Code: `tests/`, `plugins/*/tests/` · Model rule: [0080](../decisions/0080-offline-model-tests.md)

`cargo test --locked` runs every correctness test. No test calls a real model.

## What goes where

| You changed | Test it in | Run it with |
| --- | --- | --- |
| One module of the core | The module's own `tests` | `cargo test --locked --lib retry::` |
| The core across modules, or the API that plugins get | `tests/*.rs`, suite `agent` (sessions, tools, providers, storage) or `ui` (terminal) | `cargo test --locked --test ui themes::` |
| What a plugin does | `plugins/NAME/tests/*.lua` | `MOTE_LUA_TESTS=todo/ cargo test --locked --test plugins plugin_tests` |
| How plugins, looks and Mote work together | `tests/*.rs`, suite `plugins` | `cargo test --locked --test plugins looks::` |
| Speed | `tests/*.rs`, suite `bench`, ignored | [Performance](../performance.md) |

`agent` and `ui` never load anything from `plugins/`, and `suite_layout` checks that. A plugin can change how it looks without breaking them. When a change to Mote breaks a plugin, `plugins` fails.

Each suite is one binary, so few binaries are linked. Each `tests/*.rs` file belongs to one file in `tests/suites/`.

## The scripted model

[`scripted.rs`](../../tests/support/scripted.rs) has a queue of replies. A request without a queued reply fails the test, and so does a reply that is never used or an attempt that is dropped unexpectedly. The check runs when the test ends, so an error that a background turn swallows still counts.

## Lua tests

A plugin's tests are the files in its `tests/` folder. Every plugin needs at least one. They are read when the tests run, so changing Lua compiles nothing.

```lua
local list = require("../list.lua")

test("a rule of a module", function()
	eq(list.count({}), 0)
end)

test("the plugin in a session", function()
	local s = open({ plugins = "'mote.todo'" })
	local text, status = s:call("todo", { add = { "Read it" } })
	eq(status, "succeeded")
	has(text, "0 of 1 done")
end)
```

Each case gets a Lua state of its own. `open` starts a real session, in which the plugins run in Mote's own host with the `mote` that every plugin gets. The test drives it from outside, so a test can't use anything a plugin couldn't, and there is no second version of the API to keep up to date. A diagnostic that the case didn't expect fails it.

`MOTE_LUA_TESTS` selects cases whose `plugin/file: name` contains the text. Add `-- --nocapture` to list them. A selection without cases is an error.

| `open` option | Meaning |
| --- | --- |
| `plugins` | Entries of this repository, as Lua source |
| `init`, `entries`, `after` | Lua that `init.lua` runs first, and the user's own plugins before and after those |
| `store` | `"sqlite"` (default) or `"jsonl"` |
| `files` | Files in the work folder, by name |
| `inside` | The name of a plugin to run code as, with `s:inside(code, ...)`. For modules that need `mote` |

[`lua_driver.rs`](../../tests/support/lua_driver.rs) lists the methods of a session and its terminal.

## Waiting

Wait for the event itself: a request, a frame, a file, the end of the turn. Hold a turn with a command that waits for a file, and use `terminal_with_clock` or `ManualClock` for time. Don't sleep, and don't assume that a number of yields is enough.
