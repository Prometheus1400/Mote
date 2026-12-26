# Extension host

**Component draft for review · 2026-12-20** · [Engineering overview](../engineering-spec.md) · [Pi and local examples](../research/references/extension-runtime.md#entry-points-and-shared-code)

> Install an extension that counts successful edits. Show the count in a footer, replace the editor, then reload. Which parts should the extension author have to wire up?

The extension owns the count. Rust connects its callbacks to the right session, tracks which registrations belong together and retires them on reload. The replacement editor needs no knowledge of the counter. The footer can disappear without affecting either one.

The [user configuration entry point](../decisions/0040-luau-configuration.md) and [extension specification](../decisions/0071-plugin-specs.md) are settled. Public API names use lowercase snake_case: root `mote.register_*` functions register extension behavior, while related services are grouped under namespaces such as `mote.ui`, `mote.history` and `mote.extensions`. The exact names and paths below are illustrative.

## What the author writes

Start with `extensions/edit-stats.lua`. The plugin exports a setup function. The host passes the configured options to it. The public `mote` API is available inside setup.

```lua
return {
    setup = function(options)
        local count = 0
        local tracked = options.tool or "edit"

        mote.on("tool_result_accepted", function(result)
            if result.name == tracked and result.status == "succeeded" then
                count = count + 1
                mote.emit("edit-stats.changed", count)
            end
        end)

        mote.register_export("edit-stats", {
            current = function()
                return count
            end,
        })
    end,
}
```

This illustrative extension tracks edits since the last load in the current session. Its listener sees outcomes the session has accepted. A denied edit leaves the count unchanged. A footer that loads later can ask for the current count and subscribe to changes. When its listener updates the displayed count, it [requests a footer refresh](frontend.md#when-your-extension-needs-a-refresh). An extension running headlessly can use the same provider.

## Starting with bundled extensions

[Decision 0056](../decisions/0056-bundled-defaults.md) starts each launch and idle reload with the bundled set. A missing or empty `init.lua` keeps that set. The host applies additions, options and exclusions before setup. Adding a shortcut or loading a Vim extension leaves unrelated defaults in place.

In this example, the user disables the queue preview and loads a replacement for `edit`. The preview never registers. The host evaluates enabled bundled and user entries through the same public interface, then [resolves each exclusive role](#selecting-a-replacement). The new editor wins while the working indicator and other tools stay available.

Project-local loading remains open.

### Global configuration and application files

The CLI resolves per-user roots independently using the XDG Base Directory variables:

| Contents | Override | Default |
| --- | --- | --- |
| `init.lua`, `settings.json`, `theme.json`, configured bundled/themes | `XDG_CONFIG_HOME` + `/mote` | `~/.config/mote` |
| Private credentials and accounts | `XDG_DATA_HOME` + `/mote` | `~/.local/share/mote` |
| Model catalog cache | `XDG_CACHE_HOME` + `/mote` | `~/.cache/mote` |

XDG values must be nonempty absolute paths without parent traversal; invalid values fall back to the corresponding path under an absolute `HOME`. There is no project-directory fallback. Path resolution does not create directories or perform network requests.

Without `--init`, the CLI loads the config root's `init.lua` when present. A missing file keeps bundled defaults. `--init PATH` selects that file instead. Plugin/theme imports remain explicit and resolve relative to the configuration file; the host does not scan plugin or theme directories. These global roots do not change the `.mote/store` session-store default or the `--store` override. Preferences and caches are read from their designated roots, without legacy-location migration or `.luau` filename fallback.

### Where the host gets Lua 5.4 source

[Decision 0057](../decisions/0057-embedded-luau-defaults.md) changes only where the host reads bundled code. Entry IDs, imports, options, registration and replacement rules stay the same.

| Source | Release build | Development build |
| --- | --- | --- |
| Bundled extensions and their helpers | Read the source embedded in the executable. | Read the repository’s `.lua` files. |
| User configuration and extensions | Read the configured files from disk. | Read the configured files from disk. |

For example, edit the queue preview in `plugins/presets/activity.lua` and run `/reload` while idle. It is opt-in, so name `mote.ui.presets` with `preset = "mote-status"` in `init.lua` first ([0086](../decisions/0086-required-components-and-plugins.md)). The development build picks up the edit. A release build reloads its embedded copy and reads any user changes from disk.

## How extensions enter the loaded set

Declare plugins in `init.lua`. To split the configuration, explicitly import a module that returns more specifications. In this example, `plugins.lua` configures the counter. Mote never scans the adjacent files for plugins.

```lua
-- init.lua
return {
    { "bundled.queue-preview", enabled = false },
    { import = "plugins" },
    { "./extras/footer.lua", opts = { compact = true } },
    { "./rust-editor.lua" },
}
```

```lua
-- plugins.lua
return {
    { "./extensions/edit-stats.lua", opts = { tool = "edit" } },
}
```

The host resolves all declarations and options before calling each enabled plugin’s `setup(opts)` once. The counter could also be declared directly in `init.lua`. Ordinary library imports never register plugins.

## Personal customizations

[Decision 0041](../decisions/0041-inline-extensions.md), as amended by [Decision 0071](../decisions/0071-plugin-specs.md), gives `init.lua` optional inline registrations through the public extension API. You can add a tool, hook, shortcut or widget directly. For example, this illustrative global action displays the current session ID when you press Ctrl+G.

```lua
-- init.lua
mote.register_action({
    name = "show-session-id",
    scope = "global",
    shortcut = "ctrl+g",
    run = function(ctx)
        ctx.ui.notify(ctx.session.id)
    end,
})
```

To share it, move that registration into the setup function in `extensions/session-id.lua`, declare that plugin in `init.lua`, and remove the inline copy. An idle reload then picks it up. The registration body stays the same.

```lua
-- extensions/session-id.lua
return {
    setup = function(opts)
        mote.register_action({
            name = "show-session-id",
            scope = "global",
            shortcut = "ctrl+g",
            run = function(ctx)
                ctx.ui.notify(ctx.session.id)
            end,
        })
    end,
}
```

The host tracks the source of each registration. If a second global action also claims Ctrl+G, [normal shortcut rules](../decisions/0023-shortcut-precedence.md) apply. Diagnostics can point to `init.lua` or the standalone extension. Only the action callback needs a live session.

## What the host does

| Phase | Host responsibility | What becomes visible |
| --- | --- | --- |
| Configure | Start with bundled entries. If present, evaluate `init.lua`, collect its inline registrations and resolve enabled entries and options. | Inline registrations stay pending. Disabled entries do not execute. |
| Set up | Evaluate each entry with private globals. Collect its registrations under its owner ID. | Pending registrations stay private during setup. |
| Resolve | Combine successful inline and file registrations, check exclusive roles and verify required components. | The session receives the selected implementations, checks, listeners and diagnostics. |
| Run | Bind live session operations and route callbacks to their owners. | Components can invoke callbacks. Extensions can discover session-local providers. |
| Reload | When idle, retire old registrations, reread the configuration and rebuild the enabled set in a fresh VM. | New callbacks replace old ones. The counter starts at zero. |

The proposed setup phase lets an extension import code, read its options and register callbacks. Defer work that depends on a live session or another extension until the set is ready. This lets the footer find the counter regardless of their setup order.

[Command registrations](../decisions/0068-shared-command-registry.md) join the shared Rust registry after setup succeeds. Each command identifies its handler and where it runs. An editor action stays in the frontend. Both terminal and headless clients can invoke a session command. Under [Decision 0069](../decisions/0069-command-replacements.md), name conflicts use the [existing replacement rules](../decisions/0042-select-replacements.md). Selecting a replacement handler does not alter the underlying session operation.

[Failed setup](../decisions/0016-extension-load-failures.md) discards that owner’s pending registrations and reports the error. If the counter throws after registering its listener, no partial listener survives. Other extensions continue loading. A missing required store prevents the affected session from opening. Discarding registrations cannot reverse external writes made during setup.

After setup, one set of registrations can still change. [`mote.ui.set_look`](../decisions/0090-runtime-looks-and-plugin-settings.md) swaps an owner’s UI registrations as a unit, without a reload, and `mote.settings` keeps the owner’s choice between runs.

## Configuration and composition

The user can make three independent choices in Lua 5.4.

| Choice | Example | Who interprets it |
| --- | --- | --- |
| Enablement | Disable `edit-stats` entirely. | Host, before running setup. |
| Extension options | Count `apply_patch` instead of `edit`. | The extension owns `tool`, its default and validation. The host supplies the options under that owner’s ID. |
| Implementation selection | Use `rust-editor` for the named tool `edit`. | The host and tool system resolve one implementation. Existing checks and listeners remain registered. |

[Multiple observers and checks can coexist](../decisions/0008-extension-roles.md). A check can stop an edit before dispatch. The counter’s return value cannot change an accepted outcome. A renderer can group or summarize it. Bundled defaults use these same public roles.

### Contributing instructions

A planning plugin can ask the model to update its plan. A review plugin can ask it to flag untested changes. The host makes [both contributions](../decisions/0060-prompt-contributions.md) available to the configured prompt builder [once per agent step](../decisions/0079-prompt-timing.md). The builder chooses what to include. Only extensions seeking to replace the builder compete for that role.

The [two bundled discovery extensions](../decisions/0061-project-guidance.md) use the same contribution mechanism. One supplies project instructions. The other supplies skill descriptions and offers skill names to autocomplete. Both [discover once per session and refresh on idle reload](../decisions/0062-guidance-defaults.md). Finding a `SKILL.md` file never triggers extension setup.

### Selecting a replacement

[Decision 0042](../decisions/0042-select-replacements.md), as clarified by [Decision 0071](../decisions/0071-plugin-specs.md), resolves each exclusive role independently. Suppose two enabled extensions replace `edit`.

| Successful registrations for `edit` | Choice in `init.lua` | Result |
| --- | --- | --- |
| Bundled editor alone | None | Use the bundled editor. |
| Bundled editor and `rust-editor` | None | Use `rust-editor` automatically. |
| Also enable `syntax-editor` | None | Warn about both owners of `edit` and retain the built-in when available. Load order never wins. |
| Both replacements | `rust-editor` | Use `rust-editor` regardless of declaration order. |

```lua
-- Illustrative syntax. This line also works before a second editor is installed.
mote.extensions.use("tool.edit", "rust-editor")
```

This one choice leaves the other eighteen extensions alone. Checks from either editor plugin still apply if registered independently. [Shortcut ties](../decisions/0023-shortcut-precedence.md) follow their own rule. A resumed session still needs its [required backend](../decisions/0016-extension-load-failures.md).

If an explicitly selected owner is missing, surface the missing selection instead of quietly choosing another replacement.

## How extensions cooperate

- **Reuse code** through ordinary library imports. Formatting a count needs no live provider or tool call.
- **Read live state** through a [named export](../decisions/0027-extension-communication.md). The [host finds providers](../decisions/0030-host-managed-provider-discovery.md) by capability. The provider defines what `current()` returns.
- **Announce changes** through a [queued custom event](../decisions/0029-queued-custom-events.md). The footer can run after the counter yields or returns. A check that needs an immediate answer uses its own callback contract.

Subscriptions and exports belong to [one session](../decisions/0028-session-local-communication.md). A parent’s live closures do not become the child’s state. Exports alone give the model and Code Mode no callable tool.

## Runtime and reload

The [shared Lua 5.4 VM](../decisions/0014-shared-luau-runtime.md) gives each extension private globals. [Decision 0072](../decisions/0072-session-extension-lifetime.md) sets one active session per Mote process. Switching sessions, including entering a fork, rebuilds the VM and registrations. A callback waiting on Rust [yields](../decisions/0017-cooperative-luau-callbacks.md), allowing other eligible callbacks to run. [Rust owns cancellation and cleanup](../decisions/0018-rust-owned-cancellation.md).

During a turn, [`/reload` is rejected immediately](../decisions/0015-idle-only-reload.md), as clarified by [Decision 0072](../decisions/0072-session-extension-lifetime.md). At idle, reloading cancels outstanding extension work and resets even unchanged extensions. Stale callbacks cannot update the new set. A counter that needs continuity can reconstruct its state from [saved session entries](../decisions/0004-extension-history-entries.md).

Ordinary modules use Lua's standard `require`, `package.loaded`, `package.path` and `package.cpath`, sharing the VM's module cache. Mote inserts a searcher after `preload` for embedded bundled source and explicit paths relative to the calling Lua file; ordinary module names continue through Lua's filesystem and native searchers. Missing modules fail without legacy filename fallback. Private entry-point environments stay separate from the shared cache.

The shared cache is keyed by the exact `require` argument, including relative paths. Reusable modules should use distinct names: two plugins requiring `./helper.lua` share that cache entry even if their source directories differ. Required modules use the shared global environment, not an entry point's private environment; pass its `mote` API explicitly when a helper needs host access.

Native modules must match the Lua 5.4 ABI. Loading one grants trusted in-process native execution under the process's permissions and failure domain, not a sandbox. The host does not enable Lua's debug library by default. Public API declarations, bundled extensions and examples use LuaLS annotations in `types/mote.lua`; Rust still validates values at the typed boundary.

## Checks for implementation

- Add a skill after the first turn. Verify that later steps reuse the catalog until an idle reload, then check that both the prompt and autocomplete include the new entry. Block the model’s `read` of the skill and verify the body stays out of the result.
- Replace only skill discovery. Verify a new team skill appears in both the catalog supplied to the builder and the autocomplete candidates. Check that the project instructions remain unchanged.
- Launch a release binary away from the source tree with no runtime directory. Check that bundled entries and their helper imports resolve. Compare active registrations with a development build from the same revision.
- Change a bundled widget on disk and reload at idle. Verify that only the development build picks up that change. Edit a user widget and verify that both builds pick it up.

- Compare a missing `init.lua`, an empty file and one inline shortcut. Verify all three keep the same defaults. Disable the queue preview and verify its setup never runs while queued input still arrives.
- Add a plugin spec to an explicitly imported module and reload. Verify it registers once and an adjacent unlisted file does not load.
- Move a shortcut from `init.lua` into a declared plugin and reload. Verify the action fires once and diagnostics identify the new owner.
- Enable planning and review plugins together. Verify the builder receives both contributions without a conflict warning and can include just one.
- Load two competing editors in both orders. Verify the warning identifies both, then select one and confirm the same editor runs in either order.
- Load the footer first and then the counter. Reverse their order. Confirm that each accepted edit increments once and a blocked edit never increments.
- Make setup fail after registering a listener. Verify no callback leaks into the active set. Repeat with a required component missing.
- Reload after changing the tracked tool. Verify the new option applies, the old counter is gone and the next event reaches one listener. Repeat with no terminal attached.
- Switch sessions, including entering a fork, while the counter has live state. Verify the new session rebuilds registrations and does not inherit the parent’s closure. Reload while an idle widget waits for a model and verify the old callback cannot update the rebuilt session.

The [Rust source guide](source-map.md#rust-stack) identifies [mlua](https://docs.rs/mlua/0.12.3/mlua/) 0.12.3 with `lua54`, `vendored`, `async`, `serde` and `send`. Runtime, module-loading and native SQLite acceptance checks are recorded in the completed [Lua 5.4 migration work order](../implementation/lua-runtime.md). Session-storage timing evidence is separate: see the [storage](../../experiments/06-session-resume/README.md) and [interactive startup/resume](../../experiments/06-session-resume/interactive/README.md) reports.
