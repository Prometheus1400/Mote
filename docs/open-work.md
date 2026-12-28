# Open work

**Updated 2026-12-28.** What is left to do or check. Remove an item when it is done.

## Next: beta releases

Agreed with Kaleb on 2026-12-28. Mote and its plugins get one version, one tag and one set of notes.

- **Repository settings**, once the `ci` check is on `main`: squash merges only, with the title and description of the pull request as the commit; delete merged branches; require a pull request, `ci` and `title` for `main`, with no approvals; refuse force pushes.
- **Plugin pin.** A plugin repository without a pin follows the newest commit on `main`, which may need a newer Mote. It should follow the newest release whose manifest has this Mote's API number. This changes [0098](decisions/0098-git-plugin-manager.md), so it needs a decision record.
- **API number.** It is still 1 after many changes to `types/mote.lua`. Raise it once per release in which the API changed, and check that in CI.
- **`mote --version`** is an error today.
- **Licence.** Add Apache-2.0 for Mote. Binaries also have to carry the notices in `third_party/`.
- **Release workflow.** A pull request raises the version and adds notes made with `git-cliff`. Merging it tests on Linux and macOS, both required here although macOS is optional on pull requests, builds for both, tags and publishes with checksums. Use `v0.1.0`, not `v0.1.0-beta.1`: a pin such as `v0.*` skips pre-releases.
- **Homebrew.** `brew install prometheus1400/tap/mote`, from a `homebrew-tap` repository of its own that the release workflow updates. That needs the repository and a token that can write to it. Add the command to the README, above building from source, in the change that makes it work.
- **Before `v0.1.0`:** try every provider by hand, as [below](#unverified-against-real-services), and write the first notes by hand, because earlier commits have no types.

## Then: terminal features

[The open plans](plans/README.md) close the remaining gaps against Pi, Codex and Claude Code. The [comparison](research/ux-gaps.md) explains the ranking. Interrupt and queue is partly built, and Lua cannot name composer edits yet.

## Unverified against real services

- No live request has been made through any provider adapter: OpenAI, ChatGPT, Anthropic or OpenCode Go. Tests use recorded formats.
- [Configured endpoints](design/providers.md#configured-endpoints) have not been tried with a real server such as Ollama, vLLM or LiteLLM. The accepted format differences come from knowledge of those servers, not from recordings.
- [`mote.web-search`](../plugins/web-search/README.md) has not been tried with a real provider.
- OpenCode Go: whether the gateway accepts `thinking` and `reasoning_content`, and `deepseek-v4.1-flash` over a long session. See [routing and billing](research/opencode-go.md).

- Token counts: compare `/session` with the provider's own usage for one session on each connection. Only recorded shapes are tested.

## Known defects

- **A shell command cancelled while running is recorded as cancelled** (found by reading, not reproduced). [Decision 0032](decisions/0032-cancellation-grace-period.md) says work that may have had effects should be recorded as unknown.

## Gaps

- [Writing an extension](writing-extensions.md): nothing outside a clone of Mote can run a plugin's Lua tests. A plugin that `init.lua` loads by path cannot be given a name, so its exports are found under that path. `mote --headless --invoke` does not print the notices of a plugin's command.
- `mote plugins update` moves to the newest release that a `tag` pattern matches, also when that needs another API number. Mote then skips its plugins. The [pin for the beta](#next-beta-releases) has the same question.
- [`mote.subagents`](../plugins/subagents/README.md) does not show progress inside its tool call, how many agents an agent has started, or permission prompts from an agent.

- [Model sizes](design/providers.md#context-windows) have to be refreshed by hand, and nothing says when the list is old. ChatGPT sizes are copied from Pi's list.
- Plugins are not told when the effort level changes.
- ChatGPT sign-in shows no link when a browser cannot be opened, for example over SSH: it waits until it times out (found by reading `login` in `src/providers/auth.rs`, not tried).
- API key connections list no models, so a model ID [has to be typed](design/providers.md#choosing-a-model).
- [File mentions](design/frontend.md#file-mentions): a bare `@` does not put files changed in Git first, Tab does not complete a path typed without `@`, and a linked directory cannot be browsed.
- A slow autocomplete contributor delays typing. Nothing limits it.
- [Configured endpoints](design/providers.md#configured-endpoints): no reasoning effort, no model list fetched from the server, and changes to `connections.json` need a restart.
- Going back to the first prompt with `/rewind` leaves out `!` commands run before it, because a session cannot be forked before its first answer. The original session keeps them.
- `/fork` still needs a history position that nothing shows. `/rewind` covers going back to a prompt, but no command copies the whole conversation.
- OpenAI returns reusable reasoning only when an effort is set explicitly.
- Terminal bell, notifications and window title: Lua cannot send these yet.
- MCP over HTTP, and showing MCP images. Only local servers and text work today.
- [Large pastes](design/frontend.md#composer): the transcript shows a sent paste in full, not its first lines. A prompt recalled from an earlier session is not collapsed. The thresholds cannot be set.
- [Images](design/tool-system.md#images): Ctrl+V does not take an image from the clipboard, as it does in Pi, so the terminal has to turn it into a path. The terminal does not say when the current model is not sent images. Nothing deletes old image files.
- A draft cleared with Esc or Ctrl+C is not among the [earlier prompts](design/frontend.md#earlier-prompts). Record it there if undoing the clear turns out not to be enough.

## Infinite context

- Failures while saving a fold, or during a reload, are only partly tested.
- Check that a model keeps working on an unfinished task, with exact paths and IDs, after several folds. [Alma's postmortems](https://github.com/yetone/alma/tree/e54f42c267d4672a7503aa1df685b94606b93a99/postmortem) report this failing (357, 358), and also one oversized turn that compaction could not shrink (248).
- Search is a scan. Measure long histories, searches with no match and a cold cache before proposing an index.
- No comparison with a live `billion-context` session has been run.

## Performance

- Opening a 10,000-entry session misses the 50 ms target.
- Not measured: Ctrl+O with tool groups and Lua hooks, startup on Linux.

## Tests and platforms

- Windows has never been tried.
- The Vim plugin has not been checked in every common terminal, or with typing during a busy Lua tool.
- CI build times with a cold and a warm cache have not been compared for one revision. Do that before splitting the job or changing its setup.
- Not yet seen on GitHub: a new push to a pull request ending its older run.
- Benchmarks on GitHub: a comparison with an earlier run has not been checked, and there is no regression threshold. Kaleb sets one once repeated runs show the variance.

## Open questions

- Compaction and requests made by Lua do not retry transient failures.
- A TLS certificate failure looks like any other transport failure, so it is retried.
- Should opening a session that is already open elsewhere be refused? Today both can write, [one at a time](decisions/0096-jsonl-append-lock.md), and `--continue` makes it easier to do by accident.
- Should plugins be able to open full-screen views?
- In the quiet and codex looks the composer moves up a row when a turn ends without reply text. Should it, or should two blank rows stay? The composer test skips this case.

## Upgrading a session database

Mote refuses a session database made before sessions had times, and does not convert it (agreed with Kaleb, 2026-12-26). Remove this section once existing stores are upgraded or set aside.

To keep a store, quit Mote, copy the file, then run once from each store directory:

```sh
sqlite3 sessions.sqlite3 "BEGIN;
ALTER TABLE sessions ADD COLUMN created_at INTEGER;
ALTER TABLE sessions ADD COLUMN updated_at INTEGER;
PRAGMA user_version=2; COMMIT;"
```

Tried on 2026-12-26 on a copy of a real store: all 14 sessions stayed and Mote listed them. Upgraded sessions have no time until they are next used, so they sort last and `--continue` cannot choose one.
