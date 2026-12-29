#!/bin/bash
# Raise the version and write the notes of a release from the commits since the
# last one: prepare.sh VERSION. Needs git-cliff. Read the notes before you
# commit them. Run again for a version that is not out yet, it writes its notes
# anew.
set -eu -o pipefail
version=${1:?"usage: prepare.sh VERSION, such as 0.2.0"}
cd "$(git rev-parse --show-toplevel)"
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "'$version' is not a version such as 0.2.0" >&2; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "commit your changes first" >&2; exit 1; }
git fetch --quiet --tags origin
if git rev-parse --quiet --verify "refs/tags/v$version" > /dev/null; then
  echo "v$version is already released" >&2
  exit 1
fi
command -v git-cliff > /dev/null || { echo "git-cliff is missing: brew install git-cliff" >&2; exit 1; }
sed -i.bak "s/^version = \".*\"/version = \"$version\"/" Cargo.toml
rm Cargo.toml.bak
cargo update --quiet --workspace --offline
touch CHANGELOG.md
# Without what an earlier run wrote for this version.
awk -v heading="## v$version" '/^## / { old = ($1 " " $2 == heading) } !old' CHANGELOG.md > CHANGELOG.md.new
mv CHANGELOG.md.new CHANGELOG.md
git-cliff --config .github/release/cliff.toml --unreleased --tag "v$version" --prepend CHANGELOG.md
.github/release/notes.sh "$version"
