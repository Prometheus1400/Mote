# Automation

Use headless mode from scripts. It uses the same `init.lua`, tools, store and
model route as the terminal.

## Run prompts without a terminal

```sh
mote --headless --prompt "Fix the typo in README.md"
```

With `--prompt`, Mote runs one turn and exits. Without it, `--headless` reads
one prompt per non-empty line of standard input and runs them in order; a line
that is exactly `/quit` ends input. It saves the session. SIGTERM, SIGHUP or
Ctrl+C stops the current turn and its commands. Without `--json`, startup
messages and a failure are written to standard error.

`--invoke NAME` calls a registered slash command through the command registry
instead of sending a turn to the model. `--arg VALUE` passes an argument and
may be repeated. Commands that need a frontend are unavailable in headless
mode:

```sh
mote --headless --invoke hello
```

To load no user configuration when checking a problem, run
`mote --init /dev/null ...`. The common launch flags are `--store DIR` to
choose a store, `--session ID` to resume, `--new ID` to create and
`--connection NAME --model ID` to choose a route. `mote --help` lists the
flags and their value rules.

## Drive a running session with JSON

`mote --headless --json` speaks another protocol. Write one JSON request per
line to standard input; read one JSON object per line from standard output.
Startup and plugin messages go to standard error, keeping protocol output
clean. The [session and agent loop](../../docs/design/session-runtime-and-agent-loop.md#driving-a-session-from-another-program)
documents the wire shapes, fields, events and guarantees.

Each request has a `do` value. Its `id` is optional and, when given, repeated
in the answer. A few requests look like this:

```json
{"id": 1, "do": "attach"}
{"id": 2, "do": "page", "through": 6, "cursor": 1, "limit": 20}
{"id": 3, "do": "prompt", "text": "Fix the typo in README.md"}
{"id": 4, "do": "follow_up", "text": "Run the tests"}
{"id": 5, "do": "steer", "turn": 1, "text": "Keep the public API unchanged"}
{"id": 6, "do": "interrupt", "turn": 1}
{"id": 7, "do": "queue"}
```

`attach` returns a snapshot and starts live `event` lines. `page` reads saved
records in bounded pages, and `prompt` starts a turn while idle. `follow_up`
queues another turn, `steer` corrects a running turn, and `interrupt` stops
one. `queue` reports waiting messages; `change_queue` changes them by id.
`detach` ends a numbered stream, and `resume_follow_ups` resumes messages that
were held back.

An answer has the request's `id` and either `result` or `error`. Events have
`event` and a `type`, such as `started`, `accepted`, `preview`, `completed`,
`failed` or `interrupted`. Live events follow the snapshot from `attach` in order. If a
client falls behind, it receives `overflow` and must attach again. See the
[protocol reference](../../docs/design/session-runtime-and-agent-loop.md#driving-a-session-from-another-program)
for exact request and answer shapes, fields and error codes.

When standard input closes, Mote finishes the running turn and any follow-ups,
then exits. A stop signal interrupts the turn, waits for the save and exits.
With `--prompt --json`, Mote reads no protocol requests: it writes the one
turn's events and then exits. A failed turn exits with a nonzero status, and so
does output that could not all be written.
