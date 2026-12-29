#!/bin/bash
# Generate notes for the cut, omitting patches that shipped on the last branch.
set -eu -o pipefail
version=$1
shift
here=$(dirname "$0")
previous=$("$here/previous.sh")
if [ -n "$previous" ]; then
  commits=$(git log --right-only --cherry-mark --no-merges --format='%m %H' "$previous...HEAD")
  while read -r mark sha; do
    if [ "$mark" = = ]; then set -- "$@" --skip-commit "$sha"; fi
  done <<< "$commits"
  set -- "$@" "$previous..HEAD"
fi
git-cliff --config "$here/cliff.toml" --unreleased --tag "v$version" "$@"
