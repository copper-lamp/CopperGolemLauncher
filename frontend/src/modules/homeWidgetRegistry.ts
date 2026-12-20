import { shallowReactive } from "vue";
import type { AddonHomeWidgetV1, Cleanup } from "./hostSdkV1";
import { ADDON_WIDGET_ID_PATTERN, addonWidgetKey } from "./home/widgets/widgetLayout";

/** Only entries from live module activations; Vue components themselves are not proxied. */
const widgets = shallowReactive(new Map<string, Omit<AddonHomeWidgetV1, "id">>());

export function getAddonHomeWidgets(): ReadonlyMap<string, Omit<AddonHomeWidgetV1, "id">> {
  return widgets;
}

export function registerAddonHomeWidget(moduleId: string, widget: AddonHomeWidgetV1): Cleanup {
  const { id, title, component } = widget;
  if (typeof id !== "string" || !ADDON_WIDGET_ID_PATTERN.test(id)) {
    throw new Error("Invalid home widget id");
  }
  if ((typeof title !== "string" || !title.trim()) && typeof title !== "function") {
    throw new Error("Home widget title must be nonempty text or a title function");
  }
  if (!component || (typeof component !== "object" && typeof component !== "function")) {
    throw new Error("Home widget must provide a Vue component");
  }
  const key = addonWidgetKey(moduleId, id);
  if (widgets.has(key)) throw new Error("Duplicate home widget: " + key);
  const entry = { title, component };
  widgets.set(key, entry);
  return () => { if (widgets.get(key) === entry) widgets.delete(key); };
}
