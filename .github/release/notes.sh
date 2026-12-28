#!/bin/bash
# Print what CHANGELOG.md says about a version: notes.sh VERSION
set -eu -o pipefail
notes=$(awk -v heading="## v$1" '/^## / { on = ($1 " " $2 == heading); next } on' CHANGELOG.md)
if ! grep -q '[^[:space:]]' <<< "$notes"; then
  echo "CHANGELOG.md says nothing about v$1" >&2
  exit 1
fi
sed '/./,$!d' <<< "$notes"
