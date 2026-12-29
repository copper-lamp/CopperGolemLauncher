// Installed addon ESM executes in the host WebView. Treat addon code as trusted.
// Only historical DLL addons receive the scoped import-time compatibility bridge.
import { watch, type Component } from "vue";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import type { RouteRecordRaw, Router } from "vue-router";
import { call } from "../api/core";
import { registerAddonI18n, translateAddon, useLocaleRef } from "../i18n";
import { registerSettings, type SettingsContribution } from "../services/settings-registry";
import { createAddonScope, type AddonScope } from "./addonScope";
import { activateSdkAddon, prepareNativeCapabilities } from "./addonSdkAdapter";
import { createAddonRouteRefresh } from "./addonRouteRefresh";
import { createInstalledExtensionRuntime } from "./inWindowRuntime";
import { IN_WINDOW_SDK } from "./startInWindowAddon";
import { registerModule, unregisterModule } from "./registry";

/** 内核 `modules_frontends` 返回的一项。 */
export interface AddonFrontendDescriptor {
  id: string;
  namespace: string;
  entry_url: string;
  style_urls: string[];
  /** From real manifest subscribe/publish declarations, dot-to-hyphen mapped. */
  frontend_events: string[];
  sdk_version: number | null;
  /** Present only for installed v4 addons with a native backend. */
  nativeBackend?: boolean;
  /** Install receipt identity; not a runtime token. */
  install_id?: string;
  /** Kernel-validated declarations for installed in-window SDK entries. */
  contributions?: unknown;
  display_name?: string;
}

/** 模块提交的登记内容（模块 id 由宿主绑定，模块无权声明）。 */
export interface AddonModuleRegistration {
  nav: {
    path: string;
    titleKey: string;
    icon: Component;
  };
  routes: RouteRecordRaw[];
}

/** 暴露给模块脚本的宿主桥。 */
export interface CopperHostBridge {
  /** 登记本模块的左导航入口与内容区路由。 */
  registerModule(registration: AddonModuleRegistration): void;
  registerSettings(section: SettingsContribution): Promise<() => void>;
  /** 调用**本模块自身**的命令。 */
  invoke(command: string, args?: unknown): Promise<unknown>;
  registerI18n(packs: Record<string, Record<string, string>>): void;
  t(key: string, params?: Record<string, string | number>): string;
  locale(): string;
  onLocaleChange(handler: (locale: string) => void): () => void;
  listen<T>(event: string, handler: (event: { payload: T }) => void): Promise<() => void>;
}

declare global {
  interface Window {
    __COPPER_HOST__?: CopperHostBridge;
  }
}

/** 单个模块的加载结果，供启动日志与自检使用。 */
export interface AddonFrontendLoadReport {
  id: string;
  loaded: boolean;
  error?: string;
}

export function fetchAddonFrontends(): Promise<AddonFrontendDescriptor[]> {
  return call<AddonFrontendDescriptor[]>("modules_frontends");
}

let runtime: Promise<AddonFrontendLoadReport[]> | undefined;
export function loadAddonFrontends(router: Router, devModuleId?: string): Promise<AddonFrontendLoadReport[]> {
  return runtime ??= startAddonRuntime(router, devModuleId);
}

function sameDescriptor(a: AddonFrontendDescriptor, b: AddonFrontendDescriptor): boolean {
  return a.namespace === b.namespace && a.entry_url === b.entry_url && a.sdk_version === b.sdk_version
    && a.install_id === b.install_id
    && (a.nativeBackend === true) === (b.nativeBackend === true)
    && JSON.stringify(a.style_urls) === JSON.stringify(b.style_urls)
    && JSON.stringify(a.frontend_events) === JSON.stringify(b.frontend_events);
}

async function startAddonRuntime(router: Router, devModuleId?: string): Promise<AddonFrontendLoadReport[]> {
  let desired = new Map<string, AddonFrontendDescriptor>();
  const attempts = new Map<string, { descriptor: AddonFrontendDescriptor; scope: AddonScope }>();
  const legacyExecutions = new Map<string, number>();
  const onRoutesChanged = createAddonRouteRefresh(router);
  const extensionRuntime = createInstalledExtensionRuntime(router, onRoutesChanged);
  let snapshotSeq = 0;
  let revision = 0;
  let worker: Promise<AddonFrontendLoadReport[]> | undefined;

  async function drain(): Promise<AddonFrontendLoadReport[]> {
    const reports: AddonFrontendLoadReport[] = [];
    let observed = -1;
    while (observed !== revision) {
      observed = revision;
      for (const descriptor of desired.values()) {
        const { id } = descriptor;
        if (descriptor.sdk_version === 2 || descriptor.sdk_version === IN_WINDOW_SDK) continue;
        if (attempts.has(id) || desired.get(id) !== descriptor) continue;
        const scope = createAddonScope(id);
        attempts.set(id, { descriptor, scope });
        try {
          const entry = addonAssetUrl(descriptor.entry_url, descriptor.install_id);
          if (descriptor.sdk_version === 1) {
            const module = await import(/* @vite-ignore */ entry.href);
            if (!scope.active) continue;
            const native = descriptor.nativeBackend === true ? await prepareNativeCapabilities(id, scope) : undefined;
            if (!scope.active) continue;
            injectStyles(descriptor, scope);
            activateSdkAddon(router, descriptor, module, scope, onRoutesChanged, native);
          } else if (descriptor.sdk_version === null && descriptor.nativeBackend !== true) {
            const execution = (legacyExecutions.get(entry.href) ?? 0) + 1;
            legacyExecutions.set(entry.href, execution);
            if (execution > 1) entry.searchParams.set("copper_activation", String(execution));
            injectStyles(descriptor, scope);
            window.__COPPER_HOST__ = legacyHost(descriptor, router, scope, onRoutesChanged);
            try { await import(/* @vite-ignore */ entry.href); }
            finally { delete window.__COPPER_HOST__; }
          } else {
            throw new Error("Unsupported addon SDK version: " + descriptor.sdk_version);
          }
          if (scope.active) reports.push({ id, loaded: true });
        } catch (error) {
          const wasActive = scope.active;
          scope.dispose();
          if (!wasActive) continue;
          const message = error instanceof Error ? error.message : String(error);
          console.warn("[addons] frontend failed", id, message);
          reports.push({ id, loaded: false, error: message });
        }
      }
    }
    // Clear the worker before yielding, so the next refresh always starts a drain.
    worker = undefined;
    return reports;
  }
  async function refresh(): Promise<AddonFrontendLoadReport[]> {
    const sequence = ++snapshotSeq;
    const descriptors = await fetchAddonFrontends();
    if (sequence !== snapshotSeq) return [];
    desired = new Map(descriptors.filter(({ id }) => id !== devModuleId).map(descriptor => {
      const previous = desired.get(descriptor.id);
      return [descriptor.id, previous && sameDescriptor(previous, descriptor) ? previous : descriptor];
    }));
    revision++;
    for (const [id, attempt] of attempts) {
      if (desired.get(id) !== attempt.descriptor) {
        attempt.scope.dispose();
        attempts.delete(id);
      }
    }
    extensionRuntime.reconcile(desired);
    if (!worker) worker = Promise.resolve().then(drain);
    return worker;
  }
  const changed = () => { void refresh().catch(error => console.warn("[addons] refresh failed", error)); };
  // Subscribe before fetching, and request another snapshot if an IPC listener
  // resolves after the deadline. That closes the gap without blocking startup.
  let timer: ReturnType<typeof setTimeout> | undefined;
  let initialized = false;
  await Promise.race([
    Promise.allSettled([
      listen("modules-changed", () => { if (initialized) changed(); }),
      listen<{ id: string; install: string }>("module-v5-wake", ({ payload }) => {
        if (initialized && typeof payload?.id === "string" && typeof payload.install === "string") extensionRuntime.wake(payload.id, payload.install);
      }),
      listen<Record<string, unknown>>("settings-changed", ({ payload }) => {
        if (initialized && Object.keys(payload).some(key => key.startsWith("modules.") && key.endsWith(".enabled"))) changed();
      }),
    ].map(subscription => subscription.then(() => { if (initialized) changed(); }))).then(results => {
      for (const result of results) if (result.status === "rejected") console.warn("[addons] observer failed", result.reason);
    }),
    new Promise<void>(resolve => { timer = setTimeout(resolve, 1000); }),
  ]);
  if (timer) clearTimeout(timer);
  initialized = true;
  return refresh();
}

function addonAssetUrl(raw: string, installId?: string): URL {
  const url = new URL(raw, window.location.href);
  if (installId) url.searchParams.set("copper_install", installId);
  return url;
}

function injectStyles(descriptor: AddonFrontendDescriptor, scope: AddonScope): void {
  for (const url of descriptor.style_urls) {
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = addonAssetUrl(url, descriptor.install_id).href;
    link.dataset.addonStyles = descriptor.id;
    document.head.appendChild(link);
    scope.own(() => link.remove());
  }
}

// Serialize legacy settings writes and unregistration across activation epochs.
// An old register/unregister request must never delete a newer registration.
const legacySettingsOps = new Map<string, Promise<unknown>>();
function settingsOp<T>(moduleId: string, operation: () => Promise<T>): Promise<T> {
  const tail = legacySettingsOps.get(moduleId) ?? Promise.resolve();
  const result = tail.then(operation);
  const settled = result.catch(() => undefined);
  legacySettingsOps.set(moduleId, settled);
  void settled.then(() => {
    if (legacySettingsOps.get(moduleId) === settled) legacySettingsOps.delete(moduleId);
  });
  return result;
}

function legacyHost(descriptor: AddonFrontendDescriptor, router: Router, scope: AddonScope, onRoutesChanged: () => void): CopperHostBridge {
  const { id: moduleId, namespace } = descriptor;
  let unregisterPack: (() => void) | undefined;
  return {
    registerSettings(section) {
      return settingsOp(moduleId, async () => {
        scope.assertActive();
        await invoke("settings_module_register", { moduleId, section });
        const unregister = () => invoke("settings_module_unregister", { moduleId, sectionId: section.id });
        try {
          scope.assertActive();
          const dispose = registerSettings({
            id: moduleId, namespace,
            t: key => translateAddon(namespace, key),
            read: key => invoke("settings_module_get", { moduleId, key }),
            write: (key, value) => invoke("settings_module_set", { moduleId, key, value }),
          }, section);
          return scope.own(() => {
            dispose();
            void settingsOp(moduleId, unregister).catch(error => console.warn("[addons] settings cleanup failed", error));
          });
        } catch (error) {
          await unregister();
          throw error;
        }
      });
    },
    registerI18n(packs) {
      scope.assertActive();
      unregisterPack?.();
      unregisterPack = scope.own(registerAddonI18n(namespace, packs));
    },
    t: (key, params) => translateAddon(namespace, key, params),
    locale: () => useLocaleRef().value,
    onLocaleChange(handler) {
      scope.assertActive();
      return scope.own(watch(useLocaleRef(), handler));
    },
    async listen<T>(event: string, handler: (event: { payload: T }) => void) {
      scope.assertActive();
      const allowed = descriptor.frontend_events?.some(pattern => pattern.endsWith("*")
        ? event.startsWith(pattern.slice(0, -1)) : pattern === event);
      if (!allowed || !/^[a-zA-Z0-9_:/-]+$/.test(event)) throw new Error("Event not declared by this module");
      const stop = await listen<T>(event, payload => { if (scope.active) handler(payload); });
      if (!scope.active) stop();
      return scope.own(stop);
    },
    registerModule(registration) {
      scope.assertActive();
      const names = new Set();
      const check = (routes: RouteRecordRaw[]): void => {
        for (const route of routes) {
          if (route.name != null && (router.hasRoute(route.name) || names.has(route.name))) throw new Error("Duplicate route name: " + String(route.name));
          if (route.name != null) names.add(route.name);
          if (route.children) check(route.children);
        }
      };
      check(registration.routes);
      registerModule({ id: moduleId, nav: { ...registration.nav, id: moduleId }, routes: registration.routes });
      scope.own(() => unregisterModule(moduleId));
      for (const route of registration.routes) {
        const remove = router.addRoute(route);
        scope.own(() => { remove(); onRoutesChanged(); });
      }
      onRoutesChanged();
    },
    invoke(command, args) {
      scope.assertActive();
      return invoke("module_invoke", { moduleId, command, args: args ?? null });
    },
  };
}
