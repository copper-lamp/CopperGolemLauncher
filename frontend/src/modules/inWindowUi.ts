import type { Router } from "vue-router";
import { Puzzle } from "@lucide/vue";
import { useLocaleRef } from "../i18n";
import { registerAddonNav } from "./registry";
import { registerAddonHomeWidget } from "./homeWidgetRegistry";
import { inWindowView } from "./inWindowView";
import type { InWindowDescriptor, InWindowPublication } from "./inWindowHost";

export function registerInWindowUi(router: Router, descriptor: InWindowDescriptor, current: () => InWindowPublication | undefined,
  activate: () => Promise<void>, routesChanged: () => void): () => void {
  const dispose: Array<() => void> = [];
  const title = (key: string) => () => {
    const locale = useLocaleRef().value, packs = current()?.packs;
    return packs?.[locale]?.[key] ?? packs?.["en-US"]?.[key] ?? descriptor.display_name;
  };
  const clear = () => { for (const remove of dispose.splice(0).reverse()) remove(); routesChanged(); };
  try {
    for (const item of descriptor.contributions.routes) {
      const name = `addon-v5:${descriptor.id}:${item.id}`;
      if (router.hasRoute(name) || router.getRoutes().some(route => route.path.toLowerCase() === item.path.toLowerCase())) throw new Error("duplicate_addon_route");
      const text = title(item.title_key);
      dispose.push(router.addRoute({ name, path: item.path, component: inWindowView("route", item.id, current, activate),
        meta: { addonModuleId: descriptor.id, addonTitle: text } }));
      dispose.push(registerAddonNav({ id: name, moduleId: descriptor.id, path: item.path, title: text, icon: Puzzle }));
    }
    for (const item of descriptor.contributions.widgets) {
      dispose.push(registerAddonHomeWidget(descriptor.id, { id: item.id, title: title(item.title_key), component: inWindowView("widget", item.id, current, activate) }));
    }
    routesChanged();
    return clear;
  } catch (error) { clear(); throw error; }
}
