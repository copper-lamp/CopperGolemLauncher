// This entry runs in a dedicated module Worker, never in the main Vue realm.
const scope = globalThis;
scope.addEventListener("message", async (event: MessageEvent<unknown>) => {
  const port = event.ports[0];
  if (!port) return;
  const report = port.postMessage.bind(port);
  // Unhandled rejections need not reach Worker.onerror.
  scope.addEventListener("unhandledrejection", () => report({ type: "runtime-failed" }));
  const request = event.data;
  if (typeof request !== "object" || request === null || !("entry" in request)
    || typeof request.entry !== "string") {
    report({ type: "initialization-failed" });
    return;
  }
  try {
    const addon = await import(/* @vite-ignore */ request.entry);
    if (typeof addon.initialize !== "function") throw new Error("Missing initialize export");
    await addon.initialize();
    report({ type: "ready" });
  } catch {
    report({ type: "initialization-failed" });
  }
}, { once: true });

export {};
