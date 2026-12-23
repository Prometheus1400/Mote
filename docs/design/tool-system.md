# Tool system

**Full access, bundled tools, nested visibility and availability accepted · 2026-12-20** · [Engineering overview](../engineering-spec.md) · [Source notes](../research/references/tool-execution.md#inputs-results-and-blocked-calls)

> You install a better reader and a plugin that blocks reads of `.env`. A Lua 5.4 tool called `review_changes` asks to read that file. Does your check still run? Can you see that it blocked the read?

**Yes to both.** [Every running tool](../decisions/0010-nested-tool-calls.md) requests child calls through the tool system. The reviewer receives a denial. The replacement reader never opens the file. [Decision 0038](../decisions/0038-nested-tool-visibility.md) keeps the denied read inspectable under the review even when the review succeeds.

## Reusing another plugin’s code

Prefer a Lua 5.4 library or an [exported function](../decisions/0027-extension-communication.md) for shared logic. For example, a diff plugin can export `parse_diff(text)` for a reviewer to reuse. Calling the function creates no tool activity, and the export alone gives the model no access to it.

Request a child tool when the operation itself should use the selected implementation, run its checks and produce an inspectable outcome. The visibility and availability rules below apply to those registered calls.

## What a replacement changes

| Component | Owns | What the caller can rely on |
| --- | --- | --- |
| Extension host | Loading, callback ownership and conflict warnings | Only [successfully loaded extensions](../decisions/0016-extension-load-failures.md) contribute registrations. |
| Tool system | Active definitions, availability, checks, execution and call relationships | Listing and dispatch use the same selected implementation. The caller receives an outcome linked to its call ID. |
| Tool implementation | The operation and its result | Receives validated arguments, cancellation, a progress callback and a way to call permitted tools. |
| Agent loop and session | Top-level execution order, accepted history and turn control | The loop reports outcomes to the session. Only the session decides when a turn closes. |
| Frontend | Presentation, grouping and inspection | A replacement renderer can change how a result looks. Execution also works headlessly. |

A tool registration pairs a name, description and argument schema with an implementation and optional availability restriction. The selected definition travels with its implementation. Replacing `edit` changes the schema the model sees and the code that runs. Independent checks and observers stay registered.

[An explicit choice wins](../decisions/0071-plugin-specs.md). A sole replacement activates automatically. Competing replacements without a selection trigger a warning and leave the built-in active when available. Multiple checks can coexist. Any one can block a call.

## Tool access

[Decision 0063](../decisions/0063-full-tool-access.md) gives available tools full access by default. Mote validates arguments, honors availability and cancellation, and runs any registered checks. It ships no blocking policy and never waits for built-in approval.

A plugin can reject an edit or ask for confirmation before returning its decision. The plugin owns the prompt and the behavior when a client cannot answer. A rejection follows the ordinary `Rejected` outcome path.

## Bundled coding tools

Mote bundles native Rust definitions and handlers for `read`, `write`, `edit`, `shell` and `codemode` ([Decision 0070](../decisions/0070-native-tool-defaults.md)). Lua 5.4 can replace any one of them. Native calls need no Lua 5.4 wrapper. Rust provides file, process and JavaScript operations. The checked write remains public for alternative editors. Renderers can independently change presentation.

Suppose `timeout = 5` appears under both `[client]` and `[server]`. A plain text editor could ask for more context. A TOML editor could use the section name. A Lua 5.4 replacement can pick the target and build the new text itself. Rust checks the file against the original text before writing and reports a conflict if it changed. The read and write belong to one `edit` call. The [matching policy](../research/coding-tools.md) remains open.

## What crosses the boundary

The Rust sketch illustrates the data flow. The names and fields are proposals.

```rust
struct Definition {
    name: ToolName,
    description: String,
    input: Schema,
    availability: Availability,
}

enum Availability { Everywhere, CodeModeOnly, OutsideCodeModeOnly }

struct Call {
    id: CallId,
    parent: Option<CallId>,
    name: ToolName,
    args: Value,
}

struct Outcome {
    id: CallId,
    status: Status,
    content: Vec<Content>,
    value: Option<Value>,
    details: Option<Value>,
}

enum Status { Succeeded, Rejected, Failed, Cancelled, Unresolved }
```

The loop supplies the model’s original call ID for a top-level call. For a child, the proposed host interface accepts a name and arguments from the running parent. Rust assigns the child ID and attaches the parent, turn and cancellation scope. A listener observing an event gets no authority to start work.

Configuration and dynamic Lua 5.4 filters apply to native, Lua 5.4 and MCP tools. Use the same rules for direct model definitions, JavaScript bindings and dispatch. The host checks availability again on execution, even for a caller that already knows a tool’s name. [Everywhere is the default](../decisions/0012-tool-availability.md). An outside-only editor is absent from script discovery. A script-only helper is absent from the model’s direct definitions. [Decision 0073](../decisions/0073-tool-exposure-and-children.md) makes Code Mode unavailable inside its own call chain, including indirect calls through other tools.

## Follow three calls

### 1. A direct edit

1. The loop requests definitions before asking the model for a response. A streamed preview of `edit` can appear in the UI. Only a [successful whole response](../decisions/0036-whole-response-before-dispatch.md) supplies executable requests.
2. The session accepts the assistant message. The loop submits call `e1`. The tool system resolves the selected editor, checks availability, validates arguments and asks registered checks whether to proceed.
3. If a plugin blocks edits to generated files, return `Rejected` with the reason and ID `e1`. Otherwise invoke the editor. It may emit progress while writing the file.
4. The loop reports one outcome for `e1` to the session. A failed edit can still inform the next model request. [Retrying model generation](../decisions/0037-bounded-model-retries.md) never replays the editor.

The next direct call waits for this outcome. [Steering](../decisions/0006-steering-after-tool-batches.md) takes effect after the batch. Cancellation can stop dispatch sooner.

### 2. Code Mode compares two files

Code Mode call `c1` runs a fresh in-process JavaScript runtime. The script requests reads `r1` and `r2` together. The tool system checks each independently and invokes the selected reader. Either read may finish first. A later top-level edit waits for `c1`.

[Code Mode](../decisions/0073-tool-exposure-and-children.md) is outside-only. A script cannot call it again through a child tool. When JavaScript returns, Mote stops accepting new calls from the script and waits for every admitted child, even an unawaited write. Cancellation still bounds the wait.

A Lua 5.4 reviewer can use the same facility. Its callback [yields while a child runs](../research/rust-luau-boundary.md#why-a-waiting-tool-must-give-way). Putting the child behind its waiting parent in the top-level queue would prevent either from finishing.

### 3. An MCP issue lookup

The [native MCP client](../decisions/0033-native-mcp-client.md) registers a server’s `get_issue` as `github__get_issue` and retains the server and original tool name. When the model asks for issue 42, the tool system applies the same checks as for a local call. A denial stops the request before it reaches the server. On success, Rust translates the server reply into an outcome for the original Mote call ID. A Code Mode script receives the translated outcome as a child result.

## Who sees the result?

The proposed result fields let different consumers use the same operation. For an edit, `content` could explain the rename, `value` could supply the changed paths to a calling script, and `details` could hold a diff for a renderer. The context manager chooses what reaches the next model request. Saving every optional field remains open.

| Consumer | Code Mode comparison under [decision 0011](../decisions/0011-code-mode-results.md) |
| --- | --- |
| Calling script | Receives both read outcomes, including the contents of successful reads. |
| Model | Receives one result for `c1` with the comparison and relevant failures. |
| Frontend | Can inspect both reads, progress and outcomes under `c1`, even if the script handles a failure. |
| History | Retains the comparison and compact child records. Full intermediate output is omitted by default. |

[Live grouping](../decisions/0020-live-tool-groups.md) lets the UI summarize calls without losing their identities. On [cancellation](../decisions/0018-rust-owned-cancellation.md), Rust stops dispatch and signals the script, callbacks and outstanding operations. If a write is still pending when the [grace period expires](../decisions/0032-cancellation-grace-period.md), report the uncertainty. A cancelled turn cannot guarantee that the file stayed unchanged.

## Inspecting nested calls

The blocked read stays linked to the reviewer. The host supplies live progress and records compact child outcomes independently of the parent’s summary. A compact record could contain the call and parent IDs, tool name and outcome. Full intermediate output is omitted by default.

The same review can appear in three places.

| Surface | Example |
| --- | --- |
| Inline transcript | `Reviewed changes · 1 blocked read` |
| [Transcript viewer](../decisions/0019-immutable-scrollback-and-transcript-viewer.md) | Expand `review_changes` to inspect child `r1 · read · blocked`. |
| Model input | One result for `review_changes` containing the findings and any relevant limitations. |

The frontend chooses the layout. The host supplies the relationship between calls even when the parent has no custom renderer.

## Checks for implementation

- Run a valid shell call directly and through Code Mode with the bundled defaults. Verify both start without prompting in terminal and headless sessions. Install a check that rejects the call and verify neither path starts the process.
- Replace the reader once. Check that direct calls, a Lua 5.4 reviewer and Code Mode all reach it. Block one path and verify no implementation runs for that request.
- Let the reviewer handle a denied read and succeed. Check that the denial stays visible after resume without adding a second model result.
- Finish two parallel reads in reverse order. Check parent IDs, one model result and the compact history after resume. Run headlessly and with a grouped view.
- Block an MCP lookup from a script and verify that the server receives no call. Allow it and check that the caller receives the translated result.

The [source map](source-map.md#rust-stack) tracks Rust candidates including mlua, rquickjs and [rmcp](source-map.md#mcp-client). The [integration checks](../../experiments/README.md#02-replaceable-services) remain pending.
