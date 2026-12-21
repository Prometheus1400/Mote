# When reference agents start tools

**Source walkthrough · 2026-12-18** · [Mote contract](../../design/model-layer-and-loop.md)

Read the pinned implementations below. Compared the two pinned rust-genai files byte for byte with the locally installed genai 0.7.7 crate. No provider requests or runtime tests were needed for this comparison.

## Pi waits for the assistant message

At [earendil-works/pi 01ff087](https://github.com/earendil-works/pi/commit/01ff087bc6b839e10ddb984d2d59cb1ded8a0245), the agent loop [treats the end of a tool call as a message update](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent-loop.ts#L433-L478). The caller [waits for the assistant message and checks its stop reason](https://github.com/earendil-works/pi/blob/01ff087bc6b839e10ddb984d2d59cb1ded8a0245/packages/agent/src/agent-loop.ts#L250-L280). Error and abort stop the loop. If a length limit cut the response short, Pi produces failures for the calls in that message without executing them. This includes an earlier call whose arguments looked complete.

## Codex can overlap generation and execution

At [openai/codex 16dc7ef](https://github.com/openai/codex/commit/16dc7ef1e1e334790a685683969d64c4190d66e7), the [response processing modes](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/config/src/config_toml.rs#L750-L759) include streaming by default and processing after the whole response. The [stream handler](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L3801-L3808) processes completed items separately from [response completion](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L4136-L4147).

For a recognized tool call, the [item handler](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/stream_events_utils.rs#L367-L427) records the item and can dispatch it. The runtime [spawns work](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/tools/parallel.rs#L325-L344). The turn tracks [outstanding results](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L3924-L3943) and [accounts for history changing before the response ends](https://github.com/openai/codex/blob/16dc7ef1e1e334790a685683969d64c4190d66e7/codex-rs/core/src/session/turn.rs#L2530-L2535). The useful comparison for Mote is when the first call can start. How many calls can run together is a separate decision.

## What genai exposes

The candidate [genai 0.7.7 stream API](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/chat/chat_stream.rs#L155-L217) exposes tool chunks and an end event with an optional stop reason. Inspecting its OpenAI Responses adapter revealed two details for Mote.

- A [function argument update](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/openai_resp/streamer.rs#L371-L381) can contain the arguments accumulated so far. Concatenating every chunk as a fresh fragment would duplicate bytes.
- [Completed and incomplete responses](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/openai_resp/streamer.rs#L394-L453) can both yield an end event. The adapter can also [synthesize one on stream exhaustion](https://github.com/jeremychone/rust-genai/blob/30334a2a173d53707563d903c42177adc84b1bde/src/adapter/adapters/openai_resp/streamer.rs#L484-L499).

Keep provider-specific interpretation in Mote’s model layer. Check whether each adapter preserves enough evidence of a successful finish before relying on it for tool dispatch. These observations concern one adapter and version.
