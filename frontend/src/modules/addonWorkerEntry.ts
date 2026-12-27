// This entry runs in a dedicated module Worker, never in the main Vue realm.
import { openWorkerRpc, WorkerSdkError, WORKER_SDK_VERSION, type WorkerJson } from "./addonWorkerProtocol.ts";

const scope = globalThis;
scope.addEventListener("message", async (event: MessageEvent<unknown>) => {
  const port = event.ports[0];
  if (!port) return;
  const report = port.postMessage.bind(port);
  // Unhandled rejections need not reach Worker.onerror.
  scope.addEventListener("unhandledrejection", () => report({ type: "runtime-failed" }));
  const request = event.data;
  if (typeof request !== "object" || request === null || !("entry" in request)
    || typeof request.entry !== "string" || event.ports.length !== 2) {
    report({ type: "initialization-failed" });
    return;
  }
  type Command = (params: WorkerJson, signal: AbortSignal) => WorkerJson | Promise<WorkerJson>;
  const commands = new Map<string, Command>();
  const rpc = openWorkerRpc(event.ports[1], (method, params, signal) => {
    const handler = commands.get(method);
    if (!handler) throw new WorkerSdkError("unknown_method");
    return handler(params, signal);
  });
  const host = Object.freeze({
    sdkVersion: WORKER_SDK_VERSION,
    call: (method: string, params: WorkerJson, options?: { signal?: AbortSignal }) => rpc.call(method, params, options?.signal),
    registerCommand(name: string, handler: Command) {
      if (!/^ui\.(render|action|open|event|range|command|close|snapshot|suspend|resume)$/.test(name) || typeof handler !== "function" || commands.has(name)) {
        throw new WorkerSdkError("invalid_command");
      }
      commands.set(name, handler);
    },
  });
  try {
    const addon = await import(/* @vite-ignore */ request.entry);
    if (typeof addon.initialize !== "function") throw new Error("Missing initialize export");
    await addon.initialize(host);
    if ("requiresUi" in request && request.requiresUi === true && !commands.has("ui.render") && !commands.has("ui.open")) {
      throw new WorkerSdkError("missing_ui_render");
    }
    if ("requiredCommands" in request && (!Array.isArray(request.requiredCommands)
      || request.requiredCommands.some(name => !commands.has(name)))) throw new WorkerSdkError("missing_ui_command");
    report({ type: "ready" });
  } catch {
    rpc.close();
    report({ type: "initialization-failed" });
  }
}, { once: true });

export {};
