import type { WorkerDescriptor } from "../addonWorkerHost";
import { supportedCustom } from "./customDocument";
import { useLocaleRef } from "../../i18n";

export function capabilities(d: WorkerDescriptor): Record<string, string> {
  return { "ui.host": "supported", "ui.custom": supportedCustom() ? "supported" : "unsupported",
    "ui.tree": "supported", "ui.files": typeof HTMLDialogElement !== "undefined" && typeof HTMLDialogElement.prototype.showModal === "function" && typeof File !== "undefined" && typeof Blob.prototype.arrayBuffer === "function" && "oncancel" in document.createElement("input") ? "supported" : "unsupported", "backend.call": d.hasBackend ? "supported" : "denied" };
}

export function environment(d: WorkerDescriptor, requested?: string[]) {
  const root = document.documentElement, style = getComputedStyle(root);
  const tokens: Record<string, string> = {};
  for (const name of ["accent", "accent-foreground", "text", "text-secondary", "surface", "surface-2", "bg", "shadow", "radius-card", "radius-md", "space-2", "space-3", "space-4"]) {
    const key = "--copper-" + name; const value = style.getPropertyValue(key).trim();
    if (value && value.length <= 256 && !/[;{}\\]|url\(|@import/i.test(value)) tokens[key] = value;
  }
  const available = capabilities(d);
  if (requested && !requested.includes("ui.files")) available["ui.files"] = "denied";
  return { tokens, locale: useLocaleRef().value, mode: root.dataset.theme === "light" ? "light" : "dark",
    fontSize: style.fontSize, density: root.dataset.density ?? "normal", reducedMotion: matchMedia("(prefers-reduced-motion: reduce)").matches, capabilities: available };
}

export function watchEnvironment(changed: () => void, signal: AbortSignal) {
  const observer = new MutationObserver(changed);
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "data-density", "style", "class", "lang"] });
  const media = matchMedia("(prefers-reduced-motion: reduce)"); media.addEventListener("change", changed);
  signal.addEventListener("abort", () => { observer.disconnect(); media.removeEventListener("change", changed); }, { once: true });
}
