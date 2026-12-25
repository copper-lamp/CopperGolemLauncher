/** Lifecycle primitive for the next SDK. The caller supplies a validated module Worker. */
export interface AddonWorkerSession {
  /** The Worker sends { type: "ready" } only after its initialization completes. */
  readonly ready: Promise<void>;
  /** Aborted when the Worker terminates, even after it has reported ready. */
  readonly stopped: AbortSignal;
  /** Idempotent; rejects a pending handshake and terminates execution. */
  dispose(): void;
}

export function startAddonWorkerSession(
  createWorker: () => Worker,
  deadlineMs: number,
  signal?: AbortSignal,
  lifecyclePort?: MessagePort,
): AddonWorkerSession {
  if (!Number.isFinite(deadlineMs) || deadlineMs <= 0 || deadlineMs > 2_147_483_647) {
    throw new RangeError("Invalid addon Worker startup deadline");
  }
  signal?.throwIfAborted();
  const worker = createWorker();
  const messages = lifecyclePort ?? worker;
  const stopped = new AbortController();
  let timer: ReturnType<typeof setTimeout>;
  let resolveReady!: () => void;
  let rejectReady!: (reason: Error) => void;
  const ready = new Promise<void>((resolve, reject) => {
    resolveReady = resolve;
    rejectReady = reject;
  });

  function stop(reason: Error): void {
    if (stopped.signal.aborted) return;
    clearTimeout(timer);
    signal?.removeEventListener("abort", onAbort);
    messages.removeEventListener("message", onMessage as EventListener);
    messages.removeEventListener("messageerror", onFailure);
    lifecyclePort?.close();
    worker.removeEventListener("error", onFailure);
    worker.terminate();
    rejectReady(reason);
    stopped.abort(reason);
  }
  function onAbort(): void {
    stop(new DOMException("Addon Worker cancelled", "AbortError"));
  }
  function onFailure(): void {
    stop(new Error("Addon Worker failed"));
  }
  function onMessage({ data }: MessageEvent<unknown>): void {
    if (typeof data !== "object" || data === null || !("type" in data)) return;
    if (data.type === "initialization-failed") {
      stop(new Error("Addon Worker initialization failed"));
      return;
    }
    if (data.type === "runtime-failed") {
      stop(new Error("Addon Worker failed at runtime"));
      return;
    }
    if (data.type !== "ready") return;
    clearTimeout(timer);
    resolveReady();
  }

  timer = setTimeout(() => stop(new Error("Addon Worker startup timed out")), deadlineMs);
  messages.addEventListener("message", onMessage as EventListener);
  messages.addEventListener("messageerror", onFailure);
  lifecyclePort?.start();
  worker.addEventListener("error", onFailure);
  signal?.addEventListener("abort", onAbort, { once: true });
  if (signal?.aborted) onAbort();
  return { ready, stopped: stopped.signal, dispose: onAbort };
}
