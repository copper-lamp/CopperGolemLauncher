import { effectScope, readonly } from "vue";
import { Puzzle } from "@lucide/vue";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import type { Router } from "vue-router";
import { call } from "../api/core";
import { homeVersionsList, type VersionView } from "../api/home";
import { hasIpcBridge } from "../boot";
import { registerAddonI18n, translateAddon, useLocaleRef } from "../i18n";
import { registerAddonSettingsSection } from "../services/settings-registry";
import { themeState } from "../theme";
import type { AddonFrontendDescriptor } from "./addonRuntime";
import type { AddonScope } from "./addonScope";
import type { ActivateAddonV1, AddonEventsV1, AddonJson, CopperCapabilitiesV1, CopperHostSdkV1, LauncherInstanceV1, ModuleBackendErrorV1, NativeCredentialStatusV1, NativeScopeV1 } from "./hostSdkV1";
import { registerAddonNav, setAddonBreadcrumbs } from "./registry";
import { registerAddonHomeWidget } from "./homeWidgetRegistry";
import { showToast } from "../composables/useToast";
import { gameCatalog, registerVersionSource, toPublicManifest } from "./addonExtensions";
import { gameInstall, gameLoaders } from "./game-download/api";
import CoButton from "../components/ui/CoButton.vue";
import CoBadge from "../components/ui/CoBadge.vue";
import CoSelect from "../components/ui/CoSelect.vue";
import CoSwitch from "../components/ui/CoSwitch.vue";
import CoTextField from "../components/ui/CoTextField.vue";
import CoSegmented from "../components/ui/CoSegmented.vue";
import CoProgress from "../components/ui/CoProgress.vue";
import CoPagination from "../components/ui/CoPagination.vue";
import CoTabStrip from "../components/ui/CoTabStrip.vue";
import CoSkeleton from "../components/ui/CoSkeleton.vue";
import CoRingProgress from "../components/ui/CoRingProgress.vue";
import CoNumberWheel from "../components/ui/CoNumberWheel.vue";
import CoDropdown from "../components/ui/CoDropdown.vue";
import CoInstanceSelect from "../components/ui/CoInstanceSelect.vue";

const titlebarTarget = "#copper-titlebar-actions";
const idPattern = /^[a-zA-Z0-9_-]{1,64}$/;
const publicEvents = new Set<keyof AddonEventsV1>(["version-installed", "version-removed", "versions-changed"]);
const hostComponents = { CoButton, CoBadge, CoSelect, CoSwitch, CoTextField, CoSegmented, CoProgress, CoPagination, CoTabStrip, CoSkeleton, CoRingProgress, CoNumberWheel, CoDropdown, CoInstanceSelect };
const locale = readonly(useLocaleRef());
const theme = readonly(themeState);

function toPublicInstance(version: VersionView): LauncherInstanceV1 {
  return {
    name: version.name,
    gameVersion: version.game_version,
    versionType: version.version_type,
    isAndroid: version.is_android,
  };
}

const NATIVE_DEFAULT_TIMEOUT_MS = 15_000;
const NATIVE_MAX_TIMEOUT_MS = 60_000;
const NATIVE_BRIDGE_GRACE_MS = 10_000;

function backendError(code: string, message: string): ModuleBackendErrorV1 {
  return Object.assign(new Error(message), { name: "ModuleBackendError", code });
}

async function nativeInvoke<T>(command: string, args: Record<string, unknown>): Promise<T> {
  if (!hasIpcBridge()) throw backendError("native_transport_unavailable", "The native host bridge is unavailable");
  try {
    // The native endpoints use {code,message}, not the shared CommandError envelope.
    return await invoke<T>(command, args);
  } catch (error) {
    if (typeof error === "object" && error !== null && "code" in error && "message" in error
        && typeof error.code === "string" && typeof error.message === "string") {
      throw backendError(error.code, error.message);
    }
    throw backendError("native_transport_failed", "The native host command failed");
  }
}

function newRequestId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  // getRandomValues is also available in WebViews without a secure origin.
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

type NativeCapabilities = Required<Pick<CopperCapabilitiesV1, "moduleBackend" | "nativeAccess">>;

function publicScope({ handle, kind, lifetime, workspaceId }: NativeScopeV1): NativeScopeV1 {
  return { handle, kind, lifetime, ...(workspaceId === undefined ? {} : { workspaceId }) };
}

/** Mint a frontend activation, not a process. The first authorized backend call starts it. */
export async function prepareNativeCapabilities(moduleId: string, scope: AddonScope): Promise<NativeCapabilities> {
  const inactive = () => backendError("inactive", "This module frontend activation is no longer active");
  const release = (activation: string) => {
    void nativeInvoke("module_native_deactivate", { activation }).catch((error: ModuleBackendErrorV1) => {
      console.warn("[addons] native activation cleanup failed", moduleId, error.code);
    });
  };
  const activation = await new Promise<string>((resolve, reject) => {
    let abandoned = false;
    const abandon = (error: ModuleBackendErrorV1) => { abandoned = true; reject(error); };
    const timer = setTimeout(() => abandon(backendError("native_transport_timeout", "The native host did not issue an activation")), NATIVE_BRIDGE_GRACE_MS);
    const dispose = scope.own(() => {
      clearTimeout(timer);
      abandon(inactive());
    });
    const settle = () => { if (scope.active) dispose(); };
    void nativeInvoke<string>("module_native_activate", { moduleId }).then(token => {
      if (typeof token !== "string" || token.length === 0) {
        reject(backendError("native_transport_failed", "The native host returned an invalid activation"));
      } else if (abandoned || !scope.active) {
        release(token);
      } else {
        resolve(token);
      }
      settle();
    }, error => { reject(error); settle(); });
  });
  if (!scope.active) { release(activation); throw inactive(); }
  scope.own(() => release(activation));

  const grant = async <T>(command: string, args: Record<string, unknown> = {}): Promise<T> => {
    if (!scope.active) throw inactive();
    return new Promise<T>((resolve, reject) => {
      // Interactive OS prompts can legitimately stay open. Revoke the SDK's
      // pending promise on disposal without trying to close the system dialog.
      let disposed = false;
      const detach = scope.own(() => { disposed = true; reject(inactive()); });
      const finish = (settle: () => void) => { if (!disposed) { settle(); detach(); } };
      void nativeInvoke<T>(command, { ...args, activation }).then(
        value => finish(() => resolve(value)), error => finish(() => reject(error)),
      );
    });
  };
  const credential = async (command: string, key: string): Promise<NativeCredentialStatusV1> => {
    const { configured } = await grant<NativeCredentialStatusV1>(command, { key });
    return { configured };
  };
  const moduleBackend: NativeCapabilities["moduleBackend"] = {
    async call(method, params, options = {}) {
      if (!scope.active) throw inactive();
      const { signal, timeoutMs } = options;
      const cancelled = () => backendError("cancelled", "The native call was cancelled");
      if (signal?.aborted) throw cancelled();
      if (timeoutMs !== undefined && (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > NATIVE_MAX_TIMEOUT_MS)) {
        throw backendError("invalid_request", "timeoutMs must be an integer from 1 to 60000");
      }
      const requestId = newRequestId();
      const request = { activation, requestId };
      return new Promise<AddonJson>((resolve, reject) => {
        let settled = false;
        const finish = (complete: () => void) => {
          if (settled) return;
          settled = true;
          detach();
          complete();
        };
        const cancel = () => { void nativeInvoke("module_native_cancel", request).catch(() => { /* best effort */ }); };
        const abort = () => finish(() => { cancel(); reject(cancelled()); });
        // The kernel owns the requested deadline. This later timer only covers
        // a stalled bridge and never masks an ordinary host timeout/error.
        const timer = setTimeout(() => finish(() => {
          cancel();
          reject(backendError("native_transport_timeout", "The native host did not answer the call"));
        }), (timeoutMs ?? NATIVE_DEFAULT_TIMEOUT_MS) + NATIVE_BRIDGE_GRACE_MS);
        const detach = scope.own(() => {
          clearTimeout(timer);
          signal?.removeEventListener("abort", abort);
          if (!settled) {
            settled = true;
            reject(inactive());
          }
        });
        signal?.addEventListener("abort", abort, { once: true });
        void nativeInvoke<AddonJson>("module_native_call", {
          ...request, method, params, ...(timeoutMs === undefined ? {} : { timeoutMs }),
        }).then(value => finish(() => resolve(value)), error => finish(() => reject(error)));
      });
    },
  };
  return {
    moduleBackend,
    nativeAccess: {
      selectScope: async (kind, lifetime) => publicScope(await grant<NativeScopeV1>("native_select_scope", { kind, lifetime })),
      listWorkspaces: async () => (await grant<NativeScopeV1[]>("native_list_workspaces")).map(publicScope),
      revokeScope: async handle => { await grant("native_revoke_scope", { handle }); },
      openBrowser: async url => { await grant("native_open_browser", { url }); },
      credentialStatus: key => credential("native_credential_status", key),
      setCredential: key => credential("native_set_credential", key),
      deleteCredential: key => credential("native_delete_credential", key),
    },
  };
}

export function activateSdkAddon(
  router: Router,
  descriptor: AddonFrontendDescriptor,
  entry: unknown,
  scope: AddonScope,
  onRoutesChanged: () => void,
  native?: NativeCapabilities,
): void {
  const activate = (entry as { activate?: ActivateAddonV1 } | undefined)?.activate;
  if (typeof activate !== "function") throw new Error("SDK v1 entry must export named activate(host)");
  const { id, namespace } = descriptor;
  const effects = effectScope(true);
  scope.own(() => effects.stop());

  // A request already delivered to Rust cannot be cancelled. Discard completion
  // for a stale activation and reject new work on that activation's handle.
  const current = async <T>(request: () => Promise<T>): Promise<T> => {
    scope.assertActive();
    const result = await request();
    scope.assertActive();
    return result;
  };
  const requestCapability = <T>(capability: "storage.get" | "storage.set" | "storage.remove" | "storage.list" | "intent.request", params: Record<string, AddonJson>) =>
    call<T>("module_frontend_capability", { moduleId: id, capability, params });
  const capabilities: CopperCapabilitiesV1 = {
    ...native,
    launcher: { listInstances: () => current(async () => (await homeVersionsList()).map(toPublicInstance)) },
    storage: {
      get: (key) => current(async () => (await requestCapability<{ value: AddonJson }>("storage.get", { key })).value),
      set: (key, value) => current(async () => { await requestCapability<{ stored: true }>("storage.set", { key, value }); }),
      remove: (key) => current(async () => (await requestCapability<{ removed: boolean }>("storage.remove", { key })).removed),
      list: (prefix) => current(async () => (await requestCapability<{ keys: string[] }>("storage.list", { prefix: prefix ?? "" })).keys),
    },
    game: {
      listVersions: () => current(async () => toPublicManifest(await gameCatalog())),
      loaders: (versionId) => current(async () => {
        const options = await gameLoaders(versionId);
        return { lipAvailable: options.lip_available, versions: options.loaders.map(loader => ({ version: loader.version, compatible: loader.compatible })) };
      }),
      install: (versionId, instanceName, loader) => current(async () => gameInstall(versionId, instanceName, loader)),
    },
    events: {
      on(event, handler) {
        scope.assertActive();
        if (!publicEvents.has(event)) throw new Error("Unsupported addon event: " + event);
        let cancelled = false;
        let unlisten: (() => void) | undefined;
        const dispose = scope.own(() => { cancelled = true; unlisten?.(); });
        void listen<AddonEventsV1[typeof event]>(event, ({ payload }) => {
          if (!cancelled && scope.active) effects.run(() => handler(payload));
        }).then((stop) => {
          if (cancelled) stop();
          else unlisten = stop;
        }).catch((error) => {
          dispose();
          if (scope.active) console.warn("[addons] event listener failed", id, event, error);
        });
        return dispose;
      },
    },
    intents: {
      request(intent) {
        if (intent !== "instances.list") return Promise.reject(new Error("Unsupported addon intent: " + intent));
        return current(async () => (await requestCapability<{ result: VersionView[] }>("intent.request", { intent, payload: null })).result.map(toPublicInstance));
      },
    },
  };
  const host: CopperHostSdkV1 = {
    moduleId: id,
    sdkVersion: 1,
    onCleanup(cleanup) { scope.own(cleanup); },
    getCapability(name, version) {
      scope.assertActive();
      if (version === 1 && hasIpcBridge() && Object.prototype.hasOwnProperty.call(capabilities, name)) return capabilities[name];
    },
    ui: {
      components: Object.freeze(hostComponents),
      registerExtension(point, extension) {
        scope.assertActive();
        if (point === "game.version-source") return scope.own(registerVersionSource(id, extension));
        throw new Error("Unsupported addon extension point: " + point);
      },
      titlebarTarget,
      setBreadcrumbs(items) {
        scope.assertActive();
        return scope.own(setAddonBreadcrumbs(id, items));
      },
      addRoute({ id: routeId, path, component, title, icon }) {
        scope.assertActive();
        const base = "/modules/" + id;
        if (!idPattern.test(routeId) || (path !== base && (!path.startsWith(base + "/") || !path.slice(base.length + 1).split("/").every(segment => idPattern.test(segment))))) {
          throw new Error("Addon routes must be static paths under " + base);
        }
        const name = "addon:" + id + ":" + routeId;
        if (router.hasRoute(name) || router.getRoutes().some(route => route.path.toLowerCase() === path.toLowerCase())) throw new Error("Duplicate addon route: " + path);
        const titleText = typeof title === "function" ? title : () => title;
        const removeRoute = router.addRoute({ name, path, component, meta: { addonModuleId: id, addonTitle: titleText } });
        try {
          const removeNav = registerAddonNav({ id: name, moduleId: id, path, title: titleText, icon: icon ?? Puzzle });
          onRoutesChanged();
          return scope.own(() => { removeNav(); removeRoute(); onRoutesChanged(); });
        } catch (error) {
          removeRoute();
          throw error;
        }
      },
      addHomeWidget(widget) {
        scope.assertActive();
        return scope.own(registerAddonHomeWidget(id, widget));
      },
      addSettingsSection(section) {
        scope.assertActive();
        return scope.own(registerAddonSettingsSection(id, section));
      },
    },
    i18n: {
      locale,
      register(packs) {
        scope.assertActive();
        return scope.own(registerAddonI18n(namespace, packs));
      },
      t: (key, params) => translateAddon(namespace, key, params),
    },
    theme,
    toast(message, kind) {
      // 模块与内核共用同一条吐司队列，位置、时长与配色一致。
      showToast(String(message), kind === "error" || kind === "success" ? kind : "info");
    },
  };
  const result: unknown = effects.run(() => activate(host));
  if (typeof result === "function") scope.own(result as () => void);
  else if (result !== undefined) {
    // Consume late promise rejection while rolling back immediately. An async
    // activate cannot reliably delimit reversible activation work.
    void Promise.resolve(result).catch((error) => console.warn("[addons] async activate rejected", id, error));
    throw new Error("SDK v1 activate(host) must return void or a cleanup function synchronously");
  }
}
