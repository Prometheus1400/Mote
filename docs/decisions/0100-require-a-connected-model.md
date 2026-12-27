# 0100. Require a connected model

Status: Proposed
Date: 2026-12-27
Decision maker: Kaleb, not yet reviewed

## Context

With no provider set up, Mote installed a scripted model that answered `(scripted) <your prompt>`. A new user could mistake that for a model, and a headless script exited successfully without doing anything. Kaleb asked for the scripted model to leave the product.

## Decision

- No model stands in for a missing one. A prompt that has no connected route is refused before the session accepts it, so nothing is saved.
- The terminal keeps the draft and opens `/login`. Connecting never sends the draft. Headless exits with an error.
- A chosen model that cannot be connected is remembered and tried again, never replaced, as in [0067](0067-explicit-billing-switch.md).
- A session opens without a model, so it can still be read, named and resumed.
- The program has no offline or test model and no flag for one. Tests of the built program reach a loopback server as a [configured endpoint](0099-configured-endpoints.md).
- A connection that lists no models takes a typed model ID.

Alternatives:

- **An `--offline` flag that keeps the echo.** It keeps a test model in the product.
- **A placeholder route whose requests fail.** The turn starts, the prompt is saved and the draft is gone before the user learns why.
- **A setup screen before the first prompt**, as Codex has. It delays startup and stands between the user and their saved sessions.
- **Picking a model automatically when only one key is set.** Choosing a model chooses a cost.

## Consequences

Trying Mote now needs a provider or a local server. A script that relied on the echo fails. A provider that accepts any model ID cannot reject a mistyped one until the first request.

Checks: `tests/session_launch.rs` covers headless, and `tests/provider_management.rs` covers the terminal flow with fake sign-in and transport. No real provider has been tried.
