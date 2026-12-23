// This entry runs in a dedicated module Worker, never in the main Vue realm.
const scope = globalThis;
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
