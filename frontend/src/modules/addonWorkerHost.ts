import { createAddonGenerationSlot, type AddonGenerationPart } from "./addonGenerationSlot.ts";
import { WorkerSdkError, type WorkerJson, type WorkerRpcHandler } from "./addonWorkerProtocol.ts";
import type { InstalledAddonWorker } from "./startInstalledAddonWorker.ts";

export interface WorkerRouteDeclaration extends WorkerWidgetDeclaration { path: string; fallback_view?: string }
export interface WorkerWidgetDeclaration { id: string; title_key: string; view?: string }
export interface ViewSpec { renderer: "host" | "custom"; entry?: string; commands: string[]; topics: string[]; requires: string[]; optional?: string[] }
export interface CommandSpec { id: string; title_key: string; dangerous: boolean; allow_suspended?: boolean; input?: Record<string,string>; output?: Record<string,string> }
export interface ActionSpec { slot: "route.toolbar" | "route.menu" | "palette" | "status" | "context"; command: string; route?: string }
export interface ViewContract {
  ui_contract: 2; views: Record<string, ViewSpec>; commands: CommandSpec[]; actions: ActionSpec[];
  settings: WorkerWidgetDeclaration[]; titles: WorkerPacks; version_source?: string; hooks?: Record<string, string>;
}
export interface WorkerDescriptor {
  id: string;
  install_id: string;
  entry_url: string;
  namespace: string;
  display_name?: string;
  hasBackend?: boolean;
  contributions: Partial<ViewContract> & { routes: WorkerRouteDeclaration[]; widgets: WorkerWidgetDeclaration[] };
}
export type WorkerPacks = Record<string, Record<string, string>>;
export interface WorkerBackend {
  publish(): Promise<void>;
  call(method: string, params: WorkerJson, signal: AbortSignal): Promise<WorkerJson>;
  dispose(): Promise<void>;
  stopped: AbortSignal;
}
export interface WorkerRuntimeDeps {
  preflight?(descriptor: WorkerDescriptor): void;
  prepare(descriptor: WorkerDescriptor, signal: AbortSignal): Promise<WorkerBackend>;
  start(entry: string, deadlineMs: number, signal: AbortSignal, handler: WorkerRpcHandler, requiresUi: boolean, requiredCommands?: string[]): InstalledAddonWorker;
}
export type WorkerUiKind = "route" | "widget" | "settings" | "command";
export type ViewMethod = "ui.render" | "ui.action" | "ui.open" | "ui.event" | "ui.command" | "ui.close" | "ui.snapshot" | "ui.range" | "ui.suspend" | "ui.resume";
export interface WorkerPublication {
  descriptor: WorkerDescriptor;
  packs: WorkerPacks | undefined;
  retain(): () => void;
  idle(): Promise<boolean>;
  dispatchCommand(id: string, params: Record<string, WorkerJson>, signal: AbortSignal): Promise<WorkerJson>;
  subscribe(topic: string, listener: (value: WorkerJson) => void): () => void;
  call(kind: WorkerUiKind, id: string, method: ViewMethod, params: Record<string, WorkerJson>, signal: AbortSignal): Promise<WorkerJson>;
}

export function readWorkerDescriptor(value: { id: string; namespace: string; entry_url: string; install_id?: string; display_name?: string; nativeBackend?: boolean; contributions?: unknown }): WorkerDescriptor {
  if (!value.install_id || !value.contributions || typeof value.contributions !== "object") throw new WorkerSdkError("invalid_descriptor");
  const entry = new URL(value.entry_url);
  if (!entry.pathname.startsWith(`/v5/${value.id}/${value.install_id}/`)) throw new WorkerSdkError("invalid_descriptor");
  const raw = value.contributions as Record<string, unknown>;
  const { routes, widgets } = raw;
  if (raw.ui_contract != null && raw.ui_contract !== 2) throw new WorkerSdkError("unsupported_contract");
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
  const legacy = { routes: read(routes, true), widgets: read(widgets, false).map(({ id, title_key }) => ({ id, title_key })) };
  if (raw.ui_contract === 2 && (!raw.views || typeof raw.views !== "object" || !Array.isArray(raw.commands)
    || !Array.isArray(raw.actions) || !Array.isArray(raw.settings))) throw new WorkerSdkError("invalid_descriptor");
  // Only the receipt-backed Rust descriptor may supply view and command bindings.
  return { id: value.id, namespace: value.namespace, entry_url: value.entry_url, install_id: value.install_id, display_name: value.display_name,
    hasBackend: value.nativeBackend === true, contributions: raw.ui_contract === 2 ? value.contributions as WorkerDescriptor["contributions"] : legacy };
}

export function checkCommandShape(shape: Record<string, string> | undefined, data: WorkerJson) {
  if (!shape) return;
  if (!data || typeof data !== "object" || Array.isArray(data) || Object.keys(data).some(k => !Object.prototype.hasOwnProperty.call(shape, k))) {
    throw new WorkerSdkError("command_shape");
  }
  for (const [name, tag] of Object.entries(shape)) {
    const optional = tag.endsWith("?");
    if (!Object.prototype.hasOwnProperty.call(data, name)) {
      if (!optional) throw new WorkerSdkError("command_shape");
      continue;
    }
    const type = optional ? tag.slice(0, -1) : tag, value = data[name];
    const valid = type === "integer" ? Number.isSafeInteger(value) : type === "array" ? Array.isArray(value)
      : type === "null" ? value === null : value !== null && !Array.isArray(value) && typeof value === type;
    if (!valid) throw new WorkerSdkError("command_shape");
  }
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
  const slot = createAddonGenerationSlot<WorkerPublication>(current => changed(current?.contributions), 45_000);
  let pending: { id: string; promise: Promise<void> } | undefined;
  return {
    get active() { return slot.active?.contributions; },
    activate(descriptor: WorkerDescriptor, force = false): Promise<void> {
      if (pending) return pending.id === descriptor.install_id ? pending.promise : Promise.reject(new WorkerSdkError("busy"));
      if (!force && slot.active?.contributions.descriptor.install_id === descriptor.install_id) return Promise.resolve();
      let worker: InstalledAddonWorker;
      let backend: Promise<WorkerBackend>;
      let packs: WorkerPacks | undefined;
      let initialized = false;
      let published = false;
      let revoked = false;
      const listeners = new Map<string, Set<(value: WorkerJson) => void>>();
      let leases = 0, calls = 0, touched = Date.now(), keepUntil = 0;
      const quiet = () => !revoked && !leases && !calls && Date.now() >= keepUntil && Date.now() - touched >= 120000;
      const publication: WorkerPublication = {
        retain() {
          if (revoked || slot.active?.contributions !== publication) throw new WorkerSdkError("generation_revoked");
          leases++; let open = true;
          return () => { if (open) { open = false; leases--; touched = Date.now(); } };
        },
        async idle() {
          if (!quiet()) return false;
          const session = await backend;
          const idleMethod = "lifecycle.idle";
          const idle = await session.call(idleMethod, {}, session.stopped);
          return idle === true && quiet() && slot.active?.contributions === publication;
        },
        dispatchCommand(id, params, signal) {
          const kind: WorkerUiKind = "command";
          return publication.call(kind, id, "ui.command", params, signal);
        },
        subscribe(topic, listener) {
          if (revoked || slot.active?.contributions !== publication) throw new WorkerSdkError("generation_revoked");
          const group = listeners.get(topic) ?? new Set();
          group.add(listener); listeners.set(topic, group);
          return () => { group.delete(listener); if (!group.size) listeners.delete(topic); };
        },
        descriptor, get packs() { return packs; },
        async call(kind, id, method, params, signal) {
          if (slot.active?.contributions !== publication) throw new WorkerSdkError("generation_revoked");
          const c = descriptor.contributions;
          const list = kind === "route" ? c.routes : kind === "widget" ? c.widgets : kind === "settings" ? c.settings ?? [] : c.commands ?? [];
          if (!list.some(item => item.id === id)) throw new WorkerSdkError("invalid_request");
          const contract = method === "ui.command" ? c.commands?.find(command => command.id === params.name) : undefined;
          if (method === "ui.command") {
            if (!contract || (kind === "command" && contract.id !== id)) throw new WorkerSdkError("command_denied");
            checkCommandShape(contract.input, params.params ?? null);
          }
          calls++; touched = Date.now();
          const result = await worker.call(method, { ...params, kind, id }, signal).catch(reason => {
            if (reason instanceof WorkerSdkError && reason.code === "timeout") worker.dispose();
            throw reason;
          }).finally(() => { calls--; touched = Date.now(); });
          if (slot.active?.contributions !== publication) throw new WorkerSdkError("generation_revoked");
          checkCommandShape(contract?.output, result);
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
          touched = Date.now();
          if (method === "lifecycle.keepAlive") {
            if (!params || typeof params !== "object" || Array.isArray(params) || typeof params.seconds !== "number"
              || !Number.isInteger(params.seconds) || params.seconds < 0 || params.seconds > 300) throw new WorkerSdkError("invalid_request");
            keepUntil = Date.now() + params.seconds * 1000; return null;
          }
          if (method === "ui.broadcast") {
            if (!params || typeof params !== "object" || Array.isArray(params) || typeof params.topic !== "string"
              || !Object.values(descriptor.contributions.views ?? {}).some(v => v.topics.includes(String(params.topic)))) throw new WorkerSdkError("topic_denied");
            for (const listener of [...listeners.get(params.topic) ?? []]) listener(params.value ?? null);
            return null;
          }
          if (method === "tasks.sleep" && (!params || Array.isArray(params) || typeof params !== "object" || typeof params.milliseconds !== "number" || params.milliseconds > 30000)) {
            throw new WorkerSdkError("invalid_arguments");
          }
          const session = await backend;
          callSignal.throwIfAborted();
          if (revoked || signal.aborted || (published && slot.active?.contributions !== publication)) {
            throw new WorkerSdkError("generation_revoked");
          }
          calls++;
          const result = await session.call(method, params, callSignal).finally(() => { calls--; touched = Date.now(); });
          if (revoked || signal.aborted || (published && slot.active?.contributions !== publication)) {
            throw new WorkerSdkError("generation_revoked");
          }
          return result;
        }, !descriptor.contributions.ui_contract && (descriptor.contributions.routes.length > 0 || descriptor.contributions.widgets.length > 0), [
          ...(Object.values(descriptor.contributions.views ?? {}).some(v => v.renderer === "host") ? ["ui.open"] : []),
          ...(Object.values(descriptor.contributions.views ?? {}).some(v => v.renderer === "custom") ? ["ui.snapshot"] : []),
          ...(descriptor.contributions.commands?.length ? ["ui.command"] : []),
        ]);
        return { ...worker, ready: worker.ready.then(() => { initialized = true; }),
          dispose() { revoked = true; listeners.clear(); worker.dispose(); } };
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
        deps.preflight?.(descriptor);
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
