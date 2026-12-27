import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { WorkerSdkError, type WorkerJson } from "./addonWorkerProtocol";
import type { WorkerBackend, WorkerDescriptor } from "./addonWorkerHost";

function nativeError(error: unknown): WorkerSdkError {
  if (error instanceof WorkerSdkError) return error;
  const code = error && typeof error === "object" && "code" in error ? error.code : undefined;
  return new WorkerSdkError(typeof code === "string" && /^[a-z][a-z0-9_]{0,63}$/.test(code) ? code : "transport_failed");
}

function requestUuid(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

/** The token remains in the trusted launcher realm, never in the addon Worker. */
export async function prepareWorkerBackend(descriptor: WorkerDescriptor, signal: AbortSignal): Promise<WorkerBackend> {
  signal.throwIfAborted();
  let generation: string | undefined;
  const stopped = new AbortController();
  const earlyStops = new Set<string>();
  const unlisten = await listen<{ generation: string }>("module-v5-stopped", ({ payload }) => {
    if (!generation) { if (earlyStops.size < 512) earlyStops.add(payload.generation); }
    else if (payload.generation === generation) stopped.abort(new WorkerSdkError("backend_stopped"));
  });
  try {
    signal.throwIfAborted();
    ({ generation } = await invoke<{ generation: string }>("module_v5_prepare", { moduleId: descriptor.id, installId: descriptor.install_id }));
    if (!generation) throw new WorkerSdkError("invalid_response");
    if (earlyStops.has(generation)) stopped.abort(new WorkerSdkError("backend_stopped"));
  } catch (error) {
    unlisten();
    throw nativeError(error);
  }
  earlyStops.clear();
  return {
    stopped: stopped.signal,
    async publish() {
      try { await invoke("module_v5_publish", { generation }); } catch (error) { throw nativeError(error); }
    },
    async dispose() {
      unlisten();
      try { await invoke("module_v5_dispose", { generation }); } catch (error) { throw nativeError(error); }
    },
    async call(method, params, callSignal) {
      if (callSignal.aborted) throw new WorkerSdkError("cancelled");
      stopped.signal.throwIfAborted();
      // These commands are explicitly mapped. Never pass an extension-supplied IPC name or activation.
      const grants = new Map<string, string>([
        ["filesystem.select", "native_select_scope"], ["filesystem.workspaces", "native_list_workspaces"],
        ["filesystem.revoke", "native_revoke_scope"], ["browser.open", "native_open_browser"],
        ["credentials.status", "native_credential_status"], ["credentials.set", "native_set_credential"],
        ["credentials.delete", "native_delete_credential"],
      ]);
      const grant = grants.get(method);
      if (grant) {
        if (!params || typeof params !== "object" || Array.isArray(params)) throw new WorkerSdkError("invalid_request");
        const { kind, lifetime, handle, key, url } = params;
        try {
          const response = await invoke<WorkerJson>(grant, { activation: "v5:" + generation, kind, lifetime, handle, key, url });
          callSignal.throwIfAborted(); stopped.signal.throwIfAborted(); return response;
        } catch (error) { throw nativeError(error); }
      }
      const requestId = requestUuid();
      const cancel = () => { void invoke("module_v5_cancel", { generation, requestId }).catch(() => {}); };
      callSignal.addEventListener("abort", cancel, { once: true });
      try {
        const result = await invoke<WorkerJson>("module_v5_call", { generation, requestId, method, params, timeoutMs: 38_000 });
        if (callSignal.aborted) throw new WorkerSdkError("cancelled");
        stopped.signal.throwIfAborted();
        return result;
      } catch (error) { throw nativeError(error); }
      finally { callSignal.removeEventListener("abort", cancel); }
    },
  };
}
