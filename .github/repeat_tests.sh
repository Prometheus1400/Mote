#!/bin/bash
# Run some tests many times, to find the ones that depend on timing:
# repeat_tests.sh TIMES SUITE FILTER...
set -eu -o pipefail
times=$1 suite=$2
shift 2
log=$(mktemp)
for ((run = 1; run <= times; run++)); do
  if ! cargo test --locked --test "$suite" -- "$@" > "$log" 2>&1; then
    echo "run $run of $times failed:"
    cat "$log"
    exit 1
  fi
  # Filters that match nothing are a success for Cargo.
  if ! grep -qE '^test result: ok\. [1-9]' "$log"; then
    echo "no test of $suite matches: $*"
    exit 1
  fi
done
echo "$times times $suite $*: $(grep '^test result' "$log")"
