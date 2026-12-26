# How much work does one changing row cause?

**Pi reference check completed 2026-12-17 · Mote prototype pending**

A renderer can write very little to the terminal and still visit every retained component. This check counts calls to unchanged components during one update of a separate live row in Pi’s main-screen renderer.

| Unchanged components | Calls to their render methods | Bytes written | Full redraws |
| ---: | ---: | ---: | ---: |
| 100 | 100 | 40 | 0 |
| 1,000 | 1,000 | 40 | 0 |
| 10,000 | 10,000 | 40 | 0 |

## Reproduce

Run from a directory where Node can resolve `@earendil-works/pi-tui` 1.10.0. The recorded run used the dotfiles checkout’s `.pi/` directory at `bb4747e71d1082b91a309bd5cd9b698f41627407`, Node v26.11.1, macOS 27.2.1 on Apple M3 arm64. The terminal is a 100 × 24 mock.

```sh
node --input-type=module <<'JS'
import { TuiMainScreen } from "@earendil-works/pi-tui";
for (const count of [100, 1000, 10000]) {
  let calls = 0, bytes = 0;
  const noop = () => {};
  const tui = new TuiMainScreen({
    columns: 100, rows: 24, kittyProtocolActive: false,
    start: noop, stop: noop, hideCursor: noop, showCursor: noop,
    write: text => { bytes += Buffer.byteLength(text); }
  });
  for (let i = 0; i < count; i++) {
    const lines = ["row " + i];
    tui.addChild({ render() { calls++; return lines; }, invalidate: noop });
  }
  let live = ["working 1"];
  tui.addChild({ render: () => live, invalidate: noop });
  tui.renderNow();
  const before = tui.fullRedraws;
  calls = bytes = 0;
  live = ["working 2"];
  tui.renderNow();
  console.log({ count, calls, bytes, redraws: tui.fullRedraws - before });
  tui.stop();
}
JS
```

## Interpretation

Each unchanged component returns its cached one-line array. After the first frame we reset the counters and change only the last row. The byte count measures writes received by the mock. No tokenizer, model, plugins, real terminal or multiplexer participated. These counts establish traversal for this fixture. They do not measure latency or explain any particular slow session.

For [Mote’s proposed renderer](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/terminal-rendering.md), repeat with the same rows already committed to scrollback. Count calls to old components, transcript entries visited and terminal bytes separately. Keep active content fixed. Measure resize and explicit replay separately from this routine update.
