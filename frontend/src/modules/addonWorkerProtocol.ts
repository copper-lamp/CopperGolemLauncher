/** Cloneable, bounded messages for the pre-release installed Worker SDK. */
export type WorkerJson = null | boolean | number | string | WorkerJson[] | { [key: string]: WorkerJson };
export type WorkerRpcHandler = (method: string, params: WorkerJson, signal: AbortSignal) => WorkerJson | Promise<WorkerJson>;

export const WORKER_SDK_VERSION = 2;
export const workerIdPattern = /^[a-zA-Z0-9_-]{1,64}$/;
const methodPattern = /^[a-zA-Z][a-zA-Z0-9_.-]{0,127}$/;
const maxCalls = 32;
const maxUnits = 64 * 1024;

export class WorkerSdkError extends Error {
  readonly code: string;
  constructor(code: string) { super(code); this.name = "WorkerSdkError"; this.code = code; }
}

export function isWorkerJson(value: unknown): value is WorkerJson {
  let budget = maxUnits;
  const ancestors = new Set<object>();
  function check(item: unknown, depth: number): boolean {
    if (--budget < 0 || depth > 20) return false;
    if (typeof item === "string") return (budget -= item.length) >= 0;
    if (typeof item === "number") return Number.isFinite(item);
    if (item === null || typeof item === "boolean") return true;
    if (typeof item !== "object" || ancestors.has(item)) return false;
    if (!Array.isArray(item) && Object.getPrototypeOf(item) !== Object.prototype && Object.getPrototypeOf(item) !== null) return false;
    ancestors.add(item);
    let valid = true;
    if (Array.isArray(item)) {
      if (item.length > budget) valid = false;
      else for (let i = 0; i < item.length && valid; i++) valid = check(item[i], depth + 1);
    } else {
      for (const key in item) {
        if (!Object.prototype.hasOwnProperty.call(item, key)) continue;
        if (key === "__proto__" || key === "constructor" || key === "prototype") return false;
        if ((budget -= key.length) < 0 || !check((item as Record<string, unknown>)[key], depth + 1)) {
          valid = false; break;
        }
      }
    }
    ancestors.delete(item);
    return valid;
  }
  if (!check(value, 0)) return false;
  try { return new TextEncoder().encode(JSON.stringify(value)).byteLength <= 256 * 1024; }
  catch { return false; }
}

export interface WorkerRpc {
  call(method: string, params: WorkerJson, signal?: AbortSignal): Promise<WorkerJson>;
  close(): void;
}

/** Both sides own their requests and tear them down when the generation ends. */
export function openWorkerRpc(port: MessagePort, handler: WorkerRpcHandler, deadlineMs = 40_000): WorkerRpc {
  let seq = 0;
  let closed = false;
  const pending = new Map<number, (value: WorkerJson, error?: WorkerSdkError) => void>();
  const incoming = new Map<number, AbortController>();
  const send = (message: object) => port.postMessage(message);
  const fail = (id: number, code: string) => send({ type: "error", id, code });

  function receive({ data }: MessageEvent<unknown>): void {
    if (closed || data === null || typeof data !== "object") return;
    const { type, id, method, params, result, code } = data as Record<string, unknown>;
    if (typeof id !== "number" || !Number.isSafeInteger(id) || id < 1) return;
    if (type === "result") {
      if (isWorkerJson(result)) pending.get(id)?.(result);
      else pending.get(id)?.(null, new WorkerSdkError("invalid_response"));
      return;
    }
    if (type === "error") {
      const safeCode = typeof code === "string" && /^[a-z][a-z0-9_]{0,63}$/.test(code) ? code : "failed";
      pending.get(id)?.(null, new WorkerSdkError(safeCode));
      return;
    }
    if (type === "cancel") { incoming.get(id)?.abort(); return; }
    if (type !== "call" || incoming.has(id)) return;
    if (incoming.size >= maxCalls) { fail(id, "busy"); return; }
    if (typeof method !== "string" || !methodPattern.test(method) || !isWorkerJson(params)) {
      fail(id, "invalid_request");
      return;
    }
    const abort = new AbortController();
    incoming.set(id, abort);
    void Promise.resolve().then(() => {
      abort.signal.throwIfAborted();
      return handler(method, params, abort.signal);
    }).then(value => {
      if (closed || abort.signal.aborted) return;
      if (isWorkerJson(value)) send({ type: "result", id, result: value });
      else fail(id, "invalid_response");
    }, error => {
      if (!closed && !abort.signal.aborted) fail(id, error instanceof WorkerSdkError ? error.code : "failed");
    }).catch(close).finally(() => incoming.delete(id));
  }

  function close(): void {
    if (closed) return;
    closed = true;
    port.removeEventListener("message", receive);
    port.removeEventListener("messageerror", close);
    for (const resolve of pending.values()) resolve(null, new WorkerSdkError("generation_revoked"));
    for (const abort of incoming.values()) abort.abort();
    incoming.clear();
    port.close();
  }

  port.addEventListener("message", receive);
  port.addEventListener("messageerror", close);
  port.start();
  return { close, call(method, params, signal) {
    if (closed) return Promise.reject(new WorkerSdkError("generation_revoked"));
    if (signal?.aborted) return Promise.reject(new WorkerSdkError("cancelled"));
    if (!methodPattern.test(method) || !isWorkerJson(params)) return Promise.reject(new WorkerSdkError("invalid_request"));
    if (pending.size >= maxCalls) return Promise.reject(new WorkerSdkError("busy"));
    return new Promise((resolve, reject) => {
      const id = ++seq;
      const cancel = (code: string) => {
        settle(null, new WorkerSdkError(code));
        try { send({ type: "cancel", id }); } catch { close(); }
      };
      const onAbort = () => cancel("cancelled");
      const timeout = setTimeout(() => cancel("timeout"), deadlineMs);
      const settle = (value: WorkerJson, error?: WorkerSdkError) => {
        pending.delete(id);
        clearTimeout(timeout);
        signal?.removeEventListener("abort", onAbort);
        if (error) reject(error); else resolve(value);
      };
      pending.set(id, settle);
      signal?.addEventListener("abort", onAbort, { once: true });
      try { send({ type: "call", id, method, params }); }
      catch { settle(null, new WorkerSdkError("transport_failed")); close(); }
    });
  } };
}
