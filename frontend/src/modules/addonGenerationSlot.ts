/** One extension's next-SDK generations. Resources are prepared without publishing contributions. */
export interface AddonGenerationPart {
  readonly ready: Promise<void>;
  /** Optional terminal signal from an execution resource. */
  readonly stopped?: AbortSignal;
  /** Must be idempotent and resolve only after resources have been reclaimed. */
  dispose(): void | Promise<void>;
}

export interface AddonGeneration<T> {
  readonly token: symbol;
  readonly contributions: T;
}

type PreparePart = (signal: AbortSignal) => AddonGenerationPart;

export function createAddonGenerationSlot<T>() {
  type Entry = AddonGeneration<T> & { parts: AddonGenerationPart[] };
  let active: Entry | undefined;
  let operation: { abort: AbortController; done: Promise<void> } | undefined;
  let unloading: Promise<void> | undefined;
  const pendingCleanup = new Set<AddonGenerationPart>();

  async function reclaim(parts: AddonGenerationPart[]): Promise<unknown[]> {
    for (const part of parts) pendingCleanup.add(part);
    const results = await Promise.allSettled(parts.map(async part => {
      await part.dispose();
      pendingCleanup.delete(part);
    }));
    return results.flatMap(result => result.status === "rejected" ? [result.reason] : []);
  }

  function replace(contributions: T, startFrontend: PreparePart, startBackend: PreparePart) {
    if (operation || unloading) throw new Error("Addon lifecycle is busy");
    const abort = new AbortController();
    const candidate: Entry = { token: Symbol("addon generation"), contributions, parts: [] };
    const result = Promise.resolve().then(async () => {
      const detach: (() => void)[] = [];
      try {
        abort.signal.throwIfAborted();
        const waits = [startFrontend, startBackend].map(start => Promise.resolve().then(() => {
          abort.signal.throwIfAborted();
          const part = start(abort.signal);
          candidate.parts.push(part);
          const stopped = part.stopped;
          if (stopped) {
            const fail = () => abort.abort(stopped.reason);
            stopped.addEventListener("abort", fail, { once: true });
            detach.push(() => stopped.removeEventListener("abort", fail));
            if (stopped.aborted) fail();
          }
          return part.ready;
        }));
        // Cancellation must not depend on a stalled readiness acknowledgement.
        let onAbort!: () => void;
        const cancelled = new Promise<never>((_, reject) => {
          onAbort = () => reject(abort.signal.reason);
          abort.signal.addEventListener("abort", onAbort, { once: true });
        });
        try {
          await Promise.race([Promise.all(waits), cancelled]);
        } finally {
          abort.signal.removeEventListener("abort", onAbort);
        }
        abort.signal.throwIfAborted();
      } catch (reason) {
        abort.abort();
        const errors = await reclaim(candidate.parts);
        if (errors.length) throw new AggregateError([reason, ...errors], "Addon candidate failed and cleanup is incomplete");
        throw reason;
      } finally {
        for (const remove of detach) remove();
      }
      // Readers use this single publication point for both contributions and generation checks.
      const previous = active;
      active = candidate;
      return { generation: candidate.token, cleanupErrors: await reclaim(previous?.parts ?? []) };
    }).finally(() => { operation = undefined; });
    operation = { abort, done: result.then(() => {}, () => {}) };
    return result;
  }

  function unload(): Promise<void> {
    if (unloading) return unloading;
    const previous = active;
    const current = operation;
    active = undefined;
    unloading = Promise.resolve().then(async () => {
      await current?.done;
      const parts = new Set([...pendingCleanup, ...(previous?.parts ?? [])]);
      const errors = await reclaim([...parts]);
      if (errors.length) throw new AggregateError(errors, "Addon unload is incomplete");
    }).finally(() => { unloading = undefined; });
    current?.abort.abort();
    return unloading;
  }

  return {
    get active(): AddonGeneration<T> | undefined { return active; },
    accepts(token: symbol): boolean { return active?.token === token; },
    replace,
    unload,
  };
}
