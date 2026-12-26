# What does an extension need to edit a prompt like Vim?

**Pi reference check updated 2026-12-18 · Mote prototype pending** · [Design comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/composer.md)

The [fixture](composer.mjs) drives the installed Pi editors directly. It uses an 80 × 24 mock terminal, default keybindings, a stub clipboard, an in-memory submission callback and a two-item autocomplete provider. It loads no session, user settings or other extensions. Each editing case begins in Normal mode at the start of the first line.

## Results

All eight editing cases passed. The checks cover text, mode and submissions.

| Input | Observation |
| --- | --- |
| `d2w`, then `u` | The initial `d` waits. Two words disappear together and one undo restores both. |
| `ci"`, type `new`, Escape, `u` | From inside `"old"`, the quotes survive and one undo restores the old content. |
| `dw`, then `.`, then `u` | The repeat removes the next word. Undo restores just that word. |
| `ve`, then `d`, then `u` | Visual mode selects the first word. The space after it survives deletion. |
| `d`, then Enter | The draft stays intact. Nothing is submitted. |
| Enter alone | The prompt is submitted once and the editor clears. |
| `d`, Escape, `w`, insert `X`, Escape, `u` | Escape cancels the pending delete. The insertion lands at the next word and can be undone. |
| `x` on an accented letter and a joined emoji | Each deletion removes a whole displayed character. Undo restores it. |

Tab opened suggestions for `/t`. Each Escape preserved the draft. We counted calls to a stand-in for the application’s Escape handler and stopped at its first invocation.

| Editor | First Escape | Second Escape | Third Escape |
| --- | --- | --- | --- |
| CustomEditor | Menu closes | Application callback | — |
| ModalEditor from pi-vim | Normal mode, menu still visible | Menu closes | Application callback |

We checked the menu in the rendered rows. This measures when input reaches the callback. The fixture has no running turn to interrupt. See the [input routing comparison](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/input-routing.md) for the Mote proposal.

## Reproduce

From the Mote root, pass the directory containing the installed Pi packages and the pi-vim entry point. The check uses local package internals from these versions.

```sh
node experiments/03-inline-terminal-rendering/composer.mjs ~/dotfiles/.pi/node_modules ~/.pi/agent/npm/node_modules/pi-vim/index.ts
```

Recorded on macOS 27.2.1 arm64 with Node v26.11.1, Pi coding-agent and TUI 1.10.0, jiti 2.7.0 and pi-vim 0.16.0. The [source notes](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/composer.md) identify the upstream revisions and separate dotfiles tests. This checks behavior only. It provides no timing data or Rust–Luau validation.
