# Pi command routing

**Source review · 2026-12-20** · [Mote design options](../command-routing.md)

Read the TypeScript checkout of `earendil-works/pi` at `01ff087bc6b839e10ddb984d2d59cb1ded8a0245` and the two local extensions below. No runtime tests.

## Two ways to reach the session

The interactive frontend handles [`/fork`](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3522-L3526) by opening a message selector and [`/compact`](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L3558-L3563) by requesting manual compaction. RPC exposes [`fork`](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/rpc/rpc-mode.ts#L626-L629) with a selected entry and [`compact`](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/rpc/rpc-mode.ts#L551-L554) with optional instructions. Neither operation requires submitting slash text to a model.

Extensions [register named commands](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L324-L339). With expansion enabled, [session prompt handling](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L2247-L2272) checks for them before an ordinary run, even while streaming. A match [calls the handler with the remaining text](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L2385-L2402). An [RPC prompt](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/rpc/rpc-mode.ts#L409-L424) reaches that same method. RPC also [lists extension commands](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/rpc/rpc-mode.ts#L689-L699).

## Name conflicts

The interactive frontend [diagnoses collisions](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L861-L876) and [filters names matching built-ins](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/modes/interactive/interactive-mode.ts#L940-L949) from extension completions. The runner [assigns numeric suffixes](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L838-L860) to duplicate extension names. The interactive built-in branches and the session’s extension lookup are separate.

## Two commands from Kaleb’s setup

Read `~/dotfiles` at `bb4747e71d1082b91a309bd5cd9b698f41627407`. Both files matched that revision.

- `.pi/agent/extensions/composer/stash.ts` lines 60–74 and 93–101 handle `/stash pop` only in the TUI. The handler restores editor text. The command also offers argument completions.
- `.pi/agent/extensions/goal/index.ts` lines 67–70 and 163–189 check whether the session is idle, save goal state and explicitly request a turn with a goal reminder. Replacing an open goal requires UI confirmation in this implementation.
