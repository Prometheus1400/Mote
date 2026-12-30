# Releasing

**Current · 2026-12-30** · [Workflow](../../.github/workflows/release.yml) · [Scripts](../../.github/release) · [Installer](../../install.sh)

Mote and the plugins in `plugins/` are released together: one version, one tag, one set of notes. [Plugins follow releases](../decisions/0116-plugins-follow-releases.md) says what the plugin manager makes of the tag.

## Cut a release

Only when Kaleb asks for one.

1. In a new worktree from `origin/main`, run `.github/release/prepare.sh 0.3.0`. It sets the version and uses [git-cliff](https://git-cliff.org) to write the notes from the [pull request titles and breaking-change footers](../../AGENTS.md#pull-requests) since the previous release. Review the generated notes.
2. Open a pull request called `chore: Release v0.3.0`. Its release jobs check the notes, build and install the archives, and build the versioned manual. Kaleb decides when to merge.
3. The merge cuts `release/0.3.0` at the exact squash commit. The same workflow validates that commit and leaves the archives, manual preview and candidate run ID in GitHub Actions.
4. Review the passing run. The successful candidate starts `Publish release` automatically. The publisher checks that the branch still points to the validated commit, attaches the archives and checksums to a draft, and publishes the tag and release together. Keep the release branch still while it publishes. To publish or resume a candidate by hand, run `gh workflow run publish-release.yml -f candidate=RUN_ID` from the repository, using the run on `main` that cut the branch or the run on the release branch for a replacement candidate.
5. Check the published installer and watch the Site run. The release is complete when both `/Mote/v0.3.0/` and the [manual homepage](https://prometheus1400.github.io/Mote/) show the published version. If fixes changed the notes on the release branch, copy that version's section of `CHANGELOG.md` back to `main` in a PR. Then delete the release branch.

While the first number is 0, raise the second for a release that breaks something or adds a lot, and the third for the rest. Use versions such as `0.3.0`. Plugin pins such as `v0.*` skip pre-release tags.

## What validation checks

On a pull request, a version bump or a change to the installer, release machinery or shared book action exercises the release build. An unrelated `Cargo.toml` edit runs only the release planner. On `main`, only a change to `Cargo.toml` starts the planner, and only a version change cuts a branch. [Release replacement](../../.github/workflows/release-branch.yml) calls the same validation on **every** push to a release branch, so a correction to the notes alone gets a fresh candidate.

- **Release notes** cover the pull requests in the cut. Git-cliff starts from the previous stable tag and skips equivalent patches that already shipped through that branch.
- **Tests** run offline on Linux and Apple silicon. The licence job checks the crates and C code against [the licence list](../../.github/release/about.toml).
- **Archives** are built for Linux x86-64, Linux ARM64 and Apple silicon. Each archive is installed and exercised before it can be published.
- **The manual** is built from the candidate and checked for broken internal links and Lua examples. The build generates the Lua API reference and shows the candidate version in the title and install command. During validation the preview is an Actions artifact. After publication, Pages builds the stable manual from the tag and updates the homepage. Pushes to `main` that change the site's inputs update the development manual. [How the manual is built](testing.md#the-manual)

## When validation or publication fails

- **No macOS runner takes the job.** GitHub cancels it after 15 minutes, and [Retry release candidate](../../.github/workflows/retry-release.yml) reruns the failed jobs, up to three times. It does this only when the missing runner is all that went wrong. When a cut or release-branch run then passes, it starts `Publish release`, which rebuilds the site. Don't rerun by hand while it is running. A retry action inside the job would not help, because the job never starts. Larger or self-hosted runners were not chosen, because they add cost or upkeep.
- **Another runner is unavailable, a job flakes, or the retries run out.** Rerun the failed jobs. The candidate stays on the same commit.
- **The cut needs a fix.** Fix it on `main` through a PR, then cherry-pick its squash commit with `git cherry-pick -x SHA` onto the release branch. Run `.github/release/prepare.sh 0.3.0` again on the branch after committing the fix, and commit any change to the notes. Push the branch. Its new tip starts a new validation run, including when the cut needs a docs-only correction, and that run publishes when it passes.
- **An upload fails.** Dispatch publication again with the same candidate run ID to resume the draft. A draft for a different commit needs review before publishing a replacement. If Pages fails after the release goes live, rerun the Site workflow from `main` to build the manual from the tag.

## The installer

`install.sh` takes the archive for the system from the newest release, compares its checksum, runs it once and renames it into `~/.local/bin`. It never uses `sudo` or edits a shell's files. The checksum comes from the same release, so it finds a damaged download, not a forged one. `MOTE_VERSION` installs another version, and `MOTE_INSTALL_DIR` another folder.

The Linux archives need x86-64 or ARM (aarch64) and glibc 2.35 or newer, as in Ubuntu 22.04 and Debian 12. There are none for Alpine, Intel Macs or Windows. An archive has the program, licences and README only: `package.sh` points the README's links to `docs/`, `plugins/`, `AGENTS.md` and `CHANGELOG.md` at the release tag on GitHub.

## Updates

When the terminal opens, Mote [asks GitHub for the newest release](../../src/update.rs), at most once a day, and one line says when there is a newer one. It asks in the background. Without an answer it says nothing, writes the reason to the log and asks again at the next start. The time of the last answer is the age of `update-check` in the cache folder. Headless mode and debug builds never ask, and `MOTE_UPDATE_CHECK=off` stops the check. [Decision 0117](../decisions/0117-daily-release-check.md) has the reasons.

`mote update` runs the `install.sh` that was built into the program, for the folder the program is in. Then the new program runs `mote plugins update`, because it knows which plugins fit it. `package.sh` marks the programs it builds. Without that mark, Mote was built from source, and `mote update` prints the command for that instead of replacing it.
