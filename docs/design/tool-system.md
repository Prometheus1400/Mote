# Tools

Code: [`src/tools/mod.rs`](../../src/tools/mod.rs), [`src/tools/`](../../src/tools)

One registry holds native, Lua and MCP tools. The model, Code Mode scripts and other tools all call through it, so a replacement, a filter or a check applies everywhere.

```mermaid
flowchart LR
    M[Model] & J[Code Mode script] & T[Another tool] --> A{Available here?}
    A --> V[Validate arguments] --> C{Checks}
    C -->|blocked| R[Rejected, with the reason]
    C -->|allowed| X[Run the selected implementation] --> O[One outcome for the call ID]
```

## Outcomes

| Status | Meaning |
| --- | --- |
| Succeeded | It worked |
| Failed | It ran and reported an error. The model sees the error and can react |
| Rejected | It never started: a check or filter stopped it, the tool is unknown, or the arguments were invalid |
| Cancelled | It did not run, or it confirmed that it stopped |
| Unresolved | It may have changed something, and whether it did is not known |

## Native tools

[Five tools are built in](../decisions/0070-native-tool-defaults.md), and a plugin can replace each one.

| Tool | Behaviour |
| --- | --- |
| `read` | UTF-8 files, and [images](#images), up to 10 MiB |
| `edit` | Replaces one exact match. No match, or several, is an error. Fails if the file changed since it was read |
| `write` | Creates or replaces a file |
| `shell` | Runs in the session directory and streams output. Keeps the start and end of long output, 32 KiB of each of stdout and stderr. No time limit unless the call sets `timeout_seconds` |
| `codemode` | Runs a script that can call other tools |

A command runs in a session of its own with no controlling terminal, so it cannot draw over Mote or wait for a password. [Shell mode](frontend.md#shell-mode) uses the same runner for commands you type.

Cancelling a `shell` call before the command starts records it as cancelled. A command stopped while it runs is unresolved, and the result keeps the output so far. One that had already exited keeps its exit status, with a note that output still being read may be missing.

File tools refuse anything that is not a regular file. `edit` and `write` [replace the file through a temporary file](../decisions/0094-native-tool-limits.md) where they can, so a failure leaves the original. Stopping a command also stops its descendants. A process that fully detaches cannot be found and keeps running. The search for descendants takes a limited number of rounds, so that stopping never hangs on a tree that keeps forking. When they run out, a cancelled or timed-out command says that processes may still be running, and the [log](diagnostics.md) records it.

Calls from a Code Mode script run in parallel, so `edit` and `write` share one lock, whatever the path. `edit` holds it from reading the file to replacing it, and two edits of different parts of a file both land. `write` holds it while it replaces the file. A change cancelled while it waits for the lock does not start, and one that has begun finishes. `read` and `shell` take no lock. The lock is Mote's own: a shell command, an editor or another process can still change a file. `edit` notices a change made between its read and its comparison, but not one made after that.

## Images

An image reaches the model as [a file it reads](../decisions/0111-images-are-read-from-files.md). Type or paste a path, drop a file on the terminal, or [mention one with `@`](frontend.md#file-mentions): the message stays text, and the model opens the path with `read`. A message that starts with a path such as `/tmp/a.png` is not taken for a slash command. It can also open images it finds or makes itself.

[`images.rs`](../../src/images.rs) recognises PNG, JPEG, GIF and WebP by content, not by name. A side over 2,000 pixels is scaled down, a file over 3.75 MB is compressed, and the result text gives both sizes. A damaged image, or one over 100 million pixels, is an error. macOS puts a narrow no-break space in screenshot names, so `read` also finds the one file whose name differs only in the kind of space or apostrophe.

- **What is kept.** History holds the type, size and digest. The bytes that were sent are in `<store root>/images`, shared by forks, so a conversation keeps what the model saw when the original changes. Nothing deletes them yet. If one is missing, the model is told.
- **What is sent.** Each request carries the images of the history it uses, newest first, up to 15 MB and 100 images. An older one is replaced by a note to read it again.
- **Budget.** An image counts as one token for each 28 × 28 patch, until the provider's own count arrives.
- **Which models.** All models on the built-in connections are sent images. A model in `connections.json` needs `"images": true`. Others get a note instead, because a refused image would stay in history and fail every later request.
- **Scripts.** Code Mode results are text, so a script that reads an image is told to have the model read it directly.
- **Plugins.** Outcomes have an `images` list, so a plugin that wraps `read` can pass it on. `edit`, `shell` and MCP tools return no images.

## What the model is told

Every request lists the tools that are available, each with its name, `description` and argument schema. The description says what the tool does and when to use it, so advice about one tool belongs there and not in the [system prompt](context-and-session-store.md#building-a-request): it comes and goes with the tool. A plugin gives it to `mote.tools.register`, and an MCP server sends its own. A field that `mote.tools.register` does not know is an error, because advice in a misspelled one would never reach the model.

### Tools that only scripts can call

Every schema in a request costs context, and a few MCP servers can bring hundreds. So an MCP server's tools are [not declared by default](#exposure). The description of `codemode` says which tools exist only for scripts, and a script looks them up:

```text
Namespaces (the tool `read` of `docs` is named `docs__read`):
- github (41 tools): Issues and pull requests.
- linear (23 tools): The team's tickets.
```

| In a script | Gives |
| --- | --- |
| `search(query, {namespace?, limit?})` | The best matches, 8 unless `limit` says more or less, each with its name and description. The first two have their argument schema |
| `describe(name)` of a tool | Its name, description and argument schema |
| `describe(name)` of a namespace | What the server is for, its instructions, and its tools with a line each. A large namespace gives names alone |

A namespace costs one line however many tools it has. Its summary is the entry's `description`, else the first line of the instructions the server sends that is not a heading. Script-only tools of other sources, such as one registered with `code_mode_only` or hidden from direct calls by a filter, are listed by name with the first line of their description. In each list a summary has at most 250 characters, and all of them together about 4,096, so they shrink as entries are added. Names are always listed. A plugin's own `codemode` writes its own description, and gets every tool declared.

The list is part of the tool and not of the system prompt, for the same reason as other advice about a tool: it comes and goes with the tool, and a replaced prompt builder cannot lose it. Listing every tool's name was tried first and grows with each tool. [Search ranks](../../src/tools/discovery.rs) names over mentions in descriptions, as [Pi's does](../../third_party/pi/README.md).

## Controlling tools

- **Checks** (`mote.tools.register_check`) run before each call. Any one can block it. This is where approval prompts belong. `mote.agent.register_check` is a different thing: it reads the reply that would end a turn, and can send the agent back to work.
- **Filters** (`mote.tools.register_filter`, `--hide-tool`) decide which tools exist, for every source. They apply when tools are listed and again when one is called.
- **Availability** limits a tool to scripts or to direct calls. The default is [both](../decisions/0012-tool-availability.md).
- **Replacement** swaps the schema the model sees together with the code that runs. Checks and listeners stay.

For shared code, prefer an [exported function](extension-host.md#working-together) to a tool. Call a tool when the operation should use the selected implementation, run its checks and be visible.

## Calls inside calls

Any tool can call another with `mote.tools.call`. The caller pauses, so the VM is free to run the child. Children keep their own ID and a link to the parent. You can [inspect every child](../decisions/0038-nested-tool-visibility.md), including one that was blocked while the parent succeeded. The model gets only the parent's result. History keeps the parent's result and a compact record of each child, without its output. A parent that failed or was cancelled [names in its result](session-runtime-and-agent-loop.md#cancelling) the children that ran.

The terminal lists each call under the turn it was made for. The turn's reporter travels with the dispatch, so a child that outlives its turn never shows in a later one. A tool check, a `tool_result_accepted` listener and a completion check make their calls for the turn, and so do the listeners of an event that one of them emits. A command or a timer that no turn started makes calls that no turn lists.

## Code Mode

Direct calls run one at a time. For parallel work the model writes a JavaScript function body, which runs in a [fresh runtime inside Mote](../decisions/0013-in-process-code-mode.md) limited to 256 MiB:

```js
const [a, b] = await Promise.all([tools.read({path: 'a'}), tools.read({path: 'b'})]);
if (a.status !== 'succeeded' || b.status !== 'succeeded') return [a.status, b.status];
return a.content === b.content;
```

A blocked or failed call returns its status and does not throw. So does a call that crashes without a result: it returns as unresolved, with an empty `id`, and the script goes on. A script that does throw, or runs out of memory, is a failed call: its result has the error, then what `output` had recorded. When the script returns, Mote [waits for every call it started](../decisions/0073-tool-exposure-and-children.md), even ones it did not await. A script cannot start another script, directly or through a tool.

The result keeps at most 128 KiB: what `output` recorded and the returned value together, or for a failed script the error and the output before it. Longer text keeps its first and last 64 KiB with `[truncated N bytes]` between, as `shell` output does, and a script that succeeded still succeeds. The text is cut as the script prints it, so printing in a loop does not use memory without bound. It is not an error, so that a script whose calls took effect is not reported as failed for saying too much.

## MCP servers

The [client is native](../decisions/0033-native-mcp-client.md). It runs local servers over stdio and reaches remote ones over streamable HTTP. A server's tool `edit` becomes `NAME__edit`, so it cannot replace a native tool by accident.

Servers come from three places. A later one replaces an earlier server of the same name.

1. `mcp.json` in the configuration directory.
2. `.mcp.json` in each folder from the repository root down to the session's directory. Outside a repository, only in that directory.
3. `--mcp 'NAME=["program","arg"]'`.

The files hold the `mcpServers` object that other MCP clients use:

```json
{
  "mcpServers": {
    "files": { "command": "server", "args": ["."], "env": { "KEY": "${KEY}" } },
    "docs": { "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" } }
  }
}
```

A local server can set `cwd`, which starts at the session's directory. `"enabled": false` keeps an entry without starting it. `${NAME}` and `${NAME:-default}` are replaced from the environment in commands, arguments, `cwd`, URLs and the values of `env` and `headers`. Server names hold letters, digits, `-` and `_`. Fields Mote does not know are ignored, so that entries can be copied from other clients. The older SSE transport is not supported.

A server from a `.mcp.json` starts only once the user has [approved it](../decisions/0118-mcp-config-files.md). A changed entry needs approval again. The terminal's bare `/mcp` opens a [picker](frontend.md#browsing-mcp-servers) that reads the hub's current state. An approval from the picker checks that the declaration still matches the one shown. Headless `--invoke mcp` prints the report. Both clients use the same approve, enable, disable, reconnect, login and logout operations. Approvals and these choices are saved in `mcp-choices.json` in the data directory, so Mote never rewrites a `mcp.json`. Disabling a `--mcp` server lasts until Mote exits. `/reload` reads the files again and tries failed servers.

### Exposure

An entry's `exposure` says how the model reaches the server's tools:

| `exposure` | Declared to the model | Callable |
| --- | --- | --- |
| `codemode` (default) | No. `codemode` [names the server](#tools-that-only-scripts-can-call) | From scripts, and by name from anywhere a tool can be called |
| `direct` | Yes, like a built-in tool | The same |

Exposure decides what a request declares, not what may run, so a plugin's `mote.tools.call` and a tool check see no difference. Where a step offers no `codemode`, as for a [subagent](../../plugins/subagents/README.md) limited to some tools, the server's tools are declared instead, because nothing else could reach them. `description` says what the server is for. Any other value of `exposure` skips the server, so that a setting from another client is not silently ignored.

### Signing in

An HTTP server whose entry sets no `Authorization` header can ask for an OAuth sign-in. It is then listed as needing one, and `/mcp login NAME` opens the browser. Mote goes on while you sign in, and connects the server afterwards. The browser is sent back to a port on this machine. When the browser is on another machine, as over SSH, `/mcp login NAME ADDRESS` takes the address it ends on. A headless `--invoke mcp --arg login --arg NAME` prints the address and waits.

Tokens are saved under `mcp-tokens` in the data directory, readable only by you, for that name and URL. They are refreshed as they expire. `/mcp logout NAME` deletes them.

Mote registers itself with the sign-in server. For one that does not allow that, give a registered client in the entry:

```json
{ "url": "https://example.com/mcp", "oauth": { "clientId": "…", "clientSecret": "${SECRET}", "callbackPort": 8765, "scope": "read write" } }
```

All four are optional. The redirect address is `http://127.0.0.1:PORT/callback`.

[Failures stay contained](../decisions/0095-mcp-failures.md). Servers start together, each with 10 seconds to initialize and 10 to list its tools. One that fails is left out and named in a `skipped:` line.

The terminal [does not wait for them](../decisions/0122-background-mcp-connections.md). It opens at once, `/mcp` shows a server as connecting, and what was skipped is told as a warning once none is. A step waits for every connecting server before it lists its tools, so the model's first request has them all. Cancelling the turn ends the wait and leaves the servers connecting. `/reload`, a switch to another directory and `/mcp` connect the same way. A headless run waits before it does anything else, and prints `mote: skipped:` lines. Until a server is connected, its tools are not in `mote.tools.definitions()` and cannot be called. Quitting stops the servers that still connect.

One that crashes later is restarted on the next call. Images and other binary results reach the model as a short note about their type and size.
