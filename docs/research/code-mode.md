# How should Code Mode work in Mote?

**In-process JavaScript, nested calls, tool availability and results accepted · Engine selection open · Updated 2026-12-17**

[Decision 0009](../decisions/0009-code-mode-and-sequential-calls.md) lets a model request parallel work explicitly. [Decision 0010](../decisions/0010-nested-tool-calls.md) gives every running tool the same way to call other permitted tools. I’d ship Code Mode as a replaceable tool.

## One request, two reads, one answer

> Do README.md and CHANGELOG.md mention the same release?

The model could request two ordinary reads and compare the files itself. With Code Mode it can ask a short script to read both concurrently and return only the release lines.

```text
Model requests Code Mode
    Script starts two reads through the tool system
        read README.md       → file contents ┐
        read CHANGELOG.md    → file contents ┘
    Script extracts the release lines
Model receives one result → README says v2.1, changelog says v2.2
```

The model can now explain the mismatch without spending context on both files. The next direct tool call still waits for Code Mode to finish.

## Which language should the model write?

**Models write JavaScript. Extensions stay in Luau.** The working hypothesis is that models will use standard JavaScript promises more reliably than a Mote-specific Luau helper. Both [Pi and Codex](references/code-mode.md) use JavaScript. We haven’t measured the difference for Mote.

For example, the model could request both reads using familiar syntax. The tool bindings are illustrative.

```js
const [readme, changes] = await Promise.all([
    tools.read({ path: "README.md" }),
    tools.read({ path: "CHANGELOG.md" })
])
```

JavaScript starts two reads and waits for their promises. Rust schedules the reads, applies checks and returns the results, even when a Luau extension implements the reader. Reusing Luau for scripts would have avoided a second engine. We chose familiar JavaScript syntax and will evaluate [rquickjs](references/code-mode.md#rust-bindings-for-javascript) first.

## Where does the script run?

[Decision 0013](../decisions/0013-in-process-code-mode.md) gives each call a fresh JavaScript runtime inside Mote, separate from installed extensions. I’d expose callable tools and output helpers while keeping extension registration, credentials, direct filesystem access and process APIs out of the script environment. An exposed shell tool can still perform real actions, so the host must enforce the normal tool checks.

| Placement | Benefit | Cost |
| --- | --- | --- |
| Separate VM inside Mote | Direct calls into Rust and fewer moving parts. | A runtime crash can take the agent down. Interrupts may have to wait for native work. |
| Separate helper process | Mote can terminate a stuck runner independently. | Another process to start and a channel for tool requests, results and cancellation. |

I’d limit execution time, memory, output size and concurrent calls. Test whether cancellation stays responsive both during JavaScript execution and while a tool is pending. Neither placement alone restricts what a permitted tool can do.

## Who can call tools?

Imagine installing a `review_changes` tool that uses the active `diff` and `read` tools. If you later replace `read`, the reviewer should pick up the replacement automatically.

| Who gets access? | Consequence for Mote |
| --- | --- |
| Only Code Mode | Simple initially. The reviewer needs its own file access or has to go through Code Mode. |
| **Any running tool** | Both the reviewer and Code Mode can reuse the active tools. Each call has a parent for progress and cancellation. |
| Any extension callback | Even a status listener could start work. Mote would need to decide which turn owns that work and when to stop it. |

Mote follows [Pi’s tool execution context](references/code-mode.md#pi--a-tool-calling-other-tools) here. A running tool can request other tools within the permissions of the current call. The host checks each request and returns the outcome to the caller. A listener gains no such access just by observing outcomes.

[Decision 0012](../decisions/0012-tool-availability.md) makes tools available inside and outside Code Mode by default. A tool can opt out of either setting. I’d use the outside-only option for Code Mode itself to prevent a script from invoking it again.

[Rust signals both the script and its children on cancellation](../decisions/0018-rust-owned-cancellation.md). If a script writes a file and then fails, Mote should report both the completed write and the script failure.

One constraint matters for Luau extensions. While Code Mode waits for a replacement `read` tool written in Luau, the extension host must remain free to run it. Putting that read behind the waiting parent would deadlock.

## What survives the call?

[Decision 0011](../decisions/0011-code-mode-results.md) gives the model one result, the frontend visibility into each child call and history a compact record. The [Pi example](references/code-mode.md#configured-pi-transcript) shows how the UI can track calls independently of the script’s output.

Suppose the script catches a failed read. If it never gets the second file, the model needs to know the comparison is incomplete. If a retry succeeds, the UI can still count the failed attempt. Whether that recovered error also belongs in the model result remains open.

Each script starts with fresh globals. If a workflow needs saved values, consider [namespaced entries](../decisions/0004-extension-history-entries.md).

[Experiments 01 and 02](../../experiments/README.md) describe the checks. Neither has run.
