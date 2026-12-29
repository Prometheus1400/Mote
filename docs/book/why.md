# Why Mote exists

Mote is a coding agent for the terminal. The core is Rust, and almost
everything you might want to change is Lua. This page says why I built another
one. To try it first, go to [Install and connect](start.md).

## It started with Pi

I used [Pi](https://github.com/earendil-works/pi), a terminal agent built to be
extended, with extensions of my own. It is still what Mote's extension design
starts from. Three things got in my way.

**Long sessions got slow.** The longer the conversation, the more work the
terminal did for each small update. When I later measured Pi's renderer,
changing one row
[called every unchanged component above it](../../experiments/03-inline-terminal-rendering/README.md):
10,000 finished rows, 10,000 calls. That test does not explain every slow
session, but it is work that a spinner should not cause.

**Starting was slow**, and so was loading extensions.

**I wanted to replace parts, not only hook into them.** I ran a plugin that gave
the model a very long context through a proxy. The agent sent the whole
conversation each time, and the proxy had to transform all of it again, for
every request. So the longer the session got, the longer each request took. A
faster proxy would not have fixed that. What does is changing how the session
is stored and transformed inside the agent, where work that is done once can be
kept. I wanted an agent that lets a plugin do that.

## What I wanted instead

[Codex](https://github.com/openai/codex) had the terminal design I wanted:
finished output goes into the normal scrollback, and only the part that still
changes is drawn again. Pi had the extensions. Mote takes both as its
references, builds on a small core in Rust, and aims to leave more of the agent
open to change than Pi does.

So Mote began in December 2026 with a few rules:

- **Replace, don't only hook.** What the model sees, how sessions are saved, the
  tools, the editor and the look can each be swapped for your own. You don't
  need a fork or a Rust compiler.
- **No private door.** The parts Mote ships in Lua use the same API that you
  get. That keeps testing the API: Mote's own context manager has to be possible
  in it.
- **What happened and what the model sees are two things.** The history is
  only ever added to. A context manager picks from it for each request, and can
  keep what it worked out for the last one. You can try a new strategy without
  risking the conversation.
- **Your terminal stays your terminal.** Scrolling, search and selection are
  the ones you know. Old output is never drawn again to update a spinner.
- **Speed is a feature.** An editable prompt in under 50 ms, and updates that
  don't cost more as a session grows.
- **No permission prompts.** Mote runs tools with your permissions. If you
  want to be asked, a few lines of Lua do that, on your terms.

## Did it work?

In part. A short session is ready to type in after 24 ms (median, on an Apple M3).
With 10,000 entries it takes 50 to 66 ms, which misses my own target.
[Performance](../performance.md) has every number and how to repeat it.

The replaceable parts are real. Mote's context manager and session store are
Lua. [Infinite context](../../plugins/infinite-context/README.md), for long
sessions, is an ordinary plugin that takes the context manager's place. There
is no proxy, and it does not transform the whole session again for every
request: it saves its summaries in the session and reads only what is new.
[Vim keys](../../plugins/vim/README.md),
[subagents](../../plugins/subagents/README.md) and
[the footer](../../plugins/line/README.md) are plugins too.

Mote is in beta. Updates break things, and it has rough edges that I list in
[open work](../open-work.md).

## Is it for you?

Mote fits if you live in a terminal, want an agent that stays fast in a long
session, and have opinions about how it should work.

It does not fit if you want approval prompts or a sandbox out of the box, a
stable API today, or Windows.

Where to go next:

- [Install and connect](start.md), then [use it](usage.md).
- [Recipes](recipes.md) to change it without writing much Lua.
- [Write an extension](../writing-extensions.md) to make it yours.
