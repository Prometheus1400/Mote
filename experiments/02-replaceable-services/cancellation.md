# Can an aborted edit still change the file?

**Offline Pi reference check · 2026-12-17 · Both cases passed**

Yes. The same tool error occurred with two different file contents. The [fixture](pi-cancellation.test.mjs) runs Pi’s Agent and edit tool against a temporary README with a scripted model. It pauses one file operation, signals abort, tries a second prompt and then releases the operation.

| Where the operation paused | Tool result | README after idle |
| --- | --- | --- |
| The editor was waiting for the read to return. | Operation aborted | `recieve` |
| The editor had called the write operation. | Operation aborted | `receive` |

In both cases the direct prompt was rejected while the operation was held. The idle promise was still pending. Once released, the run produced one error result for the original call ID. A prompt after idle succeeded.

## Reproduce

From the Mote root with the local Pi packages installed, run the following.

```sh
PI_ROOT="$HOME/dotfiles/.pi" node --test experiments/02-replaceable-services/pi-cancellation.test.mjs
```

Recorded on macOS 27.2.1 arm64 with Node v26.11.1. The local dotfiles checkout was at `bb4747e71d1082b91a309bd5cd9b698f41627407`. Its linked pi-agent-core, pi-coding-agent and pi-ai packages each reported 1.10.0. The [pinned source walkthrough](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/references/turn-control.md#cancellation-and-readiness) is separate from this installed build.

## Limits

The fixture controls timing with promises. The write adapter accepts the request before abort and performs the real temporary file write after release. This simulates an operation that cannot be withdrawn. It does not interrupt a kernel write, run the interactive client, contact a provider or measure cancellation latency.

For [Mote’s turn contract](https://github.com/Prometheus1400/Mote/blob/2d1321c5f37526d239478b37176ba8cb0579a1ef/docs/research/cancellation.md), waiting for work to settle can avoid overlapping edits. An abort error alone still cannot tell the next turn whether to repeat the edit.
