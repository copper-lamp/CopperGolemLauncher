import assert from "node:assert/strict";
import { test } from "node:test";
import { createInstalledAddonLifecycle } from "../src/modules/installedAddonLifecycle.ts";

const descriptor = install_id => ({ id: "test.addon", install_id, entry_url: "http://cglmod.localhost/test.addon/entry.js" });
const part = (ready = Promise.resolve(), dispose = () => {}) => ({ ready, dispose });

test("coalesces one installation and replaces only after both sides are ready", async () => {
  const starts = [];
  const published = [];
  const backend = Promise.withResolvers();
  const lifecycle = createInstalledAddonLifecycle("test.addon", d => {
    starts.push(d.install_id);
    return part();
  }, d => part(d.install_id === "second" ? backend.promise : undefined), g => published.push(g?.contributions));
  const first = lifecycle.activate(descriptor("first"), "old");
  assert.equal(lifecycle.activate(descriptor("first"), "duplicate"), first);
  const old = await first;
  assert.equal((await lifecycle.activate(descriptor("first"), "duplicate")).generation, old.generation);
  const next = lifecycle.activate(descriptor("second"), "new");
  await assert.rejects(lifecycle.activate(descriptor("third"), "busy"), /busy/);
  assert.equal(lifecycle.accepts(old.generation), true);
  backend.resolve();
  const fresh = await next;
  assert.equal(lifecycle.accepts(old.generation), false);
  assert.equal(lifecycle.accepts(fresh.generation), true);
  assert.deepEqual(starts, ["first", "second"]);
  const unloading = lifecycle.unload();
  assert.equal(lifecycle.accepts(fresh.generation), false);
  assert.equal(lifecycle.unload(), unloading);
  await unloading;
  assert.deepEqual(published, ["old", "new", undefined]);
});

test("rejects foreign descriptors and preserves an active installation on candidate failure", async () => {
  const disposed = [];
  const lifecycle = createInstalledAddonLifecycle("test.addon", d => part(undefined, () => disposed.push(d.install_id)), d => {
    if (d.install_id === "bad") throw new Error("backend not ready");
    return part();
  });
  await assert.rejects(lifecycle.activate({ ...descriptor("foreign"), id: "other.addon" }), /identity/);
  const old = await lifecycle.activate(descriptor("first"));
  await assert.rejects(lifecycle.activate(descriptor("bad")), /backend not ready/);
  assert.deepEqual(disposed, ["bad"]);
  assert.equal(lifecycle.accepts(old.generation), true);
  await lifecycle.unload();
  assert.deepEqual(disposed, ["bad", "first"]);
});
