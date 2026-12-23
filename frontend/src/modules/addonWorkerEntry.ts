// This entry runs in a dedicated module Worker, never in the main Vue realm.
const scope = globalThis;
// Unhandled promise rejections in the Worker need not reach Worker.onerror.
scope.addEventListener("unhandledrejection", () => {
  scope.postMessage({ type: "runtime-failed" });
});
scope.addEventListener("message", async (event: MessageEvent<unknown>) => {
  const request = event.data;
  if (typeof request !== "object" || request === null || !("entry" in request)
    || typeof request.entry !== "string") {
    scope.postMessage({ type: "initialization-failed" });
    return;
  }
  try {
    const addon = await import(/* @vite-ignore */ request.entry);
    if (typeof addon.initialize !== "function") throw new Error("Missing initialize export");
    await addon.initialize();
    scope.postMessage({ type: "ready" });
  } catch {
    scope.postMessage({ type: "initialization-failed" });
  }
}, { once: true });

export {};
