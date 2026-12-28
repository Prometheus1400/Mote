# 0091. Let extensions label model input and filter reply text

Status: Accepted
Date: 2026-12-26
Decision maker: Kaleb

## Context

`bundled.memory` puts a position tag on each message it sends, so the model can name ranges to fold. Models sometimes copy the tag. Mote then displayed the copy and saved it in history, where it was tagged again. The tags are needed; readers should never see them.

Teaching Rust to hide this tag would tie the host to one extension's format. Rebuilding every message in Lua just to add a tag also made each step slower as the context grew.

## Decision

Two general contracts, neither of which knows about memory:

- **Prefix.** A `history` item for a single entry may carry `prefix`, an opaque string that Rust places before the entry's own text in that request only. This extends [0077](0077-context-input.md).
- **Reply filter.** `mote.register_reply_filter(factory)` returns `push(delta)` and `flush()`. The factory runs once per model attempt. Filtered text is what the UI shows, history keeps and completion checks read. Filters chain in load order.

Streamed text waiting for a busy filter is merged, so a slow filter delays the display but not the provider stream. After a filter error the original reply is kept, with a warning that names the extension. Replies pay nothing when no filter is registered. Tool arguments and signed provider data are never filtered.

Rust also reuses records read earlier in the same turn, so references cost no extra store reads.

## Consequences

Extensions own both the tag format and its removal. A filter can change what the user sees and what history keeps, which fits Mote's trusted-extension model but makes a faulty filter visible. Preview text can lag by the few characters a filter holds back.

The rejected alternatives were a host list of hidden tags and a structured note field; both put one extension's needs in Rust.

Checks: `agent_loop`, `prepare` and `reply_filter` unit tests, `plugins/infinite-context/tests/echo.lua` (every two-cut split of each sample) and `infinite_context`. [Measured step latency](../../experiments/06-session-resume/infinite-context.md#large-unfolded-context) stays close to the default manager's.
