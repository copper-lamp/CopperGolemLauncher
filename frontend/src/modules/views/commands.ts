import { shallowReactive } from "vue";
import type { Router } from "vue-router";
import { t } from "../../i18n";
import type { WorkerDescriptor, WorkerPublication, ActionSpec } from "../addonWorkerHost";

export interface ShellCommand { key: string; title: () => string; owner: string; slot: ActionSpec["slot"]; path?: string; run(): Promise<void> }
export const shellCommands = shallowReactive(new Map<string, ShellCommand>());
export function installCommands(router: Router, d: WorkerDescriptor, current: () => WorkerPublication | undefined,
  activate: () => Promise<void>, title: (key: string) => () => string) {
  const owned: ShellCommand[] = [];
  const controller = new AbortController();
  const running = new Set<string>();
  for (const action of d.contributions.actions ?? []) {
    const cmd = d.contributions.commands?.find(c => c.id === action.command);
    const path = d.contributions.routes.find(r => r.id === action.route)?.path;
    if (!cmd || (action.route && !path)) throw new Error("invalid_command");
    const key = [d.id, action.slot, action.route ?? "", cmd.id].join(":");
    if (shellCommands.has(key)) throw new Error("duplicate_command");
    const entry: ShellCommand = { key, owner: d.id, title: title(cmd.title_key), slot: action.slot, path, async run() {
      if (running.has(cmd.id) || controller.signal.aborted) return;
      if (cmd.dangerous && !window.confirm(t("extensionView.confirm", { module: d.id, command: entry.title() }))) return;
      running.add(cmd.id);
      try {
        if (!current()) await activate();
        controller.signal.throwIfAborted();
        if (path && router.currentRoute.value.path !== path) throw new Error("inactive_route");
        const generation = current(); if (!generation) throw new Error("inactive");
        const result = await generation.call("command", cmd.id, "ui.command", { name: cmd.id, params: null, slot: action.slot }, controller.signal);
        if (current() !== generation || controller.signal.aborted) return;
        if (result && typeof result === "object" && !Array.isArray(result) && typeof result.navigate === "string") {
          const target = d.contributions.routes.find(r => r.id === result.navigate);
          if (!target) throw new Error("route_denied");
          await router.push(target.path);
        }
      } finally { running.delete(cmd.id); }
    } };
    owned.push(entry);
  }
  for (const entry of owned) shellCommands.set(entry.key, entry);
  return () => { controller.abort(); for (const entry of owned) if (shellCommands.get(entry.key) === entry) shellCommands.delete(entry.key); };
}
