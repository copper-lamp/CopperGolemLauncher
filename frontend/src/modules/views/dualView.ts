import { defineComponent, h, nextTick, onActivated, onDeactivated, onScopeDispose, ref, shallowRef, watch } from "vue";
import type { Router } from "vue-router";
import { t, useLocaleRef } from "../../i18n";
import CoButton from "../../components/ui/CoButton.vue";
import type { WorkerPublication, WorkerUiKind, WorkerDescriptor, WorkerWidgetDeclaration, ViewMethod } from "../addonWorkerHost";
import { WorkerSdkError, type WorkerJson } from "../addonWorkerProtocol";
import { mountDocument } from "./customDocument";
import { capabilities, environment, watchEnvironment } from "./viewEnvironment";
import { renderer } from "./hostRenderer";
import { updateTree, validateTree, type Tree } from "./hostTree";
import { fileAccess } from "./viewFiles";
import { setAddonBreadcrumbs } from "../registry";
import "./views.css";

type Data = Record<string, WorkerJson>;
type Item = WorkerWidgetDeclaration & { fallback_view?: string };
const uid = () => Array.from(crypto.getRandomValues(new Uint32Array(4)), n => n.toString(16).padStart(8, "0")).join("");
export function dualView(router: Router, d: WorkerDescriptor, kind: WorkerUiKind, item: Item,
  current: () => WorkerPublication | undefined, activate: () => Promise<void>) {
  return defineComponent({ name: "ExtensionView", setup() {
    const locale = useLocaleRef(), tree = shallowRef<Tree>(), frame = shallowRef<HTMLIFrameElement>();
    const state = ref("idle"), busy = ref(false), missing = ref(""), fallback = ref(false);
    let controller = new AbortController(), publication: WorkerPublication | undefined, viewId = "";
    let push: ((event: string, value: WorkerJson) => void) | undefined;
    let started = false, disposed = false, paused = false, serial = 0, refresh = 0, renderQueued = false;
    // Resolve only host-validated view IDs.
    const viewKey = () => (fallback.value ? item.fallback_view : item.view)!;
    let resyncPending = false;
    const spec = () => d.contributions.views![viewKey()];
    const context = () => environment(current()?.descriptor ?? d, [...spec().requires, ...(spec().optional ?? [])]);
    watch(() => router.currentRoute.value.query.entity, () => {
      if (kind === "route" && started && state.value === "custom" && router.currentRoute.value.meta.addonModuleId === d.id) void open();
    });
    const sendView = async (method: ViewMethod, params: Data, signal = controller.signal) => {
      signal.throwIfAborted();
      const generation = publication; const owned = controller.signal;
      if (!generation || current() !== generation || owned.aborted) throw new WorkerSdkError("generation_revoked");
      const pending = new AbortController();
      const cancel = () => pending.abort();
      owned.addEventListener("abort", cancel, { once: true });
      signal.addEventListener("abort", cancel, { once: true });
      try {
        const output = await generation.call(kind, item.id, method, { ...params, viewId, view: viewKey(), locale: locale.value }, pending.signal);
        owned.throwIfAborted(); signal.throwIfAborted(); return output;
      } finally {
        owned.removeEventListener("abort", cancel); signal.removeEventListener("abort", cancel);
      }
    };
    const host = renderer(async (nodeId, event, payload) => {
      if (busy.value || !tree.value) return false;
      const generation = serial, previous = tree.value; busy.value = true;
      try {
        const out = await sendView("ui.event", { nodeId, event, payload, revision: previous.revision, operationKey: uid() });
        if (generation !== serial) return false;
        if (out && typeof out === "object" && !Array.isArray(out) && typeof out.navigate === "string") {
          const route = d.contributions.routes.find(r => r.id === out.navigate);
          if (!route) throw new WorkerSdkError("route_denied");
          await router.push({ path: route.path, query: typeof out.entity === "string" ? { entity: out.entity.slice(0, 128) } : {} }); return true;
        }
        if (tree.value !== previous) { await sync(); return false; }
        tree.value = updateTree(previous, out); ++refresh; return true;
      } catch (e) {
        if (generation === serial && e instanceof WorkerSdkError && e.code === "stale_revision") await sync();
        else if (generation === serial) state.value = "error";
        return false;
      } finally {
        if (generation === serial) {
          busy.value = false;
          if (resyncPending) { resyncPending = false; void sync(); }
        }
      }
    }, (params, signal) => sendView("ui.range", { ...params, revision: tree.value?.revision ?? 0 }, signal), name => {
      const descriptor = publication?.descriptor ?? d;
      return new URL(`/v5/${descriptor.id}/${descriptor.install_id}/${name}`, descriptor.entry_url).href;
    });
    async function sync() {
      const turn = ++refresh, id = viewId;
      try {
        const next = await sendView("ui.open", { environment: context() });
        if (turn === refresh && id === viewId) { tree.value = validateTree(next, id); state.value = "host"; }
      } catch { if (turn === refresh && id === viewId) state.value = "error"; }
    }
    function close() {
      ++serial; ++refresh; resyncPending = false;
      if (publication && current() === publication && viewId) void publication.call(kind, item.id, "ui.close", { viewId }, new AbortController().signal).catch(() => {});
      controller.abort(); push = undefined; publication = undefined; tree.value = undefined; busy.value = false; viewId = ""; host.clear();
    }
    async function open() {
      close(); if (disposed) return;
      const attempt = serial, signal = (controller = new AbortController()).signal;
      state.value = "loading"; started = true;
      try {
        const v = spec(), caps = capabilities(current()?.descriptor ?? d);
        missing.value = ["ui." + v.renderer, ...v.requires].find(c => caps[c] !== "supported") ?? "";
        if (missing.value) { state.value = "unsupported"; return; }
        if (!current()) await activate();
        signal.throwIfAborted(); publication = current(); if (!publication) throw new Error("inactive");
        viewId = uid();
        signal.addEventListener("abort", publication.retain(), { once: true });
        for (const topic of v.topics) {
          const off = publication.subscribe(topic, value => {
            if (paused || signal.aborted) return;
            if (v.renderer === "custom") push?.("topic", { topic, value });
            else if (!renderQueued) {
              renderQueued = true;
              requestAnimationFrame(() => {
                renderQueued = false;
                if (!paused && !signal.aborted) { if (busy.value) resyncPending = true; else void sync(); }
              });
            }
          });
          signal.addEventListener("abort", off, { once: true });
        }
        if (v.renderer === "host") { await sync(); return; }
        state.value = "custom"; await nextTick(); signal.throwIfAborted();
        if (!frame.value || !v.entry) throw new Error("missing_document");
        const entity = router.currentRoute.value.query.entity;
        const files = fileAccess(signal, t("extensionView.pick", {module:d.id}), t("extensionView.close"));
        let clearCrumbs: (() => void) | undefined;
        signal.addEventListener("abort", () => clearCrumbs?.(), { once: true });
        const send = await mountDocument(frame.value, publication.descriptor, v.entry, async (method, args, abort) => {
          if (signal.aborted || current() !== publication) throw new WorkerSdkError("view_revoked");
          if (paused && method !== "environment" && method !== "command") throw new WorkerSdkError("view_paused");
          if (method === "environment") return context();
          if (method.startsWith("file.") && (v.requires.includes("ui.files") || v.optional?.includes("ui.files")) && caps["ui.files"] === "supported") {
            return files(method, args, abort);
          }
          if (method === "breadcrumbs" && kind === "route" && router.currentRoute.value.meta.addonModuleId === d.id) {
            if (!Array.isArray(args) || args.length > 8) throw new WorkerSdkError("invalid_request");
            const crumbs = args.map(crumb => {
              if (!crumb || typeof crumb !== "object" || Array.isArray(crumb) || typeof crumb.title !== "string" || crumb.title.length > 80) throw new WorkerSdkError("invalid_request");
              const target = d.contributions.routes.find(r => r.id === crumb.route);
              if (crumb.route && !target) throw new WorkerSdkError("route_denied");
              return { title: crumb.title, navigate: target ? () => { if (!signal.aborted) void router.push(target.path); } : undefined };
            });
            clearCrumbs?.(); clearCrumbs = setAddonBreadcrumbs(d.id, crumbs); return null;
          }
          if (method === "snapshot") return sendView("ui.snapshot", { entity: typeof entity === "string" ? entity : null }, abort);
          if (method !== "command" || !args || typeof args !== "object" || Array.isArray(args) || typeof args.name !== "string"
            || !v.commands.includes(args.name)) throw new WorkerSdkError("command_denied");
          const cmd = d.contributions.commands?.find(c => c.id === args.name);
          if (paused && !cmd?.allow_suspended) throw new WorkerSdkError("view_paused");
          if (!cmd || cmd.dangerous) throw new WorkerSdkError("host_confirmation_required");
          return sendView("ui.command", { name: args.name, params: args.params ?? null, operationKey: uid() }, abort);
        }, signal, () => { if (serial === attempt) { close(); state.value = "error"; } });
        signal.throwIfAborted(); push = send;
        watchEnvironment(() => send("environment", context()), signal);
      } catch { if (attempt === serial) { close(); state.value = "error"; } }
    }
    function pause(value: boolean) {
      paused = value; if (!publication) return;
      push?.("visibility", !value);
      void sendView(value ? "ui.suspend" : "ui.resume", {}).catch(() => {});
      if (!value && state.value === "host") { if (busy.value) resyncPending = true; else void sync(); }
    }
    onDeactivated(() => pause(true)); onActivated(() => { if (paused) pause(false); });
    const visibility = () => pause(document.hidden); document.addEventListener("visibilitychange", visibility);
    watch(current, (now, old) => {
      if (!started || !old || now === old) return;
      if (!now) { close(); state.value = "error"; }
      else if (spec().renderer === "custom") { close(); state.value = "consent"; }
      else void open();
    });
    watch(locale, () => { if (push) push("environment", context()); else if (tree.value) void sync(); });
    onScopeDispose(() => { disposed = true; document.removeEventListener("visibilitychange", visibility); close(); });
    if (spec().renderer === "custom") state.value = "consent";
    else if (kind !== "widget") void open();
    const button = (key: string, click: () => void) => h(CoButton, { onClick: click }, () => t("extensionView." + key));
    return () => {
      if (state.value === "host" && tree.value) return host.render(tree.value, busy.value);
      if (state.value === "custom") return h("iframe", { key: viewId, ref: frame, sandbox: "allow-scripts", class: "cgl-custom", title: d.display_name ?? d.id });
      if (state.value === "idle") return button("expand", () => void open());
      if (state.value === "loading") return h("p", { role: "status" }, t("extensionView.loading"));
      if (state.value === "consent") return h("section", [h("p", t("extensionView.custom")), button("open", () => void open())]);
      return h("section", { role: "alert" }, [h("p", missing.value ? t("extensionView.unsupported", { name: missing.value }) : t("extensionView.failure")),
        button("retry", () => void open()), !fallback.value && item.fallback_view ? button("fallback", () => { fallback.value = true; void open(); }) : null]);
    };
  } });
}
