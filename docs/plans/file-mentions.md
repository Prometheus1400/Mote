# File mentions

**[Next round](README.md#next-round) · checked against `96ed416`, 2026-12-26** · [Ranking](../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0026](../decisions/0026-composer-editing-behavior.md), [0031](../decisions/0031-autocomplete-ranking.md) and [0050](../decisions/0050-composer-menu-input.md)

**Goal:** type `@` and a few letters, pick the right file, and carry on typing, even in a large repository.

## Today

- The suggestion menu, contributors, filters and ranker all work (`src/frontend/composer.rs:946` `refresh_suggestions_for`). Mote ships no contributor except slash commands.
- Lua can read a named file but cannot list a directory through Mote's API (`types/mote.lua:1051`). The VM does include Lua's `io` library, so a plugin could run `fd`, but `io.popen` would block the shared VM on every keystroke.
- [Frontend design](../design/frontend.md) already uses `@src/ma` as its example, so this fills in an intended feature.

## Behaviour

Typing `@` at the start of a word opens the menu. More letters narrow it.

```text
> explain @comp
  src/frontend/composer.rs
  docs/research/composer.md
  tests/composer_appearance.rs
```

| Action | Result |
| --- | --- |
| Enter or Tab on a file | Replaces the token with `@src/frontend/composer.rs ` |
| Enter or Tab on a directory | Inserts `@src/frontend/` and keeps the menu open |
| Esc | Closes the menu and leaves the text; it stays closed for this token |
| Tab on a token containing `/`, or starting with `./` or `~/` | Completes a path without adding `@` |

- **Not a mention:** `me@example.com`, or an `@` inside a word.
- **Paths with spaces** are inserted as `@"docs/my notes.md"`, and typing `@"` lets the query contain spaces.
- **Bare `@`** shows files changed according to Git first, then top-level entries.
- **Hidden files** are included. `.git` and anything ignored by Git is not.
- **Paths outside the project** work when typed: `@../other/` and `@~/notes/` list that directory only, without a recursive search.
- The menu shows at most 20 results. While the index is still building, the last row reads "still indexing…".

**What the model receives** is the literal text, such as `@src/frontend/composer.rs`. The model reads the file with its `read` tool when it needs to. Mote does not insert file contents: that would spend context without asking and could go stale.

A file that no longer exists is sent as typed.

## Upstream

- **Codex** keeps [a search session](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/file-search/src/lib.rs#L159) built on the `ignore` and `nucleo` crates, [respects `.gitignore`](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/file-search/src/lib.rs#L121), returns 20 matches and [updates results as the walk proceeds](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/file_search.rs#L16).
- **Pi** runs `fd` for each query with hidden files on and `.git` excluded. It lists matches in the base directory first, then recursive ones, and prefers directories slightly (`pi-tui/dist/autocomplete.js:121`, `:620`). It depends on an external program.
- **Claude Code** opens [file completion on `@`](https://code.claude.com/docs/en/interactive-mode#quick-commands).

Follow Codex for the index and Pi for the query rules. An index in memory answers each keystroke quickly and needs nothing installed.

## Design

### Rust mechanism

```rust
// src/file_index.rs
pub struct FileIndex { /* root, entries: Arc<[IndexedPath]>, state, last_built */ }
pub struct FileMatch { pub path: String, pub is_dir: bool, pub score: u32 }
pub struct SearchResult { pub matches: Vec<FileMatch>, pub complete: bool }

impl FileIndex {
    pub fn new(root: PathBuf) -> Arc<Self>;                        // starts no work
    pub async fn search(&self, query: &str, limit: usize) -> SearchResult;
    pub fn on_ready(&self, notify: impl Fn() + Send + Sync + 'static);
}
```

- The walk runs on a blocking task, starting with the first mention, so projects that never use mentions pay nothing.
- Use `ignore::WalkBuilder` with hidden files on, symlinks not followed, and `.git` skipped. Stop at 200,000 entries and mark the result incomplete.
- `search` waits at most 30 ms for a first result, then returns what it has.
- Rebuild in the background when a new mention starts and the index is more than 5 seconds old. Serve the old entries meanwhile.
- Match with `nucleo-matcher`. Break ties by file-name match, then shallower path, then shorter path, then alphabetical order.
- Both crates are new direct dependencies. `ignore` is Unlicense or MIT. `nucleo-matcher` is MPL-2.0, which is fine for an unmodified dependency but differs from the rest, so confirm it is acceptable. Say why each is needed in the change that adds them.
- The index belongs to the host generation and is rebuilt when a session switch changes the directory.

### Lua API

```lua
---@class MoteFileMatch
---@field path string        -- relative to the session directory, "/" separators
---@field kind "file"|"directory"

---@param query string
---@param opts? { limit?: integer, directory?: string }  -- directory lists one level
---@return { matches: MoteFileMatch[], complete: boolean }
function mote.fs.search(query, opts) end

---@return string[]          -- changed and untracked paths; empty outside Git
function mote.fs.changed_files() end
```

- Both are async host functions, so they do not block the VM. Other plugins can use them in tools or commands.
- `changed_files` runs `git status --porcelain -z` with a one second limit.
- The contributor context gains `trigger`, `"typing"` or `"tab"`, so path completion runs only when asked.

### Bundled default

`plugins/mentions/init.lua`, owner `mote.mentions`, `Load::Default`:

```lua
mote.register_autocomplete_contributor("files", function(ctx)
  local mention = find_mention(ctx.draft, ctx.cursor)      -- start, stop, query, quoted
  if not mention then return nil end
  local found = mote.fs.search(mention.query, { limit = 20 })
  return to_suggestions(found, mention)                     -- sets replace_range
end)
```

- It returns its own `replace_range`, because `current_token` (`composer.rs:613`) splits on spaces and would break quoted paths.
- Labels leave out the `@`. `default_rank` (`composer.rs:2772`) then puts every file in the same class and keeps the search order.
- It adds one line of [prompt guidance](../decisions/0060-prompt-contributions.md): `@path` in a user message names a file relative to the working directory.

### Late results

When a walk finishes while an incomplete menu is open, `on_ready` marks the bridge dirty and `UiBridge::refresh_suggestions` (`src/frontend/ui.rs:1337`) runs again. It must keep the highlighted item and must not reopen a menu the user dismissed.

Contributors run one after another inside key handling today (`refresh_suggestions_for`, awaited with no limit), so a slow one delays typing. Give each contributor 50 ms. If it runs over, show the other suggestions and use the late answer only if the draft has not changed.

## Files

| File | Change |
| --- | --- |
| `src/file_index.rs` (new), `src/lib.rs`, `Cargo.toml` | Index and dependencies |
| `src/context.rs` `install_api`, `src/extensions/host.rs` | `mote.fs.search`, `mote.fs.changed_files` |
| `src/frontend/composer.rs` | `trigger`, contributor time limit |
| `src/frontend/ui.rs` | Refresh on index completion |
| `plugins/mentions/init.lua` (new), `src/extensions/assets.rs` | Default contributor |
| `types/mote.lua` | API and context types |

No saved format changes.

## Work orders

| Order | Work | Needs |
| --- | --- | --- |
| A | `FileIndex`, matching, limits, unit tests | — |
| B | Lua functions and types | A |
| C | Contributor time limit, `trigger`, late refresh | — |
| D | Mentions plugin and integration tests | B, C |

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `index_respects_gitignore_and_skips_git_dir` | `file_index.rs` | Ignored and `.git` paths are absent; `.github` is present |
| `ranking_prefers_file_name_then_depth` | `file_index.rs` | Fixed list of queries and expected order |
| `walk_stops_at_entry_limit` | `file_index.rs` | `complete` is false; memory bounded by an injected small limit |
| `symlink_loop_terminates` | `file_index.rs` | The walk ends |
| `email_is_not_a_mention` | `tests/file_mentions.rs` | No menu |
| `accept_file_inserts_path_and_space` | `tests/file_mentions.rs` | Draft, cursor and one undo step |
| `accept_directory_keeps_menu_open` | `tests/file_mentions.rs` | Next level is listed |
| `path_with_spaces_is_quoted` | `tests/file_mentions.rs` | Insert, then reopen inside the quotes |
| `dismissed_menu_stays_closed_when_index_finishes` | `tests/file_mentions.rs` | No reopening |
| `slow_contributor_does_not_delay_typing` | `tests/ui_hooks.rs` | Paused clock; the key is echoed at the time limit |
| `mention_reaches_model_as_literal_text` | `tests/file_mentions.rs` | The scripted request has the path and no file contents |
| `disabled_plugin_removes_mentions` | `tests/release_contracts.rs` | `@` is plain text |

## Acceptance

1. In a repository with at least 50,000 files, type `@` and a query. Record time to first results and per-key latency. Target: under 50 ms per key once indexed.
2. In a directory without Git, mentions still work.
3. Startup time is unchanged, because nothing is indexed until the first `@`.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Should mentions attach file contents? | No, for the reasons above. A plugin can do it with a prompt filter. |
| Outside a Git repository, should `.gitignore` files still apply? | Yes. Codex applies them only inside a repository, which surprises people working in an exported tree. |
| Starting Mote in the home directory could walk a huge tree. | The entry limit bounds it. Also skip the recursive walk when the root is the home directory or `/`. |
| Images | `@shot.png` is plain text here. It becomes an attachment in step 4 of the [round](README.md#next-round). |
| The Vim plugin and other editors see keys too. | An open menu takes its keys first, as for slash commands. Add one Vim case for accepting a mention. |
