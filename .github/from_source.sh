#!/bin/bash
# Check what Mote tells people who build it themselves: every `cargo install`
# names the package, the docs name the oldest Rust that Cargo.toml does, and
# that Rust can install the commit that is checked out. Needs rustup.
set -eu -o pipefail
cd "$(git rev-parse --show-toplevel)"
rust=$(sed -n 's/^rust-version = "\(.*\)"$/\1/p' Cargo.toml)
[ -n "$rust" ]

# The repository has other packages, so Cargo has to be told which one.
if git grep -n 'cargo install .*Prometheus1400/Mote' -- ':!.github' |
  grep -vE 'Prometheus1400/Mote( --tag [^ ]+)? mote([^a-z-]|$)'; then
  echo "these commands do not end with the package, mote" >&2
  exit 1
fi
for file in README.md docs/book/start.md install.sh; do
  grep -qF "$rust or newer" "$file" || { echo "$file does not say Rust $rust or newer" >&2; exit 1; }
done

if [ "${1:-}" = --check-only ]; then exit 0; fi

rustup toolchain install "$rust" --profile minimal --no-self-update
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
cargo "+$rust" install --locked --git "file://$PWD" --rev "$(git rev-parse HEAD)" --root "$root" mote
"$root/bin/mote" --version
