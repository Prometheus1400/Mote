# Working on tools

Read the [tool design](../../docs/design/tool-system.md) and [cancellation rules](../../docs/design/session-runtime-and-agent-loop.md#cancelling).

- Route direct calls, calls from Lua and Code Mode children through the same checks. Listing a tool doesn't authorize a call. Recheck availability in the caller's scope at dispatch.
- Identify the point where a call can first change something. Distinguish a call waiting to run from one already in flight. Check cancellation after a wait and before starting a mutation.
- Cancellation doesn't undo a write. Keep known results and report unknown effects as unresolved. Never rerun a tool to find out what happened.
- The model sees the parent result, not the child records. If a child may have changed something, make sure the next request says so even when the parent was interrupted.
- Check who stops and reaps processes, closes streams and accounts for admitted children on success, failure, cancellation and future drop. Test interruptions on both sides of dispatch with a gate.
