# Working on tests

[Testing](../docs/design/testing.md) says what to test where, and has the scripted model and the test drivers.

- Files compile into four suites, so few binaries are linked: `agent` and `ui` for the core, `plugins` for everything that needs a first-party plugin, and `bench`. **List each new `tests/*.rs` file in one `suites/*.rs` file**, or it never runs.
- **The core passes without `plugins/`.** Test the engine and the public API in Rust, with fixture Lua where needed. What one plugin does is tested in Lua, in `plugins/NAME/tests/`, which needs no listing and no compiling. The `plugins` suite tests that real plugins work with Mote and each other.
- **Never call a real model.** Queue each reply first. A request without one fails the test, and so does a reply that is left over.
- **Wait for the event itself**, not for some time to pass. Use a manual clock for time. [Waiting](../docs/design/testing.md#waiting).
- The examples of [Write an extension](../docs/writing-extensions.md) run in `writing_extensions.rs`. Change them there.
