# 0111. Let the model read images from files

Status: Accepted (2026-12-27)
Date: 2026-12-27
Decision maker: Kaleb

## Context

The model had no way to see an image: messages and tool results were text, and `read` refused anything that was not UTF-8. An earlier plan put `[Image #1]` placeholders in the composer and images inside user entries. Kaleb asked how Pi does it and chose to do it similarly.

[Pi](https://github.com/earendil-works/pi) (source at `295ba95`) puts the path of a pasted image in the message as text. The model opens it with `read`, which returns the picture. Pi had placeholders first and [replaced them with paths](https://github.com/badlogic/pi-mono/pull/442).

## Decision

- An image in a message is a path. User entries stay text.
- `read` returns PNG, JPEG, GIF and WebP files as images. A tool outcome can hold images beside its text.
- History keeps a description, and the bytes go to a file in the store directory named by their digest. Pi keeps the bytes in the history itself. Mote's stores are plugins and pass records through Lua, so large records would cost every reader.
- A model in `connections.json` is sent images only when its entry says so.

Alternatives:

- **Images inside user entries, with placeholders.** The model sees the image without a step of its own, and cannot skip it. It changes the entry type, every way of sending a message, the queue and the composer, and it does not help the model open an image it finds.
- **Send the original file again each time.** Nothing to store, but the file can change or go away, and a resumed session would then show something else.

## Consequences

The model takes one more step, and may decide not to look. Session stores gain a directory that a store plugin does not control, and nothing cleans it up yet. A store kept on another machine would hold descriptions without the images. The `image` crate and its decoders are new dependencies.

Checks: unit tests cover each adapter's request and the limits. Scripted sessions cover forking, resuming and a missing file. No real provider has been tried.
