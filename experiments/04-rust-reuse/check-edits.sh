#!/usr/bin/env bash
# Compare installed Pi's edit tool with the isolated Codex line matcher.
set -euo pipefail
pi_dir=${1:?Pass the directory containing Pi node_modules}
work=$(mktemp -d "${TMPDIR:-/tmp}/mote-edit.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
(
  cd "$work"
  revision=16dc7ef1e1e334790a685683969d64c4190d66e7
  curl --fail --silent --show-error --location --retry 2 \
    "https://raw.githubusercontent.com/openai/codex/$revision/codex-rs/apply-patch/src/seek_sequence.rs" -o seek_sequence.rs
  echo 'a6d0d35b628a4f1e6f8ba77c533046c27e585a8bdd94ee6cd21d2585b39e34e0  seek_sequence.rs' | shasum -a 256 -c -
  cat >compare.rs <<'RS'
mod seek_sequence;

#[test]
fn locate_lines() {
    for (file, target) in [
        ("A\nA\n", "A"), ("A\nB\n", "A\nB"), ("A  \nB\n", "A\nB"), ("“A”\n", "\"A\"")
    ] {
        let lines = |s: &str| s.lines().map(String::from).collect::<Vec<_>>();
        assert_eq!(seek_sequence::seek_sequence(&lines(file), &lines(target), 0, false),
                   Some(0), "file {file:?}, target {target:?}");
    }
}
RS
  rustc --edition 2024 --test compare.rs -o compare
  ./compare
)
cd "$pi_dir"
node --input-type=module - "$work" <<'JS'
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createEditTool } from "@earendil-works/pi-coding-agent";

const dir = process.argv[2];
const path = "sample.txt", file = join(dir, path);
const edit = createEditTool(dir);
for (const [initial, oldText, duplicate] of [
  ["A\nA\n", "A", true], ["A\nB\n", "A\nB"], ["A  \nB\n", "A\nB"], ["“A”\n", '"A"']
]) {
  writeFileSync(file, initial);
  const run = () => edit.execute("probe", {path, edits: [{oldText, newText: "X"}]});
  if (duplicate) await assert.rejects(run, /unique/);
  else await run();
  assert.equal(readFileSync(file, "utf8"), duplicate ? initial : "X\n");
}
console.log("4 Pi edit cases passed");
JS
