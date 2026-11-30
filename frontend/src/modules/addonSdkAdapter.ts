import { effectScope, readonly } from "vue";
import { Puzzle } from "@lucide/vue";
import { listen } from "@tauri-apps/api/event";
import type { Router } from "vue-router";
import { call } from "../api/core";
import { homeVersionsList, type VersionView } from "../api/home";
import { hasIpcBridge } from "../boot";
import { registerAddonI18n, translateAddon, useLocaleRef } from "../i18n";
import { registerAddonSettingsSection } from "../services/settings-registry";
import { themeState } from "../theme";
import type { AddonFrontendDescriptor } from "./addonRuntime";
import type { AddonScope } from "./addonScope";
import type { ActivateAddonV1, AddonEventsV1, AddonJson, CopperCapabilitiesV1, CopperHostSdkV1, LauncherInstanceV1 } from "./hostSdkV1";
import { registerAddonNav } from "./registry";

const titlebarTarget = "#copper-titlebar-actions";
const idPattern = /^[a-zA-Z0-9_-]{1,64}$/;
const publicEvents = new Set<keyof AddonEventsV1>(["version-installed", "version-removed", "versions-changed"]);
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

export function activateSdkAddon(
  router: Router,
  descriptor: AddonFrontendDescriptor,
  entry: unknown,
  scope: AddonScope,
  onRoutesChanged: () => void,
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
  const requestCapability = <T>(capability: "storage.get" | "storage.set" | "intent.request", params: Record<string, AddonJson>) =>
    call<T>("module_frontend_capability", { moduleId: id, capability, params });
  const capabilities: CopperCapabilitiesV1 = {
    launcher: { listInstances: () => current(async () => (await homeVersionsList()).map(toPublicInstance)) },
    storage: {
      get: (key) => current(async () => (await requestCapability<{ value: AddonJson }>("storage.get", { key })).value),
      set: (key, value) => current(async () => { await requestCapability<{ stored: true }>("storage.set", { key, value }); }),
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
      titlebarTarget,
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
