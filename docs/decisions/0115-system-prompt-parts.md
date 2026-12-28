# 0115. Name the parts of the system prompt, and let whoever starts a session say who the agent is

Status: Accepted
Date: 2026-12-28
Decision maker: Kaleb

## Context

[Extensions contribute instructions](0060-prompt-contributions.md), and the [builder](0059-independent-prompt-builder.md) joined them without names, in the order in which plugins loaded. A captured run on 2026-12-28 showed what that costs. A subagent was told first that it is Mote, a coding agent, and that it works for the user. What it is and what its task allows began after more than three quarters of its prompt. An agent with only `read` and `shell` was also told how to use tools that it did not have.

Pi's own subagent example adds the agent's text to the end of Pi's prompt. [Claude Code](https://code.claude.com/docs/en/sub-agents) gives a subagent its own prompt plus basic details of the environment, without the main one.

## Decision

A contribution can name a `section` and a `tool`. Mote's builder makes the section a heading, in a fixed order: who the agent is, rules, project instructions, skills, the parts of plugins, environment. Rust does not ask for a contribution whose tool the step does not offer. How to use one tool goes in that tool's description.

Whoever starts a session can say who its agent is, with `--identity` or `mote.session.start`. That replaces the opening lines and nothing else. Without it, an option of the bundled builder counts, then Mote's text.

An exclusive [role](0042-select-replacements.md) for the identity was the alternative. A user who sets their own identity and also runs subagents would then have two owners for one role, and Mote would keep its own text: the subagent would lose its instructions. A plugin could also change the identity of a session that it did not start.

## Consequences

A subagent keeps the general rules, the project instructions and the skills, but not the lines about the user. The identity is not saved, so a program that continues a session gives it again. A replaced builder has to use `ctx.identity` itself. The environment has the date, so the prompt changes once a day and is cached anew then. The wording can change without a new record.
