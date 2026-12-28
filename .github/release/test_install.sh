#!/bin/bash
# Install from the archive in dist/, then update that program to a made-up release:
# test_install.sh VERSION
set -eu -o pipefail
version=$1
folder=$(mktemp -d)
server=
trap '[ -z "$server" ] || kill "$server"; rm -rf "$folder"' EXIT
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

echo "--- mote update"
target=$(basename dist/mote-v"$version"-*.tar.gz .tar.gz)
target=${target#mote-v"$version"-}
new=mote-v999.0.0-$target
mkdir -p "$folder/$new" "$folder/releases/download/v999.0.0" "$folder/home/.config/mote"
echo 'return {}' > "$folder/home/.config/mote/init.lua"
cat > "$folder/$new/mote" <<'END'
#!/bin/sh
if [ "$1" = --version ]; then echo "mote 999.0.0"; else echo "$*" > "$HOME/ran"; fi
END
chmod +x "$folder/$new/mote"
(
  cd "$folder/releases/download/v999.0.0"
  tar -czf "$new.tar.gz" -C "$folder" "$new"
  shasum -a 256 "$new.tar.gz" > "$new.tar.gz.sha256"
)
# Answers as GitHub does: /latest leads to the newest tag.
python3 - "$folder" > "$folder/port" 2>/dev/null <<'END' &
import functools, http.server, sys

class Releases(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/releases/latest":
            return super().do_GET()
        self.send_response(302)
        self.send_header("Location", "/releases/tag/v999.0.0")
        self.send_header("Content-Length", "0")
        self.end_headers()

handler = functools.partial(Releases, directory=sys.argv[1])
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
print(server.server_port, flush=True)
server.serve_forever()
END
server=$!
disown
for _ in $(seq 100); do [ -s "$folder/port" ] && break; sleep 0.1; done
env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME HOME="$folder/home" \
  MOTE_RELEASES="http://127.0.0.1:$(cat "$folder/port")/releases" "$folder/a bin/mote" update
[ "$("$folder/a bin/mote" --version)" = "mote 999.0.0" ]
[ "$(cat "$folder/home/ran")" = "plugins update" ]

echo "--- a damaged download leaves the program alone"
echo mine > "$folder/a bin/mote"
for archive in "$folder"/releases/download/v"$version"/*.tar.gz; do echo damage >> "$archive"; done
if install; then echo "a damaged archive was installed" >&2; exit 1; fi
[ "$(cat "$folder/a bin/mote")" = mine ]
[ "$(find "$folder/a bin" -type f | wc -l)" -eq 1 ]
echo "install.sh and mote update work"
