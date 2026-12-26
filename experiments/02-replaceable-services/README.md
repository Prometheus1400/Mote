# Can a Pi event reliably answer a question?

**Pi reference checks completed 2026-12-17 · Mote prototype pending** · [Design comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/extension-communication.md)

For the separate interrupted edit fixture, see [Can an aborted edit still change the file?](cancellation.md)

The [local Pi helpers](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/extension-communication.md#local-pi-extensions) use a callback inside an event to find the current source of subagent runs. We tested what happens when a source registers late, competes with another source or yields before answering.

## Results

All five [fixture tests](pi-events.test.mjs) passed. They reproduce the observed Pi behavior, including limitations that Mote may choose to avoid.

| Check | Observation |
| --- | --- |
| Subscribe after publication | No old notification arrived. A direct lookup still found the current source. Withdrawing it notified the listener and the next lookup found nothing. |
| Two sources answer one lookup | The last synchronous reply won. Reversing registration reversed the result. This behavior comes from the local helper assigning the result twice. |
| Provider pauses for one microtask | The helper returned no source. The reply ran afterward. |
| A factory fails and another listener throws | The failed factory’s listener was gone. Pi reported the other error and a healthy listener still ran. |
| Replace the runtime while a listener waits | The old API rejected new emissions. Only the fresh listener received the next event. The earlier callback still resumed after its wait. |

The last check uses a local trace array. It shows that removing a subscription does not stop work already underway. It does not show that the old callback could still use the new session.

## Reproduce

The recorded run used macOS 27.2.1 arm64, Node v26.11.1, Pi coding-agent 1.10.0 and dotfiles revision `bb4747e71d1082b91a309bd5cd9b698f41627407`. From the Mote root, point `PI_ROOT` at that checkout’s `.pi` directory with its packages installed. The fixture uses Pi’s internal event bus and loader, in-memory extension factories and the checkout’s subagent helper.

```sh
export PI_ROOT="$HOME/dotfiles/.pi"
node --test experiments/02-replaceable-services/pi-events.test.mjs
cd "$PI_ROOT"
node --test agent/extensions/subagent-dock/test/session.test.ts agent/extensions/subagent-dock/test/bridge.test.ts agent/extensions/goal/test/activity.test.ts agent/extensions/process-dock/test/process-provider.test.ts agent/extensions/work-dock/test/roster.test.ts
```

All 21 existing tests in the second command passed, including both provider startup orders, an offline Pi session reload, a missing stop handler and async failure reporting. Most use test doubles. The five fixture tests use the installed bus directly. Neither suite exercises Mote or measures performance.

## Implication

Compare an event carrying a reply callback with a named provider call in [experiment 02](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/experiments/README.md#02-replaceable-services). Distinguish a missing provider from an empty result and a delayed result. Repeat after switching sessions and reloading.
