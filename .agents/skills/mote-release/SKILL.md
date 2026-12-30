---
name: mote-release
description: Prepare a Mote release PR, track or repair release validation, or publish a candidate.
---

# Release Mote

Read [Releasing](../../../docs/design/releasing.md) and the release rules in [AGENTS.md](../../../AGENTS.md#releases). Use the runbook for version selection, release fixes, and recovery.

1. When Kaleb asks for a release, check the latest stable tag and the changes since it. Fetch `origin` and create a worktree from `origin/main`. Run `.github/release/prepare.sh VERSION` with the unprefixed version. Review the generated changelog against the PR titles and breaking-change footers, then open `chore: Release vVERSION` and watch its checks. Leave the squash merge to Kaleb unless he explicitly directs you to merge.
2. After the merge, find the [Release candidate](../../../.github/workflows/release.yml) run for the squash commit or the [Release replacement](../../../.github/workflows/release-branch.yml) run for the new tip of `release/VERSION`. Use `gh run view RUN_ID --json url,headBranch,headSha,status,conclusion` to confirm the run succeeded and its SHA matches the current release-branch tip. Confirm the run produced the `release-candidate` artifact and that its `source` file records the expected version and SHA. Review the validated archives and manual preview. A passing candidate starts [Publish release](../../../.github/workflows/publish-release.yml) automatically. If it does not start or an upload fails, dispatch it by hand with `gh workflow run publish-release.yml -f candidate=RUN_ID`. Keep the release branch still and follow the publish and Site runs through completion.
3. Verify the published tag and archives, smoke-test the installer at the published version in a temporary install directory, and check the versioned manual and homepage. Report the version, SHA, and run links.
4. If the release branch changed the notes, open the changelog follow-up PR described in the runbook. Delete the release branch only after the release is complete and the notes are back on main if needed.

For validation or publication failures, follow the runbook's recovery steps. When no macOS runner takes the job, [Retry release candidate](../../../.github/workflows/retry-release.yml) reruns it: watch that workflow instead of rerunning by hand. A retry of failed validation jobs keeps the same candidate commit. A release fix goes through main first and produces a new candidate.
