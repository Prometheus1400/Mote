# Write an extension

An extension is Lua that Mote runs. It can add a command, a tool for the model, a key or something on screen, react to what the session does, or replace a part of Mote. This guide goes from three lines in a file to a plugin that others install. Mote's own plugins use the same API, so [`plugins/`](../../plugins) is full of longer examples.

You need [Mote](../../README.md#install) and some Lua. Mote runs Lua 5.4 and has no sandbox: an extension can do whatever you can.

**Mote is in beta, and the API can change in any release, without a period in which both ways work.** [Publish](#publish) says what that means for a plugin that others use.

## Start in `init.lua`

Mote runs `~/.config/mote/init.lua` when it starts (or `$XDG_CONFIG_HOME/mote/init.lua`, or what `--init PATH` names). The global `mote` is the whole API.

```lua
-- init.lua
mote.commands.register("hello", function(call)
    mote.ui.notify("Hello, " .. (call.arguments[1] or "you") .. "!")
end, { description = "Say hello" })
```

Start Mote and type `/hello Ada`. After a change, run `/reload`: it loads all Lua again, and works while no turn runs. No model is needed for any of this.

If something is wrong, Mote says which file and line, leaves that extension out and loads the rest. To check your Lua without opening the terminal, run any command headless. Problems go to stderr:

```sh
mote --headless --invoke hello
```

This prints what is wrong with your Lua, but not what `/hello` said.

## Give it a file

Move code that grows into a file of its own. The file returns a `setup` function, which gets the options you write in `init.lua`:

```lua
-- greet.lua
return {
    setup = function(opts)
        opts = opts or {}
        local greeting = opts.greeting or "Hello"

        mote.commands.register("greet", function(call)
            mote.ui.notify(greeting .. ", " .. (call.arguments[1] or "you") .. "!")
        end, { description = "Say hello your way" })
    end,
}
```

```lua
-- init.lua
return {
    { "./greet.lua", opts = { greeting = "Moin" } },
}
```

`init.lua` returns a list of what to load. A relative path starts at the folder of `init.lua`. Begin it with `./`, because `owner/repo` means GitHub. `~/` works too. It can also name a folder with an `init.lua`. [More kinds of entries](../design/extension-host.md#which-plugins-load).

Two rules save trouble later:

- **`setup` only registers.** The session may not be open yet, so do the work in callbacks. Commands, tools, checks and themes can be registered only in `setup`.
- **Lua state is gone after `/reload`** and when you change session. Keep what matters in [the session's history or your settings](../design/extension-host.md#working-together).

## Let your editor help

[Lua API](lua-api.md) has every function and type, with examples. The same is in [`types/mote.lua`](../../types/mote.lua) for your editor. With the [Lua language server](https://luals.github.io), your editor completes and checks against it. Put this in `.luarc.json` beside your code, with the path to your clone of Mote:

```json
{
  "runtime.version": "Lua 5.4",
  "workspace.library": ["/path/to/Mote/types"]
}
```

If you installed plugins from Mote's repository, you already have a copy in `~/.local/share/mote/plugins/github.com/Prometheus1400/Mote/types`.

## Build one

Each example is a whole file. Name it in `init.lua` as above.

### A tool for the model

The model decides when to call a tool from its `description`, and what to send from its `schema`. What you return is what it reads.

```lua
-- who_is.lua
return {
    setup = function(opts)
        local people = opts.people

        mote.tools.register({
            name = "who_is",
            description = "Look up a colleague by first name. Use it when the user names one.",
            schema = {
                type = "object",
                properties = { name = { type = "string" } },
                required = { "name" },
            },
            display = { label = "Who is" },
            handler = function(call)
                local found = people[call.args.name:lower()]
                if not found then error("nobody here is called " .. call.args.name, 0) end
                return found
            end,
        })
    end,
}
```

```lua
-- init.lua
return {
    { "./who_is.lua", opts = { people = { ada = "Ada Obi, billing, in Lagos" } } },
}
```

An error fails the call, and the model reads its text. `display` decides [how the call looks](../../plugins/README.md#write-a-tool-that-displays-well). To replace a tool of Mote's, register one with the same name.

### Watch the session, or stop a tool call

`mote.on` hears [what the session does](../design/extension-host.md#session-events). A check runs before a tool and can refuse the call. Return nothing to allow it, or the reason to refuse it, which the model reads:

```lua
-- careful.lua
return {
    setup = function(opts)
        opts = opts or {}
        local slow_ms = opts.slow_ms or 60000

        mote.on("turn_ended", function(turn)
            if turn.elapsed_ms >= slow_ms then
                mote.ui.notify(("That took %d s and %d tool calls"):format(turn.elapsed_ms // 1000, turn.tools))
            end
        end)

        mote.tools.register_check("shell", function(ctx)
            local command = ctx.tool.args.command or ""
            if command:find("git push", 1, true) and command:find("--force", 1, true) then
                return "Force pushes are not allowed here. Ask the user to do it."
            end
        end)
    end,
}
```

A check like this one catches mistakes. It is no protection from a model that means to get around it.

### Something on screen, and a key

A view returns the rows to draw, or nothing to take no room. Mote draws it again when you ask with `request_refresh`. Colours are tokens of the theme, such as `accent`, so they fit whichever theme is on. `MoteSemanticToken` in the [types](../../types/mote.lua) lists them. A piece of a row with a `url` is a [link](../design/terminal-appearance.md#links) the user can open.

This one counts tool calls above the composer, and Alt+T hides it:

```lua
-- tally/init.lua
return {
    setup = function(opts)
        opts = opts or {}
        local count, visible = 0, true

        mote.on("tool_result_accepted", function()
            count = count + 1
            mote.ui.request_refresh("tally")
            mote.emit("tally.changed", count)
        end)

        mote.ui.register_view({
            id = "tally",
            render = function()
                if count == 0 or not visible then return nil end
                return {
                    spans = {
                        { text = (opts.label or "Tool calls") .. ": ", token = "text.muted" },
                        { text = tostring(count), token = "accent" },
                    },
                }
            end,
        })

        mote.ui.register_action("toggle", function()
            visible = not visible
            mote.ui.request_refresh("tally")
        end, { scope = "global", shortcut = opts.key or "alt+t" })

        mote.extensions.export("count", function() return count end)
    end,
}
```

`when` limits a key to some states, such as `when = { "idle" }`. A key that two plugins ask for does nothing, and Mote says so, so let the user choose yours.

A callback that waits for the user says so with `mote.ui.blocked`, and the terminal can [show it in its tabs](usage.md#status-in-your-terminal). Hold what it returns in a `<close>` variable, so that the wait ends however the callback does: `local waiting <close> = mote.ui.blocked("question")`. The kind is `question`, `permission` or `auth`, which are the ones terminals know. Leave it out, `mote.ui.blocked()`, when you wait for something else.

### Go further

| To | Read |
| --- | --- |
| Run a program beside the conversation, or give the agent a message | [Processes](../design/extension-host.md#processes-and-messages-to-the-agent) |
| Start another agent | [Sessions of a plugin](../design/extension-host.md#sessions-of-a-plugin) |
| Add to the system prompt | [The system prompt](../design/context-and-session-store.md#the-system-prompt) |
| Change the look, or let looks restyle your plugin | [Looks](../../plugins/presets/README.md), and [restyling a plugin](../../plugins/README.md#restyle-a-plugin-from-a-look) |
| Replace the editor, the context manager or the session store | [Conflicts](../design/extension-host.md#conflicts), then the types. [`examples/sqlite-store`](../../examples/sqlite-store/README.md) is a whole store |
| Split a plugin into files | [Modules](../design/extension-host.md#modules) |

## Work with other plugins

What a plugin passes to `mote.extensions.export` is public, and so are the events it sends with `mote.emit`. The tally above has one of each. Another plugin can use them:

```lua
-- report.lua
return {
    setup = function()
        mote.on("tally.changed", function(count)
            if count == 100 then mote.ui.notify("100 tool calls") end
        end)

        mote.commands.register("report", function()
            local count = mote.extensions.get("you.tally", "count")
            mote.ui.notify(count and ("%d tool calls"):format(count()) or "you.tally is not loaded")
        end, { description = "Say how many tool calls there were" })
    end,
}
```

Ask for an export when you need it, not in `setup`, and expect `nil`: the other plugin may be off. If yours is useless without it, say so with `needs` in [the manifest](#publish).

`you.tally` is the name from the manifest. A plugin that `init.lua` loads by path has that path as its name, exactly as written there.

## Publish

A plugin is published by pushing it to a git repository. There is no registry. One plugin needs these files:

```text
tally/
  mote-plugins.json
  init.lua
  README.md
```

```json
{
  "api": 1,
  "plugins": {
    "you.tally": {
      "path": ".",
      "description": "Counts tool calls above the composer"
    }
  }
}
```

| Field | Meaning |
| --- | --- |
| `api` | The version of the Lua API the plugins are written for. It is `API_VERSION` in [`src/extensions/repositories.rs`](../../src/extensions/repositories.rs) |
| `plugins` | Each plugin by its full name. Start it with a name of your own, not `mote.` or `bundled.` |
| `path` | The folder with its `init.lua`, from the top of the repository. A repository can hold several |
| `description` | What it does, for people |
| `needs` | Names of plugins that must be enabled too. They are set up first. Mote does not install them |

Try it from the folder before you push. Mote reads it in place, so `/reload` picks up your changes:

```lua
-- init.lua
return {
    { dir = "~/code/tally", opts = { label = "Calls" } },
}
```

With several plugins in the repository, list the ones to enable: `plugins = { "you.tally", { "you.other", opts = {} } }`.

After you push, people install it with `mote plugins install`:

```lua
-- init.lua
return {
    { "you/tally", tag = "v1.*", opts = { label = "Calls" } },
}
```

**Tag your releases**, such as `git tag v1.0.0 && git push --tags`. `tag = "v1.*"` follows the newest one that matches and skips pre-releases such as `v1.1.0-rc1`. Without a pin, people get your newest release that fits their Mote, or your newest commit while you have no release. [All pins](../design/extension-host.md#which-plugins-load). `mote plugins update` moves to a newer version, and `plugins.lock.json` beside `init.lua` records the commits.

**When the API changes**, change what broke and tag a release. During the beta `api` stays 1, also when the API breaks, so the number does not tell whether a plugin fits. One that does not fit reports an error when it loads or runs. Tell people which version of Mote you tested with. After the beta the number goes up with the API, and Mote then skips plugins with another number and says which side to update. Without a manifest, a repository with an `init.lua` at its top is one plugin named after its folder, and Mote cannot tell whether it fits.

## Test it

Mote has no command that tests a plugin, and its test support is not published on its own. From a clone of Mote you can run your tests the way the first-party plugins do. This needs a Rust toolchain, a C compiler and the SQLite 3 development library.

```lua
-- tally/tests/tally.lua
test("a tool call raises the count", function()
    local s = open({ plugins = "'you.tally'" })
    s:write_file("notes.md", "one line")
    s:call("read", { path = "notes.md" })
    eq(s:view("tally", { width = 80 }), { "Tool calls: 1" })
end)
```

`open` starts a real session with a scripted model, so nothing goes to a provider. In the clone:

1. Copy or link your plugin to `plugins/tally`.
2. Add it to the clone's `mote-plugins.json`, as `"you.tally": { "path": "plugins/tally", "description": "…" }`.
3. Run its tests:

```sh
MOTE_LUA_TESTS=tally/ cargo test --locked --test plugins plugin_tests
```

[Testing](../design/testing.md#lua-tests) lists what `open` takes, and [`plugins/*/tests/`](../../plugins) has more examples.
