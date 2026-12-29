export type AddonJson = null | boolean | number | string | AddonJson[] | { [key: string]: AddonJson };
export type AddonCall = (method: string, params: AddonJson, signal: AbortSignal) => AddonJson | Promise<AddonJson>;

const maxUnits = 64 * 1024;

export class AddonSdkError extends Error {
  readonly code: string;
  constructor(code: string) { super(code); this.name = "AddonSdkError"; this.code = code; }
}

export function isAddonJson(value: unknown): value is AddonJson {
  let budget = maxUnits;
  const ancestors = new Set<object>();
  function check(item: unknown, depth: number): boolean {
    if (--budget < 0 || depth > 20) return false;
    if (typeof item === "string") return (budget -= item.length) >= 0;
    if (typeof item === "number") return Number.isFinite(item);
    if (item === null || typeof item === "boolean") return true;
    if (typeof item !== "object" || ancestors.has(item)) return false;
    if (!Array.isArray(item) && Object.getPrototypeOf(item) !== Object.prototype && Object.getPrototypeOf(item) !== null) return false;
    ancestors.add(item);
    let valid = true;
    if (Array.isArray(item)) {
      if (item.length > budget) valid = false;
      else for (let i = 0; i < item.length && valid; i++) valid = check(item[i], depth + 1);
    } else {
      for (const key in item) {
        if (!Object.prototype.hasOwnProperty.call(item, key)) continue;
        if (key === "__proto__" || key === "constructor" || key === "prototype") return false;
        if ((budget -= key.length) < 0 || !check((item as Record<string, unknown>)[key], depth + 1)) {
          valid = false; break;
        }
      }
    }
    ancestors.delete(item);
    return valid;
  }
  if (!check(value, 0)) return false;
  try { return new TextEncoder().encode(JSON.stringify(value)).byteLength <= 256 * 1024; }
  catch { return false; }
}
