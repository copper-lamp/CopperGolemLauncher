import assert from "node:assert/strict";
import { test } from "node:test";

for (const [name, source, expected, requiresUi = false] of [
  ["successful initialization", "export async function initialize() {}", "ready"],
  ["rejected initialization", "export async function initialize() { throw Error('fixture'); }", "initialization-failed"],
  ["missing initializer", "export const value = 1;", "initialization-failed"],
  ["missing required UI command", "export async function initialize() {}", "initialization-failed", true],
  ["registered required UI command", "export function initialize(host) { host.registerCommand('ui.render', () => ({nodes:[]})); }", "ready", true],
]) {
  test(name, async () => {
    const messages = [];
    let receive;
    let rejectUnhandled;
    globalThis.addEventListener = (type, listener, options) => {
      if (type === "unhandledrejection") {
        rejectUnhandled = listener;
        return;
      }
      assert.equal(type, "message");
      assert.equal(options.once, true);
      receive = listener;
    };
    const port = { postMessage: message => messages.push(message) };
    const sdk = new MessageChannel();
    try {
      await import(new URL("../src/modules/addonWorkerEntry.ts?" + encodeURIComponent(name), import.meta.url));
      await receive({ ports: [port, sdk.port1], data: { entry: "data:text/javascript," + encodeURIComponent(source), requiresUi } });
      assert.deepEqual(messages, [{ type: expected }]);
      if (expected === "ready") {
        rejectUnhandled(new Event("unhandledrejection"));
        assert.deepEqual(messages, [{ type: "ready" }, { type: "runtime-failed" }]);
      }
    } finally {
      sdk.port1.close();
      sdk.port2.close();
      delete globalThis.addEventListener;
    }
  });
}
