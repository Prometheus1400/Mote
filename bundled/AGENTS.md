# Working on bundled Lua

- Everything here is built into the binary. A new file needs an entry with its load policy in [`src/extensions/assets.rs`](../src/extensions/assets.rs), and a row in the [README](README.md).
- Put something here only if a session needs it or everyone should have it. Everything else is a [plugin](../plugins/AGENTS.md).
- Use only the public API in [`types/mote.lua`](../types/mote.lua). A module gets `mote` from its caller. A user should be able to replace a policy without changing Rust.
- For [context and storage](../docs/design/context-and-session-store.md), check the same history before and after a fork. A manager must respect the view's last position, including in its caches, and keep calls with their results. Know how much history it retains between steps.
- A store confirms a contiguous prefix. Check what reopens after a failed append and how the store reports a failure to the writer.
- A debug build reads these files from the checkout, so `/reload` shows an edit. A release build has to be built again.
- Theme palettes come from elsewhere: record changes in [`third_party/themes/`](../third_party/themes/README.md).
