import { abortReason, checkAddonAbort } from "./addonAbort.ts";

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

export function createAddonGenerationSlot<T>(
  onActiveChanged?: (generation: AddonGeneration<T> | undefined) => void,
  readinessDeadlineMs = 15_000,
) {
  if (!Number.isInteger(readinessDeadlineMs) || readinessDeadlineMs < 1 || readinessDeadlineMs > 2_147_483_647) {
    throw new RangeError("Invalid addon generation readiness deadline");
  }
  type Entry = AddonGeneration<T> & { parts: AddonGenerationPart[]; detach: (() => void)[] };
  let active: Entry | undefined;
  let operation: { abort: AbortController; done: Promise<void> } | undefined;
  let unloading: Promise<void> | undefined;
  const pendingCleanup = new Set<AddonGenerationPart>();

  const cleanupFlights = new Map<AddonGenerationPart, Promise<void>>();

  function notifyActiveChanged(): void {
    try {
      onActiveChanged?.(active && { token: active.token, contributions: active.contributions });
    } catch (error) {
      // A consumer cannot interrupt fencing or prevent resource cleanup.
      console.error("[addons] active generation notification failed", error);
    }
  }

  function detach(entry: Entry): void {
    for (const remove of entry.detach.splice(0)) remove();
  }

  async function reclaim(parts: AddonGenerationPart[]): Promise<unknown[]> {
    for (const part of parts) pendingCleanup.add(part);
    const results = await Promise.allSettled(parts.map(part => {
      const existing = cleanupFlights.get(part);
      if (existing) return existing;
      const cleanup = Promise.resolve().then(() => part.dispose()).then(() => {
        pendingCleanup.delete(part);
      }).finally(() => { cleanupFlights.delete(part); });
      cleanupFlights.set(part, cleanup);
      return cleanup;
    }));
    return results.flatMap(result => result.status === "rejected" ? [result.reason] : []);
  }

  function replace(contributions: T, startFrontend: PreparePart, startBackend: PreparePart,
    commit?: () => Promise<void>) {
    if (operation || unloading) throw new Error("Addon lifecycle is busy");
    const abort = new AbortController();
    const candidate: Entry = { token: Symbol("addon generation"), contributions, parts: [], detach: [] };
    const result = Promise.resolve().then(async () => {
      try {
        checkAddonAbort(abort.signal);
        const waits = [startFrontend, startBackend].map(start => Promise.resolve().then(() => {
          checkAddonAbort(abort.signal);
          const part = start(abort.signal);
          candidate.parts.push(part);
          const stopped = part.stopped;
          if (stopped) {
            const fail = () => {
              if (active !== candidate) {
                abort.abort(stopped.reason);
                return;
              }
              active = undefined;
              detach(candidate);
              void reclaim(candidate.parts).then(errors => {
                if (errors.length) console.warn("[addons] crashed generation cleanup incomplete", errors);
              });
              notifyActiveChanged();
            };
            stopped.addEventListener("abort", fail, { once: true });
            candidate.detach.push(() => stopped.removeEventListener("abort", fail));
            if (stopped.aborted) fail();
          }
          return part.ready;
        }));
        // Cancellation must not depend on a stalled readiness acknowledgement.
        let onAbort!: () => void;
        const cancelled = new Promise<never>((_, reject) => {
          onAbort = () => reject(abortReason(abort.signal));
          abort.signal.addEventListener("abort", onAbort, { once: true });
        });
        const deadline = setTimeout(() => {
          abort.abort(new DOMException("Addon generation readiness timed out", "TimeoutError"));
        }, readinessDeadlineMs);
        try {
          await Promise.race([Promise.all(waits), cancelled]);
        } finally {
          clearTimeout(deadline);
          abort.signal.removeEventListener("abort", onAbort);
        }
        checkAddonAbort(abort.signal);
        if (commit) {
          await commit();
          // A successful kernel commit fenced the previous token. If the new
          // execution died during the commit, do not present the old UI as live.
          if (abort.signal.aborted && active) {
            const previous = active;
            active = undefined;
            detach(previous);
            void reclaim(previous.parts);
            notifyActiveChanged();
          }
          checkAddonAbort(abort.signal);
        }
      } catch (reason) {
        detach(candidate);
        abort.abort();
        const errors = await reclaim(candidate.parts);
        if (errors.length) throw new AggregateError([reason, ...errors], "Addon candidate failed and cleanup is incomplete");
        throw reason;
      }
      // Readers use this single publication point for both contributions and generation checks.
      const previous = active;
      active = candidate;
      if (previous) detach(previous);
      const cleanup = reclaim(previous?.parts ?? []);
      notifyActiveChanged();
      return { generation: candidate.token, cleanupErrors: await cleanup };
    }).finally(() => { operation = undefined; });
    operation = { abort, done: result.then(() => {}, () => {}) };
    return result;
  }

  function unload(): Promise<void> {
    if (unloading) return unloading;
    const previous = active;
    const current = operation;
    active = undefined;
    if (previous) detach(previous);
    unloading = Promise.resolve().then(async () => {
      await current?.done;
      const parts = new Set([...pendingCleanup, ...(previous?.parts ?? [])]);
      const errors = await reclaim([...parts]);
      if (errors.length) throw new AggregateError(errors, "Addon unload is incomplete");
    }).finally(() => { unloading = undefined; });
    current?.abort.abort();
    if (previous) notifyActiveChanged();
    return unloading;
  }

  return {
    get active(): AddonGeneration<T> | undefined { return active; },
    accepts(token: symbol): boolean { return active?.token === token; },
    replace,
    unload,
  };
}
