import { defineComponent, h, onScopeDispose, ref, watch, type Component } from "vue";
import type { Router } from "vue-router";
import { Puzzle } from "@lucide/vue";
import CoButton from "../components/ui/CoButton.vue";
import CoTextField from "../components/ui/CoTextField.vue";
import { t, useLocaleRef } from "../i18n";
import { registerAddonNav } from "./registry";
import { registerAddonHomeWidget } from "./homeWidgetRegistry";
import type { WorkerDescriptor, WorkerPublication, WorkerUiKind } from "./addonWorkerHost";
import { workerIdPattern, type WorkerJson } from "./addonWorkerProtocol";
import { registerAddonSettingsSection } from "../services/settings-registry";
import { dualView } from "./views/dualView";
import { registerVersionSource } from "./addonExtensions";
import { attachHooks } from "./views/gameHooks";
import { installCommands } from "./views/commands";
import "./addonWorkerUi.css";

export type UiNode = { kind: "text"; text: string }
  | { kind: "button"; label: string; action: string }
  | { kind: "input"; id: string; label: string; type: "text" | "password"; value: string };

export function readUiView(value: WorkerJson): UiNode[] {
  if (!value || typeof value !== "object" || Array.isArray(value) || !Array.isArray(value.nodes) || value.nodes.length > 64) throw new Error("invalid_ui");
  const ids = new Set<string>();
  const string = (input: WorkerJson | undefined, limit: number): string => {
    if (typeof input !== "string" || input.length > limit) throw new Error("invalid_ui");
    return input;
  };
  return value.nodes.map(node => {
    if (!node || typeof node !== "object" || Array.isArray(node)) throw new Error("invalid_ui");
    if (node.kind === "text") return { kind: "text", text: string(node.text, 4096) };
    if (node.kind === "button") {
      const action = string(node.action, 64);
      if (!workerIdPattern.test(action)) throw new Error("invalid_ui");
      return { kind: "button", action, label: string(node.label, 256) };
    }
    if (node.kind === "input" && (node.type === "text" || node.type === "password")) {
      const id = string(node.id, 64);
      if (!workerIdPattern.test(id) || ids.has(id)) throw new Error("invalid_ui");
      ids.add(id);
      return { kind: "input", id, label: string(node.label, 256), type: node.type, value: string(node.value ?? "", 4096) };
    }
    throw new Error("invalid_ui");
  });
}

/** Host component; package content stays data even when it contains markup. */
function makeView(kind: WorkerUiKind, id: string, current: () => WorkerPublication | undefined, activate: () => Promise<void>): Component {
  return defineComponent({
    name: "InstalledWorkerView",
    setup() {
      const locale = useLocaleRef();
      const nodes = ref<UiNode[]>([]);
      const values = ref<Record<string, string>>(Object.create(null));
      const status = ref<"loading" | "failed" | "ready">("loading");
      const busy = ref(false);
      let render: AbortController | undefined;
      let action: AbortController | undefined;
      let mounted = true;
      const requested = ref(kind !== "widget");
      let release: (() => void) | undefined;
      async function refresh(activateMissing = false, preserveDraft = false) {
        render?.abort();
        const abort = new AbortController();
        render = abort;
        nodes.value = [];
        const draft = preserveDraft ? values.value : undefined;
        values.value = Object.create(null);
        status.value = "loading";
        try {
          if (activateMissing && !current()) await activate();
          if (abort.signal.aborted || !mounted) return;
          const publication = current();
          if (!publication) throw new Error("generation_inactive");
          release ??= publication.retain();
          const view = readUiView(await publication.call(kind, id, "ui.render", { locale: locale.value }, abort.signal));
          if (abort.signal.aborted || current() !== publication) return;
          nodes.value = view;
          for (const node of view) if (node.kind === "input") values.value[node.id] = draft?.[node.id] ?? node.value;
          status.value = "ready";
        } catch { if (!abort.signal.aborted && mounted) status.value = "failed"; }
      }
      async function run(command: string) {
        const publication = current();
        if (!publication || busy.value || status.value !== "ready") return;
        const abort = new AbortController();
        action = abort;
        busy.value = true;
        try {
          const submitted = { ...values.value };
          for (const node of nodes.value) {
            if (node.kind !== "input" || node.type !== "password") continue;
            if (command === "refresh") delete submitted[node.id];
            values.value[node.id] = "";
          }
          await publication.call(kind, id, "ui.action", { action: command, locale: locale.value, values: submitted }, abort.signal);
          if (!abort.signal.aborted && current() === publication) await refresh();
        } catch { if (!abort.signal.aborted && current() === publication) status.value = "failed"; }
        finally { if (action === abort) { action = undefined; busy.value = false; } }
      }
      watch([current, locale], (_values, [previous]) => {
        if (!requested.value) return;
        if (current() !== previous) { action?.abort(); release?.(); release = undefined; }
        void refresh(false, current() === previous);
      });
      onScopeDispose(() => { mounted = false; release?.(); render?.abort(); action?.abort(); });
      if (requested.value) void refresh(true);
      return () => !requested.value ? h(CoButton, { onClick: () => { requested.value = true; void refresh(true); } }, () => t("extensionView.expand")) : h("section", { class: "worker-addon-view", "aria-busy": status.value === "loading" || busy.value }, [
        status.value === "loading" ? h("p", { role: "status" }, t("extensionView.loading")) : null,
        status.value === "failed" ? h("div", [h("p", { role: "alert" }, t("extensionView.failure")),
          h(CoButton, { onClick: () => void refresh(true) }, () => t("extensionView.retry"))]) : null,
        ...nodes.value.map((node, index) => node.kind === "text"
          ? h("p", { key: index }, node.text)
          : node.kind === "button" ? h(CoButton, { key: index, disabled: busy.value || status.value !== "ready", onClick: () => void run(node.action) }, () => node.label)
          : h("label", { key: node.id }, [h("span", node.label), h(CoTextField, {
            modelValue: values.value[node.id] ?? "", type: node.type, maxlength: 4096, disabled: busy.value, autocomplete: "off",
            "onUpdate:modelValue": (value: string | number) => { values.value[node.id] = String(value).slice(0, 4096); },
          })])),
      ]);
    },
  });
}

/** Shell registries receive trusted components, not extension components. */
export function registerWorkerUi(router: Router, descriptor: WorkerDescriptor, current: () => WorkerPublication | undefined,
  activate: () => Promise<void>, routesChanged: () => void): () => void {
  const dispose: Array<() => void> = [];
  const title = (key: string) => () => {
    const locale = useLocaleRef().value;
    const pack = current()?.packs ?? descriptor.contributions.titles;
    return pack?.[locale]?.[key] ?? pack?.["en-US"]?.[key] ?? descriptor.display_name ?? key;
  };
  const clear = () => { for (const remove of dispose.splice(0).reverse()) remove(); routesChanged(); };
  try {
    for (const item of descriptor.contributions.routes) {
      const name = "worker:" + descriptor.id + ":" + item.id;
      if (router.hasRoute(name) || router.getRoutes().some(route => route.path.toLowerCase() === item.path.toLowerCase())) throw new Error("duplicate_addon_route");
      const text = title(item.title_key);
      dispose.push(router.addRoute({ name, path: item.path, component: item.view ? dualView(router, descriptor, "route", item, current, activate) : makeView("route", item.id, current, activate),
        meta: { addonModuleId: descriptor.id, addonTitle: text } }));
      dispose.push(registerAddonNav({ id: name, moduleId: descriptor.id, path: item.path, title: text, icon: Puzzle }));
    }
    for (const item of descriptor.contributions.widgets) {
      dispose.push(registerAddonHomeWidget(descriptor.id, { id: item.id, title: title(item.title_key), component: item.view ? dualView(router, descriptor, "widget", item, current, activate) : makeView("widget", item.id, current, activate) }));
    }
    for (const item of descriptor.contributions.settings ?? []) {
      dispose.push(registerAddonSettingsSection(descriptor.id, { id: item.id, title: title(item.title_key),
        component: dualView(router, descriptor, "settings", item, current, activate) }));
    }
    const source = descriptor.contributions.version_source;
    if (source) {
      const lifetime = new AbortController();
      dispose.push(() => lifetime.abort());
      dispose.push(registerVersionSource(descriptor.id, { label: title(descriptor.contributions.commands!.find(c => c.id === source)!.title_key),
        async transform({ refresh, manifest }) {
          if (!current()) await activate();
          const owner = current(); if (!owner) throw new Error("inactive_provider");
          const run = async (kind: "release" | "preview", originals: typeof manifest.releases) => {
            const selected: typeof originals = [];
            for (let start = 0; start < originals.length; start += 64) {
              const page = originals.slice(start, start + 64);
              const ids = await owner.call("command", source, "ui.command", { name: source, params: { refresh, kind, start,
                rows: page.map(row => ({ id: row.id, kind: row.kind, packageType: row.packageType, gameVersion: row.gameVersion, hasLoader: row.hasLoader, downloaded: row.downloaded })) } }, lifetime.signal);
              if (!Array.isArray(ids) || ids.length > page.length || new Set(ids).size !== ids.length) throw new Error("invalid_catalog");
              for (const id of ids) {
                const row = page.find(item => item.id === id); if (!row) throw new Error("unknown_version"); selected.push(row);
              }
            }
            return selected;
          };
          const releases = await run("release", manifest.releases), previews = await run("preview", manifest.previews);
          lifetime.signal.throwIfAborted(); if (current() !== owner) throw new Error("generation_revoked");
          return { releases, previews, latestRelease: releases[0] ?? null, latestPreview: previews[0] ?? null };
        } }));
    }
    dispose.push(installCommands(router, descriptor, current, activate, title));
    dispose.push(attachHooks(descriptor, current, activate));
    routesChanged();
    return clear;
  } catch (error) { clear(); throw error; }
}
