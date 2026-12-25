import assert from "node:assert/strict";
import { test } from "node:test";
import { createAddonGenerationSlot } from "../src/modules/addonGenerationSlot.ts";
import { startAddonWorkerSession } from "../src/modules/addonWorkerSession.ts";

const readyPart = () => ({ ready: Promise.resolve(), dispose() {} });

test("publishes only after both sides are ready, then fences the old token", async () => {
  const slot = createAddonGenerationSlot();
  let retired = 0;
  const old = await slot.replace("old", () => ({ ...readyPart(), dispose() { retired++; } }), readyPart);
  const backend = Promise.withResolvers();
  const candidate = slot.replace("new", readyPart, () => ({ ...readyPart(), ready: backend.promise }));
  assert.equal(slot.active.contributions, "old");
  assert.equal(slot.accepts(old.generation), true);
  backend.resolve();
  const next = await candidate;
  assert.equal(slot.active.contributions, "new");
  assert.equal(slot.accepts(old.generation), false);
  assert.equal(slot.accepts(next.generation), true);
  assert.equal(retired, 1);
});

test("failed candidate is reclaimed without changing the healthy generation", async () => {
  const slot = createAddonGenerationSlot();
  const old = await slot.replace("old", readyPart, readyPart);
  let disposed = 0;
  await assert.rejects(slot.replace("bad", () => ({ ...readyPart(), dispose() { disposed++; } }), () => {
    throw new Error("backend failed");
  }), /backend failed/);
  assert.equal(slot.accepts(old.generation), true);
  assert.equal(disposed, 1);
});

test("unload withdraws immediately, cancels pending readiness and waits for reclamation", async () => {
  const slot = createAddonGenerationSlot();
  const old = await slot.replace("old", readyPart, readyPart);
  const started = Promise.withResolvers();
  const ready = Promise.withResolvers();
  const reclaimed = Promise.withResolvers();
  const candidate = slot.replace("candidate", () => {
    started.resolve();
    return { ready: ready.promise, dispose: () => reclaimed.promise };
  }, readyPart);
  const cancelled = assert.rejects(candidate, { name: "AbortError" });
  await started.promise;
  const unloading = slot.unload();
  assert.equal(slot.unload(), unloading);
  assert.equal(slot.accepts(old.generation), false);
  assert.throws(() => slot.replace("next", readyPart, readyPart), /busy/);
  reclaimed.resolve();
  await Promise.all([unloading, cancelled]);
  ready.resolve();
  assert.equal(slot.active, undefined);
});

test("failed retirement is reported and later unload retries it", async () => {
  const slot = createAddonGenerationSlot();
  let attempts = 0;
  await slot.replace("old", () => ({ ...readyPart(), dispose() {
    if (++attempts < 3) throw new Error("cleanup failed");
  } }), readyPart);
  const next = await slot.replace("new", readyPart, readyPart);
  assert.match(String(next.cleanupErrors[0]), /cleanup failed/);
  assert.equal(slot.active.contributions, "new");
  await assert.rejects(slot.unload(), /unload is incomplete/);
  assert.equal(slot.active, undefined);
  await slot.unload();
  assert.equal(attempts, 3);
});

test("immediate unload prevents either candidate factory from starting", async () => {
  const slot = createAddonGenerationSlot();
  let started = 0;
  const start = () => { started++; return readyPart(); };
  const failed = assert.rejects(slot.replace("candidate", start, start), { name: "AbortError" });
  await Promise.all([slot.unload(), failed]);
  assert.equal(started, 0);
});

test("unload waits for active resource disposal after withdrawing contributions", async () => {
  const slot = createAddonGenerationSlot();
  const reclaiming = Promise.withResolvers();
  const cleanup = Promise.withResolvers();
  await slot.replace("active", () => ({ ...readyPart(), dispose() {
    reclaiming.resolve();
    return cleanup.promise;
  } }), readyPart);
  let finished = false;
  const unloading = slot.unload().then(() => { finished = true; });
  await reclaiming.promise;
  assert.equal(slot.active, undefined);
  assert.equal(finished, false);
  cleanup.resolve();
  await unloading;
  assert.equal(finished, true);
});

test("a Worker that fails after ready cannot replace the healthy generation", async () => {
  const slot = createAddonGenerationSlot();
  const old = await slot.replace("healthy", readyPart, readyPart);
  const started = Promise.withResolvers();
  const backend = Promise.withResolvers();
  let terminated = 0;
  let reclaimed = 0;
  const worker = new EventTarget();
  worker.terminate = () => { terminated++; };
  const candidate = slot.replace("candidate", signal => {
    const session = startAddonWorkerSession(() => worker, 1000, signal);
    started.resolve(session);
    return session;
  }, () => ({ ready: backend.promise, dispose() { reclaimed++; } }));
  const failed = assert.rejects(candidate, /Addon Worker failed/);
  const session = await started.promise;
  worker.dispatchEvent(new MessageEvent("message", { data: { type: "ready" } }));
  await session.ready;
  worker.dispatchEvent(new Event("error"));
  await failed;
  backend.resolve();
  assert.equal(slot.accepts(old.generation), true);
  assert.equal(terminated, 1);
  assert.equal(reclaimed, 1);
});

test("a published Worker crash immediately fences the generation and unload joins recovery", async () => {
  const slot = createAddonGenerationSlot();
  const worker = new EventTarget();
  let terminated = 0;
  worker.terminate = () => { terminated++; };
  const backendClosed = Promise.withResolvers();
  const backendClosing = Promise.withResolvers();
  let closeCalls = 0;
  const frontend = startAddonWorkerSession(() => worker, 5000);
  const activation = slot.replace("live", () => frontend, () => ({
    ...readyPart(),
    dispose() {
      closeCalls++;
      backendClosing.resolve();
      return backendClosed.promise;
    },
  }));
  worker.dispatchEvent(new MessageEvent("message", { data: { type: "ready" } }));
  const { generation } = await activation;
  worker.dispatchEvent(new Event("error"));
  assert.equal(slot.active, undefined);
  assert.equal(slot.accepts(generation), false);
  await backendClosing.promise;
  let unloaded = false;
  const unloading = slot.unload().then(() => { unloaded = true; });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(unloaded, false);
  assert.equal(closeCalls, 1);
  backendClosed.resolve();
  await unloading;
  assert.equal(terminated, 1);
  assert.equal(closeCalls, 1);
});

test("a retired generation cannot revoke its replacement with a late stop signal", async () => {
  const slot = createAddonGenerationSlot();
  const stopped = new AbortController();
  await slot.replace("old", () => ({ ...readyPart(), stopped: stopped.signal }), readyPart);
  const { generation } = await slot.replace("new", readyPart, readyPart);
  stopped.abort(new Error("late stop"));
  assert.equal(slot.accepts(generation), true);
  await slot.unload();
});

test("readiness deadline cancels a stalled candidate and preserves the active generation", async () => {
  const slot = createAddonGenerationSlot(undefined, 25);
  const { generation } = await slot.replace("old", readyPart, readyPart);
  const backendReady = Promise.withResolvers();
  const cleanupStarted = Promise.withResolvers();
  const cleanupFinished = Promise.withResolvers();
  const disposed = [];
  let backendSignal;
  const candidate = slot.replace("new", () => ({ ...readyPart(), dispose() { disposed.push("frontend"); } }), signal => {
    backendSignal = signal;
    return { ready: backendReady.promise, dispose() {
      disposed.push("backend");
      cleanupStarted.resolve();
      return cleanupFinished.promise;
    } };
  });
  const rejected = assert.rejects(candidate, { name: "TimeoutError" });
  await cleanupStarted.promise;
  assert.equal(backendSignal.aborted, true);
  assert.equal(slot.accepts(generation), true);
  assert.deepEqual(disposed, ["frontend", "backend"]);
  assert.throws(() => slot.replace("too soon", readyPart, readyPart), /busy/);
  backendReady.resolve();
  cleanupFinished.resolve();
  await rejected;
  assert.equal(slot.accepts(generation), true);
  await slot.unload();
});

test("reports publication and withdrawal without exposing a failed candidate", async () => {
  const seen = [];
  const tokens = [];
  const slot = createAddonGenerationSlot(next => {
    tokens.push([slot.active?.token, next?.token]);
    seen.push(next?.contributions);
  });
  const stopped = new AbortController();
  await slot.replace("old", readyPart, readyPart);
  await assert.rejects(slot.replace("bad", readyPart, () => { throw new Error("bad candidate"); }), /bad candidate/);
  await slot.replace("new", () => ({ ...readyPart(), stopped: stopped.signal }), readyPart);
  stopped.abort();
  await slot.unload();
  await slot.replace("final", readyPart, readyPart);
  await slot.unload();
  assert.deepEqual(seen, ["old", "new", undefined, "final", undefined]);
  for (const [active, notified] of tokens) assert.equal(active, notified);
});
