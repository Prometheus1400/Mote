# Install and connect

[Using Mote](usage.md) goes from this page into a first task. This page
covers installation, the beta's limits, and connecting a model.

## Before you start

Mote is a terminal coding agent. It runs tools with your permissions, so start
in a directory you can recover with Git.

> Mote is in beta. Updates can change commands, configuration, the plugin API
> and saved-session formats without a migration, so old sessions may stop
> opening. Check the [release notes](../../CHANGELOG.md) before updating a
> working setup.

[Open issues](https://github.com/Prometheus1400/Mote/issues) lists known defects and gaps. Mote's
provider adapters are tested against recorded replies rather than live
services. Windows is untested. Mote is for macOS and Linux.

## Work somewhere safe

Use a clean checkout (commit or stash before starting a turn), and let Mote
edit and test there. It does not prompt before `edit`, `write` or `shell`
calls, and a stop cannot undo changes already made. Keep backups or a branch
around changes you care about. If you want approvals or restrictions, add a
tool check through a plugin; see [Extend with Lua](configuration.md#write-a-lua-extension)
and the [extension guide](writing-extensions.md#watch-the-session-or-stop-a-tool-call).

Mote never reruns a tool call to recover a crash. A call with no recorded
outcome is considered *unresolved*, and the model is told that it cannot know
whether the change happened.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/Prometheus1400/Mote/main/install.sh | sh
```

This puts the newest [release](https://github.com/Prometheus1400/Mote/releases)
in `~/.local/bin`, or in `MOTE_INSTALL_DIR`. The installer works on Apple silicon Macs and Linux with x86-64 or ARM64 and
glibc 2.35 or newer, such as Ubuntu 22.04 and Debian 12. Put the install
folder on your `PATH` if the installer tells you it is missing. `MOTE_INSTALL_DIR`
selects another folder. The installer never uses `sudo` or edits shell startup
files.

Plugins loaded from Git need `git`. Mote itself does not need a Rust toolchain
when installed from a release.

### Update and stale releases

Run `mote update` to install the newest release and update the plugins with it.
Plugins and Mote from different releases may be incompatible during the beta.
The [release notes](../../CHANGELOG.md) list what breaks. Plugin sources and
their commits are in [Plugin management](configuration.md#plugin-management).

When the terminal opens, Mote checks GitHub at most once a day for a newer
release and puts one line in the view if yours is older. The check says nothing
about you or your project, and nothing installs until you run `mote update`.
Headless runs and debug builds do not check. Set `MOTE_UPDATE_CHECK=off` to
stop the check.

### Install from source

For another platform or a commit not yet released, install with a C compiler and
Rust 1.95 or newer. A checkout is also the way to build and change Mote itself.

```sh
cargo install --locked --git https://github.com/Prometheus1400/Mote mote
```

With a source build, plugin entries without a pin follow releases. If your
Mote is newer than the last release, set `branch = "main"` on the repository
entry to follow Mote's unreleased plugins.

## Start in a project

Run Mote in the project directory you want it to work in:

```sh
cd my-project
mote
```

The project directory becomes the session directory: file mentions, shell
tools, and relative paths use it. `mote --dir PATH` records another directory
for a new session without changing where Mote starts.

Mote needs a connected model before it can answer. Type a prompt and press
Enter and the prompt stays where it is while `/login` opens, or run `/login`
first. You can also put the provider's key in your environment. The supported
connections are below.

| Provider | Sign in | Or set | First launch |
| --- | --- | --- | --- |
| ChatGPT plan | `/login chatgpt` | | `mote`, then `/models` |
| OpenCode Go | `/login opencode-go` | `OPENCODE_GO_API_KEY` | `mote`, then `/models` |
| OpenAI API | `/login api-key` | `OPENAI_API_KEY` | `mote`, then `/model api-key:MODEL_ID` |
| Anthropic API | `/login anthropic` | `ANTHROPIC_API_KEY` | `mote`, then `/model anthropic:MODEL_ID` |

Pick a model in `/models` to use it now and make it the default for new
sessions. `mote --connection NAME --model MODEL_ID` chooses the model for one
run, until you pick another in it. Mote never switches to another provider or to
paid API billing by itself. A configured endpoint can be added in
[Providers and models](providers.md#your-own-endpoint).

## Your first prompt

Try a small task before asking for a large change:

```text
Read README.md and fix the spelling mistakes.
```

Mote reads files and runs tools as it works. You do not approve the calls one
by one. While a turn runs, type a correction or wait for the result. Continue
with [Using Mote](usage.md) for the keys, the queue, and what the pieces of the
screen mean.

## Keep your files private

Keys and sign-in accounts are held by Mote outside Lua, history and error
messages. Do not put keys in `connections.json`; refer to an environment
variable with `key_env`, or to a command with `key_command`. Diagnostic logs record metadata rather than
prompt text or tool output. [Troubleshooting](usage.md#troubleshooting) shows
where the files are and how to report a problem.
