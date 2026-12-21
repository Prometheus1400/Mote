// Offline Pi reference fixture. Pass PI_ROOT to use a different .pi checkout.
import assert from "node:assert/strict";
import { homedir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";

const root = process.env.PI_ROOT ?? join(homedir(), "dotfiles", ".pi");
const local = file => import(pathToFileURL(join(root, file)));
const core = "node_modules/@earendil-works/pi-coding-agent/dist/core/";
const { createEventBus } = await local(core + "event-bus.js");
const { createExtensionRuntime, loadExtensionFromFactory } = await local(core + "extensions/loader.js");
const { requestSubagentRuns, publishSubagentRuns } = await local("agent/extensions/lib/subagent-runs.ts");

test("a late listener can query the source, and withdrawal removes it", () => {
  const bus = createEventBus();
  const source = { snapshot: () => ["run-1"] };
  const withdraw = publishSubagentRuns(bus, source);
  const received = [];
  bus.on("subagents:v1:run-source-changed", () => received.push("change"));
  assert.deepEqual(received, []);
  assert.deepEqual(requestSubagentRuns(bus).snapshot(), ["run-1"]);
  withdraw();
  assert.deepEqual(received, ["change"]);
  assert.equal(requestSubagentRuns(bus), undefined);
});

test("the last synchronous reply wins when two sources claim one lookup", () => {
  for (const order of [["a", "b"], ["b", "a"]]) {
    const bus = createEventBus();
    for (const id of order) publishSubagentRuns(bus, { snapshot: () => [id] });
    assert.deepEqual(requestSubagentRuns(bus).snapshot(), [order[1]]);
  }
});

test("a reply after a yield misses the synchronous lookup", async () => {
  const bus = createEventBus();
  let replied = false;
  bus.on("subagents:v1:live-runs", async request => {
    await Promise.resolve();
    request.provide({ snapshot: () => ["late"] });
    replied = true;
  });
  assert.equal(requestSubagentRuns(bus), undefined);
  assert.equal(replied, false);
  await Promise.resolve();
  assert.equal(replied, true);
});

test("a failed load and a throwing listener leave the healthy listener usable", async () => {
  const bus = createEventBus();
  const runtime = createExtensionRuntime();
  const errors = [];
  runtime.reportError = error => errors.push(error.event);
  const trace = [];
  const load = factory => loadExtensionFromFactory(factory, root, bus, runtime);
  await assert.rejects(load(pi => {
    pi.events.on("tick", () => trace.push("failed"));
    throw Error("load failed");
  }), /load failed/);
  await load(pi => {
    pi.events.on("tick", () => { throw Error("listener failed"); });
    pi.events.on("tick", () => trace.push("ok"));
  });
  bus.emit("tick");
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(trace, ["ok"]);
  assert.deepEqual(errors, ["events:tick"]);
  runtime.invalidate();
});

test("invalidation removes listeners but a started callback can resume", async () => {
  const bus = createEventBus();
  const runtime = createExtensionRuntime();
  const gate = Promise.withResolvers();
  const trace = [];
  let old;
  await loadExtensionFromFactory(pi => {
    old = pi.events;
    old.on("tick", async () => {
      trace.push("start");
      await gate.promise;
      trace.push("resumed");
    });
  }, root, bus, runtime);
  bus.emit("tick");
  runtime.invalidate();
  assert.throws(() => old.emit("tick"), /stale/i);
  const fresh = createExtensionRuntime();
  await loadExtensionFromFactory(pi => {
    pi.events.on("tick", () => trace.push("fresh"));
  }, root, bus, fresh);
  bus.emit("tick");
  gate.resolve();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(trace, ["start", "fresh", "resumed"]);
  fresh.invalidate();
});
