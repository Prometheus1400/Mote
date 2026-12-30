# Working on the extension host

Read the [host design](../../docs/design/extension-host.md) and check the [public API](../../types/mote.lua) before adding a capability.

- First try composing existing operations in Lua. If Rust needs to expose more, describe what any extension can do with it, independently of the plugin that asked for it.
- Validate values as they cross the boundary. Use typed data inside Rust and avoid converting the same payload back and forth just to inspect it.
- Identify the owner and VM generation of each callback and resource. A callback can yield while another changes shared state. Check what is still valid when it resumes.
- Account for errors, caller cancellation and VM retirement. A late result from the old VM must never reach its replacement. Check who releases resources even if Lua cleanup fails.
- Exercise the public contract with a fixture plugin. Keep the implementation, `types/mote.lua` and the examples in agreement.
