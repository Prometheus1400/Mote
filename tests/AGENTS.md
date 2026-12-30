# Working on tests

[Testing](../docs/design/testing.md) says what to test where, and has the scripted model and the test drivers.

- Files compile into four suites, so few binaries are linked: `agent` and `ui` for the core, `plugins` for everything that needs a first-party plugin, and `bench`. **List each new `tests/*.rs` file in one `suites/*.rs` file**, or it never runs.
- **The core passes without `plugins/`.** Test the engine and the public API in Rust, with fixture Lua where needed.
- **A plugin is tested in Lua, in `plugins/NAME/tests/`**, which needs no listing and no compiling. That includes what it does beside other plugins and in each look. **Write no Rust test that loads a first-party plugin.** The `plugins` suite is the harness that runs the Lua tests and loads the examples of the documentation.
- **When the Lua driver can't do what a test needs, add it to the driver** (`tests/support/lua_driver.rs`), as something any plugin's test could use. It names no plugin.
- **A test of Mote itself uses a fixture plugin**, even if a first-party one already does the thing.
- **A test asserts what its plugin decides.** Where another plugin is on screen too, check only what this one needs from it, not its marks or wording.
- [`suite_layout.rs`](suite_layout.rs) fails when a file of the `agent`, `ui` or `plugins` suite names a first-party plugin. Only `bench` may, because its measurements check nothing.
- **Never call a real model.** Queue each reply first. A request without one fails the test, and so does a reply that is left over.
- **Wait for the event itself**, not for some time to pass. Use a manual clock for time. [Waiting](../docs/design/testing.md#waiting).
- Check the guarantee where someone relies on it. For example, inspect the next model request to see what the model learned about a tool, not just the tool's return value.
- For async work, hold the operation at the point where interruption changes the outcome. Test both sides of that point. For a persistence guarantee, reopen the saved session and check what survived.
- For scaling guarantees, count work or retained bytes as the input grows. Use [benchmarks](../docs/design/testing.md#benchmarks) for elapsed time.
- The examples of [Write an extension](../docs/book/writing-extensions.md) run in `writing_extensions.rs`, and those of the READMEs load in `doc_examples.rs`. [Examples in the documentation](../docs/design/testing.md#examples-in-the-documentation) says how to write one.
