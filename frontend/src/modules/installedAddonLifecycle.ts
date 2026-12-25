import { createAddonGenerationSlot, type AddonGeneration, type AddonGenerationPart } from "./addonGenerationSlot.ts";

import { startInstalledAddonWorker } from "./startInstalledAddonWorker.ts";

export interface InstalledAddonIdentity {
  readonly id: string;
  readonly install_id: string;
  readonly entry_url: string;
}

type StartPart = (descriptor: InstalledAddonIdentity, signal: AbortSignal) => AddonGenerationPart;

/** Controls one module. The caller only supplies kernel-issued descriptors for the new SDK. */
export function createInstalledAddonLifecycle<T>(
  id: string,
  startFrontend: StartPart,
  startBackend: StartPart,
  onActiveChanged?: (active: AddonGeneration<T> | undefined) => void,
) {
  const slot = createAddonGenerationSlot<{ installId: string; value: T }>((active) => {
    onActiveChanged?.(active && { token: active.token, contributions: active.contributions.value });
  });
  type Result = { generation: symbol; cleanupErrors: unknown[] };
  let pending: { installId: string; result: Promise<Result> } | undefined;
  let unloading: Promise<void> | undefined;

  async function busy(): Promise<never> {
    throw new Error("Addon lifecycle is busy");
  }

  function activate(descriptor: InstalledAddonIdentity, contributions: T): Promise<Result> {
    if (descriptor.id !== id || !descriptor.install_id) {
      return Promise.reject(new Error("Invalid installed addon identity"));
    }
    if (unloading) return busy();
    if (pending) return pending.installId === descriptor.install_id ? pending.result : busy();
    const active = slot.active;
    if (active?.contributions.installId === descriptor.install_id) {
      return Promise.resolve({ generation: active.token, cleanupErrors: [] });
    }
    const snapshot = { id: descriptor.id, install_id: descriptor.install_id, entry_url: descriptor.entry_url };
    const result = slot.replace({ installId: snapshot.install_id, value: contributions },
      signal => startFrontend(snapshot, signal), signal => startBackend(snapshot, signal),
    ).finally(() => { pending = undefined; });
    pending = { installId: snapshot.install_id, result };
    return result;
  }

  function unload(): Promise<void> {
    if (unloading) return unloading;
    // Establish the outer fence before slot.unload() notifies consumers synchronously.
    let resolve!: () => void;
    let reject!: (reason: unknown) => void;
    const current = new Promise<void>((ok, fail) => { resolve = ok; reject = fail; })
      .finally(() => { unloading = undefined; });
    unloading = current;
    void slot.unload().then(resolve, reject);
    return current;
  }

  return { activate, unload, accepts: slot.accepts };
}

/** Installed frontend entry runs in its own Worker; the backend must own its candidate resources. */
export function createWorkerBackedAddonLifecycle<T>(
  id: string,
  startBackend: StartPart,
  onActiveChanged?: (active: AddonGeneration<T> | undefined) => void,
) {
  return createInstalledAddonLifecycle(
    id,
    (descriptor, signal) => startInstalledAddonWorker(descriptor.entry_url, 15_000, signal),
    startBackend,
    onActiveChanged,
  );
}
