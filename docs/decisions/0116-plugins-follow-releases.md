# 0116. Plugins follow the newest release that fits

Status: Accepted
Date: 2026-12-28
Decision maker: Kaleb

## Context

[0098](0098-git-plugin-manager.md) lets a plugin repository without a pin follow the newest commit of its default branch. Mote's own plugins live in Mote's repository, so with releases, somebody on `v0.1.0` who updates plugins would get ones written for a Mote that is not out yet.

A manifest names one plugin API number, and Mote takes only its own. The API changes almost daily: 57 commits changed `types/mote.lua` while the number stayed 1.

## Decision

1. **A repository without a pin follows its newest release that fits**: the highest version tag whose manifest has this Mote's API number, or that has no manifest. While it has no release, it follows its default branch as before. When no release fits, nothing moves and Mote says why.
2. **A tag pattern such as `v1.*` also passes over releases that don't fit.** A branch, a commit or one exact tag is taken as written.
3. **The API number stays 1 during the beta, also when the API breaks.** Raising it for each change would switch off everybody's plugins with nearly every update of Mote.
4. **Mote and `plugins/` are released together, with one tag.** That is how we release, not something the manager knows: the rules above are the same for every repository. The plugins can move to a repository of their own later.

## Consequences

- During the beta, every release fits. A plugin that needs a newer Mote, or an older one, fails with an error where it uses what is missing. Users are told to update both together.
- Every Mote from the beta already passes over releases it cannot run, so the number can start to count later without leaving those behind.
- A fix for a plugin needs a new tag, but users do not have to update Mote to get it.
- Whoever wants unreleased plugins says so with `branch = "main"`.

## Planned for the end of the beta

Mote names the newest API number it has and the oldest it still works with. An addition raises the first, a breaking change both, and CI checks that. Plugins then keep working through additions. This replaces the exact match of [0098](0098-git-plugin-manager.md).

## Rejected alternatives

- **Always the newest release, whether it fits or not.** The same while the number is 1. Later, whoever updates plugins before Mote would lose all of them until Mote is updated too.
- **Raise the number from the first release on.** The range would have to come first, and there are no other plugin authors yet whom it would help.
- **A repository of their own for the plugins now.** Each API change would take two pull requests, and the plugins' tests need Mote's.

## Supersession

Replaces what [0098](0098-git-plugin-manager.md) says about a repository without a pin.
