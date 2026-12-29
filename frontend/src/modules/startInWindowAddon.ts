import type { Component } from "vue";
import type { addonUiComponents } from "./addonUiComponents";
import { checkAddonAbort } from "./addonAbort.ts";
import { isAddonJson, AddonSdkError, type AddonJson, type AddonCall } from "./addonJson.ts";

export const IN_WINDOW_SDK = 3;
export type InWindowKind = "route" | "widget";
export interface InWindowView {
  readonly locale: string;
  readonly signal: AbortSignal;
  call(method: string, params: AddonJson): Promise<AddonJson>;
}
export interface InWindowHost {
  readonly components: typeof addonUiComponents;
  registerView(kind: InWindowKind, id: string, component: Component): void;
  registerI18n(packs: AddonJson): Promise<void>;
}

export function addonResource(raw: string, root: string): URL {
  const url = new URL(raw);
  if (!((url.protocol === "http:" && url.host === "cglmod.localhost") || (url.protocol === "cglmod:" && url.host === "localhost"))
    || !url.pathname.startsWith(root) || url.username || url.password || url.hash || url.search) throw new AddonSdkError("invalid_entry");
  return url;
}

/** Dispose releases per-activation registrations; ESM remains browser-cached. */
export function startInWindowAddon(entry: string, signal: AbortSignal, declared: ReadonlySet<string>, components: InWindowHost["components"],
  dispatch: AddonCall, load: (url: string) => Promise<unknown> = url => import(/* @vite-ignore */ url)) {
  const lifetime = new AbortController();
  const views = new Map<string, Component>();
  let initialized = false;
  function dispose() { signal.removeEventListener("abort", dispose); lifetime.abort(); views.clear(); }
  signal.addEventListener("abort", dispose, { once: true });
  if (signal.aborted) dispose();
  const host: InWindowHost = Object.freeze({
    components,
    registerView(kind: InWindowKind, id: string, component: Component) {
      const key = `${kind}:${id}`;
      if (initialized || lifetime.signal.aborted || !declared.has(key) || views.has(key)
        || (!component || (typeof component !== "object" && typeof component !== "function"))) throw new AddonSdkError("invalid_view");
      views.set(key, component);
    },
    async registerI18n(packs: AddonJson) {
      if (initialized || lifetime.signal.aborted || !isAddonJson(packs)) throw new AddonSdkError("invalid_request");
      await dispatch("i18n.register", packs, lifetime.signal);
    },
  });
  const ready = Promise.resolve().then(async () => {
    checkAddonAbort(lifetime.signal);
    let addon: unknown;
    try { addon = await load(entry); } catch { throw new AddonSdkError("entry_import_failed"); }
    checkAddonAbort(lifetime.signal);
    if (!addon || typeof addon !== "object" || !("initialize" in addon) || typeof addon.initialize !== "function") throw new AddonSdkError("invalid_entry");
    await addon.initialize(host);
    checkAddonAbort(lifetime.signal);
    if (views.size !== declared.size) throw new AddonSdkError("missing_view");
    initialized = true;
  });
  return { ready, stopped: lifetime.signal, dispose,
    component(kind: InWindowKind, id: string): Component {
      if (!initialized || lifetime.signal.aborted) throw new AddonSdkError("generation_revoked");
      const component = views.get(`${kind}:${id}`);
      if (!component) throw new AddonSdkError("invalid_view");
      return component;
    },
  };
}
