# Why Mote exists

I used [Pi](https://github.com/earendil-works/pi), a terminal coding agent built
to be extended, with extensions of my own. Three things got in my way:

- **Long sessions got slow.** The longer the conversation, the more work the
  terminal did for each small update.
- **Starting was slow**, and so was loading extensions.
- **I could hook into parts, but not replace them.** I ran a plugin that gave
  the model a very long context through a proxy. The proxy had to transform the
  whole conversation again for every request, so each one took longer as the
  session grew. The fix is to change how the session is stored and transformed
  inside the agent, where work that is done once can be kept.

So I built Mote, with a small core in Rust and the rest open to change in Lua:

- **Replace, don't only hook.** What the model sees, how sessions are saved, the
  tools, the editor and the look can each be swapped for your own. The parts
  Mote ships in Lua use the same API that you get.
- **The history is only ever added to.** What the model sees is made from it, so
  you can try a new strategy without risking the conversation.
  [Infinite context](../../plugins/infinite-context/README.md) does this with no
  proxy, and reads only what is new for each request.
- **Your terminal stays your terminal.** Finished output goes into the normal
  scrollback, as in [Codex](https://github.com/openai/codex), and is never drawn
  again to update a spinner.
- **No permission prompts.** Mote runs tools with your permissions. If you want
  to be asked, a few lines of Lua do that.

To try it, [install and connect](start.md). To change it, start with the
[recipes](recipes.md) or [write an extension](../writing-extensions.md).
