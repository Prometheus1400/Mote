#!/bin/bash
# Put a built Mote into dist/ as an archive with its checksum:
# package.sh VERSION TARGET LICENCES
set -eu -o pipefail
version=$1 target=$2 licences=$3
program=target/release/mote
shown=$("$program" --version)
case $shown in
  "mote $version" | "mote $version ("*) ;;
  *) echo "built '$shown', not version $version" >&2; exit 1 ;;
esac
name=mote-v$version-$target
rm -rf "dist/$name"
mkdir -p "dist/$name"
cp -R "$program" README.md LICENSE NOTICE third_party "dist/$name/"
cp "$licences" "dist/$name/THIRD_PARTY_LICENSES.txt"
cd dist
# Without the extra files that a Mac would add for its own attributes.
COPYFILE_DISABLE=1 tar -czf "$name.tar.gz" "$name"
rm -rf "$name"
shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256"
cat "$name.tar.gz.sha256"
