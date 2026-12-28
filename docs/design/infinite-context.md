# Infinite context

Code: [`plugins/infinite-context/`](../../plugins/infinite-context) · Tests: `plugins/infinite-context/tests/`, `tests/infinite_context_wire.rs`, `tests/infinite_context.rs`

`mote.infinite-context` is a plugin that replaces the context manager. The model itself folds finished stretches of the conversation into summaries, and can get the exact originals back later. History is never changed. It follows the behaviour of `billion-context@0.1.219`, without a proxy or a second agent loop.

```lua
return {
    { "Prometheus1400/Mote", plugins = {
        { "mote.infinite-context", opts = {
            preserve_recent_messages = 3,    -- never folded
            preserve_recent_tokens = 5000,   -- never folded
            min_range_chars = 5000,          -- smallest amount of original text per call
            min_summary_chars = 50,
            max_summary_chars = 20000,
        } },
    } },
}
```

These are the defaults.

## Tools for the model

| Tool | Use |
| --- | --- |
| `infinite_context_compress` | Fold one or more finished ranges, each with a topic and a summary |
| `infinite_context_recall` | Read a fold: its summary and child summaries, or the originals with `full = true`. Paged |
| `infinite_context_search` | Search summaries and folded originals |
| `infinite_context_status` | Show what can be folded, and why the last decision was made |
| `infinite_context_cache` | Show cached token use and what each fold saved |

You can use `/infinite-context`, `/infinite-context recall ID` and `/infinite-context cache`.

Search scans; there is no index. It stops at 2,000 records or 1,000,000 bytes and returns a position to continue from, so "no match" may mean "not finished".

## How it works

- **Tags.** Each message with text gets a tag like `<mem tokens="2.1K" type="tool:bash">175</mem>` in the model's input, so the model can name ranges. A [reply filter](../decisions/0091-reply-filters-and-prefixes.md) removes any tag the model copies into its answer.
- **Folds.** A fold is a checkpoint entry in history. It must cover complete call groups and leave recent and active work alone. A summary replaces the range in place, as a user message marked as history. Folds can be folded again, up to three tiers.
- **Reminders.** [`policy.lua`](../../plugins/infinite-context/policy.lua) decides when to suggest a fold, from growth and from how full the window is. It backs off when suggestions are ignored or folds fail. A reminder is added to the end of one request and is never saved. It counts when a request is prepared, not when the provider receives it.
- **Pressure.** At 95% of the window, when a request does not fit, or when the [provider says it is too long](../decisions/0092-overflow-retry.md), the manager shortens the largest old messages. It keeps 2,000 bytes at each end, calls no model, and makes the same cuts in later requests.
- **Context number.** The [shown figure](frontend.md#context-use) is what the last request carried, so folds and cuts already in it are reflected. One made since shows at the next reply.
- **Notices.** You see a [notice](../decisions/0089-minimal-native-look-and-notices.md) when a reminder is sent, reminders pause or messages are shortened.

Resume rebuilds everything from history. A fork gets the folds made before its fork point and none made after. To stop using infinite context, remove the plugin: the default manager reads the same history.

[Open work](../open-work.md#infinite-context) lists what is untested. [The probe](../../experiments/06-session-resume/infinite-context.md) has the measurements.
