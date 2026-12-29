#!/bin/bash
# Fail when a pull request that the notes are made from is in the release and
# not in its notes, because it was merged after they were written:
# check_notes.sh VERSION. Needs git-cliff, and the whole history with its tags.
set -eu -o pipefail
version=$1
here=$(dirname "$0")
notes=$("$here/notes.sh" "$version")
made=$(git-cliff --config "$here/cliff.toml" --unreleased --tag "v$version")
missing=
for link in $(grep -o 'pull/[0-9]*)' <<< "$made" | sort -u); do
  grep -qF "/$link" <<< "$notes" || missing="$missing #$(tr -dc '0-9' <<< "$link")"
done
if [ -n "$missing" ]; then
  echo "CHANGELOG.md says nothing about these pull requests in v$version:$missing" >&2
  echo "Write the notes again: .github/release/prepare.sh $version" >&2
  exit 1
fi
