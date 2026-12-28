# mote.infinite-context

The model folds finished parts of a long conversation into summaries as it works, and can read the exact originals back. It replaces Mote's own context manager, which summarises old messages when the context fills up.

```lua
{ "Prometheus1400/Mote", plugins = { "mote.infinite-context" } }
```

You need to do nothing else. Mote tells you when it reminds the model to fold, or has to shorten old messages.

| Command | Shows |
| --- | --- |
| `/infinite-context` | What is folded, and what can be |
| `/infinite-context recall ID` | One fold |
| `/infinite-context cache` | Cached tokens, and what each fold saved |

History is never changed, so you can remove the plugin at any time and go on with the same session.

[Infinite context](../../docs/design/infinite-context.md) has the options, the model's tools and how it works. What has not been checked is in [open work](../../docs/open-work.md#infinite-context).
