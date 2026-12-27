# 0099. Configure compatible endpoints in a file the user owns

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb

## Context

Mote could reach four fixed services. Kaleb asked for any OpenAI- or Anthropic-compatible endpoint. The definitions need a home, and the transport refused every address it did not know.

## Decision

- Endpoints live in `connections.json` in the config directory. The user writes it and Mote only reads it.
- An entry's name is a connection like any other, for `--connection`, `/login`, `/logout` and `/models`. It is also its own provider.
- The transport allows each connection its own URL and nothing else.
- Keys stay in the environment or Mote's private key store. The file has no field for one.
- OpenAI Chat Completions, OpenAI Responses and Anthropic Messages are supported, through the existing adapters.

Alternatives:

- **`settings.json`.** Mote rewrites it from memory when a default changes, so an edit made while Mote runs would be lost.
- **`init.lua`**, the [user configuration entry point](0040-luau-configuration.md). `--connection` and `--list-models` need the endpoints before Lua loads or without a session, and Lua would then decide where Rust sends a key ([0065](0065-provider-authentication.md)).
- **Overriding the base URL of the built-in connections.** Only one endpoint of each kind could exist, and a key meant for OpenAI could go elsewhere.

## Consequences

The file can be kept in dotfiles. There is one more configuration file, and changing it needs a restart. Mote cannot know what an unknown model supports, so reasoning effort stays at the provider's default.

Checks: `tests/custom_endpoints.rs` runs the real binary against a scripted loopback server for each API. No real server has been tried.
