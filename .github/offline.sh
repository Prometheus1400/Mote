#!/bin/sh
# Run a shell script in the container of `.github/actions/offline-rust`, without
# a network: offline.sh 'script' [docker run option]...
set -eu
script=$1
shift
exec docker run --rm --network none --init \
  -v "$GITHUB_WORKSPACE:/work" \
  -w /work \
  -v mote-rustup:/usr/local/rustup \
  -v mote-cargo-registry:/usr/local/cargo/registry \
  -e CARGO_NET_OFFLINE=true \
  -e CARGO_INCREMENTAL=0 \
  -e GITHUB_SHA \
  "$@" \
  mote-rust-sqlite:bookworm \
  bash -eu -o pipefail -c "$script"
