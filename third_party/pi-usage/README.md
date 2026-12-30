# pi-usage

`plugins/usage/` (`mote.usage`) ports the Codex usage parser and the footer and
report layout of [pi-usage](https://github.com/mtrojnar/pi-usage) to Lua.
pi-usage is MIT licensed (`LICENSE`, Copyright (c) 2026 timm-u, Copyright (c)
2026 Michał Trojnara). The source was read at commit
`5ef52713812e1f297a9232b207877199b026ef4e`.

## Imported and adapted paths

- `src/codex.ts`: the usage response parser, in `plugins/usage/providers.lua`.
- `src/format.ts`: durations, progress bars and safe display text, in
  `plugins/usage/format.lua`.
- `src/render.ts`: the report and footer layout and the color thresholds, in
  `plugins/usage/format.lua` and `plugins/usage/init.lua`.

## Changes from the TypeScript original

- **Codex and OpenCode Go only.** The other providers are not ported.
- **OpenCode Go reads OpenCode's usage endpoint**, which is Mote's own code.
  pi-usage scrapes the dashboard with a browser cookie or probes models.
- **Read-only GETs only.** Model probes, the startup banner and the widget are
  left out, so a check never sends a prompt or spends tokens.
- **Credentials never enter Lua.** Rust adds the credential of the named Mote
  connection, allows only its usage URL, refuses redirects, and bounds the
  response to 512,000 bytes and 15 seconds, the limits pi-usage uses.
