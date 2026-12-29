# 0121. Get a configured endpoint's key from a command

Status: Accepted
Date: 2026-12-29
Decision maker: Kaleb

## Context

Some endpoints take short-lived tokens from a CLI, an SSO session or a password manager. [Keys came from](0099-configured-endpoints.md) an environment variable or `/login`, so such a token was fetched by a wrapper before Mote started and could not be renewed by it.

## Decision

An entry in `connections.json` may name a program and its arguments in `key_command`. Rust runs it for each attempt at a request and uses its output as the key. The helper owns signing in, renewing and caching. How it [runs and fails](../design/providers.md#key-commands) is in the design.

Alternatives:

- **Cache the key in Mote**, and run the command again when the key expires or is refused. Mote would need to know when a token expires, which its text does not say in general.
- **A shell line** in place of an argument array. Quoting would depend on the platform, and `["sh", "-c", "..."]` still works.
- **A Lua hook** that supplies keys. Credentials would pass through extensions, against [0065](0065-provider-authentication.md).

## Consequences

- A slow helper delays every request unless it caches.
- Requests on one connection fetch their keys one after another.
- `connections.json` can now run a program. Only the user writes it, and a project cannot add to it.
- Checks: the tests in `src/providers/key_command.rs`, `tests/custom_endpoints.rs` and `tests/provider_management.rs`. No real helper or server has been tried.
