#!/bin/sh
# Run a shell script on macOS with no network beyond this machine, as
# `offline.sh` does in a container on Linux: offline_macos.sh 'script'
#
# A sandbox refuses setuid programs. `ps` is one, and tests use it to see
# whether a process is gone, so it alone runs outside.
set -eu
export CARGO_NET_OFFLINE=true CARGO_INCREMENTAL=0
exec sandbox-exec -p '
  (version 1)
  (allow default)
  (deny network-outbound (remote ip))
  (allow network-outbound (remote ip "localhost:*"))
  (allow process-exec (with no-sandbox) (literal "/bin/ps"))
' bash -eu -o pipefail -c "$1"
