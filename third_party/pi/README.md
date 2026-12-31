# Pi-derived code

Source: [earendil-works/pi](https://github.com/earendil-works/pi), tag
`v1.10.0`, commit `23b38e60d3506a7fefc2b31db65e680f4d7a8350`. Licensed under
MIT (`LICENSE`).

## Adapted paths

- `packages/codemode/src/ranking.ts`: the ranking of `search()` in
  `src/tools/discovery.rs`. Rewritten in Rust. It keeps BM25 with its
  constants, the weights of names and namespaces, and the order by exact name,
  then matched words, then score. It splits words without Unicode
  segmentation, has a simpler singular form, does not follow `$ref` in a
  schema and gives no bonus for a whole name inside a longer query.
- `packages/codemode/src/discovery.ts`: the idea of namespace lines, search and
  lookup from a script. No code was copied.

## Display of a tool Mote knows nothing about

Commit `b1286258801cdb75e6e37b75948c72bc393a8514` (2026-12-31).

- `packages/coding-agent/src/core/tools/render-utils.ts`: the behavior of
  `formatToolCallWithArgs` in `src/call_arguments.rs`. Rewritten in Rust. It
  keeps `key=<JSON>` for every argument on one line and `key: value` per line
  when expanded. The line is cut to Mote's own limits and ends in `…`, and
  escape sequences are removed when drawn.
