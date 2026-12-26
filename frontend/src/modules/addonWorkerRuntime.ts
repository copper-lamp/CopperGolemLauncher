import { shallowRef } from "vue";
import type { Router } from "vue-router";
import { createWorkerAddonHost, readWorkerDescriptor, type WorkerDescriptor, type WorkerPublication, type WorkerRuntimeDeps } from "./addonWorkerHost";
import { prepareWorkerBackend } from "./addonWorkerBackend";
import { startInstalledAddonWorker } from "./startInstalledAddonWorker";
import { versionSourceAvailable } from "./addonExtensions";
import { registerWorkerUi } from "./addonWorkerUi";
import type { AddonFrontendDescriptor } from "./addonRuntime";

function sameUi(a: WorkerDescriptor, b: WorkerDescriptor): boolean {
  return a.hasBackend === b.hasBackend && JSON.stringify(a.contributions) === JSON.stringify(b.contributions);
}

const reloaders = new Map<string, (install: string) => Promise<void>>();
export function reloadInstalledWorker(id: string, install: string) {
  const reload = reloaders.get(id);
  if (!reload) return Promise.reject(new Error("generation_inactive"));
  return reload(install);
}

export function createInstalledWorkerRuntime(router: Router, routesChanged: () => void,
  deps: WorkerRuntimeDeps = { prepare: prepareWorkerBackend, start: startInstalledAddonWorker }) {
  type Record = { update(descriptor: WorkerDescriptor): void; wake(install: string): Promise<void>; remove(): Promise<void> };
  const records = new Map<string, Record>();
  const retiring = new Map<string, Promise<void>>();
  const error = (id: string, reason: unknown) => console.warn("[addons] Worker runtime failed", id, reason);

  function create(initial: WorkerDescriptor): Record {
    const publication = shallowRef<WorkerPublication>();
    let desired = initial;
    let mounted: WorkerDescriptor | undefined;
    let clear: (() => void) | undefined;
    let flushing: Promise<void> | undefined;
    let enabled = true;
    let idleTimer: ReturnType<typeof setTimeout> | undefined;
    let unloading: Promise<void> | undefined;
    function scheduleIdle() {
      clearTimeout(idleTimer);
      if (!enabled || !publication.value) return;
      idleTimer = setTimeout(async () => {
        const active = publication.value;
        try {
          if (active && await active.idle() && enabled && !flushing && active === publication.value) {
            unloading = host.unload().finally(() => { unloading = undefined; });
            await unloading;
          }
        } catch (reason) { error(initial.id, reason); }
        finally { scheduleIdle(); }
      }, 30000);
    }
    const host = createWorkerAddonHost({ ...deps, preflight(descriptor) {
      deps.preflight?.(descriptor);
      if (descriptor.contributions.version_source && !versionSourceAvailable(descriptor.id)) throw new Error("version_source_conflict");
      for (const item of descriptor.contributions.routes) {
        if (router.getRoutes().some(route => route.path.toLowerCase() === item.path.toLowerCase()
          && route.meta.addonModuleId !== descriptor.id)) throw new Error("duplicate_addon_route");
      }
    } }, active => {
      if (!enabled) return;
      if (!active) {
        publication.value = undefined;
        // Retain static entry points for explicit recovery after a Worker crash.
        return;
      }
      try {
        mount(active.descriptor);
        publication.value = active;
        scheduleIdle();
      } catch (reason) {
        publication.value = undefined;
        error(initial.id, reason);
        void host.unload().catch(reason => error(initial.id, reason));
      }
    });
    function mount(descriptor: WorkerDescriptor) {
      if (mounted && mounted.display_name === descriptor.display_name && sameUi(mounted, descriptor)) return;
      clear?.(); clear = undefined; mounted = undefined;
      clear = registerWorkerUi(router, descriptor, () => publication.value, activate, routesChanged);
      mounted = descriptor;
    }
    function activate(force = false): Promise<void> {
      if (!enabled) return Promise.reject(new Error("generation_revoked"));
      if (unloading) return unloading.then(() => activate(force));
      if (flushing) return force ? Promise.reject(new Error("busy")) : flushing;
      async function apply() {
        let attempted: WorkerDescriptor;
        do {
          attempted = desired;
          try { await host.activate(attempted, force); force = false; }
          catch (reason) { if (attempted === desired || !enabled) throw reason; }
        } while (enabled && attempted !== desired);
      }
      flushing = apply().finally(() => { flushing = undefined; });
      return flushing;
    }
    mount(initial);
    const reload = (install: string) => desired.install_id === install ? activate(true) : Promise.reject(new Error("stale_install"));
    reloaders.set(initial.id, reload);
    return {
      wake(install) { return desired.install_id === install ? activate() : Promise.reject(new Error("stale_install")); },
      update(descriptor) {
        const changed = descriptor.install_id !== desired.install_id;
        if (changed) desired = descriptor;
        if (flushing || host.active) {
          if (changed) void activate().catch(reason => error(initial.id, reason));
        } else if (!mounted || changed) {
          mount(desired);
        }
      },
      remove() {
        enabled = false; clearTimeout(idleTimer);
        if (reloaders.get(initial.id) === reload) reloaders.delete(initial.id);
        publication.value = undefined;
        clear?.(); clear = undefined; mounted = undefined;
        return host.unload();
      },
    };
  }

  let latest = new Map<string, AddonFrontendDescriptor>();
  function sync(id: string) {
    if (retiring.has(id)) return;
    const raw = latest.get(id);
    if (!raw) return;
    try {
      const descriptor = readWorkerDescriptor(raw);
      const record = records.get(id);
      if (record) record.update(descriptor);
      else records.set(id, create(descriptor));
    } catch (reason) { error(id, reason); }
  }
  const cleanupPending = new Map<string, Record>();
  return { wake(id: string, install: string) {
    if (latest.get(id)?.install_id !== install || retiring.has(id)) return;
    void records.get(id)?.wake(install).catch(reason => error(id, reason));
  }, reconcile(snapshot: ReadonlyMap<string, AddonFrontendDescriptor>) {
    latest = new Map([...snapshot].filter(([, descriptor]) => descriptor.sdk_version === 2));
    for (const [id, record] of records) {
      if (!latest.has(id)) { records.delete(id); cleanupPending.set(id, record); }
    }
    for (const [id, record] of cleanupPending) {
      if (retiring.has(id)) continue;
      const task = record.remove().then(() => {
        cleanupPending.delete(id);
        retiring.delete(id);
        sync(id);
      }, reason => { retiring.delete(id); error(id, reason); });
      retiring.set(id, task);
    }
    for (const id of latest.keys()) if (!cleanupPending.has(id)) sync(id);
  } };
}
