# Testing

Code: `tests/`, `plugins/*/tests/` · Model rule: [0080](../decisions/0080-offline-model-tests.md)

`cargo test --locked` runs every correctness test. No test calls a real model.

## What goes where

| You changed | Test it in | Run it with |
| --- | --- | --- |
| One module of the core | The module's own `tests` | `cargo test --locked --lib retry::` |
| The core across modules, or the API that plugins get | `tests/*.rs`, suite `agent` (sessions, tools, providers, storage) or `ui` (terminal) | `cargo test --locked --test ui themes::` |
| What a plugin does | `plugins/NAME/tests/*.lua` | `MOTE_LUA_TESTS=todo/ cargo test --locked --test plugins plugin_tests` |
| How plugins work beside each other and in looks | `plugins/NAME/tests/*.lua`, of the one that needs it | as above |
| The program from the outside: keys, the real screen, what is left after exit | `tests/program_terminal.rs`, or a Lua test with `launch` | `cargo test --locked --test agent program_terminal::` |
| Speed | `tests/*.rs`, suite `bench`, ignored | [Benchmarks](#benchmarks) |

`agent` and `ui` never load anything from `plugins/`. A plugin can change how it looks without breaking them. When a change to Mote breaks a plugin, `plugins` fails.

The `plugins` suite runs the Lua tests and loads the [examples in the documentation](#examples-in-the-documentation). No Rust test names a first-party plugin, apart from measurements in `bench`, and `suite_layout` checks that. So a change to a plugin touches only its folder. A check of Mote that needs something drawn or provided uses a [fixture plugin](../../tests/fixtures).

Each suite is one binary, so few binaries are linked. Each `tests/*.rs` file belongs to one file in `tests/suites/`.

## The scripted model

[`scripted.rs`](../../tests/support/scripted.rs) has a queue of replies. A request without a queued reply fails the test, and so does a reply that is never used or an attempt that is dropped unexpectedly. The check runs when the test ends, so an error that a background turn swallows still counts.

## Examples in the documentation

Lua and JSON examples are tested as they are written, so write them to load.

| Where | Test |
| --- | --- |
| The [manual](#the-manual) chapters other than Write an extension, and the root, `plugins/`, `bundled/` and plugin READMEs | [`doc_examples.rs`](../../tests/doc_examples.rs), suite `plugins` |
| The comments of [`types/mote.lua`](../../types/mote.lua), each example by itself | [`doc_examples.rs`](../../tests/doc_examples.rs), suite `plugins` |
| [Write an extension](../book/writing-extensions.md) | [`writing_extensions.rs`](../../tests/writing_extensions.rs), suite `ui` |

In these, how a Lua block starts decides how it is loaded: `-- path.lua` is that file, `{` an entry of the plugin list, `name =` options of that plugin, and anything else code of `init.lua`. The test file has the details. A JSON block is an `mcp.json`, a `connections.json`, or requests of the JSON protocol.

Loading shows that an example parses, that the plugins and API functions it names exist, and that the options a plugin checks are accepted. It does not call the functions in an example, and a plugin ignores an option it does not know.

[`check_examples.py`](../../.github/book/check_examples.py) looks inside the functions. It gives every Lua example of the site to the [Lua language server](https://luals.github.io), which finds a name that does not exist and a type that does not fit. CI runs it with the site. To run it, with version 3 of the server on your `PATH` or in `LUA_LANGUAGE_SERVER`:

```sh
.github/book/check_examples.py
```

Rust examples in doc comments are doctests, which `cargo test` runs. CI also builds the API docs with every rustdoc warning as an error:

```sh
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
```

## Lua tests

A plugin's tests are the files in its `tests/` folder. Every plugin needs at least one. They are read when the tests run, so changing Lua compiles nothing.

```lua
local list = require("../list.lua")

test("a rule of a module", function()
	eq(list.count({}), 0)
end)

test("the plugin in a session", function()
	local s = open({ plugins = "'mote.todo'" })
	local text, status = s:call("todo", { add = { "Read it" } })
	eq(status, "succeeded")
	has(text, "0 of 1 done")
end)
```

Each case gets a Lua state of its own. `open` starts a real session, in which the plugins run in Mote's own host with the `mote` that every plugin gets. The test drives it from outside, so a test can't use anything a plugin couldn't, and there is no second version of the API to keep up to date. A diagnostic that the case didn't expect fails it.

`MOTE_LUA_TESTS` selects cases whose `plugin/file: name` contains the text. Add `-- --nocapture` to list them. A selection without cases is an error.

| `open` option | Meaning |
| --- | --- |
| `plugins` | Entries of this repository, as Lua source |
| `init`, `entries`, `after` | Lua that `init.lua` runs first, and the user's own plugins before and after those |
| `store` | `"sqlite"` or `"jsonl"`. Left out, it is SQLite, or what `MOTE_TEST_STORE` says |
| `files` | Files in the work folder, by name |
| `inside` | The name of a plugin to run code as, with `s:inside(code, ...)`. For modules that need `mote` |
| `limits` | `{ window, reserve, framing }` of the model, to fill its context |
| `loopback` | `{}` or `{ model = ... }`. Sessions that plugins start in processes of their own run the real program, with a scripted model on loopback |

A reply can be held with `s:expect({ ..., hold = true })` until the test releases it, and `s:eventually(check)` waits for what has no event to wait for. The model on loopback echoes the newest message; `HOLD` in it waits for `s:release_loopback()`, and `CALL tool {json}` makes it call that tool.

A scripted reply can also stream `previews`, one at a time with `paced`, fail or be cut off. Besides running turns, a session shows what a test can't see from inside: its records, the results in a request, the rows of a group of tool calls, and what a surface's hook returns. A terminal over it has a size, keeps every write it made and, opened with `terminal_with_clock`, has a clock that only the test moves.

[`lua_driver.rs`](../../tests/support/lua_driver.rs) lists the methods of a session and its terminal.

## The built program

A few scenarios run the built `mote` in a pseudo terminal, with a home, store and work folder of its own and a model on loopback. They cover what no other test sees: key decoding, the terminal's modes, the exit status and the saved session of a real process. Test everything else in a session, which is faster and says more when it fails.

[`program.rs`](../../tests/support/program.rs) starts the program and drives it. The terminal is normally the pseudo terminal in [`pty.rs`](../../tests/support/pty.rs), which keeps a screen. The screen breaks and joins lines when its size changes, as most terminals do, because Mote counts on that. A sequence it doesn't know fails the test. [`fixture_provider.rs`](../../tests/support/fixture_provider.rs) has a queue of replies, which can call a tool or stop halfway until the test releases them.

In Lua, `launch` uses the same driver:

```lua
test("in the built program", function()
	local p = launch({ plugins = "'mote.queue'", width = 80, height = 24 })
	local reply = p:reply_held("The start.\n\n", "The rest.")
	p:send("begin")
	p:shows("The start.")
	reply:release()
	p:shows("The rest.")
	eq(p:asked(), { "begin" })
	p:quit()
end)
```

An answer is on screen a little before its turn ends, and until then Ctrl+C and Enter mean something else. The driver adds a small plugin that shows a row `[idle]` once no turn runs, and `idle` waits for it. `quit` does that first, then checks the exit status and that every terminal mode is off again. A case that doesn't quit fails. [`lua_program.rs`](../../tests/support/lua_program.rs) lists the methods. Use `launch` too when a test needs Lua to be busy: in a session, Lua shares the test's thread and the test would wait with it.

### In Rex

The same scenarios run in [Rex](../../tests/support/rex.rs), which has its own ideas about keys, line breaks and scrollback:

```sh
MOTE_TEST_TERMINAL=rex cargo test --locked --test agent program_terminal::
MOTE_TEST_TERMINAL=rex MOTE_LUA_TESTS=queue/program cargo test --locked --test plugins plugin_tests
```

This needs the `rex` command and a Rex server that it can reach or start, and fails without them. Each program gets a session called `mote-test`, which is ended with it. Other sessions aren't touched. Run it by hand after changing how Mote draws, resizes or reads keys. No CI job does: a Rex server is a person's own, and code from a pull request must not run there.

## On GitHub

[`rust.yml`](../../.github/workflows/rust.yml) reports `ci` on every pull request and push to `main`. Its [planner](../../.github/rust_checks.py) checks the installation instructions and reads the whole Git diff, including both names of a renamed file. Filtering the workflow itself would leave the required check pending.

| Change | Rust jobs |
| --- | --- |
| Only instructions, design notes or other files on the planner's skip list | No build |
| Manual chapters or READMEs with [tested examples](#examples-in-the-documentation), alone or with the files above | `examples` runs `doc_examples` and `writing_extensions` offline |
| Any other file, including an unknown path, or a nightly or manual run | `test` and `from-source` |

The `test` job checks the format of Rust and Lua, runs Clippy and builds the API docs with every warning as an error, and runs `cargo test --locked --no-fail-fast` in a container without a network. Every suite runs after one has failed. The job's summary lists each target with its time, and each failed test or Lua case with the command that runs it alone. The whole output of a failed run is kept as an artifact.

The `from-source` job runs [`from_source.sh`](../../.github/from_source.sh): the documented `cargo install` commands name the package, the docs name the same oldest Rust as `rust-version` in [`Cargo.toml`](../../Cargo.toml), and that Rust can install the commit. It has a network, to download the dependencies.

The `macos` job runs the same tests on macOS, every night and when somebody starts it with `gh workflow run rust.yml --ref BRANCH`. The [release workflow](releasing.md) runs them too. There is no container there, so [`offline_macos.sh`](../../.github/offline_macos.sh) lets the tests reach only the machine itself. It also works on your own Mac:

```sh
.github/offline_macos.sh 'cargo test --locked'
```

The `ci` job requires a successful plan and exactly the Linux job results it calls for. A selected job that failed, was cancelled or was skipped fails the check. The `macos` job does not run on pull requests or merges, because GitHub often has no Mac for it, and a run without one counts as failed. A test that fails only on macOS therefore shows up the next night. [`pr-title.yml`](../../.github/workflows/pr-title.yml) checks the [title of a pull request](../../AGENTS.md#pull-requests) on its own, so editing one does not run the tests again.

Each night the Linux job also repeats the tests that depend on timing, and runs the Lua tests and the spacing matrix on both stores. The same here:

```sh
.github/repeat_tests.sh 20 ui running_tool_rows::
MOTE_TEST_STORE=jsonl cargo test --locked --test plugins
```

[`Cargo.toml`](../../Cargo.toml) records the lint policy. Clippy checks for complex types, nested options, functions with more than seven arguments, and wildcards that match a single known variant. It also flags redundant clones, unnecessary mutable borrows or owned parameters, and references to options. Keep ownership where work outlives the call, such as in a spawned task. Keep an exception on the item that needs it, with a reason. Clippy comes with the newest stable Rust there, so a new release can bring a new warning.

Return the value directly when a helper cannot fail or return nothing. Before removing `async` from a function that never awaits, check whether callers rely on the work starting only when polled. [`clippy.toml`](../../clippy.toml) sets a 32 KiB threshold for awaited futures. When one exceeds it, measure both the awaited future and its enclosing future before choosing a fix. Prefer keeping less state across the await to boxing it or spawning a task; preserve what happens when the future is dropped.

Clippy flags functions over 180 lines. Extract a helper when it has a job of its own. Keep ordered loops and tests together when splitting them would hide the sequence they enforce; explain the exception on the function.

A [hook](../../.githooks/pre-commit) refuses a commit with files that are not formatted. Turn it on once per clone with `git config core.hooksPath .githooks`. It needs [StyLua](https://github.com/JohnnyMorganz/StyLua) for the Lua files.

## Benchmarks

Benchmarks live in `tests/suites/bench.rs` and build only with the `bench` feature. Each is ignored unless asked for, so `cargo test` never runs one:

```sh
cargo test --release --locked --features bench --test bench -- --list
cargo test --release --locked --features bench --test bench <file>:: -- --nocapture
```

Each [experiment](../../experiments/README.md#performance) report gives the command and machine behind its numbers. To add a measurement, print its samples with [`measure.rs`](../../tests/support/measure.rs), give it a line in `experiments/run_benchmarks.py`, and write up what it does and does not show in `experiments/`. `suite_layout` fails for an ignored test that isn't there. On GitHub, benchmarks run in [`benchmarks.yml`](../../.github/workflows/benchmarks.yml), described in [Performance](../../experiments/README.md#performance).

Keeping Mote fast:

- Do nothing on a routine frame that grows with the transcript.
- Show the first prompt before network requests, sign-in or model lists.
- Run slow file and database work off the UI and session tasks.
- Measure before adding an index or a cache, and record the command you used.

## Waiting

Wait for the event itself: a request, a frame, a file, the end of the turn. Hold a turn with a command that waits for a file, and use `terminal_with_clock` or `ManualClock` for time. Don't sleep, and don't assume that a number of yields is enough. Plugins hear of events a moment after the session goes on. The helpers that run a turn wait for that, and `heard` does it at any other time.

## The manual

[`docs/book/`](../book/start.md) holds the user manual, and also [Write an extension](../book/writing-extensions.md), which is on the site in the manual's order rather than under manual chapters. The site also shows a Lua API reference, the [plugin guide](../../plugins/README.md), each plugin's README, and the [changelog](../../CHANGELOG.md), from the files GitHub shows, so nothing has a second copy. To build it, with mdBook 0.5 and Python 3, into a folder that does not exist yet:

```sh
.github/book/build.py /tmp/mote-book
python3 -m http.server -d /tmp/mote-book 8000
```

[`build.py`](../../.github/book/build.py) fails on a link between pages that names no page or heading. A page is listed there, so a new chapter is added there too; plugins come from [`mote-plugins.json`](../../mote-plugins.json).

[`site.yml`](../../.github/workflows/site.yml) builds the site when a pull request or push to `main` changes its pages, plugin manifest, Lua types or build machinery. It publishes on those pushes, after a successful release publication and on manual runs from `main`, with [`build_site.py`](../../.github/book/build_site.py):

| Address | Manual of |
| --- | --- |
| `/Mote/` | The newest release |
| `/Mote/v0.2.0/` | That release, for each one that has a manual |
| `/Mote/dev/` | `main` |

Release validation builds a preview from the candidate commit, with the release version in the title and install command. After publication, each release is built from its tag by its own `build.py`, so a later change to the pages or the script leaves it as it was. Only [`versions.js`](../../.github/book/versions.js) is added to all of them: the list of versions in the bar, and the note on pages that are not of the newest release. A `build.py` therefore has to keep the options `--title`, `--ref` and `--url`. To see all versions, build them with `.github/book/build_site.py /tmp/site/Mote` and serve `/tmp/site`.

GitHub Pages has to be turned on for the repository, with "GitHub Actions" as its source.

### The Lua API reference

[`lua-api.md`](../book/lua-api.md) says what the API is for and lists its tables, in the order in which the site shows them. The pages under it are made from [`types/mote.lua`](../../types/mote.lua) by [`lua_api.py`](../../.github/book/lua_api.py), so improve the comments there and not the pages. They are also what an editor shows.

- **A table's comment** says why someone would use it, and has an example. **A function's comment** starts with one sentence that says what it does, since lists show only that.
- **A page of its own** for some functions of a table starts with a comment such as `---# mote.ui: editor`, which stands alone above them.
- **A type** goes under the one function that needs it, on the page that needs it, or on the page of shared types. That follows from who uses it.
- **An alias without a comment** is written out wherever it is used. Give it one if it deserves an entry.
- In backticks, a function or type becomes a link, here and in every other page of the site.

The build fails on a type or function that does not exist, on a table that `lua-api.md` leaves out, and on a comment that belongs to nothing. The script has [tests](../../.github/book/test_lua_api.py), which CI runs:

```sh
(cd .github/book && python3 -m unittest)
```
