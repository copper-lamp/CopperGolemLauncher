import assert from "node:assert/strict";
import { test } from "node:test";

for (const [name, source, expected] of [
  ["successful initialization", "export async function initialize() {}", "ready"],
  ["rejected initialization", "export async function initialize() { throw Error('fixture'); }", "initialization-failed"],
  ["missing initializer", "export const value = 1;", "initialization-failed"],
]) {
  test(name, async () => {
    const messages = [];
    let receive;
    globalThis.addEventListener = (type, listener, options) => {
      assert.equal(type, "message");
      assert.equal(options.once, true);
      receive = listener;
    };
    globalThis.postMessage = message => messages.push(message);
    try {
      await import(new URL("../src/modules/addonWorkerEntry.ts?" + encodeURIComponent(name), import.meta.url));
      await receive({ data: { entry: "data:text/javascript," + encodeURIComponent(source) } });
      assert.deepEqual(messages, [{ type: expected }]);
    } finally {
      delete globalThis.addEventListener;
      delete globalThis.postMessage;
    }
  });
}
