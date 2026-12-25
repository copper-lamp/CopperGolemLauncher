import assert from "node:assert/strict";
import { test } from "node:test";
import { Worker as Thread } from "node:worker_threads";
import { startAddonWorkerSession } from "../src/modules/addonWorkerSession.ts";

class WorkerDouble extends EventTarget {
  terminations = 0;
  terminate() { this.terminations++; }
  send(type) { this.dispatchEvent(new MessageEvent("message", { data: { type } })); }
}

test("ready Worker stays active until explicitly disposed", async () => {
  const worker = new WorkerDouble();
  const session = startAddonWorkerSession(() => worker, 1000);
  worker.send("ready");
  await session.ready;
  assert.equal(worker.terminations, 0);
  session.dispose();
  session.dispose();
  assert.equal(worker.terminations, 1);
});

test("dedicated lifecycle port ignores ordinary Worker messages", async () => {
  const worker = new WorkerDouble();
  const { port1, port2 } = new MessageChannel();
  const session = startAddonWorkerSession(() => worker, 1000, undefined, port1);
  try {
    worker.send("runtime-failed");
    assert.equal(session.stopped.aborted, false);
    worker.send("ready");
    assert.equal(await Promise.race([session.ready.then(() => true), new Promise(resolve => setImmediate(() => resolve(false)))]), false);
    port2.postMessage({ type: "ready" });
    await session.ready;
    const stopped = new Promise(resolve => session.stopped.addEventListener("abort", resolve, { once: true }));
    port2.postMessage({ type: "runtime-failed" });
    await stopped;
    assert.equal(worker.terminations, 1);
  } finally {
    session.dispose();
    port2.close();
  }
});

test("runtime failure terminates a Worker after readiness", async () => {
  const worker = new WorkerDouble();
  const session = startAddonWorkerSession(() => worker, 1000);
  worker.send("ready");
  await session.ready;
  worker.send("runtime-failed");
  assert.equal(session.stopped.aborted, true);
  assert.match(session.stopped.reason.message, /failed at runtime/);
  session.dispose();
  assert.equal(worker.terminations, 1);
});

test("timeout terminates a Worker that never becomes ready", async () => {
  const worker = new WorkerDouble();
  const session = startAddonWorkerSession(() => worker, 5);
  worker.send("loading");
  await assert.rejects(session.ready, /timed out/);
  assert.equal(worker.terminations, 1);
});

test("startup failure terminates the Worker and rejects readiness", async () => {
  const worker = new WorkerDouble();
  const session = startAddonWorkerSession(() => worker, 1000);
  const failed = assert.rejects(session.ready, /Worker failed/);
  worker.dispatchEvent(new Event("error"));
  worker.send("ready");
  await failed;
  assert.equal(worker.terminations, 1);
});

test("abort cancels a pending handshake and ignores late readiness", async () => {
  const worker = new WorkerDouble();
  const abort = new AbortController();
  const session = startAddonWorkerSession(() => worker, 1000, abort.signal);
  const failed = assert.rejects(session.ready, { name: "AbortError" });
  abort.abort();
  worker.send("ready");
  await failed;
  assert.equal(worker.terminations, 1);
});

test("startup timeout stops a real Worker running an infinite loop", { timeout: 3000 }, async () => {
  const thread = new Thread("const { parentPort } = require('node:worker_threads'); parentPort.postMessage('entered'); while (true) {}", { eval: true });
  const exited = new Promise(resolve => thread.once("exit", resolve));
  const entered = new Promise(resolve => thread.once("message", resolve));
  const worker = new EventTarget();
  worker.terminate = () => { void thread.terminate(); };
  try {
    assert.equal(await entered, "entered");
    const session = startAddonWorkerSession(() => worker, 10);
    await assert.rejects(session.ready, /timed out/);
    assert.equal(await exited, 1);
  } finally {
    await thread.terminate();
  }
});
