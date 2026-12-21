#!/usr/bin/env bash
# Run in a temporary workspace. Mote itself has no Cargo manifest.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/mote-reuse.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
revision=16dc7ef1e1e334790a685683969d64c4190d66e7
base="https://raw.githubusercontent.com/openai/codex/$revision/codex-rs/utils"
export CARGO_PROFILE_DEV_DEBUG=0

mkdir -p "$work/utilities" "$work/stack/src"
cd "$work/utilities"
cp "$here/utilities.toml" Cargo.toml
while read -r checksum path; do
    mkdir -p "$(dirname "$path")"
    curl --fail --silent --show-error --location --retry 2 "$base/$path" -o "$path"
done < "$here/codex.sha256"
shasum -a 256 -c "$here/codex.sha256"
cargo test --workspace --lib

cd "$work/stack"
cp "$here/stack.toml" Cargo.toml
cp "$here/interpreters.rs" src/lib.rs
cargo check -j 4
cargo test --locked --lib -j 4
