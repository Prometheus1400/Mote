// Offline reference check using Pi's agent and editor with a scripted model.
import assert from "node:assert/strict";
import { access, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";

const root = process.env.PI_ROOT ?? join(homedir(), "dotfiles", ".pi");
const load = file => import(pathToFileURL(join(root, "node_modules/@earendil-works", file)));
const { Agent } = await load("pi-agent-core/dist/agent.js");
const { createAssistantMessageEventStream } = await load("pi-ai/dist/utils/event-stream.js");
const { createEditTool } = await load("pi-coding-agent/dist/core/tools/edit.js");

function scriptedModel() {
  let requestedEdit = false;
  return (model, _context, options) => {
    const stream = createAssistantMessageEventStream();
    const edit = { type: "toolCall", id: "edit-1", name: "edit",
      arguments: { path: "README.md", edits: [{ oldText: "recieve", newText: "receive" }] } };
    const aborted = options.signal?.aborted;
    const stopReason = aborted ? "aborted" : requestedEdit ? "stop" : "toolUse";
    const message = {
      role: "assistant", stopReason, timestamp: Date.now(),
      api: model.api, provider: model.provider, model: model.id,
      content: aborted ? [] : requestedEdit ? [{ type: "text", text: "Ready" }] : [edit],
    };
    requestedEdit = true;
    stream.push(aborted ? { type: "error", reason: stopReason, error: message }
                        : { type: "done", reason: stopReason, message });
    return stream;
  };
}

for (const pause of ["read", "write"]) {
  test("abort while the editor awaits " + pause, { timeout: 5000 }, async t => {
    const dir = await mkdtemp(join(tmpdir(), "mote-pi-cancel-"));
    t.after(() => rm(dir, { recursive: true, force: true }));
    const path = join(dir, "README.md");
    await writeFile(path, "recieve");
    const reached = Promise.withResolvers();
    const release = Promise.withResolvers();
    async function hold(point) {
      if (pause !== point) return;
      reached.resolve();
      await release.promise;
    }
    const editor = createEditTool(dir, { operations: {
      access,
      async readFile(file) {
        const data = await readFile(file);
        await hold("read");
        return data;
      },
      async writeFile(file, data) {
        // Simulate an accepted write whose completion cannot be cancelled.
        await hold("write");
        await writeFile(file, data);
      },
    } });
    const agent = new Agent({ initialState: { tools: [editor] }, streamFn: scriptedModel() });
    const run = agent.prompt("Fix the typo");
    try {
      await Promise.race([reached.promise, run.then(() => assert.fail("edit never paused"))]);
      agent.abort();
      let settled = false;
      const idle = agent.waitForIdle().then(() => { settled = true; });
      await assert.rejects(agent.prompt("Next request"), /already processing/);
      assert.equal(await readFile(path, "utf8"), "recieve");
      assert.equal(settled, false);
      release.resolve();
      await idle;
    } finally {
      release.resolve();
      await run;
    }
    const results = agent.state.messages.filter(m => m.role === "toolResult");
    assert.equal(results.length, 1);
    assert.equal(results[0].toolCallId, "edit-1");
    assert.equal(results[0].isError, true);
    assert.match(results[0].content[0].text, /Operation aborted/);
    assert.equal(await readFile(path, "utf8"), pause === "write" ? "receive" : "recieve");
    await agent.prompt("Next request");
    assert.equal(agent.state.messages.at(-1).content[0].text, "Ready");
  });
}
