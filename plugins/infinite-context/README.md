# mote.infinite-context

The model folds finished parts of a long conversation into summaries as it works, and can read the exact originals back. It replaces Mote's own context manager, which summarises old messages when the context fills up.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.infinite-context" } }
```

You need to do nothing else. Mote tells you when it reminds the model to fold, or has to shorten old messages. A routine reminder passes by; an urgent one, a pause and a shortening stay in the transcript.

With [`mote.line`](../line/README.md) the footer says how far folding has got, with what needs attention first:

| Footer | Means |
| --- | --- |
| `fold reminders paused` | The model ignored the reminders, or folding keeps failing |
| `shortened 2 messages` | The last request had to shorten them to fit the window |
| `2 shortened` | Messages shortened earlier are still sent short |
| `fold suggested` | A reminder is unanswered |
| `≈64% folded` | The share of the conversation that folds stand for |

| Command | Shows |
| --- | --- |
| `/infinite-context` | A list to look around in: the figures, each fold with its summary and originals, and the cache |
| `/infinite-context status` | What is folded, and what can be, as text |
| `/infinite-context recall ID` | One fold |
| `/infinite-context cache` | Cached tokens, and what each fold saved |

History is never changed. To stop using it, remove the plugin: Mote's own context manager reads the same history.

## Options

These are the defaults. Give only what you want to change.

```lua
{ "mote.infinite-context", opts = {
    preserve_recent_messages = 3,    -- never folded
    preserve_recent_tokens = 5000,   -- never folded
    line = {},                       -- words and colours of the footer items; false for none
    inspector = {},                  -- title, tab and row words, preview_rows and list style
    min_range_chars = 5000,          -- smallest accepted original text for a raw fold call
    min_summary_chars = 50,
    max_summary_chars = 20000,
} }
```

## Tools for the model

| Tool | Use |
| --- | --- |
| `infinite_context_compress` | Fold one or more finished ranges, each with a summary and an optional topic |
| `infinite_context_recall` | Read a fold: its summary and child summaries, or the originals with `full = true`. Paged |
| `infinite_context_search` | Search summaries and folded originals |
| `infinite_context_status` | Show what can be folded, and why the last decision was made |
| `infinite_context_cache` | Show cached token use and what each fold saved |

Search scans; there is no index. It stops at 2,000 records or 1,000,000 bytes and returns a position to continue from, so "no match" may mean "not finished".

## What folding has done

`/infinite-context status` says how much of the conversation is folded, as does the first tab of `/infinite-context`:

```text
Folded: ≈64% of the conversation. ≈210.0K of originals are now ≈18.0K of summaries (91% smaller). Unfolded history ≈118.0K
```

Below that are the share of the model's window that the last request took, and the share of input tokens that the provider reported as read from its cache.

The folded share is that of the original messages, not of what is sent: 210k of 328k here. The system prompt and tools are not counted. New messages lower it until they are folded too. The sizes are [Mote's estimates](../../types/mote.lua), one token for four bytes, and are read from the history, so they are the same after a resume.

## Use it from another plugin

| Name | What it does |
| --- | --- |
| `mote.extensions.get("mote.infinite-context", "status")()` | The figures: folds, original, summary and unfolded tokens, coverage, window usage, cache hit rate, shortened messages and whether a reminder is unanswered or paused. They are those of the last request, fold or compaction, and asking while drawing is cheap. In a resumed session, a callback that cannot read history gets `unavailable` until the first of these |
| `mote.on("infinite-context.changed", fn)` | The same figures, when they change |

[`types.lua`](types.lua) lists every field.

## How it works

The plugin takes its approach from `billion-context@0.1.219`. It runs inside Mote, without a proxy or a second agent loop.

- **Tags.** Each message with text gets a tag like `<mem tokens="2.1K" type="tool:bash">175</mem>` in the model's input, so the model can name ranges. A [reply filter](../../docs/decisions/0091-reply-filters-and-prefixes.md) removes any tag the model copies into its answer.
- **Ranges.** `/infinite-context` and the model's reminders use the same ranges. Small exchanges can add up to a fold even when plugins save bookkeeping records between them. A reply and all its tool results stay together. Naming a result includes the whole exchange, unless that would touch protected work or another range.
- **Folds.** A checkpoint records the fold. A summary replaces the range in the model's input, as a user message marked as history. The model can combine summaries of the same depth, including any completed exchanges between them. The model can summarize original messages, combine those summaries, then combine them once more. The third level is final. The child summaries and original messages remain available for recall.
- **Partial folds.** If two ranges overlap, the plugin skips both. It saves the valid ranges together in one checkpoint and tells the model which ranges it skipped and why. The savings estimate compares the summary with the messages the model saw, including tags and any cuts. Asking to fold the same block again does nothing and doesn’t count as a failure.
- **Reminders.** When `infinite_context_compress` is available, [`policy.lua`](policy.lua) can suggest up to 12 ranges at the end of one request. The reminder isn’t saved. Under pressure it waits for another 22,500 tokens of growth or 10 minutes before repeating. Crossing 70%, 75% or 95% of the window can prompt a fresh reminder, even during the 10-minute pause after five ignored suggestions.
- **Failed folds.** After three failures, the plugin suggests one recovery attempt, then pauses reminders for 10 minutes or until a fold saves at least 500 tokens. Cancellations and requests to fold an unchanged block count as neither failures nor ignored suggestions.
- **Pressure.** At 95% of the window, when a request does not fit, or when the [provider says it is too long](../../docs/decisions/0092-overflow-retry.md), the manager shortens the largest old messages. It keeps 2,000 bytes at each end, calls no model, and makes the same cuts in later requests.
- **Context number.** The [shown figure](../../docs/design/frontend.md#context-use) is what the last request carried, so folds and cuts already in it are reflected. One made since shows at the next reply.
- **Notices.** You see a [notice](../../docs/decisions/0089-minimal-native-look-and-notices.md) when a reminder is sent, reminders pause or messages are shortened.

Resume rebuilds everything from history. A fork gets the folds made before its fork point and none made after.

[The probe](../../experiments/06-session-resume/infinite-context.md) has the measurements.
