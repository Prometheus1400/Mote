#!/bin/bash
# Install from the archive in dist/ and see what install.sh makes of it:
# test_install.sh VERSION
set -eu -o pipefail
version=$1
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
mkdir -p "$folder/releases/download/v$version"
cp dist/mote-v"$version"-* "$folder/releases/download/v$version/"
install() {
  env MOTE_RELEASES="file://$folder/releases" MOTE_VERSION="$version" \
    MOTE_INSTALL_DIR="$folder/a bin" "$@" sh ./install.sh
}

install | tee "$folder/said"
"$folder/a bin/mote" --version | grep -qF "mote $version"
grep -q 'Add it to your PATH' "$folder/said"

echo "--- again, over an older file"
echo old > "$folder/a bin/mote"
install PATH="$folder/a bin:$PATH" | tee "$folder/said"
"$folder/a bin/mote" --version | grep -qF "mote $version"
if grep -q PATH "$folder/said"; then echo "it is on the PATH already" >&2; exit 1; fi

echo "--- a damaged download leaves the program alone"
echo mine > "$folder/a bin/mote"
for archive in "$folder"/releases/download/*/*.tar.gz; do echo damage >> "$archive"; done
if install; then echo "a damaged archive was installed" >&2; exit 1; fi
[ "$(cat "$folder/a bin/mote")" = mine ]
[ "$(find "$folder/a bin" -type f | wc -l)" -eq 1 ]
echo "install.sh works"
