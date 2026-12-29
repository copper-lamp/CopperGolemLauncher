import assert from "node:assert/strict";
import { test } from "node:test";
import { defineComponent } from "vue";
import { createInWindowHost, loadAddonStyles, readInWindowDescriptor } from "../src/modules/inWindowHost.ts";

const component = defineComponent({ render: () => null });
const controls = Object.freeze({ CoButton: component });
const descriptor = id => readInWindowDescriptor({ id: "test.demo", install_id: id, nativeBackend: true,
  entry_url: `http://cglmod.localhost/v5/test.demo/${id}/entry.js`, style_urls: [],
  contributions: { routes: [{ id: "main", path: "/modules/test.demo", title_key: "title" }] } });
const tick = () => new Promise(resolve => setImmediate(resolve));

test("only activation imports the addon and gives it actual Vue component identities", async () => {
  const events = [];
  const controller = new AbortController();
  const host = createInWindowHost({ components: controls,
    load: async url => { events.push(url); return { async initialize(sdk) {
      assert.equal(sdk.components, controls);
      sdk.registerView("route", "main", component);
      await sdk.registerI18n({ "zh-CN": { title: "测试" } });
    } }; },
    styles: () => ({ ready: Promise.resolve(), publish() { events.push("css"); }, dispose() { events.push("remove css"); } }),
    prepare: async () => ({ stopped: controller.signal, publish: async () => { events.push("publish"); },
      dispose: async () => { events.push("dispose"); }, call: async () => true }),
  }, () => {});
  assert.deepEqual(events, []);
  await host.activate(descriptor("first"));
  const first = host.active;
  assert.equal(first.component("route", "main"), component);
  assert.equal(first.packs["zh-CN"].title, "测试");
  await host.activate(descriptor("second"));
  assert.equal(await host.active.call("vnt.status", {}, controller.signal), true);
  assert.throws(() => first.component("route", "main"), /generation_revoked/);
  await assert.rejects(first.call("vnt.status", {}, controller.signal), /generation_revoked/);
  await host.unload();
  assert.equal(host.active, undefined);
  assert.equal(events.filter(x => x === "remove css").length, 2);
  assert.equal(events.filter(x => x === "dispose").length, 2);
});

test("an import failure removes the candidate CSS and backend, then permits retry", async () => {
  let fail = true, cleared = 0, closed = 0;
  const host = createInWindowHost({ components: controls,
    load: async () => { if (fail) throw Error("load"); return { initialize(sdk) { sdk.registerView("route", "main", component); } }; },
    styles: () => ({ ready: Promise.resolve(), publish() {}, dispose() { cleared++; } }),
    prepare: async () => ({ stopped: new AbortController().signal, publish: async () => {},
      dispose: async () => { closed++; }, call: async () => null }),
  }, () => {});
  await assert.rejects(host.activate(descriptor("id")), /entry_import_failed/);
  assert.equal(host.active, undefined);
  assert.equal(cleared, 1); assert.equal(closed, 1);
  fail = false; await host.activate(descriptor("id"));
  await host.unload();
});

test("styles apply only once published and all links are removable after failure", async () => {
  const links = new Set();
  const original = globalThis.document;
  globalThis.document = { head: { append: link => links.add(link) }, createElement: () => ({
    remove() { links.delete(this); },
  }) };
  try {
    const signal = new AbortController().signal;
    const part = loadAddonStyles(["a.css"], signal);
    const [link] = links; assert.equal(link.media, "not all");
    link.onload(); await part.ready; part.publish(); assert.equal(link.media, "all");
    part.dispose(); assert.equal(links.size, 0);
    const failed = loadAddonStyles(["b.css"], signal);
    [...links][0].onerror(); await assert.rejects(failed.ready, /style_load_failed/);
    failed.dispose(); assert.equal(links.size, 0);
    await tick();
  } finally { globalThis.document = original; }
});
