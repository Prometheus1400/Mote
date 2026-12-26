# Phase 5 · Code Mode and MCP

**Implemented · 2026-12-21 · Offline fixtures** · [Delivery plan](../implementation-plan.md) · [Tool system](../design/tool-system.md) · [Decision 0073](../decisions/0073-tool-exposure-and-children.md)

Use DeepSeek V4.1 Flash 1214 (`opencode-go/deepseek-v4.1-flash`) with `high` reasoning effort for every worker.

Astra 6.3 directs workers 5A–5D. Keep the [offline model rule](../decisions/0080-offline-model-tests.md) for all tests. Use the scripted model and a local fake MCP server.

## Using the tools

`codemode` accepts a JavaScript async function body in `code`. A denied call resolves with `status: "rejected"`, so check both results before comparing files:

```js
const [a, b] = await Promise.all([tools.read({path: 'a'}), tools.read({path: 'b'})]);
if (a.status !== 'succeeded' || b.status !== 'succeeded') return [a.status, b.status];
return a.content === b.content;
```

Pass `--mcp 'github=["my-server","--stdio"]'` to launch a local server. Servers start together. One that fails to start, exits, sends garbage, or does not list its tools within 10 s is left out, and its reason is printed as `mote: skipped: …`. Its `edit` tool is `github__edit`; native `edit` stays separate. `--hide-tool github__edit` blocks the server tool both directly and in scripts. Lua 5.4 plugins can register `mote.register_tool_filter(function(info) return info.source ~= "mcp" end)` to exclude every MCP tool. Filters run at listing and dispatch; action checks run only at dispatch.

## 5A · Extend the registry

The integration worker owns the manifests, module declarations and contracts. Carry a parent ID and inherited Code Mode scope on nested calls. Store a compact child outcome linked to its parent. Keep `src/tools.rs` as the registry over existing `files.rs` and `shell.rs`. Add `src/tools/codemode.rs` and `src/tools/mcp.rs`. Expose these two operations to the new adapters.

```text
list(scope) -> selected definitions
invoke(parent_id, scope, name, args) -> child_id, progress, final outcome
```

Astra 6.3 reviews the shared build. The same worker then updates `src/tools.rs` while separate workers implement 5B and 5C.

Implement registration resolution, tool definitions and dispatch checks for native, Lua 5.4 and MCP sources. Namespace MCP names with the server, such as `github__edit`, and keep source identity separate so a server tool cannot replace native `edit`. Apply configuration and dynamic filters consistently to direct definitions, Code Mode bindings and dispatch. Recheck availability at dispatch. Make Code Mode unavailable throughout its own descendant call chain, including indirect calls through another tool.

Test matching advertised and callable sets under one filter, a namespaced MCP collision that leaves native `edit` selected, and an indirect Code Mode rejection. Unknown or filtered tools, invalid arguments, rejected checks and cancellation return errors before disallowed work starts.

## 5B · Code Mode runtime and child settlement

Own `src/tools/codemode.rs` and local tests. Start with [the proposed JavaScript binding](../design/source-map.md#rust-stack).

Create a fresh JavaScript runtime per invocation. Expose only permitted registry calls and output helpers. Preserve parent and child call IDs, progress, outcomes and cancellation scope. On normal script return, close child admission and wait for all admitted children before settling the parent. Do not change cancellation grace behavior. On script error, report a failed parent and retain inspectable child outcomes. On cancellation, stop admission, signal children and report unresolved work as unknown when the grace period expires. Do not claim an uncertain write made no changes.

Use a held child in deterministic tests. Start two reads behind separate release gates and verify both have started before either is released. Start a write, return from JavaScript without awaiting it, then show the parent remains pending until the write resolves. Cover script failure, recursive Code Mode rejection, cancellation and child identity without sleeps.

## 5C · Native MCP transport

Own `src/tools/mcp.rs` and local tests. Use [the MCP client shortlist](../design/source-map.md#mcp-client).

Connect to a local fake MCP server, discover tools, translate definitions and arguments, invoke calls and translate results under the registry contract. Preserve the original Mote call ID and server-qualified tool identity. Errors include connection failure, malformed server data, server error and cancellation. A denied or filtered call must produce zero fake-server invocations. Verify discovery and invocation using an in-process fake or local test transport, never a hosted service.

## 5D · Integrate and verify

After 5A–5C the integration worker wires `src/session.rs` and `src/tools.rs` and owns `tests/nested_tools.rs`. Test a successful comparison with a denied child. The model sees one parent result, the frontend sees both outcomes, and history retains compact child records. Check a held write after script return, indirect recursion, filtered calls, cancellation and cleanup of late results. Confirm that direct calls remain sequential.

## Exit evidence

On 2026-12-21 the working tree passed `cargo fmt --check`, `cargo check --locked --all-targets` and `cargo test --locked` (472 passed, none ignored). `cargo test --locked --test agent nested_tools::` passed all nine tests in three consecutive runs. Cargo ran offline and the macOS sandbox denied outbound connections during tests.

- [QuickJS tests](../../src/tools/codemode.rs) started two reads before releasing either. The second finished first; the parent waited for the first.
- [Integration tests](../../tests/nested_tools.rs) held an unawaited MCP edit. Neither the parent result nor the next direct call appeared before release. A filtered server tool received zero invocations, and indirect recursion through Lua 5.4 was rejected.
- The frontend saw a successful read and a denial. Both survived JSONL reopen. The next model request contained one parent result with no child records. A delayed child reported only to its original turn.
- [MCP tests](../../src/tools/mcp.rs) used a local stdio process and an in-memory server. No hosted service or real model was exercised.
