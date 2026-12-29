#!/bin/bash
# The newest stable tag, including releases with fixes cut off main.
set -eu -o pipefail
git tag --list --sort=-version:refname | awk -v exclude="${1:-}" '$0 != exclude && /^v[0-9]+\.[0-9]+\.[0-9]+$/ && !found++ {print}'
