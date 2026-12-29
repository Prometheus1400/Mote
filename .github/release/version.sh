#!/bin/bash
# Read the package version from the checkout or from a commit.
set -eu -o pipefail
if [ "$#" -eq 0 ]; then
  manifest=$(cat Cargo.toml)
else
  manifest=$(git show "$1:Cargo.toml")
fi
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' <<< "$manifest")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
printf '%s\n' "$version"
