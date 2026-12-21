# How Pi extensions cooperate

**Source walkthrough and local checks · 2026-12-17** · [Design options](../extension-communication.md) · [Reproduce the checks](../../../experiments/02-replaceable-services/README.md)

We read [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245) and [neovim/neovim f330de5](https://github.com/neovim/neovim/commit/f330de5e5ddab1b64555c72bc0862b1287f39f54) on 2026-12-17. We ran checks against the installed Pi packages. We did not build the pinned upstream revisions.

## Pi delivers notifications and tracks subscriptions

Pi’s [event bus](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/event-bus.ts#L3-L32) offers named channels, emit and subscribe. Subscribing returns an unsubscribe function. Emission starts handlers without waiting for asynchronous completion. There is no return channel for a handler’s result. The [resource loader](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/resource-loader.ts#L413-L422) uses the supplied bus or creates one, then [shares it with extension factories](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/resource-loader.ts#L1188-L1199).

The [extension API](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L562-L586) checks that the runtime is active, records subscriptions and reports listener failures with the extension path and channel. A [failed factory](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L681-L690) triggers [cleanup of its listeners](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L602-L608).

[Reload](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L3940-L3952) sends session shutdown before invalidating the old runner. [Disposal](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/agent-session.ts#L1532-L1547) also invalidates it. The [runner](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/runner.ts#L735-L742) delegates to the [runtime](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/coding-agent/src/core/extensions/loader.ts#L210-L228), which unsubscribes tracked listeners. The [fixture](../../../experiments/02-replaceable-services/README.md) distinguishes stopping future deliveries from cancelling a callback that already started.

## Local Pi extensions

Paths are relative to `~/dotfiles/.pi/agent/extensions/` at `bb4747e71d1082b91a309bd5cd9b698f41627407`.

| Need | How it works |
| --- | --- |
| Broadcast a change | [pi-vim announces a mode change](composer.md#local-composer-additions). `composer/vim-escape.ts` lines 18–24 remember the mode to interpret a later chord. |
| Read current state without a UI | `goal/activity.ts` lines 33–40 check live processes and subagent runs before sending a reminder. `lib/subagent-runs.ts` lines 16–33 broadcast a callback and read its answer immediately. |
| Find several providers | `lib/dock-provider.ts` lines 15–34 define a provider and announce changes. `work-dock/index.ts` lines 23–52 and 91–100 collect providers by ID, subscribe and read their snapshots. The first provider with a given ID wins here. The single-source helper above keeps the last answer. |
| Connect providers to the UI | `subagent-dock/index.ts` lines 5–46 adapt live runs into rows with inspect and stop actions. The adapter handles the source appearing later and withdraws on shutdown. Goal works without this adapter. |
| Wait for a result | `lib/process-events.ts` lines 79–103 wrap a stop request in a promise. The caller handles the timeout, ignores duplicate replies and reports backend errors. |

## Neovim separates notifications from current state

The [User event](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/autocmd.txt#L1464-L1469) and [Lua listener example](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/doc/lua-guide.txt#L534-L545) illustrate custom notifications. A separate built-in example shows a useful division of responsibility. Neovim [stores diagnostics before announcing a change](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/lua/vim/diagnostic.lua#L460-L470). A consumer can [read current diagnostics](https://github.com/neovim/neovim/blob/f330de5e5ddab1b64555c72bc0862b1287f39f54/runtime/lua/vim/diagnostic.lua#L513-L519) even if it missed that event. This illustrates the distinction without prescribing how Mote discovers providers.
