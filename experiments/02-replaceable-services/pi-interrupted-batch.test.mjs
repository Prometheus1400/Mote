// Offline Pi check: interrupt a sequential tool batch between two edits.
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

test("abort after first tool result in a two-edit batch", { timeout: 5000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), "mote-pi-batch-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const a = join(dir, "a.txt"), b = join(dir, "b.txt");
  await writeFile(a, "old-a"); await writeFile(b, "old-b");
  let secondCalls = 0, nextInput;
  const edit = (id, path, oldText, newText) => ({ type: "toolCall", id, name: "edit",
    arguments: { path, edits: [{ oldText, newText }] } });
  const agent = new Agent({ initialState: { tools: [createEditTool(dir, { operations: {
    access, readFile, writeFile: async (path, data) => {
      if (path === b) secondCalls++;
      await writeFile(path, data);
    },
  } })] }, streamFn: (model, context) => {
    const stream = createAssistantMessageEventStream();
    if (!nextInput) {
      stream.push({ type: "done", reason: "toolUse", message: { role: "assistant", stopReason: "toolUse",
        timestamp: Date.now(), api: model.api, provider: model.provider, model: model.id,
        content: [edit("call-a", "a.txt", "old-a", "new-a"), edit("call-b", "b.txt", "old-b", "new-b")] } });
    } else {
      nextInput = context.messages.filter(m => m.role === "toolResult").map(m => [m.toolCallId, m.isError]);
      stream.push({ type: "done", reason: "stop", message: { role: "assistant", stopReason: "stop",
        timestamp: Date.now(), api: model.api, provider: model.provider, model: model.id, content: [{ type: "text", text: "seen" }] } });
    }
    return stream;
  } });
  const firstResult = Promise.withResolvers();
  agent.subscribe(event => {
    if (event.type === "message_end" && event.message.role === "toolResult" && event.message.toolCallId === "call-a") {
      agent.abort(); firstResult.resolve();
    }
  });
  await agent.prompt("edit both");
  await firstResult.promise;
  assert.equal(await readFile(a, "utf8"), "new-a");
  assert.equal(await readFile(b, "utf8"), "old-b");
  assert.equal(secondCalls, 0);
  await agent.prompt("inspect results");
  assert.deepEqual(nextInput, [["call-a", false]]);
});
