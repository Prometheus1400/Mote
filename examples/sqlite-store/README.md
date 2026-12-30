# SQLite session store example

A small typed implementation of the public `MoteStoreSpec` session store
contract (`list`, `create`, `open`, `read`, `append`, `fork`, and the optional
`ready`) backed by a single SQLite database file.

## Requirements

- An [lsqlite3](https://lua.sqlite.org/home/doc/tip/doc/lsqlite3.wiki)
  module built for Lua 5.4 (`sqlite3.open`, prepared statements, transactions). The module is
  loaded through `require("lsqlite3")`; nothing is downloaded at runtime.
- SQLite itself is linked by the installed lsqlite3 module. For the repository
  test fixture (`tests/sqlite_native/lsqlite3.c`), a C compiler and the SQLite3
  development headers/library (`libsqlite3-dev` on Debian/Ubuntu) are required
  to link `-lsqlite3`.

## Files

- `sqlite-store.lua` — pure module. It never relies on an implicit global
  `mote`. Call `M.create(mote, { path = "sessions.sqlite3" })` to obtain a
  `MoteStoreSpec`, or `M.install(mote, opts)` to register it through
  `mote.store.register`. `opts.path` is required; its parent directory must
  already exist.

## Using it from `init.lua`

```lua
package.path = "/path/to/examples/sqlite-store/?.lua;" .. package.path
local sqlite_store = require("sqlite-store")

return {
  {
    name = "sessions.sqlite3",
    opts = { path = "/path/to/sessions.sqlite3" },
    setup = function(opts)
      sqlite_store.install(mote, opts)
      -- register any other plugin commands here
    end,
  },
}
```

A sole plugin that calls `mote.store.register` is selected for the
`session.store` role automatically. `mote` is passed explicitly to
`sqlite_store.install`; required modules use the shared Lua environment and do
not inherit the entrypoint's private `mote` global.

## Storage and behavior

- `mote_sessions` stores each session's `id`, `directory`, optional `lineage`
  (`parent`, `forked_through`) and confirmed position.
- `mote_records` stores each record's payload as JSON under
  `(session_id, pos)`, with a foreign key to `mote_sessions`.
- `ready` reads no row. It lets Mote check the database at launch without
  listing the sessions.
- `list` sorts by id; `create` rejects invalid ids, missing directories and
  duplicate ids; `open` switches the active session and returns
  `{ descriptor = ... }`.
- `append` requires an open session and the next confirmed position. It
  normalizes an empty assistant `calls` list to an array and inserts the record
  and advances `confirmed` in one transaction.
- `read` validates the range, checks for missing or corrupt records, and sets
  `next = last + 1` only when `last < confirmed`.
- `fork` validates that `through` is a confirmed, complete call/result and
  session boundary, copies the exact stored payloads through `through` without
  switching the active session. The child gets the request's `id` if it has one
  (`/rewind` does), else a deterministic id (`<parent>-f<through>`, then `-2`,
  `-3`, ... if taken). Directory override or
  the parent directory is used for the child.

## Verification

`cargo test --locked --test agent sqlite_store::` exercises the production binary with
real disk SQLite through a test-only native implementation of the consumed
lsqlite3 API subset. It covers cross-process resume, append, read and fork,
including opaque context summaries and child-call metadata. It does not test
an installed third-party lsqlite3 build.

API reference: [LuaSQLite3 documentation](https://lua.sqlite.org/home/doc/tip/doc/lsqlite3.wiki),
accessed 2026-12-23. Its version heading lists Lua 5.1–5.3; that documentation
alone does not establish Lua 5.4 compatibility for a particular module build.

## Limitations

SQLite calls in this example are synchronous and run on the Lua host thread.
Every store operation blocks that thread until SQLite finishes, so this trust
model is for small, trusted in-process usage; it does not move database work
to a background thread or isolate hostile extensions. Each `create` call opens
its own connection, and no connection-pool or close lifecycle is exposed.
There are no schema migrations beyond creating the two tables when absent.
