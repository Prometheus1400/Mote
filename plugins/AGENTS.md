# Working on first-party plugins

[Write an extension](../docs/book/writing-extensions.md) explains the API, and the [README](README.md) what is here.

A new plugin needs its folder with `init.lua`, `types.lua`, `README.md` and `tests/`, an entry in [`mote-plugins.json`](../mote-plugins.json), and a row in the [README](README.md). Tests check the manifest and that each plugin has tests of its own.

## Rules

- Use only the public API in [`types/mote.lua`](../types/mote.lua). If a plugin needs more, the API needs a general capability that makes sense without the plugin.
- Plugins never read each other's files or state. They use exports and events, and a missing partner is normal: `mote.dock` shows whoever exports `dock_rows`, and `mote.processes` never names the dock.
- Keep state transitions separate from drawing and registration. Read facts the host owns from the host. Keep the plugin's own state private and expose only what other plugins need.
- Prefer plain Lua functions and tables. A plugin without a view doesn't need rendering options, and one without shared state doesn't need an API for it.

For each part a plugin offers, make it possible to restyle or combine it:

| Part | Rule |
| --- | --- |
| Appearance | `opts` sets icons, theme tokens, every word on screen, the order of parts and row limits. A `render` option replaces the drawing and gets the data the default one gets |
| Looks | Use [`bundled.look`](README.md#restyle-a-plugin-from-a-look), so that every look can restyle it. The user's options win |
| Placement | Each view can be turned off or moved, and the plugin works with no view |
| State | Exports read it (`list`, `get`) and act on it (`stop`, `send`) |
| Changes | One event for each kind of change, named `<plugin>.<what>`, such as `processes.changed` |
| Tools | Each has a [`describe`](README.md#write-a-tool-that-displays-well), and a case in the plugin's `tests/words.lua`, which checks what it says. [`presets`](presets/tests/described.lua) checks how each look draws any described tool |
| Types | Options, exports and events are in `types.lua` and in the README |

## Test

A plugin's tests are all in its `tests/` folder. A change to a plugin stays in its own folder, apart from a new plugin's two entries above and whoever uses what it offers: its rows, exports, events, or an option that a look in [`presets`](presets/looks/) sets. Never a Rust test: needing to edit one is a sign of coupling, so [move it](../tests/AGENTS.md).

```sh
MOTE_LUA_TESTS=todo/ cargo test --locked --test plugins plugin_tests   # one plugin's Lua tests
cargo test --locked --test plugins                                     # with the looks and each other
```

Lua tests are read when they run, so a change to Lua compiles nothing. [How to write one](../docs/design/testing.md#lua-tests).
