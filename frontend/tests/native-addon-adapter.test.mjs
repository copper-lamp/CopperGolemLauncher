import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";
import { createAddonScope } from "../src/modules/addonScope.ts";

const calls = [];
let handler;
globalThis.__testNativeInvoke = (command, args) => {
  calls.push({ command, args });
  return handler(command, args);
};
const mocks = new Map([
  ["vue", "export const readonly = value => value, effectScope = () => ({ stop() {}, run(fn) { return fn(); } });"],
  ["@lucide/vue", "export const Puzzle = {};"],
  ["@tauri-apps/api/event", "export const listen = () => {};"],
  ["@tauri-apps/api/core", "export const invoke = (...args) => globalThis.__testNativeInvoke(...args);"],
  ["../api/core", "export const call = () => {};"],
  ["../api/home", "export const homeVersionsList = () => {};"],
  ["../boot", "export const hasIpcBridge = () => true;"],
  ["../i18n", "export const registerAddonI18n = () => {}, translateAddon = () => {}, useLocaleRef = () => ({});"],
  ["../services/settings-registry", "export const registerAddonSettingsSection = () => {};"],
  ["../theme", "export const themeState = {};"],
  ["./registry", "export const registerAddonNav = () => {}, setAddonBreadcrumbs = () => {};"],
  ["./homeWidgetRegistry", "export const registerAddonHomeWidget = () => {};"],
  ["../composables/useToast", "export const showToast = () => {};"],
  ["./addonExtensions", "export const gameCatalog = () => {}, registerVersionSource = () => {}, toPublicManifest = () => {};"],
  ["./game-download/api", "export const gameInstall = () => {}, gameLoaders = () => {};"],
]);
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (context.parentURL?.endsWith("/addonSdkAdapter.ts")) {
      const source = mocks.get(specifier) ?? (specifier.endsWith(".vue") ? "export default {};" : undefined);
      if (source) return { shortCircuit: true, url: "data:text/javascript," + encodeURIComponent(source) };
    }
    return nextResolve(specifier, context);
  },
});
const { activateSdkAddon, prepareNativeCapabilities } = await import("../src/modules/addonSdkAdapter.ts");
hooks.deregister();

const command = name => "module_native_" + name;
const deferred = () => Promise.withResolvers();
const tick = () => new Promise(resolve => setImmediate(resolve));

test("native activation and call bind a UUID and pass through stable host errors", async () => {
  calls.length = 0;
  handler = async (cmd, args) => {
    if (cmd === command("activate")) return "opaque-activation";
    if (cmd === command("call")) {
      if (args.method === "sample.delay") throw { code: "timeout", message: "deadline elapsed" };
      return args.params;
    }
  };
  const scope = createAddonScope("test");
  const { moduleBackend: backend } = await prepareNativeCapabilities("example.test", scope);
  assert.deepEqual(calls, [{ command: command("activate"), args: { moduleId: "example.test" } }]);
  assert.deepEqual(await backend.call("sample.echo", { value: null }), { value: null });
  const { args } = calls[1];
  assert.deepEqual(Object.keys(args).sort(), ["activation", "method", "params", "requestId"]);
  assert.equal(args.activation, "opaque-activation");
  assert.match(args.requestId, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
  await assert.rejects(backend.call("sample.delay", null, { timeoutMs: 100 }), { code: "timeout", message: "deadline elapsed" });
  assert.equal(calls[2].args.timeoutMs, 100);
  assert.notEqual(calls[2].args.requestId, args.requestId);
  await assert.rejects(backend.call("sample.delay", null, { timeoutMs: 0 }), { code: "invalid_request" });
  assert.equal(calls.length, 3);
  scope.dispose();
  scope.dispose();
  assert.deepEqual(calls[3], { command: command("deactivate"), args: { activation: "opaque-activation" } });
  await assert.rejects(backend.call("sample.echo", null), { code: "inactive" });
  assert.equal(calls.length, 4);
});

test("pre-abort does not dispatch, late replies are ignored and disposal rejects pending calls", async () => {
  calls.length = 0;
  let reply = deferred();
  handler = cmd => cmd === command("activate") ? Promise.resolve("token")
    : cmd === command("call") ? reply.promise : Promise.resolve();
  const scope = createAddonScope("test");
  const { moduleBackend: backend } = await prepareNativeCapabilities("example.test", scope);
  const controller = new AbortController();
  await assert.rejects(backend.call("sample.echo", null, { signal: AbortSignal.abort() }), { code: "cancelled" });
  assert.equal(calls.length, 1);
  const request = backend.call("sample.echo", null, { signal: controller.signal });
  const rejection = assert.rejects(request, { code: "cancelled" });
  controller.abort();
  await rejection;
  assert.deepEqual(calls[2], { command: command("cancel"), args: { activation: "token", requestId: calls[1].args.requestId } });
  reply.reject({ code: "process_exit", message: "late failure" });
  await tick();

  reply = deferred();
  const pending = assert.rejects(backend.call("sample.echo", null), { code: "inactive" });
  scope.dispose();
  await pending;
  reply.resolve("late success");
  await tick();
  assert.deepEqual(calls.map(call => call.command), ["activate", "call", "cancel", "call", "deactivate"].map(command));
});

test("a token issued after its scope was disposed is released", async () => {
  calls.length = 0;
  const issued = deferred();
  handler = cmd => cmd === command("activate") ? issued.promise : Promise.resolve();
  const scope = createAddonScope("test");
  const rejected = assert.rejects(prepareNativeCapabilities("example.test", scope), { code: "inactive" });
  scope.dispose();
  await rejected;
  issued.resolve("late-token");
  await tick();
  assert.deepEqual(calls[1], { command: command("deactivate"), args: { activation: "late-token" } });
});

test("nativeAccess is versioned, token-bound, and returns only the public fields", async () => {
  calls.length = 0;
  const workspace = { handle: "w", kind: "directory", lifetime: "workspace", workspaceId: "stable" };
  const once = { handle: "f", kind: "file", lifetime: "once" };
  handler = async (cmd, args) => {
    if (cmd === command("activate")) return "opaque";
    if (cmd === "native_select_scope") return { ...once, path: "private" };
    if (cmd === "native_list_workspaces") return [{ ...workspace, path: "private" }];
    if (cmd === "native_credential_status" || cmd === "native_set_credential") return { configured: true, secret: "private" };
    if (cmd === "native_delete_credential") return { configured: false, secret: "private" };
    if (cmd === "native_open_browser" && args.url.startsWith("http:")) throw { code: "invalid_url", message: "HTTPS required" };
  };
  const scope = createAddonScope("test");
  const descriptor = { id: "example.test", namespace: "test", nativeBackend: true };
  const capabilities = await prepareNativeCapabilities(descriptor.id, scope);
  let access;
  activateSdkAddon({}, descriptor, { activate(host) {
    access = host.getCapability("nativeAccess", 1);
    assert.equal(host.getCapability("nativeAccess", 2), undefined);
  } }, scope, () => {}, capabilities);
  assert.deepEqual(await access.selectScope("file", "once"), once);
  assert.deepEqual(await access.listWorkspaces(), [workspace]);
  await access.revokeScope(workspace.handle);
  await access.openBrowser("https://example.test/");
  assert.deepEqual(await access.credentialStatus("token"), { configured: true });
  assert.deepEqual(await access.setCredential("token"), { configured: true });
  assert.deepEqual(await access.deleteCredential("token"), { configured: false });
  assert.deepEqual(calls.slice(1).map(({ command, args }) => [command, args]), [
    ["native_select_scope", { activation: "opaque", kind: "file", lifetime: "once" }],
    ["native_list_workspaces", { activation: "opaque" }],
    ["native_revoke_scope", { activation: "opaque", handle: "w" }],
    ["native_open_browser", { activation: "opaque", url: "https://example.test/" }],
    ["native_credential_status", { activation: "opaque", key: "token" }],
    ["native_set_credential", { activation: "opaque", key: "token" }],
    ["native_delete_credential", { activation: "opaque", key: "token" }],
  ]);
  await assert.rejects(access.openBrowser("http://example.test/"), { code: "invalid_url" });
  const prompt = deferred();
  handler = cmd => cmd === "native_set_credential" ? prompt.promise : Promise.resolve();
  const pending = assert.rejects(access.setCredential("token"), { code: "inactive" });
  scope.dispose();
  await pending;
  await assert.rejects(access.listWorkspaces(), { code: "inactive" });
  prompt.resolve({ configured: true });
  await tick();
  const frontendOnly = createAddonScope("v4-frontend-only");
  activateSdkAddon({}, { ...descriptor, nativeBackend: undefined }, { activate(host) {
    assert.equal(host.getCapability("nativeAccess", 1), undefined);
    assert.equal(host.getCapability("moduleBackend", 1), undefined);
  } }, frontendOnly, () => {});
  frontendOnly.dispose();
});
