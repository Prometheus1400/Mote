# pi-usage

`plugins/usage/` (`mote.usage`) is a Lua port of the usage endpoint parsers,
footer layout and report formatting of
[pi-usage](https://github.com/mtrojnar/pi-usage), which is MIT licensed
(`LICENSE`, Copyright (c) 2026 timm-u, Copyright (c) 2026 Michał Trojnara).
The source was read at commit `5ef52713812e1f297a9232b207877199b026ef4e`.

## Where it lives

- `plugins/usage/providers.lua`: usage and balance response parsers for ChatGPT
  (`/backend-api/wham/usage`), Anthropic OAuth (`/api/oauth/usage`), OpenRouter
  (`/api/v1/key` and `/api/v1/credits`), DeepSeek (`/user/balance`), Moonshot
  (`/v1/users/me/balance`) and Kimi Coding (`/coding/v1/usages`).
- `plugins/usage/format.lua`: duration, progress bar, report and footer
  formatting.
- `plugins/usage/init.lua`: Mote plugin surfaces (`line_items`, `/usage` and
  refresh timers).

## Changes from the TypeScript original

- **Read-only GETs only.** One-token model probes, OpenCode dashboard HTML
  scraping, startup banner and widget are omitted: Mote's `mote.http.request`
  allows only `GET` requests to fixed usage endpoints or the origin of a
  configured connection, so background checks never send model prompts or spend
  tokens.
- **Credentials never enter Lua.** Rust injects the credential for the named
  Mote connection, restricts the URL to the provider origin, refuses redirects
  and bounds the response body to 512,000 bytes with a 15-second timeout.
- **Anthropic needs an OAuth token.** Mote's `/login anthropic` stores an API
  key; without OAuth (`sk-ant-oat…`) there is no `/api/oauth/usage` access and
  the plugin skips Claude instead of probing `/v1/messages`.
- **Provider set.** Codex (ChatGPT OAuth), Claude (Anthropic OAuth), OpenRouter,
  DeepSeek, Moonshot and Kimi Coding are ported. OpenCode Go/Zen, Copilot, Z.AI,
  Xiaomi, Qwen and MiniMax are not part of this port.
- **Footer and report.** Surfaces are a `mote.line` line item (`line_items`) and
  `/usage` (plus exports `get` and `refresh` and event `usage.changed`), styled
  by the `codex`, `claude-code` and `mote-minimal` preset looks.
