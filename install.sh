#!/bin/sh
# Install Mote, or update it, from its newest release:
#
#     curl -fsSL https://raw.githubusercontent.com/Prometheus1400/Mote/main/install.sh | sh
#
# MOTE_INSTALL_DIR  where the program goes (default: ~/.local/bin)
# MOTE_VERSION      a version such as 0.1.0 (default: the newest)
set -eu

# For the tests, which install from a folder.
releases=${MOTE_RELEASES:-https://github.com/Prometheus1400/Mote/releases}

fail() {
  echo "mote: $1" >&2
  exit 1
}

from_source() {
  fail "$1
Build it from source instead. This needs Rust 1.95 or newer (https://rustup.rs) and a C compiler:
  cargo install --locked --git https://github.com/Prometheus1400/Mote mote"
}

platform() {
  case "$(uname -s) $(uname -m)" in
    "Darwin arm64") echo aarch64-apple-darwin ;;
    # A shell under Rosetta says x86_64 on Apple silicon.
    "Darwin x86_64")
      [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ] || return 1
      echo aarch64-apple-darwin ;;
    "Linux x86_64") echo x86_64-unknown-linux-gnu ;;
    "Linux aarch64" | "Linux arm64") echo aarch64-unknown-linux-gnu ;;
    *) return 1 ;;
  esac
}

# In a function, so that half a download does nothing.
main() {
  command -v curl >/dev/null || fail "curl is missing"
  command -v tar >/dev/null || fail "tar is missing"
  target=$(platform) || from_source "there is no ready-made Mote for $(uname -s) $(uname -m)."

  version=${MOTE_VERSION:-}
  version=${version#v}
  if [ -z "$version" ]; then
    # GitHub sends this address on to the one of the newest release.
    newest=$(curl -fsSL -o /dev/null -w '%{url_effective}' "$releases/latest") ||
      fail "cannot reach $releases"
    case $newest in
      */tag/v*) version=${newest##*/tag/v} ;;
      *) from_source "Mote has no release yet." ;;
    esac
  fi

  folder=$(mktemp -d)
  trap 'rm -rf "$folder"' EXIT
  trap 'exit 1' HUP INT TERM
  name=mote-v$version-$target
  echo "Downloading Mote $version for $target"
  for file in "$name.tar.gz" "$name.tar.gz.sha256"; do
    curl -fsSL -o "$folder/$file" "$releases/download/v$version/$file" ||
      from_source "cannot download $file. Release $version may not have it."
  done
  (
    cd "$folder"
    if command -v sha256sum >/dev/null; then
      sha256sum -c "$name.tar.gz.sha256" >/dev/null 2>&1
    else
      shasum -a 256 -c "$name.tar.gz.sha256" >/dev/null 2>&1
    fi
  ) || fail "the download is damaged: its checksum is wrong. Nothing was installed."
  tar -xzf "$folder/$name.tar.gz" -C "$folder"
  shown=$("$folder/$name/mote" --version) ||
    from_source "the ready-made Mote does not run on this system."

  bin=${MOTE_INSTALL_DIR:-$HOME/.local/bin}
  mkdir -p "$bin"
  # Renamed into place, so a Mote that is running keeps its own file.
  cp "$folder/$name/mote" "$bin/.mote-new.$$"
  mv -f "$bin/.mote-new.$$" "$bin/mote"
  echo "Installed $shown in $bin"

  found=$(command -v mote || true)
  if [ -z "$found" ]; then
    echo "Add it to your PATH, for example in ~/.profile or ~/.zshrc:"
    echo "  export PATH=\"$bin:\$PATH\""
  elif [ "$found" != "$bin/mote" ]; then
    echo "Your shell finds another Mote first: $found"
  fi
}

main
