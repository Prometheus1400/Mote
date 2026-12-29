# Documentation

If you use Mote, start with the manual: [why Mote exists](book/why.md), [install and connect](book/start.md), [using Mote](book/usage.md), [providers](book/providers.md), [configuration](book/configuration.md) and [automation](book/automation.md). The [plugin guide](../plugins/README.md) lists the first-party plugins, and [Write an extension](writing-extensions.md) teaches the Lua API by example. [Lua API](book/lua-api.md) says why there is one and what each part is for.

The rest of this file is for people working on Mote. Start with the [architecture](design/architecture.md).

## Design: how Mote works now

| Document | Covers |
| --- | --- |
| [Architecture](design/architecture.md) | Goals, components and how one request flows through them |
| [Session and agent loop](design/session-runtime-and-agent-loop.md) | Turns, steering, cancellation, retries and saving |
| [Providers](design/providers.md) | Connections, model choice, billing, effort and adapters |
| [Tools](design/tool-system.md) | Native tools, checks, Code Mode and MCP |
| [Context and session store](design/context-and-session-store.md) | What the model sees, compaction, resume and fork |
| [Infinite context](design/infinite-context.md) | The `mote.infinite-context` plugin, a context manager that folds finished work |
| [Extension host](design/extension-host.md) | Loading, configuration, replacement and reload |
| [Frontend](design/frontend.md) | Rendering, input, the composer and extension views |
| [Terminal appearance](design/terminal-appearance.md) | UI hooks, themes and tool rendering |
| [Visual language](design/visual-language.md) | The look Mote draws with no plugin |
| [Diagnostics](design/diagnostics.md) | Bounded file logs, filtering, trace context and privacy |
| [Testing](design/testing.md) | Which test goes where, the scripted model and Lua tests |
| [Releasing](design/releasing.md) | How a version gets out, its archives and the installer |

## Everything else

- [Open work](open-work.md): what is left to do, and what is unverified.
- [Plans](plans/README.md): designs for the next terminal features.
- [Performance](performance.md): targets, measurements and how to repeat them.
- [Decisions](decisions/README.md): why things are the way they are.
- [Research](research/README.md): evidence behind work that is still open.
- [Experiments](../experiments/README.md): prototypes and benchmarks.
