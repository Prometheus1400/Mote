# pi-usage

`plugins/usage/` (`mote.usage`) is a Lua port of the provider checks, formatting
and footer/report layout of
[pi-usage](https://github.com/mtrojnar/pi-usage), which is MIT licensed
(`LICENSE`, Copyright (c) 2026 timm-u, Copyright (c) 2026 Michał Trojnara).
The source was read at commit `5ef52713812e1f297a9232b207877199b026ef4e`.

## Where it lives

- `plugins/usage/format.lua`: duration, progress bar, report and footer formatting.
- `plugins/usage/providers.lua`: usage endpoint parsers (ChatGPT, Anthropic OAuth,
  Kimi, Z.AI, OpenRouter, DeepSeek, Moonshot, MiniMax), quota response header
  parsers and the one-token probe loop.
- `plugins/usage/init.lua`: Mote plugin surfaces (`line_items`, `dashboard_items`,
  a widget view and `/usage`).

## Changes from the TypeScript original

- Credentials never enter Lua. Every request goes through Mote's public
  `mote.http.request` API, where Rust holds the secret, injects the auth header,
  restricts each connection to its own origins, forbids redirects and bounds the
  response body.
- Anthropic checks OAuth Pro/Max tokens against `/api/oauth/usage` and falls back
  to a one-token probe reading `anthropic-ratelimit-unified-*` headers (Mote's
  Anthropic sign-in is an API key, which uses the probe).
- OpenCode Go uses quota response headers from a minimal probe; pi-usage's
  dashboard HTML scrape needs a session cookie, which Mote's credential boundary
  does not hand to plugins.
- Providers whose key Mote does not store natively (OpenRouter, DeepSeek, Moonshot,
  Kimi Coding, Z.AI, Xiaomi/Qwen plans, MiniMax, Copilot) are opt-in under
  `opts.providers` and name a configured Mote connection in `connections.json`.
