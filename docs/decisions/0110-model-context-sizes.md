# 0110. Size each model from a shipped list, with a default cap

Status: Accepted (2026-12-27)
Date: 2026-12-27
Decision maker: Kaleb

## Context

Every model on a built-in connection was budgeted at 100,000 tokens. Mote compacted near 85,000 even when a model held a million. Kaleb agreed on 2026-12-27 to ship a list of real sizes, let the user override one, cap the default at 272,000 tokens and keep 100,000 for unlisted models. Two things were left open: where the override goes, and how the list stays current.

## Decision

- The list is a file in the repository, made from [models.dev](https://models.dev) by a script that someone runs. Mote never fetches it. ChatGPT sizes are written by hand, because models.dev has none.
- The default window is the smallest of the model's size, 272,000 tokens and the prompt size where its price goes up. The last one is new since the agreement. It matters today for Claude Haiku 5.5, which costs five times as much per token above 100,000.
- The override goes in `connections.json`, as a `context_window` under the connection's name. An entry for a built-in connection can set nothing else, so it cannot send a key elsewhere. It goes past both limits.

Alternatives:

- **A flat 272,000 cap.** Simpler to explain, but Haiku 5.5 would cross its price step without the user choosing to.
- **No cap.** Every request in a long session resends the whole conversation, so cost grows with the window.
- **Fetch the list at startup.** New models would work at once. It adds a request to a third party and a way to fail, and the same version of Mote would behave differently from day to day.
- **Ask the provider.** Not looked into for each one. The ChatGPT sign-in library Mote uses returns only model names.
- **Override in `settings.json`.** Mote rewrites that file, so a manual edit can be lost ([0099](0099-configured-endpoints.md)).

## Consequences

Conversations on most models run longer before they are summarised, so late requests in a session are larger and cost more than before. A model newer than the list gets 100,000 until the list is refreshed. A size that is too large makes the provider refuse a request.

Checks: unit tests cover the rule and the file, and a test prepares a route on ChatGPT, OpenAI and Anthropic with and without an override. No size has been checked against a live service.
