# Sessions: continue, resume, new and name

**Proposed · 2026-12-26** · [Ranking](../../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0003](../../decisions/0003-linear-history-and-forks.md), [0072](../../decisions/0072-session-extension-lifetime.md), [0074](../../decisions/0074-session-storage.md) and [0083](../../decisions/0083-bundled-sqlite-session-store.md)

**Goal:** closing Mote never feels like losing the conversation. A user can get back to any session without having written down its ID.

## Today

- A session gets an ID like `s-<pid>-<seconds>` (`src/main.rs:550` `generated_session_id`). Only headless mode prints it (`:932` `startup_lines`).
- `--session ID` is the only way back. There is no `--continue`, list or picker.
- `HeadlessCore` can already `create`, `list`, `resume` and `fork` (`src/headless.rs:1124`–`:1163`). The terminal has no route to the first three.
- `SessionDescriptor` has an ID, directory, lineage and last confirmed position (`src/contracts.rs:1770`). It has no title or time, so a list could not be sorted usefully.
- `/quit` works only in headless mode, and the terminal has no Ctrl+D.

## Behaviour

**Command line**

| Command | Result |
| --- | --- |
| `mote --continue`, `-c` | Opens the most recently used session for this directory. If none exists, exits 1 with `no saved session for <dir>`. |
| `mote --resume`, `-r` | Opens the picker before the first prompt |
| `mote --resume <id or name>` | Opens an exact ID, else an exact name. A name with several matches opens the picker filtered to it. |
| `mote --session ID`, `--new ID` | Unchanged |

These options conflict with each other. With `--headless`, `--resume` needs a value.

**Slash commands**

| Command | Result |
| --- | --- |
| `/resume [id or name]` | Picker, or a direct switch |
| `/new [name]` | Fresh session in the same directory |
| `/name <text>` | Names this session; without text, shows the current name |
| `/session` | Shows name, ID, directory, store and the resume command |
| `/quit`, `/exit` | Leaves Mote |

Ctrl+D exits when the composer is empty and idle. With text, it deletes forward ([editing keys](composer-editing-keys.md)).

**Picker rows** show the name, or the first line of the first prompt, then age and branch marker. The current session is marked. Sessions are sorted by last use. Ctrl+A switches between this directory and every directory in the store.

```text
Resume session · this directory
> fix the retry countdown              4 minutes ago   ● current
  add sqlite migration tests           yesterday
  add sqlite migration tests (fork)    2 days ago
Enter open · Ctrl+A all directories · Esc close
```

**On exit**, after the terminal is restored, Mote prints the command on its own line so it can be selected with a triple click:

```text
To resume this session:
mote --session s-4121-1798265268
```

Add `--store DIR` when the store is not the default. Print nothing for a session with no prompts.

**Edge cases**

- **Turn running:** `/resume` and `/new` refuse with "finish or interrupt the current turn first". The command text returns to the composer.
- **Queued messages:** refuse and say how many would be lost. The user can press Alt+Up or remove them.
- **Draft text:** a draft typed before choosing from the picker moves to the new session.
- **Directory gone:** show the row as disabled with the missing path. Do not open the session somewhere else.
- **Open fails:** `enter` (`src/headless.rs:1114`) shuts down the current session before opening the next one. Check that the ID exists first. If opening still fails, reopen the previous session and show the error.
- **Current session chosen:** close the picker and do nothing.

## Upstream

- **Pi** has `--continue`, `--resume`, `/resume`, `/new`, `/name` and `/session` (`docs/sessions.md`). It ranks name matches above message matches (`dist/modes/interactive/components/session-selector-search.js`) and prints the resume command on exit (`interactive-mode.js:3724`).
- **Codex** has a [picker with search, sorting and a directory filter](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/resume_picker.rs#L146) and prints [`codex resume <id>`](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/app/exit_summary.rs#L251) on exit.
- **Claude Code** offers [the same flags, names and a picker](https://code.claude.com/docs/en/sessions), with Ctrl+A to widen to every project.

Leave out previews, archiving, full-text search and generated titles. Each can follow once the list exists.

## Design

**Descriptor fields.** All optional, so third-party stores keep working:

```rust
// src/contracts.rs, SessionDescriptor; each #[serde(default, skip_serializing_if = ...)]
pub title: Option<String>,        // from the newest name record
pub preview: Option<String>,      // first prompt, first line, at most 200 characters
pub created_at: Option<i64>,      // Unix milliseconds
pub updated_at: Option<i64>,
```

**Names are history records**, following the effort precedent (`EFFORT_OWNER`, `src/contracts.rs:1789`): an extension entry with owner `mote.session`, kind `title`, payload `{ "title": "…" }`. Add it to `is_host_control` (`:1796`) so the model never sees it. A fork copies the name with the rest of the history.

**SQLite store, schema version 2** (`bundled/store/sqlite.lua` `init`):

```sql
ALTER TABLE sessions ADD COLUMN created_at INTEGER;
ALTER TABLE sessions ADD COLUMN updated_at INTEGER;
PRAGMA user_version = 2;
```

- Run the migration in one transaction. Fresh databases create the new shape directly.
- `create` and `fork` set both times. `append` updates `updated_at` in its existing transaction. Use `CAST(unixepoch('subsec') * 1000 AS INTEGER)`; the bundled SQLite is 3.51.1, and `subsec` needs 3.42 or later.
- `list` sorts by `updated_at DESC NULLS LAST, id`. It finds the title through `extension_keys` and the preview from the first `user` record.
- Old rows have no times. They sort last and show no age.
- An older Mote refuses a version 2 database with its existing "newer than this Mote" error. Mention this in the release notes.

**JSONL and other stores.** When a descriptor has no title or preview, Rust fills them for listed rows using `SessionBackend::latest` and a read of the first eight records. Without `updated_at`, `--continue` fails with "this store does not record times; use --resume".

**Rust API**

```rust
// src/headless.rs, PersistentHeadless
pub async fn session_rows(&self, all_directories: bool) -> ResultOf<Vec<SessionRow>>;
pub async fn new_session(&self, title: Option<String>) -> ResultOf<SessionDescriptor>;
pub async fn rename_session(&self, title: String) -> ResultOf<()>;
pub async fn latest_session(&self, directory: &Path) -> ResultOf<Option<SessionDescriptor>>;
```

- Move `generated_session_id` into `src/headless.rs` and add a process-wide counter, so two `/new` calls in one second cannot collide.
- Mirror these as `SessionPort` methods with "not available" defaults, like `effort_status`.
- Add effects `SessionsOpen`, `SessionSwitch { id }`, `SessionNew { title }` and `SessionRename { title }`. A successful switch emits `Effect::Attach`, the path fork already uses (`src/frontend/core.rs:3020` `on_invoke_reply`).
- Picker rows use [F2](README.md#f2-list-picker) with `ListPurpose::Sessions`.
- Print the exit hint from `open_and_run` (`src/main.rs:965`) after `run_real_with_startup_lines_and_theme` returns.

**Lua.** Commands go through the shared registry as built-ins with a frontend target, so plugins can replace them under [Decision 0069](../../decisions/0069-command-replacements.md). Document the new descriptor fields in `types/mote.lua:186`.

## Work orders

| Order | Work | Owns | Needs |
| --- | --- | --- | --- |
| A | Descriptor fields, name record, headless methods | `contracts.rs`, `headless.rs`, `store.rs` | — |
| B | SQLite version 2 and JSONL fallback | `bundled/store/**`, `tests/sqlite_bundled.rs` | A's fields |
| C | Flags, exit hint, `--continue` | `main.rs` | A |
| D | Commands, picker, port, effects, Ctrl+D | `commands.rs`, `frontend/**` | A, F2 |

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `sqlite_v1_database_migrates_without_losing_records` | `tests/sqlite_bundled.rs` | A version 1 fixture opens, keeps records, reports version 2 |
| `failed_migration_leaves_v1_intact` | `tests/sqlite_bundled.rs` | The transaction rolls back |
| `list_orders_by_last_append` | `tests/sqlite_bundled.rs` | An append moves a session to the top |
| `store_without_times_still_lists` | `tests/extensions_storage.rs` | A custom store with the old descriptor works |
| `continue_picks_latest_for_directory` | `tests/extensions_storage.rs` | Ignores newer sessions elsewhere |
| `session_name_never_reaches_model` | `tests/extensions_storage.rs` | The scripted model's request has no name record |
| `resume_while_busy_keeps_command_text` | `tests/terminal_controls.rs` | No switch; text restored |
| `failed_switch_reopens_previous_session` | `tests/terminal_controls.rs` | Same ID and history afterwards |
| `new_twice_in_one_second_makes_two_sessions` | `src/headless.rs` | Distinct IDs |
| `exit_hint_prints_after_terminal_restore` | `tests/terminal_controls.rs` | The hint follows the restore sequence; none for an empty session |

## Acceptance

1. Start Mote, send one scripted prompt, exit, and run `mote --continue`. The same conversation appears.
2. `/new`, one prompt, `/resume`, choose the first session. Its transcript appears under a session boundary, and a draft typed before `/resume` is still there.
3. Open a copy of an existing version 1 database and list it.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| Two processes may open the same session. A JSONL save checks the file length under an exclusive lock, so one save wins, the other fails with "changed on disk" and writes nothing, and the session reopens with the winner's records. Tested in-process and across two processes. On a filesystem with no lock support (some NFS, SMB and FUSE mounts) the save runs unlocked, so two writers are not fully protected there. Both may still open it, and `--continue` makes this easier to hit. | Decide whether a second open should be refused ("open in another Mote"). Until then the save-time check is the only guard. |
| Sessions live in `.mote/store` under the directory where Mote starts, so a subdirectory has its own list. | Leave the location alone here. Show the store path in `/session`. |
| Generated titles need a model request. | Do not add them. The first prompt is a good label and costs nothing. |
| Should `mote` alone continue the last session? | No. Fresh start stays the default. |
