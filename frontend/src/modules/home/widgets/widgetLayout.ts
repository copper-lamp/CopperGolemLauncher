export const BUILTIN_WIDGET_ORDER = ["companion", "mods", "content", "playtime", "calendar", "fixed"] as const;
export type BuiltinWidgetId = typeof BUILTIN_WIDGET_ORDER[number];

export const ADDON_WIDGET_ID_PATTERN = /^[A-Za-z0-9_-]{1,64}(?![\s\S])/;
const moduleIdPattern = /^[a-z0-9]+(?:-[a-z0-9]+)*(?:\.[a-z0-9]+(?:-[a-z0-9]+)*)+(?![\s\S])/;
const builtins = new Set<string>(BUILTIN_WIDGET_ORDER);

export function isBuiltinWidget(id: string): id is BuiltinWidgetId {
  return builtins.has(id);
}

export function addonWidgetKey(moduleId: string, id: string): string {
  return `addon:${moduleId}:${id}`;
}

function isWidgetKey(value: unknown): value is string {
  if (typeof value !== "string") return false;
  if (isBuiltinWidget(value)) return true;
  const [prefix, moduleId, id, extra] = value.split(":", 4);
  return prefix === "addon" && moduleId !== undefined && id !== undefined && extra === undefined
    && moduleId.length <= 128 && moduleIdPattern.test(moduleId) && ADDON_WIDGET_ID_PATTERN.test(id);
}

export interface WidgetLayout {
  order: string[];
  hidden: string[];
}

export function readWidgetLayout(value: unknown): WidgetLayout {
  const record = (value && typeof value === "object" ? value : {}) as { order?: unknown; hidden?: unknown };
  const keys = (list: unknown): string[] => Array.isArray(list) ? [...new Set(list.filter(isWidgetKey))] : [];
  return { order: keys(record.order), hidden: keys(record.hidden) };
}

export function completeWidgetOrder(saved: readonly string[], active: ReadonlySet<string>): string[] {
  const existing = new Set(saved);
  return [...saved, ...[...active].filter((id) => !existing.has(id))];
}

/** Reorder the active subsequence without shifting remembered slots of unavailable widgets. */
export function replaceActiveWidgetOrder(saved: readonly string[], active: ReadonlySet<string>, reordered: readonly string[]): string[] {
  let next = 0;
  return completeWidgetOrder(saved, active).map((id) => active.has(id) ? reordered[next++]! : id);
}
