# Who can ask for another step?

**[Independent checks accepted](../decisions/0053-independent-completion-checks.md) · [Extension stopping rules accepted](../decisions/0054-extension-stopping-rules.md) · 2026-12-18** · [Pi, Codex and Claude Code](references/continuation.md)

The agent fixes a parser and answers “Done.” The last test run still shows a failure. A separate checklist extension knows the requested regression test is missing. Should both extensions be able to send the agent back to work?

## Two extensions, one more step

| Approach | What the author of a test plugin has to do |
| --- | --- |
| A. Select one workflow to decide | Expose the failing result. The selected workflow must know how to consult tests and the checklist and decide what to send. |
| B. Let independent checks request another step (accepted) | Return “`parse_empty` still fails.” The checklist can independently return “Add a regression test for empty input.” Mote carries both reasons into one more step. |
| C. Pass a shared draft through each extension | Read the earlier reasons and append, edit or replace them. A later extension can also undo an earlier request. |

**Why B won.** A test extension and a checklist can work together without a third extension to coordinate them. Each check can contribute a reason or stay silent. Silence leaves every other request intact. This uses the [influence role](../decisions/0008-extension-roles.md). The [session](../decisions/0007-session-turn-ownership.md) still decides whether the turn continues.

A suits a workflow that needs to weigh competing instructions. C lets a reminder politely step aside when another check has already spoken, as [the local Pi goal extension](references/continuation.md#pi-and-the-local-goal-extension) does. Its behavior depends on which extension runs first. B gives up that coordination. A reminder and a specific failure could both reach the model.

## What happens to “Done”?

The [component draft](../design/session-runtime-and-agent-loop.md#completion-checks) illustrates how the loop and session can carry the reasons into the next request.

1. **The loop** records the successful answer as usual. With no outstanding tool calls, it asks the host to run completion checks before proposing normal closure. A tool result already leads to a new step. Cancellation and terminal failure bypass this check.
2. **The host** gives each check the same proposed answer and access to the turn’s accepted results. Each returns its own feedback. The example reads an existing test result, so Mote needs no built-in test runner.
3. **The session** accepts the reasons together as extension feedback, identified by source. The original answer stays in history. If a user correction arrived during the checks, the session includes it once in the same continuation. Cancellation wins. A late callback cannot restart a closed turn.
4. **The context manager** receives the new history position. The bundled manager includes both reasons in the next request. A replacement controls its own projection. The loop makes one next request, even when two checks and the user all ask for changes.

When checks have no more feedback and no steering is pending, normal closure still [waits for a confirmed save](../decisions/0035-confirm-save-before-completion.md). A lifecycle listener only observes that outcome.

## What keeps it from repeating?

A failing test can be a real problem or a broken environment. Running it again is no proof of progress. [Claude Code’s consecutive limit](references/continuation.md#claude-code) resets on tool use. The local Pi reminder instead stops after one attempt per turn.

Suppose two checks ask for more work, the agent edits the parser and reruns tests, and both checks still find problems. Should Mote intervene?

| Option | What happens on repeated requests |
| --- | --- |
| A. Each extension manages its own stopping rule (accepted) | A goal reminder can limit itself to one attempt. A faulty check can keep the turn running until the user intervenes. |
| B. Mote also enforces a configurable limit per turn | Count each extra step caused solely by checks once, regardless of how many checks contributed. Tool calls do not reset the count. At the limit, surface the unresolved reasons and stop granting extra steps solely for those checks. |

[Decision 0054](../decisions/0054-extension-stopping-rules.md) leaves this choice to each extension. For example, the checklist can stay silent once the regression test exists while the test extension keeps reporting failures. Mote imposes no cap on those requests. The user can still cancel the turn.

## What if a check throws?

A failing test is a finding the extension can ask the model to fix. If the extension throws while reading the report, the test outcome is unknown. [Decision 0055](../decisions/0055-completion-check-errors.md) reports the extension’s name and error to the user and preserves other checks’ requests. The exception alone creates no extra step.

[Experiment 05](../../experiments/05-session-loop/README.md) already covers a workflow request and steering sharing one continuation. It does not exercise Luau checks, feedback delivery or repeated requests.
