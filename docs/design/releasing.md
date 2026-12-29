# Releasing

**Current · 2026-12-28** · [Workflow](../../.github/workflows/release.yml) · [Scripts](../../.github/release) · [Installer](../../install.sh)

Mote and the plugins in `plugins/` are released together: one version, one tag, one set of notes. [Plugins follow releases](../decisions/0116-plugins-follow-releases.md) says what the plugin manager makes of the tag.

**Merging a version into `main` releases it.** The workflow looks at the version in `Cargo.toml` after each merge, and releases it if it has no tag. `0.0.0` is never released.

## Make a release

Only when Kaleb asks for one.

1. In a new worktree from `origin/main`, run `.github/release/prepare.sh 0.2.0`. It raises the version and adds the notes to `CHANGELOG.md`, made with [git-cliff](https://git-cliff.org) from the [titles of the pull requests](../../AGENTS.md#pull-requests) since the last release and their `BREAKING CHANGE:` footers.
2. Read the notes, and leave them as they are. To change what they say from the next release on, change what goes into them: the titles and the footers.
3. Open a pull request called `chore: Release v0.2.0`. It builds the archives and installs from them, but publishes nothing.
4. **Kaleb decides when to merge it.**
5. Watch the run on `main`, then run the installer.

Use versions such as `0.2.0`. A plugin pin such as `v0.*` skips pre-releases such as `0.2.0-beta.1`. While the first number is 0, raise the second for a release that breaks something or adds a lot, and the third for the rest.

## What the workflow does

| Job | What | When it fails |
| --- | --- | --- |
| `plan` | Finds the version and its notes | No release. A version without notes, or whose notes [miss a pull request](#when-the-notes-miss-a-pull-request), fails here |
| `test` | The offline tests on Linux | No release |
| `licences` | The licence texts of the crates and the C code in them. Fails for a licence that is not in [`about.toml`](../../.github/release/about.toml) | No release |
| `linux` | Builds for x86-64 and ARM on Ubuntu 22.04, then installs from the archive | No release |
| `publish` | Makes the tag and the release, with archives and checksums | Run it again |
| `macos` | Tests, builds for Apple silicon and adds that archive to the release | The release stays as it is. [Run it again](#when-there-is-no-mac) |

After the release, the [site](testing.md#the-manual) is built again by itself. The new release gets its own copy of the manual, and the addresses without a version lead to it.

If a run fails before `publish`, fix the cause in a pull request. Merging that tries the same version again.

### When the notes miss a pull request

The tag takes in everything on `main`, and the next notes start after it. So a pull request that is merged after the notes were written would be in no notes. The [check](../../.github/release/check_notes.sh) fails for one that they are made from: a `feat`, a `fix`, a `perf` or one that breaks something. Run `prepare.sh` for the same version again, which writes its notes anew, and open a pull request with the result. That includes a `fix` that repairs a failed release.

### When there is no Mac

A release never waits for macOS, because GitHub does not always have a Mac to run it on. It cancels the job after about 15 minutes. Until the archive is there, the installer tells people on a Mac to build from source.

**Run the job again**, a few times over the day if needed: `gh run rerun RUN_ID --failed`. That is the normal way, so that every archive comes from the workflow.

**Only if that keeps failing, and Kaleb agrees for that release**, build the archive on a Mac. Use a clean checkout of the tag and the current stable Rust, as the workflow does:

```sh
.github/offline_macos.sh 'cargo test --locked'
.github/release/licences.sh > target/licences.txt     # needs cargo-about
.github/release/package.sh 0.2.0 aarch64-apple-darwin target/licences.txt
.github/release/test_install.sh 0.2.0
gh release upload v0.2.0 dist/mote-v0.2.0-aarch64-apple-darwin.*
```

## The installer

`install.sh` takes the archive for the system from the newest release, compares its checksum, runs it once and renames it into `~/.local/bin`. It never uses `sudo` or edits a shell's files. The checksum comes from the same release, so it finds a damaged download, not a forged one. `MOTE_VERSION` installs another version, and `MOTE_INSTALL_DIR` another folder.

The Linux archives need x86-64 or ARM (aarch64) and glibc 2.35 or newer, as in Ubuntu 22.04 and Debian 12. There are none for Alpine, Intel Macs or Windows. An archive has the program, licences and README only: `package.sh` points the README's links to `docs/`, `plugins/`, `AGENTS.md` and `CHANGELOG.md` at the release tag on GitHub.

## Updates

When the terminal opens, Mote [asks GitHub for the newest release](../../src/update.rs), at most once a day, and one line says when there is a newer one. It asks in the background. Without an answer it says nothing, writes the reason to the log and asks again at the next start. The time of the last answer is the age of `update-check` in the cache folder. Headless mode and debug builds never ask, and `MOTE_UPDATE_CHECK=off` stops the check. [Decision 0117](../decisions/0117-daily-release-check.md) has the reasons.

`mote update` runs the `install.sh` that was built into the program, for the folder the program is in. Then the new program runs `mote plugins update`, because it knows which plugins fit it. `package.sh` marks the programs it builds. Without that mark, Mote was built from source, and `mote update` prints the command for that instead of replacing it.
