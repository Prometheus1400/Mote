# Who asks before a tool runs?

**[Full access by default accepted](../decisions/0063-full-tool-access.md) · 2026-12-20** · [Pi, Codex and Claude Code comparison](references/tool-approvals.md)

Suppose the model asks `shell` to run `git push`. With the bundled defaults, Mote starts the command without asking. The same applies when Code Mode makes the call or a headless client starts the session. Git and the remote still determine whether the push succeeds.

## Why leave approval to extensions?

| Approach | What happens before the push? |
| --- | --- |
| Extension-owned checks (accepted) | Mote adds no permission gate. A user can install a plugin that blocks pushes from release branches or asks for confirmation. |
| Session-managed approvals | Extensions request a decision. Rust combines requests and the session waits for a client to answer. |
| Built-in permission rules | Rust also needs rules for matching commands, resolving conflicts and deciding when to ask. |

The [existing check mechanism](../decisions/0008-extension-roles.md) covers optional blocking. An extension that asks for confirmation owns the prompt and its behavior without a user. As in [Pi’s example](references/tool-approvals.md#pi), it can return a block with a reason.

This keeps approval state out of the session. The tradeoff is that two independently installed checks might both ask about the same call. Mote leaves coordination to those extensions. A blocked child call remains [inspectable under its parent](../decisions/0038-nested-tool-visibility.md).
