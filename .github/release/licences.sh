#!/bin/bash
# Print the licences of everything that is compiled into Mote and not in
# third_party/: licences.sh. Needs `cargo about`, and the crates downloaded.
set -eu -o pipefail
here=$(dirname "$0")
cargo about generate --locked --offline --fail -c "$here/about.toml" "$here/about.hbs"

# Two crates contain the source of an interpreter under a notice of its own.
folder() {
  cargo metadata --locked --offline --format-version 1 | python3 -c '
import json, pathlib, sys
print(*[pathlib.Path(p["manifest_path"]).parent for p in json.load(sys.stdin)["packages"] if p["name"] == sys.argv[1]])
' "$1"
}
section() { printf '\n%s\n%s\n\n' "--------------------------------------------------------------------------------" "$1"; }
section "Lua 5.4, in lua-src"
lua=$(sed -n '/^\* Copyright (C)/,/^\*\*\*/p' "$(folder lua-src)"/lua-5.4*/lua.h | grep -v '^\*\*\*' | sed 's/^\* \{0,1\}//')
grep -q 'PUC-Rio' <<< "$lua"
echo "$lua"
section "QuickJS, in rquickjs-sys"
cat "$(folder rquickjs-sys)/quickjs/LICENSE"
