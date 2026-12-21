# Who discovers project instructions and skills?

**[Discovery ownership accepted](../decisions/0061-project-guidance.md) · [Bundled defaults accepted](../decisions/0062-guidance-defaults.md) · 2026-12-20** · [Pi and Codex walkthrough](references/project-guidance.md)

You start Mote in `shop/api` and ask it to fix a failing checkout test. The repo’s `AGENTS.md` says to use `pnpm`. The API directory has its own `AGENTS.md` with a test command. A release skill lives in `shop/.agents/skills/release/SKILL.md`.

**First request with bundled defaults.** After global guidance, Mote includes `shop/AGENTS.md` followed by `shop/api/AGENTS.md`. The release skill appears by name, description and path. The checkout fix needs the test command. The release procedure can wait until you ask for a release.

## Who owns discovery?

| | A · Bundled Luau contributors (accepted) | B · Rust discovery service |
| --- | --- | --- |
| What Rust does | Provides directory walks, file reads and parsing of the metadata at the top of a skill file. | Also chooses search paths, file precedence and which entries belong in the catalog. |
| What Luau does | Two independent extensions select project instructions and skills and contribute them to the prompt builder. | The builder receives a prepared collection and chooses how to present it. |
| Adding a team directory | Configure or replace just the skills extension. | The service needs a setting for extra roots or an extension point. |
| Main cost | Many small filesystem calls could slow startup. Rust can return batches of results. | A native catalog is convenient to share across clients, but changes to discovery rules can require Rust work. |

**Why A won.** [Prompt contributions](../decisions/0060-prompt-contributions.md) already give both extensions a way to supply guidance. The skills extension also offers the same names to autocomplete. Replacing the [prompt builder](../decisions/0059-independent-prompt-builder.md) or context manager leaves discovery available. A skill is a document. Discovering one does not load a Luau plugin or execute its scripts.

## What loads when?

[Decision 0062](../decisions/0062-guidance-defaults.md) sets the bundled defaults.

1. **Once per session**, load global instructions and then `AGENTS.md` files from the project root to the working directory. This follows [Codex’s project boundary](references/project-guidance.md#which-project-instructions-reach-the-prompt). Discover skills in user and project `.agents/skills` directories.
2. **When a skill is relevant**, the model requests its `SKILL.md` through the [ordinary reader](../design/tool-system.md#bundled-coding-tools). The normal tool checks apply.
3. **On later steps**, reuse the instructions and skill catalog. An [idle reload](../decisions/0015-idle-only-reload.md) refreshes both.

Project trust and explicit skill invocation remain open.

## What to check later

Run the same task with and without a large unused release skill. Compare first frame time, time to the first model request, bytes read and prompt size. Both [reference loaders](references/project-guidance.md#what-does-skill-discovery-read) can read a whole file just to extract its description. A short prompt alone tells us little about startup cost.
