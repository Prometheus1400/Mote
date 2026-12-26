# Images and large pastes

**Proposed · 2026-12-26** · [Ranking](../../research/ux-gaps.md) · [Order and foundations](README.md) · Builds on decisions [0004](../../decisions/0004-extension-history-entries.md), [0077](../../decisions/0077-context-input.md) and [0078](../../decisions/0078-request-budget.md)

**Goal:** paste a log and still see your prompt; drop in a screenshot and have the model see it.

Both features need one thing the composer lacks: a short placeholder that stands for larger content and behaves as a single unit. Build it for text first, then use it for images.

## Today

- `insert_text` puts the whole paste into the draft (`src/frontend/composer.rs:563`). A 500-line log fills the live area.
- A user entry is a plain string (`src/contracts.rs:408` `Entry::User`), and each adapter sends it as text (`src/providers/openai.rs:311`).
- The `read` tool rejects files that are not UTF-8, so the model has no route to an image at all.

## Behaviour

### Stage 1: large pastes

A paste of more than 10 lines or 1,000 characters becomes a placeholder:

```text
> why does this fail? [Pasted text #1 +312 lines]
```

- The model, session history and transcript receive the full text in its original position.
- The cursor steps over a placeholder. Backspace, Delete, a word deletion or a cut that touches it removes all of it. Undo and yank bring it back.
- Pasting the same text again straight after replaces the placeholder with the full text, for people who want to edit it.
- The external editor opens with the full text. Text that comes back is not collapsed again.
- The transcript shows the first lines and a count, with in-place expansion.
- Typing something that looks like a placeholder does nothing special. Only ranges the composer created count.

### Stage 2: images

| Action | Result |
| --- | --- |
| Paste or drag an image file path | `[Image #1 login.png 1280×720]` |
| Accept `@shot.png` from [file mentions](file-mentions.md) | Same |
| Ctrl+V with an image on the clipboard | `[Image #1 1280×720]` |
| Paste a path that is not a readable image | Plain text |

- PNG, JPEG, GIF and WebP are accepted, identified by content rather than file name.
- Images with a side over 2,000 pixels are scaled down. The placeholder shows the size that will be sent.
- Limits: 10 images per message, 20 MB for the source file. Errors name the file and the limit.
- An image-only message is allowed.
- **Model cannot take images:** attaching shows "`<model>` does not accept images", and nothing is attached. If the model changes later, sending is refused and the draft stays.
- **Model support unknown:** send it, and show the provider's error if it refuses.
- Resuming, forking and rewinding keep the images. If a file is missing from the store, the model gets `[image unavailable]` and the user sees a warning.
- Over SSH, a dragged local path does not exist on the remote machine, so it stays as text. Clipboard images need a local session.

## Upstream

- **Codex** collapses pastes over [1,000 characters](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer.rs#L523) into [numbered placeholders](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/bottom_pane/chat_composer.rs#L2035). It attaches [images from the clipboard and pasted paths](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/tui/src/clipboard_paste.rs#L383).
- **Pi** collapses over 10 lines or 1,000 characters into `[paste #1 +123 lines]` and treats the marker as one unit (`pi-tui/dist/components/editor.js:11`, `:1069`). It scales images to 2,000 × 2,000 (`docs/settings.md`).
- **Claude Code** [collapses pastes over 800 characters or 3 lines](https://code.claude.com/docs/en/terminal-config#paste-large-content), removes a placeholder whole, and restores it with Ctrl+Y. Images appear as [`[Image #N]`](https://code.claude.com/docs/en/interactive-mode#general-controls).

Use Pi's thresholds. Three lines is too eager for short snippets that people want to read before sending.

## Design

### Composer elements

```rust
// src/frontend/composer_elements.rs
pub enum ElementContent { Text(String), Image(PendingImage) }
pub struct Element { pub id: u32, pub range: Range<usize>, pub content: ElementContent } // scalar offsets
pub struct ExpandedDraft { pub text: String, pub images: Vec<PendingImage> }

impl Composer {
    pub fn insert_element(&mut self, label: String, content: ElementContent);
    pub fn expand(&self) -> ExpandedDraft;
}
```

- The draft remains an ordinary string that contains the label. Existing editors and widgets keep working.
- `splice` (`composer.rs`) is the only place text changes. It shifts later ranges and widens any edit that cuts into an element to cover all of it.
- Undo snapshots and kill-ring entries carry the elements they contain.
- `take_draft` becomes `take_expanded`. If submission is rejected, the core restores the unexpanded draft with its elements, not the expanded text.
- Custom Lua editors receive `elements = { { start, stop, kind, label } }` in their input table. Edits they return go through the same `splice`.

### Images in history

Store the image as an extension entry immediately before the user entry it belongs to:

```json
{ "owner": "mote.attachment", "kind": "image",
  "payload": { "sha256": "…", "media_type": "image/png", "width": 1280, "height": 720, "bytes": 184201, "name": "login.png" } }
```

- This leaves `Entry::User(String)` alone, along with every store and saved session. Extension entries are already valid history, are copied by forks and are ignored by fork boundaries.
- The bytes go to `<store root>/attachments/<sha256>`, written to a temporary file and renamed before the entry is accepted. Forks share the file.
- `Session::submit`, `steer` and `follow_up` take `UserInput { text, images: Vec<StoredImage> }`. The session accepts image entries and the user entry together, so nothing can land between them. Queued messages keep their images.
- Do not add `mote.attachment` to `is_host_control`. That list is for records the model must never see.

### Requests

- `resolve_items_with` (`src/prepare.rs`) turns an attachment entry followed by its user entry into one message: `Message::UserWithImages { text, images }`. Rust loads the bytes at this point.
- Context managers continue to choose history ranges. If a range would separate an image from its prompt, include both.
- Older adapters ignore extension entries (`src/providers/openai.rs:341`), so an adapter without image support sends text only. That must be an error, not silence: `ProviderDecoder::encode` returns `unsupported_input`.
- Wire formats: `input_image` parts for OpenAI Responses, `image_url` parts for OpenCode Go's chat format, and `genai` image content for Anthropic. Confirm each against current provider documentation when writing the fixtures.
- **Budget.** `TokenEstimator::entry` (`src/contracts.rs:1614`) counts an image as `max(85, width × height / 750)`. This is a rough allowance, corrected by the provider's own count. Check it against each provider's published rule.
- Support comes from an `image_input: Option<bool>` on the catalog's model data. `None` means unknown.

### Lua

- `mote.register_ui_*` user-message renderers receive `images = { { name, width, height } }`.
- History views show the attachment entry as ordinary data. Bytes are not exposed to Lua in this version.
- The collapse thresholds are options on the bundled composer default.

## Files

| File | Change |
| --- | --- |
| `src/frontend/composer_elements.rs` (new), `composer.rs` | Elements and atomic edits |
| `src/frontend/core.rs`, `input.rs` | Paste handling, submit, restore |
| `src/attachments.rs` (new) | Detect, scale, hash, store, load |
| `src/contracts.rs`, `src/session.rs`, `src/headless.rs`, `session_port.rs` | `UserInput` through every submission path |
| `src/prepare.rs`, `src/providers/**` | Pairing, budget, encoding |
| `Cargo.toml` | `image` with only the needed formats; `arboard` for the clipboard. Both need review for size and licence. |

## Work orders

| Order | Work | Needs |
| --- | --- | --- |
| A | Composer elements and collapsed text | Editing keys, prompt history |
| B | Attachment files, `UserInput`, session acceptance | A's types |
| C | Pairing, budget and one adapter at a time | B |
| D | Path paste, mentions, clipboard | A, B |
| E | Transcript rendering, resume, rewind | B |

**Order A ships alone.** It is useful without images and carries most of the composer risk.

## Tests

| Test | File | Asserts |
| --- | --- | --- |
| `large_paste_collapses_and_submits_full_text` | `composer_elements.rs` | Thresholds on both sides; text in place |
| `edits_touching_element_remove_it_whole` | `composer_elements.rs` | Every deleting edit, then undo and yank |
| `typed_placeholder_text_is_plain` | `composer_elements.rs` | No expansion |
| `rejected_submit_restores_elements` | `core.rs` | Collapsed draft returns intact |
| `random_edits_keep_ranges_valid` | `composer_elements.rs` | A seeded edit sequence never leaves a bad range |
| `image_type_comes_from_content` | `attachments.rs` | A text file named `.png` is refused |
| `oversized_image_is_scaled` | `attachments.rs` | Longest side and aspect ratio |
| `image_and_prompt_are_accepted_together` | `session.rs` | Adjacent positions, also for steering and follow-ups |
| `each_adapter_encodes_image_fixture` | `src/providers/**` | Exact request body through the fixture transport |
| `adapter_without_images_fails_before_sending` | `src/providers.rs` | Error, and the transport saw no request |
| `resume_and_fork_keep_images` | `tests/extensions_storage.rs` | Same bytes in the next scripted request |
| `missing_blob_warns_and_continues` | `tests/extensions_storage.rs` | Text stand-in, one warning |
| `old_sessions_open_unchanged` | `tests/sqlite_bundled.rs` | An existing fixture |

Fixtures are tiny generated images. Clipboard access sits behind a trait, so tests never touch the real clipboard.

## Acceptance

1. Paste a 500-line log. The live area stays small and the scripted request contains every line.
2. Drag in a screenshot, send it, exit, resume and ask a follow-up. The request still includes the image.
3. Record binary size and startup time before and after adding the image crates.

## Risks and open decisions

| Question | Recommendation |
| --- | --- |
| A custom store on another machine would hold entries without the bytes. | Accept it for now and show `[image unavailable]`. Offer store-owned blobs when a real remote store exists. |
| Is an extension entry the right place, or should user entries become structured? | Use the extension entry. It avoids changing every match on `Entry::User`. Revisit if audio or files follow. |
| Who deletes unused image files? | Nobody yet. Add cleanup together with session deletion. |
| Images already sent stay in every later request and cost tokens. | Managers can drop old ranges. Measure before adding special rules. |
| Should `read` return images to the model? | Later. Tool results are text only, and changing that is a separate contract. |
