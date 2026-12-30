# Working on providers

Read the [provider contracts](../../docs/design/providers.md) and the [loop's retry policy](../../docs/design/session-runtime-and-agent-loop.md#retrying).

- Keep wire formats and provider exceptions in the adapter. Normalize meaning across routes: for example, input usage includes cached tokens, and a missing count isn't zero.
- A preview is provisional. Require the provider's success signal before releasing any calls, even if a call looked complete before the stream ended.
- Classify failures and preserve retry hints. The loop decides whether to retry. Never silently switch connection, account, credentials or model.
- Keep call IDs intact. Replay provider data only on a compatible route. Check both the request that produced it and the next request that sends it back.
- Use offline fixtures for truncated, malformed, repeated and contradictory events. Assert what reaches the caller, including that a failed reply releases no calls.
