# What does a replacement tool owe Mote?

**Scheduling and nested calls accepted · Tool contract draft · Updated 2026-12-18**

Suppose you replace the bundled `edit` tool with a Rust-aware editor. The new editor knows how to rename a function. It shouldn’t have to implement cancellation routing, notify every listener or decide whether the agent takes another step.

**I’d let the extension define the operation and give Mote responsibility for running it.** The same contract should serve a bundled tool, a replacement and a completely new tool.

The [component spec](../design/tool-system.md) proposes a result format. [Decision 0038](../decisions/0038-nested-tool-visibility.md) keeps nested calls inspectable even when the parent handles a [denial](../design/tool-system.md#inspecting-nested-calls).

## One edit from request to result

The [turn diagram](../design/diagrams/README.md#mote-a-turn-with-tool-use-draft) shows the successful path. [Pi’s extension contract](references/tool-execution.md#pi--the-extension-defines-the-tool) is the starting point for this split.

| Who | Responsibility |
| --- | --- |
| Tool extension | Supply a name, description, expected arguments and implementation. Optionally restrict [where the tool is available](../decisions/0012-tool-availability.md). |
| Tool system | Select the active implementation. Advertise its definition only where the tool is available and check availability again before dispatch. |
| Agent loop | Pass the tool calls from one model response to the tool system. Supply a way to report progress and signal cancellation. |
| Tool system | Match each call by name, validate its arguments and run the [registered checks](../decisions/0008-extension-roles.md). Return a reason for a blocked or invalid call without invoking the editor. |
| Editor | Receive the call ID, validated arguments and cancellation signal. Report optional progress, then return what happened. |
| Loop and session | The loop reports the outcomes. The [session accepts them into history](../decisions/0007-session-turn-ownership.md) and makes them available for the next step. |

A tool can fail before it runs, fail while running or succeed. Each requested call should have **one final outcome linked by call ID**. If cancellation interrupts a write, the outcome may say that the file’s state is unknown. A progress update never proves the edit succeeded.

## What the model and the user see

An editor could return “Renamed `parse` to `parse_config` in `src/config.rs`” with a structured diff. The context manager can use the short explanation. A [UI extension](replaceable-services.md#ui-contributions) can render the diff. The same edit should work in headless mode. The exact fields and what gets persisted remain open.

## When can calls run together?

[Decision 0009](../decisions/0009-code-mode-and-sequential-calls.md) selects **A for direct calls** and makes parallel work explicit through built-in Code Mode. Suppose the model wants to read two files, then edit a third.

```text
Direct calls    Read README → Read CHANGELOG → Edit

Code Mode       ┌ Read README    ┐
                └ Read CHANGELOG ┘ → Finish Code Mode → Edit
```

Here the edit is a separate top-level call in the same response. It waits for Code Mode to finish. Inside Code Mode the script can compare both reads and return just the relevant lines. [Steering still waits for the whole batch](../decisions/0006-steering-after-tool-batches.md).

We also considered running a batch in parallel if all tools permit it, as in [Pi](references/tool-execution.md#pi--one-scheduling-choice-per-batch), or deciding per call, as in [Codex](references/tool-execution.md#codex--separate-scheduling-decisions). The tradeoff is that independent direct reads run one at a time unless the model chooses Code Mode.

## What Code Mode needs from the host

[Decision 0010](../decisions/0010-nested-tool-calls.md) gives Code Mode and any other running tool the same way to call registered tools. The host checks each child call, runs the selected implementation while the parent waits and returns the outcome to the parent. A plugin that replaces `read` changes what both Code Mode and a review tool use.

Like [Pi’s Code Mode](references/tool-execution.md#pi--code-mode), Mote returns one script result to the model while tracking individual calls for display. [Decision 0011](../decisions/0011-code-mode-results.md) keeps compact child outcomes with the parent in history.

## MCP as a tool source

[Decision 0033](../decisions/0033-native-mcp-client.md) lets a native client register server tools. [Decision 0073](../decisions/0073-tool-exposure-and-children.md) requires namespaced MCP names and consistent exposure filters across direct and Code Mode use. An extension can block an issue lookup using the same check it uses for a local reader. The [MCP walkthrough](../design/tool-system.md#3-an-mcp-issue-lookup) shows the allowed path. Server discovery and connection timing remain open.

## How to check the contract

[Experiment 02](../../experiments/README.md#02-replaceable-services) compares two direct reads with two parallel reads inside Code Mode. It also checks whether replacing or blocking a tool affects both paths. The experiment remains unrun.
