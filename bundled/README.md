# Bundled Lua

The Lua that is built into Mote. It uses the [public API](../types/mote.lua), so you can switch off or replace any of it. What you install from git is in [`plugins/`](../plugins/README.md).

| Path | Name | What it does |
| --- | --- | --- |
| `context/manager.lua` | `bundled.context` | Chooses what the model sees, and summarises old messages |
| `context/prompt.lua` | `bundled.prompt` | Builds the system prompt |
| `context/project-guidance.lua` | `bundled.project-guidance` | Adds `AGENTS.md` files to it |
| `context/skill-guidance.lua` | `bundled.skill-guidance` | Adds the list of skills to it |
| `store/` | `bundled.store` | Saves sessions, in SQLite or JSONL |
| `effort/` | `bundled.effort` | Shift+Tab for the reasoning effort |
| `mentions/` | `bundled.mentions` | `@` for files |
| `themes/` | `bundled.theme.…` | The colour themes |
| `look.lua` | `bundled.look` | A module with which [plugins follow looks](../plugins/README.md#restyle-a-plugin-from-a-look) |

Set options or switch one off by its name in `init.lua`:

```lua
return {
    { name = "bundled.context", opts = { compact_at = 0.7 } },
    { name = "bundled.effort", enabled = false },
}
```

A session cannot open without a context manager, a prompt builder and a store, so replace those and don't only switch them off. [Context and session store](../docs/design/context-and-session-store.md) explains the first two rows and the store. [Extension host](../docs/design/extension-host.md#which-plugins-load) explains the entries.
