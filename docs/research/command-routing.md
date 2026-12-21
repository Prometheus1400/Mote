# Who handles a slash command?

**Shared command registry and name replacement accepted · 2026-12-20** · [Decision 0068](../decisions/0068-shared-command-registry.md) · [Decision 0069](../decisions/0069-command-replacements.md) · [Session contract](../design/session-runtime-and-agent-loop.md#frontend-to-session) · [Pi](references/pi-commands.md) · [Codex](references/codex-commands.md)

Typing `/compact` and asking the model “what does `/compact` do?” should take different paths. A script should also be able to request compaction without simulating a keypress. Where does Mote decide which operation to run?

## Three options

| Approach | How it works | Trade-off |
| --- | --- | --- |
| A · Each frontend routes commands | The terminal maps slash names to actions. A headless client exposes its own mapping to the same session operations. | Easy to add terminal features. Clients can disagree about extension names and availability. |
| B · Share a command list | Rust combines built-ins and Luau registrations. Clients look up a name and invoke its action. The frontend handles editor actions and the session handles conversation actions. | One definition for discovery and dispatch. Each command needs to say where it runs. |
| C · Parse commands in the session | Clients submit text. The session interprets slash commands before accepting a prompt. | Simple clients. The session must route editor work back to a frontend and distinguish commands from literal input supplied by scripts. |

**Decision 0068 accepts B.** [Pi](references/pi-commands.md) shows how an extension can contribute a handler and argument completions. [Codex](references/codex-commands.md) shows how a picker and a typed operation can coexist. One Rust registry combines built-in and successful Luau registrations. UI actions stay local to a frontend, while session commands are available to both interactive and headless clients. A command invocation alone starts no turn and adds no history.

## Follow a command under B

The [extension host](../design/extension-host.md) collects command names, descriptions, handlers and any argument completions during setup. The composer uses the shared registry for [autocomplete](../decisions/0031-autocomplete-ranking.md). If Vim or the menu handles Enter, [input routing stops there](../decisions/0052-input-precedence.md).

On submission, the terminal separates the command name and arguments. A headless client can invoke a session command by name with arguments or submit literal prompt text. The session checks availability and accepts or rejects the requested operation. Invoking a command alone adds no chat message.

| Input | Who acts | What changes |
| --- | --- | --- |
| `/fork` | The terminal can ask for a position. A script can supply one directly. Both ask the session to [fork](../decisions/0003-linear-history-and-forks.md). | A child session inherits history through that position. |
| `/compact` | The session asks the selected context manager. | The [bundled manager](../decisions/0044-bundled-compaction.md) can append a summary. A replacement can decline. |
| `/goal fix tests` | A Luau command saves a goal and explicitly asks the session to start work. | The extension can [record state](../decisions/0004-extension-history-entries.md) and provide a prompt. |
| `/stash pop` | A Luau action restores the composer draft. | No turn starts. A headless client has no composer, so this command is unavailable. |

The last two examples adapt [Kaleb’s Pi extensions](references/pi-commands.md#two-commands-from-kalebs-setup). They illustrate possible plugins.

## Can an extension replace a built-in?

Yes. An extension can replace the handler for a built-in name. Consider the three options we compared for a plugin that adds a Git worktree when you run `/fork`.

- **A · Reserve built-in names.** The plugin needs a distinct name such as `/fork-worktree`. Existing scripts keep their original behavior.
- **B · Require an explicit override.** The user selects the plugin for `/fork` in `init.luau`. Both interactive and headless invocations by name use that choice.
- **C · Apply [the usual replacement rules](../decisions/0042-select-replacements.md).** Accepted by [Decision 0069](../decisions/0069-command-replacements.md). A sole replacement takes over automatically. Competing replacements trigger a warning and require selection. Installing a single plugin can change an existing script’s behavior.

The selected plugin handles `fork` by name in the terminal and in scripts. It can call the session’s existing fork operation to create the child, then create the worktree itself.
