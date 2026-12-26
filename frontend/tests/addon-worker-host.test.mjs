import assert from "node:assert/strict";
import { test } from "node:test";
import { createWorkerAddonHost, readWorkerDescriptor } from "../src/modules/addonWorkerHost.ts";
import { isWorkerJson, openWorkerRpc } from "../src/modules/addonWorkerProtocol.ts";

const signal = () => new AbortController().signal;
const descriptor = (install_id = "a") => readWorkerDescriptor({
  id: "fixture.worker", install_id, namespace: "fixture-worker",
  entry_url: `http://cglmod.localhost/v5/fixture.worker/${install_id}/register.js`,
  contributions: { routes: [{ id: "main", path: "/modules/fixture.worker/main", title_key: "nav" }], widgets: [] },
});

function harness() {
  const log = [];
  const workers = [];
  const sessions = [];
  const notifications = [];
  const host = createWorkerAddonHost({
    start(_url, _timeout, _signal, request) {
      const readiness = Promise.withResolvers();
      const stopped = new AbortController();
      workers.push({ readiness, stopped, request });
      return { ready: readiness.promise, stopped: stopped.signal, call: async (method, params) => ({ method, ...params }),
        dispose: () => { log.push("terminate"); stopped.abort(); } };
    },
    async prepare({ install_id }) {
      const commit = Promise.withResolvers();
      const stopped = new AbortController();
      sessions.push({ commit, stopped });
      return { stopped: stopped.signal, publish: () => { log.push("publish:" + install_id); return commit.promise; },
        call: async (method, params) => { log.push(method); return params; },
        dispose: async () => { log.push("dispose:" + install_id); } };
    },
  }, value => notifications.push(value));
  return { host, workers, sessions, log, notifications };
}
const tick = () => new Promise(resolve => setImmediate(resolve));

async function ready(h, id = "a") {
  const started = h.host.activate(descriptor(id));
  await tick();
  h.workers.at(-1).readiness.resolve();
  await tick();
  h.sessions.at(-1).commit.resolve();
  await started;
}

test("validates declarations and derives resources from the installation path", () => {
  assert.equal(descriptor().contributions.routes[0].id, "main");
  assert.throws(() => readWorkerDescriptor({ ...descriptor(), entry_url: "http://cglmod.localhost/fixture.worker/register.js" }), /invalid_descriptor/);
  assert.throws(() => readWorkerDescriptor({ ...descriptor(), contributions: { widgets: [], routes: [{ id: "main", path: "/settings", title_key: "nav" }] } }), /invalid_descriptor/);
});

test("initialization reads and i18n are allowed; writes and contribution publication wait for commit", async () => {
  const h = harness();
  const start = h.host.activate(descriptor());
  await tick();
  const w = h.workers[0];
  assert.equal(await w.request("settings.get", null, signal()), null);
  await assert.rejects(w.request("settings.set", null, signal()), /generation_inactive/);
  await w.request("i18n.register", { "en-US": { nav: "Worker" } }, signal());
  w.readiness.resolve();
  await tick();
  assert.deepEqual(h.notifications, []);
  assert.deepEqual(h.log, ["settings.get", "publish:a"]);
  h.sessions[0].commit.resolve();
  await start;
  assert.equal(h.host.active.packs["en-US"].nav, "Worker");
  assert.equal(await w.request("settings.set", null, signal()), null);
  assert.deepEqual(await h.host.active.call("route", "main", "ui.render", { locale: "en-US" }, signal()),
    { method: "ui.render", locale: "en-US", kind: "route", id: "main" });
  await assert.rejects(h.host.active.call("route", "other", "ui.render", {}, signal()), /invalid_request/);
  await h.host.unload();
});

test("forced reload creates a fresh generation for identical installation bytes", async () => {
  const h = harness(); await ready(h); const old = h.host.active;
  await h.host.activate(descriptor()); assert.equal(h.workers.length, 1);
  const replacement = h.host.activate(descriptor(), true); await tick();
  assert.equal(h.workers.length, 2); assert.equal(h.host.active, old);
  h.workers[1].readiness.resolve(); await tick(); h.sessions[1].commit.resolve(); await replacement;
  assert.notEqual(h.host.active, old); assert.equal(h.workers[0].stopped.signal.aborted, true);
  await assert.rejects(old.call("route", "main", "ui.render", {}, signal()), /generation_revoked/);
  await h.host.unload();
});

test("candidate failure leaves incumbent while switch fences stale callbacks", async () => {
  const h = harness();
  await ready(h);
  const previous = h.host.active;
  const failed = h.host.activate(descriptor("b"));
  await tick();
  h.workers.at(-1).readiness.reject(new Error("initialization error"));
  await assert.rejects(failed, /initialization error/);
  assert.equal(h.host.active, previous);
  await ready(h, "c");
  await assert.rejects(previous.call("route", "main", "ui.render", {}, signal()), /generation_revoked/);
  assert.equal(h.host.active.descriptor.install_id, "c");
  h.sessions.at(-1).stopped.abort();
  assert.equal(h.host.active, undefined);
  await h.host.unload();
  assert(h.log.includes("dispose:a"));
  assert(h.log.includes("dispose:b"));
  assert(h.log.includes("dispose:c"));
});

test("Worker RPC rejects unbounded or non-JSON data and cancels ongoing requests", async () => {
  const { port1, port2 } = new MessageChannel();
  const started = Promise.withResolvers();
  const cancelled = Promise.withResolvers();
  const client = openWorkerRpc(port1, () => null);
  const server = openWorkerRpc(port2, (_method, _params, signal) => new Promise(resolve => {
    started.resolve();
    signal.addEventListener("abort", () => { cancelled.resolve(); resolve(null); }, { once: true });
  }));
  try {
    assert(!isWorkerJson(new Date()));
    assert(!isWorkerJson({ huge: "x".repeat(65536) }));
    await assert.rejects(client.call("ui.render", { date: new Date() }), /invalid_request/);
    const stop = new AbortController();
    const request = client.call("ui.render", null, stop.signal);
    await started.promise;
    stop.abort();
    await assert.rejects(request, /cancelled/);
    await cancelled.promise;
  } finally { client.close(); server.close(); }
});
