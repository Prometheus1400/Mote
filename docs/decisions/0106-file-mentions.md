# 0106. Mention files by path, found by an index of Mote's own

Status: Proposed
Date: 2026-12-27
Decision maker(s): proposed by an agent; awaiting Kaleb

## Context

The composer's menu offered only slash commands, and Lua could read a named file but not find one. Typing `@` should find a file without delaying typing, even in a large repository. The open choices were where the search lives, what a mention becomes in the message, and what does the matching.

## Decision

**Rust walks and ranks; a plugin decides what `@` means.** [`mote.fs.search`](../design/frontend.md#file-mentions) is public, and `mote.mentions` is an ordinary default plugin over it. A walk in Lua would hold up the shared VM, and an external program such as `fd` would have to be installed.

**A mention stays in the message as `@path`.** Mote attaches no contents: that spends context without asking, and the copy goes stale. One line of prompt guidance tells the model to read the path without the `@`.

**The walk uses the `ignore` crate** (Unlicense or MIT), ripgrep's handling of `.gitignore`. **Matching is about 150 lines of Mote's own**, so no MPL-2.0 dependency is needed.

**Symbolic links are listed and never walked into.** The search then cannot leave the directory or loop, and nothing is indexed twice.

## Alternatives

- **Insert the bare path**, as Codex does. The model needs no explanation, but the message no longer shows what was mentioned.
- **Attach the file's contents**, as Claude Code does. A plugin can still do this with a prompt filter.
- **`nucleo-matcher`** (MPL-2.0), as Codex uses. On [20 queries](../../experiments/08-file-mentions/README.md#which-matcher) over this repository it put the intended file first 18 times and Mote's matcher 17, with Mote's rules adjusted on those same queries. It also folds accents, which Mote does not: `e` does not find `é`. Swapping it in changes one module.
- **Follow links inside the directory.** Their contents are already indexed under the real path.

## Consequences

- `ignore` adds five crates to the lock file: `ignore`, `globset` and three from `crossbeam`.
- A linked directory cannot be browsed through the link.
- The public API gains `mote.fs.search`, an autocomplete `trigger`, and a suggestion's `cursor` and `keep_open`. Escape now dismisses any suggestion menu for the whole word.
- Checked by [measurements](../../experiments/08-file-mentions/README.md) and `tests/file_mentions.rs`.
