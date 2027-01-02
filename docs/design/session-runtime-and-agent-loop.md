# Session and agent loop

Code: [`src/session/mod.rs`](../../src/session/mod.rs), [`src/agent/turn_loop.rs`](../../src/agent/turn_loop.rs), [`src/agent/prepare.rs`](../../src/agent/prepare.rs), [`src/clients/json/server.rs`](../../src/clients/json/server.rs), types in [`src/contracts/`](../../src/contracts)

The session owns the conversation. The loop runs one step at a time for it. Only the session accepts history and [ends a turn](../decisions/0007-session-turn-ownership.md).

[One Tokio task](../decisions/0034-session-task.md) owns each open session and handles its messages in order. Commands from the client and reports from the loop share that inbox, so the session can accept a correction or a cancel while a tool runs. Saving happens on a separate writer and reports back. [Diagnostic spans](diagnostics.md) follow the session and turn through that acknowledgement; loop completion and persisted completion are separate events.

## What a client can send

| Command | When | Effect |
| --- | --- | --- |
| Submit | Idle | Accept the prompt and start a turn. During a turn the session answers "busy" |
| Steer | During a turn | Hold the message until the [current tool batch ends](../decisions/0006-steering-after-tool-batches.md), then add it to the same turn |
| Follow up | Any time | Queue the message [in memory](../decisions/0005-queued-follow-ups.md) for a turn of its own |
| Retry | Idle | Start a turn on the history as it stands ([below](#retrying)) |
| Cancel | During a turn | Stop the turn. Ignored once the final save has started |

Saved [notices](../decisions/0089-minimal-native-look-and-notices.md) and effort choices are recorded during a turn too: no request carries them, so they cannot change what the turn is doing. Any other record from outside a turn is refused with "busy" until it ends.

A client attaches by getting [the current state and a subscription together](../decisions/0046-frontend-snapshot-and-subscription.md), so nothing is missed or seen twice. A client that falls behind attaches again.

## Driving a session from another program

`mote --headless --json` gives a script, an editor or another Mote the same operations as the terminal ([`src/clients/json/server.rs`](../../src/clients/json/server.rs)). Requests come in on stdin and everything else goes out on stdout, one JSON object per line.

```jsonl
{"id": 1, "do": "attach"}
{"id": 2, "do": "prompt", "text": "Fix the typo in README.md"}
```

```jsonl
{"ready": {"session": "s-812-1766700000", "directory": "/work", "connection": "chatgpt", "model": "...", "context_window": 272000}}
{"id": 1, "result": {"turn": null, "phase": "idle", "through": 0, ...}}
{"event": {"type": "started", "turn": 1, "cause": "prompt"}}
{"event": {"type": "accepted", "turn": 1, "record": {"pos": 1, "entry": {"kind": "user", "text": "Fix the typo in README.md"}}}}
{"id": 2, "result": {"state": "started", "turn": 1}}
{"event": {"type": "completed", "turn": 1, "through": 6}}
```

| `do` | Fields | Answer |
| --- | --- | --- |
| `attach` | `stream` (none) | The current state. Live events follow from exactly that point |
| `detach` | `stream` | `{}` |
| `page` | `through`, `cursor` (1), `limit` (64, the most) | `records`, and `next` if there are more |
| `prompt`, `follow_up` | `text` | `state`: `started`, `queued` or `queued_for_later`, with the `turn` |
| `steer` | `turn`, `text` | The same. Refused with `stale_turn` if the turn is over, stopping or saving its last step |
| `interrupt` | `turn` | `state`: `stopping`. Refused with `stale_turn` if the turn is over, and `busy` if its last step is being saved |
| `resume_follow_ups` | | `{}` |
| `queue` | | The waiting messages: `id`, `kind` (`steering` or `follow_up`), `text`, `held` |
| `change_queue` | `change` | The texts that a `take` removed, else `[]`. Refused as a whole if a message is no longer there. `change` is one of `{"kind": "take", "ids": [1]}`, `steer` and `send` with the same field, and `{"kind": "move", "id": 1, "to": 0}` |

- **Answers.** Each one repeats the request's `id`, which can be any JSON value. A refused request gets `error`, with a `code` such as `busy` and sometimes a `detail`. An answer comes after the events that happened before it. Without an `attach` there are answers but no events.
- **Events** are the ones the terminal draws. `started` comes first in every turn, with its `cause`: `prompt` (typed or queued), `message` (a plugin's) or `retry`. A retry adds no record. Each turn then ends with one `completed`, `failed` or `interrupted`. Each `preview` holds the attempt's cumulative `text`, `thinking` and latest provisional `tool`, when present. A slow reader gets only the newest preview, without losing one field when another changes. After `overflow`, attach again: the snapshot includes `partial_reply`, `partial_thinking` and `provisional_tool`. Records have the [Lua shape](../../types/mote.lua), without provider-only replay data.
- **Streams.** Attach with a number as `stream` for a second flow of events beside the first; each of its events carries that number. A client uses one to show the session while it goes on following it.
- **Printing.** Startup messages and anything a plugin prints go to stderr.
- **With `--prompt`** there are no requests: the events of one turn are written, and the exit status is 1 if it failed.
- **Ending.** When stdin closes, Mote finishes the running turn and its follow-ups, then exits. On SIGTERM, SIGHUP or Ctrl+C, or when nobody reads stdout any more, it interrupts the turn, saves it and exits with status 1. Without `--json`, headless mode does the same on these signals.
- **Lost output.** If a line cannot be written, a closed pipe included, or the events that fill the lines are lost, the exit status is 1 even though the turn finished. A failure of the session or of the `--prompt` turn is reported first. Nothing is run again to deliver a line.

## A step

1. **Prepare.** Rust [works out the budget](../decisions/0078-request-budget.md): the model's window, minus tools, formatting and room for the reply. Extensions [contribute guidance once](../decisions/0079-prompt-timing.md). The context manager returns the input.
2. **Stream.** Answer text, readable thinking and tool previews go to the client as they arrive. Previews are never executed. [Reply filters](../decisions/0091-reply-filters-and-prefixes.md) see only the answer text before it is shown or saved.
3. **Record.** When the whole reply has succeeded, the session accepts it. Once the store has [saved it](#what-complete-promises), the loop runs its calls [one at a time, in order](../decisions/0009-code-mode-and-sequential-calls.md). Every call gets exactly one outcome.
4. **End the step.** The loop reports what happened. The session decides, in one operation, whether to continue or finish.

| At the end of a step | The session |
| --- | --- |
| Tools ran, a check asked for more, or steering is waiting | Accepts the feedback and the steering, and continues |
| The model answered and nothing is waiting | Saves, reports completion, then starts the next follow-up |
| The step failed | Reports the failure, returns undelivered steering and holds the queue |
| The turn was cancelled | Saves what happened, then reports the interruption |

A turn that was accepted but cannot be set up, for example because no model is connected any more, never reaches the loop. The client that drives the session ends it as a failed step.

## Asking for another step

Before a turn finishes, extensions can run [completion checks](../decisions/0053-independent-completion-checks.md). Each one stays silent or gives a reason to go on, such as "two tests still fail". All reasons go into the next step together. A check decides for itself [when to stop asking](../decisions/0054-extension-stopping-rules.md), and Mote sets no limit. A check that throws is [reported by name](../decisions/0055-completion-check-errors.md) and does not block the others.

## Cancelling

Rust [owns cancellation](../decisions/0018-rust-owned-cancellation.md); an extension cannot refuse it. The loop starts nothing new, signals running work and waits up to [250 ms](../decisions/0032-cancellation-grace-period.md).

- Finished calls keep their results. Calls that never started are recorded as cancelled.
- A call that may have changed something, with no known result, is recorded as **unresolved**: it gave no answer, or it was stopped while running, as a [shell command](tool-system.md#native-tools) is. The model is told that the outcome is unknown.
- A call that failed or did not finish, and made [nested calls](tool-system.md#calls-inside-calls), tells the model which of them ran, by name and status. If the outcome of one is unknown, a cancelled parent is unresolved too.
- Steering that was not delivered [goes back into the composer](../decisions/0097-undelivered-input.md). Queued follow-ups wait for `/resume-followups`.

A result that arrives after this is used only for cleanup.

## Retrying

The model layer says whether a failure is temporary and keeps the delay the provider asked for (`Retry-After` or `retry-after-ms`). The loop sends the same prepared request again, up to five times in a step, and runs no tool or extension again ([0037](../decisions/0037-bounded-model-retries.md), [0101](../decisions/0101-retry-with-backoff.md)).

| Case | What happens |
| --- | --- |
| Temporary failure | Wait about 1, 2, 4, then 8 seconds, or the provider's delay if that is longer |
| Server sends nothing until the read timeout (60 s, or 600 s for a configured endpoint) | Send it once more. A second silence in the step ends it |
| Provider asks for more than 60 seconds | End the step and say how long it asked for |
| Request too long | Ask the context manager for [one smaller request](../decisions/0092-overflow-retry.md) |
| Usage limit, refused credential, cut-off or rejected request | End the step |

The numbers are `RetryPolicy::DEFAULT` in [`src/agent/model_retry.rs`](../../src/agent/model_retry.rs). Cancelling ends a wait at once and sends nothing more.

While waiting, the native look draws one row: the reason, the seconds left, the attempt and `Esc to stop`. A look with its own activity row gets the same words as `data.label`, and `data.retry` ([`MoteRetryWait`](../../types/mote.lua)). Headless runs write each wait to stderr.

When the step fails, the transcript keeps a notice with the cause, the HTTP status and code, the number of attempts and a next step such as `/login` or `/compact`. It is display only, so a resumed session does not show it. Compaction and requests made by Lua do not retry.

`/retry` starts a turn on the saved history without adding a message. It applies when the newest entry, ignoring extension entries, is a user message or a tool result, so it also works after a restart. Calls left without an outcome are recorded as unresolved first, and no call runs again. Queued follow-ups stay paused until `/resume-followups`.

## What "complete" promises

The model can use a result as soon as the session accepts it. [Completion and interruption wait](../decisions/0075-turn-boundaries.md) until the store confirms everything up to the last record. If a save fails, Mote stops, reports it and exits; changes to your files stay.

A tool can change things that outlive Mote, so a reply's calls run only after the reply is saved. The loop waits once, before the first call, and not for the results, which are saved while it goes on. It waits after plugins have heard of the reply: the save is already under way by then, so this adds the least time. Cancelling ends the wait at once, and if the save fails, none of the calls runs.

If Mote dies in the middle of a tool call, the saved history has a request with no result. On resume the session records an unresolved outcome for it. It [never runs the call again](../decisions/0074-session-storage.md).

This keeps a record of what may have run. It does not undo an effect or prevent a repeated one: the model can ask for the same thing again. It is also only as strong as what the [store confirms](context-and-session-store.md#the-store). A store that confirms a record before it is durable can lose the request after its call has run.
