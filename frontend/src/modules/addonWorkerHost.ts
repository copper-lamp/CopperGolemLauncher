import { createAddonGenerationSlot, type AddonGenerationPart } from "./addonGenerationSlot.ts";
import { WorkerSdkError, type WorkerJson, type WorkerRpcHandler } from "./addonWorkerProtocol.ts";
import type { InstalledAddonWorker } from "./startInstalledAddonWorker.ts";

export interface WorkerRouteDeclaration { id: string; path: string; title_key: string }
export interface WorkerWidgetDeclaration { id: string; title_key: string }
export interface WorkerDescriptor {
  id: string;
  install_id: string;
  entry_url: string;
  namespace: string;
  display_name?: string;
  contributions: { routes: WorkerRouteDeclaration[]; widgets: WorkerWidgetDeclaration[] };
}
export type WorkerPacks = Record<string, Record<string, string>>;
export interface WorkerBackend {
  publish(): Promise<void>;
  call(method: string, params: WorkerJson, signal: AbortSignal): Promise<WorkerJson>;
  dispose(): Promise<void>;
  stopped: AbortSignal;
}
export interface WorkerRuntimeDeps {
  prepare(descriptor: WorkerDescriptor, signal: AbortSignal): Promise<WorkerBackend>;
  start(entry: string, deadlineMs: number, signal: AbortSignal, handler: WorkerRpcHandler, requiresUi: boolean): InstalledAddonWorker;
}
export type WorkerUiKind = "route" | "widget";
export interface WorkerPublication {
  descriptor: WorkerDescriptor;
  packs: WorkerPacks | undefined;
  call(kind: WorkerUiKind, id: string, method: "ui.render" | "ui.action", params: Record<string, WorkerJson>, signal: AbortSignal): Promise<WorkerJson>;
}

export function readWorkerDescriptor(value: { id: string; namespace: string; entry_url: string; install_id?: string; display_name?: string; contributions?: unknown }): WorkerDescriptor {
  if (!value.install_id || !value.contributions || typeof value.contributions !== "object") throw new WorkerSdkError("invalid_descriptor");
  const entry = new URL(value.entry_url);
  if (!entry.pathname.startsWith(`/v5/${value.id}/${value.install_id}/`)) throw new WorkerSdkError("invalid_descriptor");
  const { routes, widgets } = value.contributions as Record<string, unknown>;
  if (!Array.isArray(routes) || !Array.isArray(widgets) || routes.length > 16 || widgets.length > 16) throw new WorkerSdkError("invalid_descriptor");
  const base = `/modules/${value.id}`;
  const segment = /^[a-z0-9-]{1,64}$/;
  const pathIds = new Set<string>();
  const read = (list: unknown[], route: boolean) => {
    const ids = new Set<string>();
    return list.map(row => {
      if (!row || typeof row !== "object") throw new WorkerSdkError("invalid_descriptor");
      const { id, title_key, path } = row as Record<string, unknown>;
      if (typeof id !== "string" || !segment.test(id) || ids.has(id)
        || typeof title_key !== "string" || title_key.length > 128 || !title_key.split(".").every(s => segment.test(s))) throw new WorkerSdkError("invalid_descriptor");
      ids.add(id);
      if (!route) return { id, title_key, path: "" };
      if (typeof path !== "string" || (path !== base && (!path.startsWith(base + "/") || !path.slice(base.length + 1).split("/").every(s => segment.test(s))))
        || pathIds.has(path.toLowerCase())) throw new WorkerSdkError("invalid_descriptor");
      pathIds.add(path.toLowerCase());
      return { id, title_key, path };
    });
  };
  return { id: value.id, namespace: value.namespace, entry_url: value.entry_url, install_id: value.install_id, display_name: value.display_name,
    contributions: { routes: read(routes, true), widgets: read(widgets, false).map(({ id, title_key }) => ({ id, title_key })) } };
}

function readPacks(value: WorkerJson): WorkerPacks {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new WorkerSdkError("invalid_request");
  const packs: WorkerPacks = Object.create(null);
  for (const [locale, entries] of Object.entries(value)) {
    if (!/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/.test(locale) || !entries || typeof entries !== "object" || Array.isArray(entries)) throw new WorkerSdkError("invalid_request");
    const pack: Record<string, string> = Object.create(null);
    for (const [key, text] of Object.entries(entries)) {
      if (!/^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$/.test(key) || typeof text !== "string" || text.length > 2048) throw new WorkerSdkError("invalid_request");
      pack[key] = text;
    }
    packs[locale] = pack;
  }
  return packs;
}

/** Owns every Worker and kernel session for one extension id, including failed candidates. */
export function createWorkerAddonHost(deps: WorkerRuntimeDeps, changed: (value?: WorkerPublication) => void) {
  const slot = createAddonGenerationSlot<WorkerPublication>(current => changed(current?.contributions));
  let pending: { id: string; promise: Promise<void> } | undefined;
  return {
    get active() { return slot.active?.contributions; },
    activate(descriptor: WorkerDescriptor): Promise<void> {
      if (pending) return pending.id === descriptor.install_id ? pending.promise : Promise.reject(new WorkerSdkError("busy"));
      if (slot.active?.contributions.descriptor.install_id === descriptor.install_id) return Promise.resolve();
      let worker: InstalledAddonWorker;
      let backend: Promise<WorkerBackend>;
      let packs: WorkerPacks | undefined;
      let initialized = false;
      let published = false;
      let revoked = false;
      const publication: WorkerPublication = {
        descriptor, get packs() { return packs; },
        async call(kind, id, method, params, signal) {
          if (slot.active?.contributions !== publication) throw new WorkerSdkError("generation_revoked");
          const list = kind === "route" ? descriptor.contributions.routes : descriptor.contributions.widgets;
          if (!list.some(item => item.id === id)) throw new WorkerSdkError("invalid_request");
          const result = await worker.call(method, { ...params, kind, id }, signal);
          if (slot.active?.contributions !== publication) throw new WorkerSdkError("generation_revoked");
          return result;
        },
      };
      const promise = slot.replace(publication, signal => {
        worker = deps.start(descriptor.entry_url, 15_000, signal, async (method, params, callSignal) => {
          if (revoked || signal.aborted || (published && slot.active?.contributions !== publication)) {
            throw new WorkerSdkError("generation_revoked");
          }
          if (method === "i18n.register") {
            if (initialized || packs) throw new WorkerSdkError("invalid_request");
            packs = readPacks(params);
            return null;
          }
          if (slot.active?.contributions !== publication && method !== "settings.get") {
            throw new WorkerSdkError("generation_inactive");
          }
          const session = await backend;
          callSignal.throwIfAborted();
          const result = await session.call(method, params, callSignal);
          if (revoked || signal.aborted || (published && slot.active?.contributions !== publication)) {
            throw new WorkerSdkError("generation_revoked");
          }
          return result;
        }, descriptor.contributions.routes.length > 0 || descriptor.contributions.widgets.length > 0);
        return { ...worker, ready: worker.ready.then(() => { initialized = true; }),
          dispose() { revoked = true; worker.dispose(); } };
      }, signal => {
        const stopped = new AbortController();
        backend = deps.prepare(descriptor, signal).then(session => {
          const stop = () => stopped.abort(session.stopped.reason);
          session.stopped.addEventListener("abort", stop, { once: true });
          if (session.stopped.aborted) stop();
          return session;
        });
        const part: AddonGenerationPart = {
          stopped: stopped.signal, ready: backend.then(() => undefined),
          async dispose() {
            // Prepare failures do not own a session. Late successful prepares do.
            const session = await backend.catch(() => undefined);
            await session?.dispose();
          },
        };
        return part;
      }, async () => {
        await (await backend).publish();
        published = true;
      }).then(({ cleanupErrors }) => {
        if (cleanupErrors.length) console.warn("[addons] old Worker generation cleanup incomplete", cleanupErrors);
      }).finally(() => { pending = undefined; });
      pending = { id: descriptor.install_id, promise };
      return promise;
    },
    unload: slot.unload,
  };
}
