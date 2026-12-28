# Working on bundled Lua

- Everything here is built into the binary. A new file needs an entry with its load policy in [`src/extensions/assets.rs`](../src/extensions/assets.rs), and a row in the [README](README.md).
- Put something here only if a session needs it or everyone should have it. Everything else is a [plugin](../plugins/AGENTS.md).
- Use only the public API in [`types/mote.lua`](../types/mote.lua). A module gets `mote` from its caller.
- A debug build reads these files from the checkout, so `/reload` shows an edit. A release build has to be built again.
- Theme palettes come from elsewhere: record changes in [`third_party/themes/`](../third_party/themes/README.md).
