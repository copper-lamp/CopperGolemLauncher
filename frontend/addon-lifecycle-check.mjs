// Unit test for installed-addon scheduling. No browser or Rust IPC is simulated
// by the application. Only this harness replaces the external boundaries.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import ts from "typescript";
import vm from "node:vm";

const deferred = () => {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
};
const settle = () => new Promise(resolve => setImmediate(resolve));
const descriptor = {
  id: "late", namespace: "late", entry_url: "https://host/late.js",
  style_urls: ["https://host/late.css"], frontend_events: [], sdk_version: null,
};
const sdk = { ...descriptor, sdk_version: 1 };
let live = [];
let activationCount = 0;
const callbacks = new Map();
const nav = new Set();
const routes = new Set();
const styles = new Set();
const imports = [];
let pendingImport;
let pendingSnapshot;
const moduleSource = name => readFileSync(new URL("./src/modules/" + name + ".ts", import.meta.url), "utf8");
function evaluateModule(context, source) {
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 },
  });
  context.exports = {};
  vm.runInNewContext("(() => {\n" + outputText + "\n})()", context);
  return context.exports;
}
const deps = {
  listen: async (event, callback) => { callbacks.set(event, callback); return () => callbacks.delete(event); },
  call: async (command) => {
    assert.equal(command, "modules_frontends");
    const result = pendingSnapshot ?? Promise.resolve(live);
    pendingSnapshot = undefined;
    return result;
  },
  registerModule: mod => nav.add(mod.id),
  unregisterModule: id => nav.delete(id),
  createAddonRouteRefresh: () => () => {},
  activateSdkAddon(_router, { id }, _entry, scope) {
    assert.equal("__COPPER_HOST__" in context.window, false);
    activationCount++;
    nav.add(id);
    scope.own(() => nav.delete(id));
  },
  async importAddon(url, version) {
    imports.push(url);
    if (pendingImport) await pendingImport.promise;
    if (version === 1) {
      assert.equal("__COPPER_HOST__" in context.window, false);
      return {};
    }
    const host = context.window.__COPPER_HOST__;
    assert(host);
    host.registerModule({ nav: { path: "/late", titleKey: "late", icon: {} }, routes: [{ path: "/late", name: "late" }] });
  },
};
const context = {
  deps, console, setTimeout, clearTimeout, URL,
  window: { location: { href: "https://host/" } },
  document: {
    head: { appendChild: (link) => styles.add(link) },
    createElement() { return { dataset: {}, remove() { styles.delete(this); } }; },
  },
};
Object.assign(deps, evaluateModule(context, moduleSource("addonScope").replace(/^import .*?;$/gm, "")));
const source = moduleSource("addonRuntime").replace(/^import .*?;$/gm, "")
  .replaceAll("await import(/* @vite-ignore */ entry.href)", "await globalThis.deps.importAddon(entry.href, descriptor.sdk_version)");
const { loadAddonFrontends } = evaluateModule(context, "const {listen,call,registerModule,unregisterModule,createAddonScope,createAddonRouteRefresh,activateSdkAddon}=globalThis.deps; const createInstalledWorkerRuntime=()=>({reconcile(){}});\n" + source);
const router = {
  hasRoute: name => routes.has(name),
  addRoute(route) { routes.add(route.name); return () => routes.delete(route.name); },
};
const changed = () => callbacks.get("modules-changed")();
await loadAddonFrontends(router);

pendingImport = deferred();
live = [descriptor];
changed();
await settle();
changed();
await settle();
assert.equal(imports.length, 1, "duplicate events coalesce a pending entry");
assert.equal(styles.size, 1);
live = [];
changed();
await settle();
assert.equal(styles.size, 0, "styles immediately unload upon disable");
pendingImport.resolve();
pendingImport = undefined;
await settle();
assert.deepEqual([nav.size, routes.size], [0, 0], "late DLL registration cannot resurrect disabled UI");
assert.equal("__COPPER_HOST__" in context.window, false);

live = [descriptor];
changed();
await settle();
assert.equal(imports.length, 2);
assert([nav, routes].every(registry => registry.has("late")));
assert.equal(new URL(imports[1]).searchParams.get("copper_activation"), "2");
const snapshot = deferred();
pendingSnapshot = snapshot.promise;
changed();
live = [];
changed();
await settle();
snapshot.resolve([descriptor]);
await settle();
assert.deepEqual([nav.size, routes.size, styles.size], [0, 0, 0], "out-of-order snapshot cannot re-enable a DLL");
assert.equal(imports.length, 2);
console.log("PASS: DLL bridge cleanup, deduplication, stale disable, cache bust and stale descriptor snapshots");

pendingImport = deferred();
live = [sdk];
changed();
await settle();
assert.equal(imports.length, 3);
assert.equal(styles.size, 0, "no SDK effects before entry resolves");
live = [];
changed();
await settle();
pendingImport.resolve();
pendingImport = undefined;
await settle();
assert.equal(activationCount, 0, "disabled SDK entry is never activated");
live = [sdk];
changed();
await settle();
assert.equal(activationCount, 1);
assert.equal(imports[3], imports[2], "SDK activation does not re-evaluate the entry URL");
assert.equal(styles.size, 1);
live = [];
changed();
await settle();
assert.deepEqual([nav.size, styles.size], [0, 0]);
console.log("PASS: SDK v1 cancelled load, one re-enable activation and scoped unload");
