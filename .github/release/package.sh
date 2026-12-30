#!/bin/bash
# Build Mote and put it into dist/ as an archive with its checksum:
# package.sh VERSION TARGET LICENCES
set -eu -o pipefail
version=$1 target=$2 licences=$3
# So that `mote update` knows it may replace this program.
# Panic messages name source files: not in the home folder of whoever builds it.
MOTE_READY_MADE=1 RUSTFLAGS="--remap-path-prefix=$HOME=~" cargo build --release --locked
# GitHub's machines have no personal folder, and on Linux a few paths remain.
if [ -z "${GITHUB_ACTIONS:-}" ] && grep -qaF "$HOME/" target/release/mote; then
  echo "the program names files in $HOME" >&2
  exit 1
fi
program=target/release/mote
shown=$("$program" --version)
case $shown in
  "mote $version" | "mote $version ("*) ;;
  *) echo "built '$shown', not version $version" >&2; exit 1 ;;
esac
name=mote-v$version-$target
rm -rf "dist/$name"
mkdir -p "dist/$name"
cp -R "$program" LICENSE NOTICE third_party "dist/$name/"
# The archive has no docs/, plugins/ or assets/, so the README links to this tag on GitHub.
sed -E -e "s#]\((docs/|plugins/|AGENTS\.md|CHANGELOG\.md)#](https://github.com/Prometheus1400/Mote/blob/v$version/\1#g" \
  -e "s#(src|srcset)=\"assets/#\1=\"https://raw.githubusercontent.com/Prometheus1400/Mote/v$version/assets/#g" \
  README.md > "dist/$name/README.md"
cp "$licences" "dist/$name/THIRD_PARTY_LICENSES.txt"
cd dist
# Without the extra files that a Mac would add for its own attributes.
COPYFILE_DISABLE=1 tar -czf "$name.tar.gz" "$name"
rm -rf "$name"
shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256"
cat "$name.tar.gz.sha256"
