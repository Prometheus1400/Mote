# Extension host

**Component draft for review · 2026-12-20** · [Engineering overview](../engineering-spec.md) · [Pi and local examples](../research/references/extension-runtime.md#entry-points-and-shared-code)

> Install an extension that counts successful edits. Show the count in a footer, replace the editor, then reload. Which parts should the extension author have to wire up?

The extension owns the count. Rust connects its callbacks to the right session, tracks which registrations belong together and retires them on reload. The replacement editor needs no knowledge of the counter. The footer can disappear without affecting either one.

The [user configuration entry point](../decisions/0040-luau-configuration.md) and loading choices are settled. The exact layout, API names and loading phases below illustrate one implementation.

## What the author writes

Start with `extensions/edit-stats.luau`. The proposed entry point returns a setup function. The host supplies a registration interface and the extension’s settings.

```lua
return function(mote, options)
    local count = 0
    local tracked = options.tool or "edit"

    mote.on("tool_result_accepted", function(result)
        if result.name == tracked and result.status == "succeeded" then
            count += 1
            mote.emit("edit-stats.changed", count)
        end
    end)

    mote.provide("edit-stats", {
        current = function()
            return count
        end,
    })
end
```

This illustrative extension tracks edits since the last load in the current session. Its listener sees outcomes the session has accepted. A denied edit leaves the count unchanged. A footer that loads later can ask for the current count and subscribe to changes. When its listener updates the displayed count, it [requests a footer refresh](frontend.md#when-your-extension-needs-a-refresh). An extension running headlessly can use the same provider.

## Starting with bundled extensions

[Decision 0056](../decisions/0056-bundled-defaults.md) starts each launch and idle reload with the bundled set. A missing or empty `init.luau` keeps that set. The host applies additions, options and exclusions before setup. Adding a shortcut or loading a Vim extension leaves unrelated defaults in place.

In this example, the user disables the queue preview and loads a replacement for `edit`. The preview never registers. The host evaluates enabled bundled and user entries through the same public interface, then [resolves each exclusive role](#selecting-a-replacement). The new editor wins while the working indicator and other tools stay available.

Only directories selected for discovery contribute user extensions in this proposal. The configuration path and project-local loading remain open.

### Where the host gets Luau source

[Decision 0057](../decisions/0057-embedded-luau-defaults.md) changes only where the host reads bundled code. Entry IDs, imports, options, registration and replacement rules stay the same.

| Source | Release build | Development build |
| --- | --- | --- |
| Bundled extensions and their helpers | Read the source embedded in the executable. | Read the repository’s `.luau` files. |
| User configuration and extensions | Read the configured files from disk. | Read the configured files from disk. |

For example, edit the bundled queue preview and run `/reload` while idle. The development build picks up the edit. A release build reloads its embedded copy and reads any user changes from disk.

## How extensions enter the loaded set

The user’s `init.luau` controls which extensions load. It can name a single extension or ask Mote to discover a directory. Both work together. This borrows the [local Neovim pattern](../research/references/extension-runtime.md#programmable-configuration) of choosing where discovery happens.

```lua
-- init.luau (illustrative API)
mote.extensions.load("./extensions")
mote.extensions.load("./extras/footer.luau")
mote.configure("edit-stats", { tool = "edit" })
```

With this configuration, adding a file to `extensions/` and reloading picks it up. Only the named footer loads from `extras/`. The proposed host collects the paths and options before running extension setup, so the counter receives its settings even when configuration follows the load request.

```text
init.luau                 user configuration
extensions/
  edit-stats/
    init.luau             extension entry point
    counter.luau          private helper
extras/
  footer.luau             explicitly enabled
lib/
  format.luau             shared library
```

For a selected directory, I propose discovering top-level Luau files and immediate child directories with an `init.luau`. A single `edit-stats.luau` can grow into `edit-stats/init.luau` without changing its owner ID. Importing a library does not register another extension. Module caching and how to share mutable values remain open.

## Personal customizations

[Decision 0041](../decisions/0041-inline-extensions.md) gives `init.luau` the full public extension API. You can add a tool, hook, shortcut or widget directly. For example, this illustrative global action displays the current session ID when you press Ctrl+G.

```lua
-- init.luau
mote.registerAction({
    name = "show-session-id",
    scope = "global",
    shortcut = "ctrl+g",
    run = function(ctx)
        ctx.ui.notify(ctx.session.id)
    end,
})
```

To share it, move that registration into the setup function in `extensions/session-id.luau` and remove the inline copy. With directory discovery enabled above, an idle reload picks it up. The registration body stays the same.

```lua
-- extensions/session-id.luau
return function(mote)
    mote.registerAction({
        name = "show-session-id",
        scope = "global",
        shortcut = "ctrl+g",
        run = function(ctx)
            ctx.ui.notify(ctx.session.id)
        end,
    })
end
```

The host tracks the source of each registration. If a second global action also claims Ctrl+G, [normal shortcut rules](../decisions/0023-shortcut-precedence.md) apply. Diagnostics can point to `init.luau` or the standalone extension. Only the action callback needs a live session.

## What the host does

| Phase | Host responsibility | What becomes visible |
| --- | --- | --- |
| Configure | Start with bundled entries. If present, evaluate `init.luau`, collect its inline registrations and resolve enabled entries and options. | Inline registrations stay pending. Disabled entries do not execute. |
| Set up | Evaluate each entry with private globals. Collect its registrations under its owner ID. | Pending registrations stay private during setup. |
| Resolve | Combine successful inline and file registrations, check exclusive roles and verify required components. | The session receives the selected implementations, checks, listeners and diagnostics. |
| Run | Bind live session operations and route callbacks to their owners. | Components can invoke callbacks. Extensions can discover session-local providers. |
| Reload | When idle, retire old registrations, reread the configuration and rebuild the enabled set in a fresh VM. | New callbacks replace old ones. The counter starts at zero. |

The proposed setup phase lets an extension import code, read its options and register callbacks. Defer work that depends on a live session or another extension until the set is ready. This lets the footer find the counter regardless of their setup order.

[Command registrations](../decisions/0068-shared-command-registry.md) join the shared Rust registry after setup succeeds. Each command identifies its handler and where it runs. An editor action stays in the frontend. Both terminal and headless clients can invoke a session command. Under [Decision 0069](../decisions/0069-command-replacements.md), name conflicts use the [existing replacement rules](../decisions/0042-select-replacements.md). Selecting a replacement handler does not alter the underlying session operation.

[Failed setup](../decisions/0016-extension-load-failures.md) discards that owner’s pending registrations and reports the error. If the counter throws after registering its listener, no partial listener survives. Other extensions continue loading. A missing required store prevents the affected session from opening. Discarding registrations cannot reverse external writes made during setup.

## Configuration and composition

The user can make three independent choices in Luau.

| Choice | Example | Who interprets it |
| --- | --- | --- |
| Enablement | Disable `edit-stats` entirely. | Host, before running setup. |
| Extension options | Count `apply_patch` instead of `edit`. | The extension owns `tool`, its default and validation. The host supplies the options under that owner’s ID. |
| Implementation selection | Use `rust-editor` for the named tool `edit`. | The host and tool system resolve one implementation. Existing checks and listeners remain registered. |

[Multiple observers and checks can coexist](../decisions/0008-extension-roles.md). A check can stop an edit before dispatch. The counter’s return value cannot change an accepted outcome. A renderer can group or summarize it. Bundled defaults use these same public roles.

### Contributing instructions

A planning plugin can ask the model to update its plan. A review plugin can ask it to flag untested changes. The host makes [both contributions](../decisions/0060-prompt-contributions.md) available to the configured prompt builder. The builder chooses what to include. Only extensions seeking to replace the builder compete for that role.

The [two bundled discovery extensions](../decisions/0061-project-guidance.md) use the same contribution mechanism. One supplies project instructions. The other supplies skill descriptions and offers skill names to autocomplete. Both [discover once per session and refresh on idle reload](../decisions/0062-guidance-defaults.md). Finding a `SKILL.md` file never triggers extension setup.

### Selecting a replacement

[Decision 0042](../decisions/0042-select-replacements.md) resolves each exclusive role independently. Suppose a configuration enables twenty extensions. Two of them replace `edit`.

| Successful registrations for `edit` | Choice in `init.luau` | Result |
| --- | --- | --- |
| Bundled editor alone | None | Use the bundled editor. |
| Bundled editor and `rust-editor` | None | Use `rust-editor` automatically. |
| Also enable `syntax-editor` | None | Warn about both owners of `edit`. Neither replacement wins by load order. |
| Both replacements | `rust-editor` | Use `rust-editor` regardless of discovery order. |

```lua
-- Illustrative syntax. This line also works before a second editor is installed.
mote.use("tool.edit", "rust-editor")
```

This one choice leaves the other eighteen extensions alone. Checks from either editor plugin still apply if registered independently. [Shortcut ties](../decisions/0023-shortcut-precedence.md) follow their own rule. A resumed session still needs its [required backend](../decisions/0016-extension-load-failures.md).

**Proposed fallback.** For an unresolved conflict, keep the bundled implementation when it meets the session’s requirements. If an explicitly selected owner is missing, surface the missing selection instead of quietly choosing another replacement.

## How extensions cooperate

- **Reuse code** through ordinary library imports. Formatting a count needs no live provider or tool call.
- **Read live state** through a [named export](../decisions/0027-extension-communication.md). The [host finds providers](../decisions/0030-host-managed-provider-discovery.md) by capability. The provider defines what `current()` returns.
- **Announce changes** through a [queued custom event](../decisions/0029-queued-custom-events.md). The footer can run after the counter yields or returns. A check that needs an immediate answer uses its own callback contract.

Subscriptions and exports belong to [one session](../decisions/0028-session-local-communication.md). A fork creates its own live bindings. A late reply from the original session cannot update the fork. Exports alone give the model and Code Mode no callable tool.

## Runtime and reload

The [shared Luau VM](../decisions/0014-shared-luau-runtime.md) gives each extension private globals. A callback waiting on Rust [yields](../decisions/0017-cooperative-luau-callbacks.md), allowing other eligible callbacks to run. [Rust owns cancellation and cleanup](../decisions/0018-rust-owned-cancellation.md). The session task can continue accepting commands while callbacks wait.

During a turn, [`/reload` is rejected immediately](../decisions/0015-idle-only-reload.md). At idle, reloading resets even unchanged extensions. A counter that needs continuity can reconstruct its state from [saved session entries](../decisions/0004-extension-history-entries.md). The host must prevent old handles and callbacks from updating the new set.

## Checks for implementation

- Add a skill after the first turn. Verify that later steps reuse the catalog until an idle reload, then check that both the prompt and autocomplete include the new entry. Block the model’s `read` of the skill and verify the body stays out of the result.
- Replace only skill discovery. Verify a new team skill appears in both the catalog supplied to the builder and the autocomplete candidates. Check that the project instructions remain unchanged.
- Launch a release binary away from the source tree with no runtime directory. Check that bundled entries and their helper imports resolve. Compare active registrations with a development build from the same revision.
- Change a bundled widget on disk and reload at idle. Verify that only the development build picks up that change. Edit a user widget and verify that both builds pick it up.

- Compare a missing `init.luau`, an empty file and one inline shortcut. Verify all three keep the same defaults. Disable the queue preview and verify its setup never runs while queued input still arrives.
- Add a file to the configured directory and another beside the explicitly enabled footer. Reload and verify that only the first new file registers.
- Move a shortcut from `init.luau` into a discovered extension and reload. Verify the action fires once and diagnostics identify the new owner.
- Enable planning and review plugins together. Verify the builder receives both contributions without a conflict warning and can include just one.
- Load two competing editors in both orders. Verify the warning identifies both, then select one and confirm the same editor runs in either order.
- Load the footer first and then the counter. Reverse their order. Confirm that each accepted edit increments once and a blocked edit never increments.
- Make setup fail after registering a listener. Verify no callback leaks into the active set. Repeat with a required component missing.
- Reload after changing the tracked tool. Verify the new option applies, the old counter is gone and the next event reaches one listener. Repeat with no terminal attached.

The [Rust source guide](source-map.md#rust-stack) identifies mlua as the candidate binding. [Startup cost](../brief.md#goals-and-constraints), callback scheduling and resource cleanup still need validation during implementation.
