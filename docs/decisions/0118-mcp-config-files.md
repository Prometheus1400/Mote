# 0118. Read MCP servers from files, and approve a project's

Status: Proposed
Date: 2026-12-28
Decision maker: Kaleb

## Context

[Decision 0033](0033-native-mcp-client.md) left server configuration open, and servers could only be given with `--mcp` on each run. Many projects ship a `.mcp.json`, and other clients share its `mcpServers` format.

A local server is a command. Mote [asks before no tool call](0063-full-tool-access.md), but a command in a cloned repository would run when Mote opens, before the user asks for anything.

## Decision

- Read `mcp.json` from the configuration directory and `.mcp.json` from the project, in the shared format. `--mcp` wins over both.
- Start a server from a project file only after the user approves that entry. The approval is for the entry as written, so a change needs a new one.
- Ask through `/mcp`, not at startup. Mote opens without the server and says so.
- `/mcp` and the files are built into Mote, not a plugin.

Codex and Pi instead trust a whole project, then read its own configuration folder. Mote has no project trust, and an approval per entry also covers a server that a later `git pull` adds or changes.

## Consequences

A new project server takes one command before first use, and a headless run cannot ask: it leaves the server out until it is approved, with `/mcp` or `--headless --invoke mcp --arg approve --arg NAME`. An approval covers the entry, not the script it runs.
