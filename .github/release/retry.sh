#!/bin/bash
# Rerun a release candidate whose macOS job got no runner, and publish it if it
# then passes.
set -eu -o pipefail
run=$1
repo="repos/$GITHUB_REPOSITORY"
# The first attempt and three retries.
limit=4

read_run() {
  gh api "$repo/actions/runs/$run" --jq "$1"
}

# Wait until attempt $1, or a later one, is over.
wait_for() {
  while true; do
    state=$(read_run '"\(.run_attempt) \(.status)"')
    if [ "${state#* }" = completed ] && [ "${state% *}" -ge "$1" ]; then return; fi
    sleep 60
  done
}

next=1
while true; do
  wait_for "$next"
  IFS=$'\t' read -r attempt conclusion event branch \
    <<< "$(read_run '[.run_attempt, .conclusion, .event, .head_branch] | @tsv')"
  [ "$conclusion" != success ] || break

  failed=$(gh api --paginate "$repo/actions/runs/$run/jobs?filter=latest&per_page=100" \
    --jq '.jobs[] | select(.conclusion != "success" and .conclusion != "skipped") | "\(.id) \(.name) \(.conclusion)"')
  job=${failed%% *}
  messages=
  # Reusable workflow jobs include the caller's job name.
  if [ "$failed" = "$job macos cancelled" ] || [ "$failed" = "$job validate / macos cancelled" ]; then
    messages=$(gh api "$repo/check-runs/$job/annotations" --jq '.[].message')
  fi
  if [[ "$messages" != *'was not acquired by Runner'* ]]; then
    echo "Attempt $attempt failed for more than a missing macOS runner. Not retrying."
    exit 0
  fi
  if [ "$attempt" -ge "$limit" ]; then
    echo "::error::No macOS runner after $attempt attempts. Rerun the failed jobs by hand."
    exit 1
  fi
  # A pull request's runs share a concurrency group, so rerunning an old one
  # would cancel the newest.
  if [ "$event" = pull_request ]; then
    newest=$(gh api --method GET "$repo/actions/workflows/release.yml/runs" \
      -f event=pull_request -f branch="$branch" -f per_page=1 --jq '.workflow_runs[0].id')
    if [ "$newest" != "$run" ]; then
      echo "Run $newest has replaced this one. Not retrying."
      exit 0
    fi
  fi

  echo "Attempt $attempt got no macOS runner. Rerunning the failed jobs."
  gh api --method POST "$repo/actions/runs/$run/rerun-failed-jobs"
  next=$((attempt + 1))
done

# A rerun made with a workflow's token may not start Publish release by itself.
# Starting it twice is safe: publish.sh leaves a published version alone.
if [ "$next" -gt 1 ] && [ "$event" = push ]; then
  gh workflow run publish-release.yml --ref main -f candidate="$run"
fi
