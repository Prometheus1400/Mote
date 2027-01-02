# Diagnostics

Code: [`src/logging.rs`](../../src/logging.rs), [`src/session/mod.rs`](../../src/session/mod.rs), [`src/agent/turn_loop.rs`](../../src/agent/turn_loop.rs), [`src/extensions/runtime.rs`](../../src/extensions/runtime.rs)

Mote writes structured `tracing` diagnostics to files in debug and release builds. Logging does not write to stdout or stderr, so it cannot draw over the terminal or enter the headless JSON protocol. User-facing errors and session history are separate from diagnostics.

## Location and limits

Logs live in `$XDG_DATA_HOME/mote/logs`, or `~/.local/share/mote/logs`. `--store` does not move them. The directory is private to the user, as are its files.

| Resource | Bound |
| --- | --- |
| Files | `mote.log`, then `mote.1.log` through `mote.4.log`, newest to oldest |
| Each file | 5 MiB, including the active file |
| Total log data | 25 MiB across launches and concurrent Mote processes |
| Queued or stored record | 16 KiB, including its truncation marker and newline |
| Queue per process | 128 records |
| Shutdown wait | At most 250 ms |

A fixed `mote.lock` file coordinates appends and rotation. The worker takes an exclusive lock before checking size, rotating or appending, and opens the active file under that lock. A second process cannot append through an old handle after rotation. Rotation removes the oldest file; it does not create a dated or per-session directory.

Formatting submits records to a bounded queue without waiting for disk. The record cap applies at the queue boundary, not to temporary formatting allocations. A full queue, a busy lock or a filesystem error loses diagnostics rather than stopping the agent. Shutdown gives the worker a bounded chance to drain; a crash or forced exit can lose the tail. These logs are not an audit trail, and the size limit concerns log data, not filesystem allocation or copies made by another program.

```mermaid
flowchart LR
    E[Metadata events and spans] --> F[Application target and level filter]
    F --> Q[Bounded queue]
    Q --> W[Worker]
    W --> L[Cross-process rotation lock]
    L --> D[Five bounded files]
```

## Filtering

The default records Mote warnings and errors. To collect routine lifecycle events and timings:

```sh
RUST_LOG=mote=debug mote
```

`RUST_LOG=off` disables diagnostics. The filter accepts levels and target-level directives, such as `mote::providers=debug`, separated by commas. Span and field selectors are not supported; an invalid filter falls back to the default. Third-party targets remain disabled even with `RUST_LOG=trace`: HTTP and provider libraries may record bodies or credentials.

Context spans remain available when filtering their routine events out, so a warning can still identify its session, turn and tool. Span-close timing records follow the event level filter rather than appearing for every span at the default warning level. Records include the event name, timestamp, process ID and nested span fields.

## Correlation and privacy

Session turn spans identify the session and turn. The session retains the span through its save barrier, and the loop obtains that same context from its active-turn handle. Long-lived inbox, writer and VM tasks carry context per work item rather than inheriting whichever turn happened to start the task.

| Boundary | Diagnostic information |
| --- | --- |
| Turn | Session and turn IDs, lifecycle outcome and persistence boundary |
| Step and preparation | Step number, history position, request counts and effective input budget after tool, framing and output reserves |
| Model attempt | Connection, model, attempt, typed stop category, HTTP status when known and usage counts when supplied |
| Retry | Attempt, delay and typed reason |
| Tool call | Call and parent IDs, tool name, implementation source and outcome |
| Save | Accepted and confirmed record positions, latency and success or failure |
| Lua callback | Owning plugin, callback kind, generation and typed outcome; caller context restored on each poll |
| Direct model request | Explicit direct-request context, route and outcome, without implying a conversation turn |

A loop returning is not a persisted completion. The session reports completion only after the store confirms its final record. Diagnostics keep those boundaries distinct. Cancelled calls that never started and unresolved calls that might have changed something also remain distinct.

Mote events do not include prompts, replies, tool arguments or output, file contents, credentials, endpoint URLs, raw error text or panic payloads. Errors use typed categories because provider and plugin error strings can contain user data. IDs, tool names, plugin names and route names are still metadata worth reviewing before sharing a log.
