import type { Component } from "vue";
import { checkAddonAbort } from "./addonAbort.ts";
import { createAddonGenerationSlot } from "./addonGenerationSlot.ts";
import { isAddonJson, AddonSdkError, type AddonJson, type AddonCall } from "./addonJson.ts";
import { addonResource, startInWindowAddon, type InWindowKind, type InWindowHost } from "./startInWindowAddon.ts";

type Packs = Record<string, Record<string, string>>;
type Item = { id: string; title_key: string };
export interface InWindowDescriptor {
  id: string; install_id: string; entry_url: string; style_urls: string[]; display_name: string; hasBackend: boolean;
  contributions: { routes: Array<Item & { path: string }>; widgets: Item[] };
}
export interface AddonBackend {
  stopped: AbortSignal; publish(): Promise<void>; dispose(): Promise<void>; call: AddonCall;
}
export interface InWindowPublication {
  descriptor: InWindowDescriptor;
  readonly packs: Packs | undefined;
  component(kind: InWindowKind, id: string): Component;
  retain(): () => void; idle(): Promise<boolean>;
  call(method: string, params: AddonJson, signal: AbortSignal): Promise<AddonJson>;
}
export function readInWindowDescriptor(raw: { id: string; install_id?: string; entry_url: string; style_urls: string[]; display_name?: string; nativeBackend?: boolean; contributions?: unknown }): InWindowDescriptor {
  if (!raw.install_id || !raw.contributions || typeof raw.contributions !== "object") throw new AddonSdkError("invalid_descriptor");
  const root = `/v5/${raw.id}/${raw.install_id}/`;
  addonResource(raw.entry_url, root);
  for (const style of raw.style_urls) if (!addonResource(style, root).pathname.endsWith(".css")) throw new AddonSdkError("invalid_style");
  const { routes, widgets } = raw.contributions as Partial<InWindowDescriptor["contributions"]>;
  return { ...raw, display_name: raw.display_name ?? raw.id, install_id: raw.install_id, hasBackend: raw.nativeBackend === true, contributions: { routes: routes ?? [], widgets: widgets ?? [] } };
}

export function loadAddonStyles(urls: string[], signal: AbortSignal) {
  const stopped = new AbortController();
  const links = urls.map(href => {
    const link = document.createElement("link");
    link.rel = "stylesheet"; link.href = href; link.media = "not all";
    return link;
  });
  function dispose() { signal.removeEventListener("abort", dispose); stopped.abort(); for (const link of links) link.remove(); }
  signal.addEventListener("abort", dispose, { once: true });
  const ready = Promise.all(links.map(link => new Promise<void>((resolve, reject) => {
    link.onload = () => resolve(); link.onerror = () => reject(new AddonSdkError("style_load_failed"));
    document.head.append(link);
  }))).then(() => {});
  return { stopped: stopped.signal, ready, dispose, publish() { for (const link of links) link.media = "all"; } };
}

export interface InWindowDeps {
  prepare(descriptor: InWindowDescriptor, signal: AbortSignal): Promise<AddonBackend>;
  components: InWindowHost["components"];
  styles?: typeof loadAddonStyles;
  load?: (url: string) => Promise<unknown>;
  preflight?(descriptor: InWindowDescriptor): void;
}

export function createInWindowHost(deps: InWindowDeps, changed: (value?: InWindowPublication) => void) {
  const slot = createAddonGenerationSlot<InWindowPublication>(active => changed(active?.contributions), 45_000);
  // Failed ESM fetches may be cached by the WebView module map, even with no-store.
  // Retry at the same receipt-pinned path under a fresh URL; successful imports stay cached.
  let lastEntry: { url: string; attempt: number } | undefined;
  async function loadEntry(entry: string): Promise<unknown> {
    if (lastEntry?.url !== entry) lastEntry = { url: entry, attempt: 0 };
    const state = lastEntry;
    const url = new URL(entry);
    if (state.attempt) url.searchParams.set("retry", String(state.attempt));
    try { return await (deps.load ?? (url => import(/* @vite-ignore */ url)))(url.href); }
    catch (error) { state.attempt++; throw error; }
  }
  return {
    get active() { return slot.active?.contributions; },
    activate(descriptor: InWindowDescriptor, force = false) {
      if (!force && slot.active?.contributions.descriptor.install_id === descriptor.install_id) return Promise.resolve();
      let front: ReturnType<typeof startInWindowAddon>, styles: ReturnType<typeof loadAddonStyles>, backend: Promise<AddonBackend>;
      let packs: Packs | undefined, leases = 0, calls = 0, touched = Date.now();
      const quiet = () => !leases && !calls && Date.now() - touched >= 120_000 && slot.active?.contributions === publication;
      const publication: InWindowPublication = {
        descriptor, get packs() { return packs; },
        component: (kind, id) => front.component(kind, id),
        retain() {
          if (slot.active?.contributions !== publication) throw new AddonSdkError("generation_revoked");
          leases++; let open = true;
          return () => { if (open) { open = false; leases--; touched = Date.now(); } };
        },
        async idle() {
          if (!quiet()) return false;
          if (!descriptor.hasBackend) return true;
          const session = await backend;
          // Extension RPC goes through module_v5_call; this is not a Tauri command name.
          const idleMethod = "lifecycle.idle";
          return await session.call(idleMethod, {}, session.stopped) === true && quiet();
        },
        async call(method, params, signal) {
          checkAddonAbort(signal);
          if (slot.active?.contributions !== publication) throw new AddonSdkError("generation_revoked");
          if (!/^[a-zA-Z][a-zA-Z0-9_.-]{0,127}$/.test(method) || !isAddonJson(params) || method.startsWith("lifecycle.")) throw new AddonSdkError("invalid_request");
          calls++;
          try {
            const session = await backend; checkAddonAbort(signal);
            if (slot.active?.contributions !== publication) throw new AddonSdkError("generation_revoked");
            const value = await session.call(method, params, signal); checkAddonAbort(signal);
            if (slot.active?.contributions !== publication) throw new AddonSdkError("generation_revoked");
            return value;
          } finally { calls--; touched = Date.now(); }
        },
      };
      return slot.replace(publication, signal => {
        const { routes, widgets } = descriptor.contributions;
        const names = new Set([...routes.map(v => `route:${v.id}`), ...widgets.map(v => `widget:${v.id}`)]);
        front = startInWindowAddon(descriptor.entry_url, signal, names, deps.components, async (method, value, callSignal) => {
          checkAddonAbort(callSignal);
          if (method !== "i18n.register" || packs) throw new AddonSdkError("invalid_request");
          packs = readPacks(value); return null;
        }, loadEntry);
        return front;
      }, signal => {
        const stopped = new AbortController();
        const ready = Promise.resolve().then(() => {
          styles = (deps.styles ?? loadAddonStyles)(descriptor.style_urls, signal);
          backend = deps.prepare(descriptor, signal);
          return Promise.all([styles.ready, backend.then(session => {
            const stop = () => stopped.abort();
            session.stopped.addEventListener("abort", stop, { once: true });
            if (session.stopped.aborted) stop();
          })]);
        }).then(() => {});
        return { stopped: stopped.signal, ready, async dispose() {
          styles?.dispose();
          await (await backend?.catch(() => undefined))?.dispose();
        } };
      }, async () => {
        deps.preflight?.(descriptor);
        await (await backend).publish();
        styles.publish();
      }).then(({ cleanupErrors }) => {
        if (cleanupErrors.length) console.warn("[addons] previous generation cleanup incomplete", cleanupErrors);
      });
    },
    unload: slot.unload,
  };
}

function readPacks(value: AddonJson): Packs {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new AddonSdkError("invalid_request");
  const packs: Packs = Object.create(null);
  for (const [locale, entries] of Object.entries(value)) {
    if (!/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/.test(locale) || !entries || typeof entries !== "object" || Array.isArray(entries)) throw new AddonSdkError("invalid_request");
    const pack: Record<string, string> = Object.create(null);
    for (const [key, text] of Object.entries(entries)) {
      if (!/^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$/.test(key) || typeof text !== "string" || text.length > 2048) throw new AddonSdkError("invalid_request");
      pack[key] = text;
    }
    packs[locale] = pack;
  }
  return packs;
}
