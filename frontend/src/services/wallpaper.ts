import { computed, ref, shallowRef } from "vue";
import { call, isKernelApiError } from "../api/core";
import { usePlatform } from "../composables/usePlatform";
import { useSettings } from "../composables/useSettings";
import { showToast } from "../composables/useToast";
import { t } from "../i18n";

export type WallpaperMode = "light" | "dark";
export type MaterialPreset = "balanced" | "clear" | "solid";
export type WallpaperFit = "smart" | "center" | "fit" | "stretch" | "tile" | "top_left" | "top_right";
export type WallpaperOrder = "random" | "sequential";
export type WallpaperMaterial = { surfaceOpacity: number; surfaceBlur: number; overlayOpacity: number; readability: boolean };
export type WallpaperProfile = { baseMode: "none" | "theme" | "custom"; baseColor: string; baseOpacity: number; material: WallpaperMaterial };
export type WallpaperConfig = { fit: WallpaperFit; order: WallpaperOrder; blur: number; brightness: number; opacity: number; light: WallpaperProfile; dark: WallpaperProfile };

export function materialPreset(mode: WallpaperMode, preset: MaterialPreset = "balanced"): WallpaperMaterial {
  return { surfaceOpacity: preset === "solid" ? 100 : preset === "clear" ? 35 : 60, surfaceBlur: preset === "solid" ? 0 : preset === "clear" ? 4 : 12, overlayOpacity: mode === "dark" ? 18 : 8, readability: preset !== "clear" };
}
const record = (x: unknown): Record<string, unknown> => x && typeof x === "object" && !Array.isArray(x) ? x as Record<string, unknown> : {};
const clamp = (x: unknown, max: number, fallback: number) => typeof x === "number" && Number.isFinite(x) ? Math.max(0, Math.min(max, x)) : fallback;
const pick = <T extends string>(x: unknown, list: readonly T[], fallback: T): T => list.includes(x as T) ? x as T : fallback;
function profile(raw: unknown, mode: WallpaperMode): WallpaperProfile {
  const p = record(raw), m = record(p.material), defaults = materialPreset(mode);
  return {
    baseMode: pick(p.baseMode, ["none", "theme", "custom"], "none"),
    baseColor: typeof p.baseColor === "string" && /^#[a-f0-9]{6}$/i.test(p.baseColor) ? p.baseColor : mode === "light" ? "#ffffff" : "#18181b",
    baseOpacity: clamp(p.baseOpacity, 100, 100),
    material: { surfaceOpacity: clamp(m.surfaceOpacity, 100, defaults.surfaceOpacity), surfaceBlur: clamp(m.surfaceBlur, 32, defaults.surfaceBlur), overlayOpacity: clamp(m.overlayOpacity, 80, defaults.overlayOpacity), readability: typeof m.readability === "boolean" ? m.readability : defaults.readability },
  };
}
function normalize(raw: unknown): WallpaperConfig {
  const p = record(raw);
  return { fit: pick(p.fit, ["smart", "center", "fit", "stretch", "tile", "top_left", "top_right"], "smart"), order: pick(p.order, ["random", "sequential"], "random"), blur: clamp(p.blur, 50, 0), brightness: clamp(p.brightness, 100, 100), opacity: clamp(p.opacity, 100, 100), light: profile(p.light, "light"), dark: profile(p.dark, "dark") };
}
const key = "appearance.wallpaper";
const settings = useSettings();
const pending = shallowRef<WallpaperConfig>();
export const wallpaperConfig = computed(() => pending.value ?? normalize(settings.get(key, null)));
let timer: ReturnType<typeof setTimeout> | undefined;
let saving = false;
async function flush(): Promise<void> {
  if (saving || !pending.value) return;
  saving = true;
  try {
    while (pending.value) {
      const value: WallpaperConfig = pending.value;
      await settings.set(key, value);
      if (pending.value === value) pending.value = undefined;
    }
  } finally { saving = false; }
}
export function updateWallpaper(patch: Partial<WallpaperConfig>): void {
  pending.value = normalize({ ...wallpaperConfig.value, ...patch });
  clearTimeout(timer);
  timer = setTimeout(() => { void flush(); }, 180);
}

export type WallpaperDirectory = { path: string | null; count: number };
export const wallpaperDirectory = ref<WallpaperDirectory>({ path: null, count: 0 });
export const wallpaperUrl = ref("");
export const wallpaperBusy = ref(false);
const { isMobile, isAndroid } = usePlatform();
export const wallpaperDirectoryAvailable = computed(() => !isMobile.value);
export const wallpaperDirectoryOpenAvailable = wallpaperDirectoryAvailable;
export const wallpaperImportAvailable = isAndroid;

const rgb = (hex: string) => [1, 3, 5].map(i => Number.parseInt(hex.slice(i, i + 2), 16) / 255);
const luminance = (channels: number[]) => channels.reduce((total, c, i) => total + [0.2126, 0.7152, 0.0722][i]! * (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4), 0);
export function effectiveSurfaceOpacity(mode: WallpaperMode, material: WallpaperMaterial): number {
  if (!material.readability || !wallpaperUrl.value || wallpaperConfig.value.opacity === 0) return material.surfaceOpacity;
  const light = mode === "light";
  // Darkest/lightest possible backdrop after the theme-coloured scrim. Blur cannot extend this envelope.
  const surface = rgb(light ? "#ffffff" : "#242932");
  const scrim = material.overlayOpacity / 100;
  const worst = surface.map(c => (light ? 0 : 1) * (1 - scrim) + c * scrim);
  const ink = luminance(rgb(light ? "#59636e" : "#b7c4d5"));
  for (let opacity = Math.ceil(material.surfaceOpacity); opacity <= 100; opacity++) {
    const bg = luminance(surface.map((c, i) => c * opacity / 100 + worst[i]! * (1 - opacity / 100)));
    if ((light ? (bg + 0.05) / (ink + 0.05) : (ink + 0.05) / (bg + 0.05)) >= 4.5) return opacity;
  }
  return 100;
}
function report(error: unknown): void {
  const invalidImage = isKernelApiError(error) && error.context.code === "wallpaper_invalid_image";
  showToast(t(invalidImage ? "settings.wallpaper.image_invalid" : "settings.wallpaper.operation_failed"), "error");
  console.warn("Wallpaper operation failed", error);
}
async function decodeNext(): Promise<void> {
  const next = await call<{ url: string } | null>("wallpaper_next", { order: wallpaperConfig.value.order });
  if (!next) throw new Error("No readable wallpaper in the selected folder");
  await displayWallpaper(next.url);
}
async function displayWallpaper(url: string): Promise<void> {
  if (!/^data:image\/(?:png|jpeg|webp|gif|bmp|avif);base64,/i.test(url)) throw new Error("Unexpected wallpaper format");
  await validateWallpaperPreview(url);
  wallpaperUrl.value = url;
}
async function validateWallpaperPreview(url: string): Promise<void> {
  const candidate = new Image();
  candidate.src = url;
  await candidate.decode();
  const { naturalWidth: width, naturalHeight: height } = candidate;
  if (!width || !height || width > 8192 || height > 8192 || width * height * 4 > 96 * 1024 * 1024) {
    throw new Error("Wallpaper dimensions exceed the supported limits");
  }
}
async function run(action: () => Promise<void>, notify = true): Promise<void> {
  if (wallpaperBusy.value) return;
  wallpaperBusy.value = true;
  try { await action(); } catch (error) { if (notify) report(error); }
  finally { wallpaperBusy.value = false; }
}
export function initWallpaper(): Promise<void> {
  return run(async () => {
    wallpaperDirectory.value = await call<WallpaperDirectory>("wallpaper_status");
    if (wallpaperDirectory.value.count) await decodeNext();
  }, false);
}
export function chooseWallpaperDirectory(): Promise<void> {
  return run(async () => {
    const before = wallpaperDirectory.value.path;
    wallpaperDirectory.value = await call<WallpaperDirectory>("wallpaper_choose", undefined, { timeoutMs: 600_000 });
    if (before !== wallpaperDirectory.value.path || !wallpaperUrl.value) {
      wallpaperUrl.value = "";
      if (wallpaperDirectory.value.count) await decodeNext();
    }
  });
}
export function importWallpaper(file: File): Promise<void> {
  if (!wallpaperImportAvailable.value) return Promise.resolve();
  return run(async () => {
    if (!file.size || file.size > 16 * 1024 * 1024) {
      showToast(t("settings.wallpaper.image_invalid"), "error");
      return;
    }
    const data = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result));
      reader.onerror = reader.onabort = () => reject(reader.error ?? new Error("Wallpaper read was interrupted"));
      reader.readAsDataURL(file);
    });
    // Check the actual WebView decoder before asking the host to replace the old file.
    try { await validateWallpaperPreview(data); }
    catch { showToast(t("settings.wallpaper.image_invalid"), "error"); return; }
    const image = data.slice(data.indexOf(",") + 1);
    const saved = await call<{ url: string }>("wallpaper_import", { image }, { timeoutMs: 120_000 });
    wallpaperDirectory.value = { path: null, count: 1 };
    wallpaperUrl.value = saved.url;
  });
}
export function clearWallpaperDirectory(): Promise<void> {
  return run(async () => {
    wallpaperDirectory.value = await call<WallpaperDirectory>("wallpaper_clear");
    wallpaperUrl.value = "";
  });
}
export function openWallpaperDirectory(): Promise<void> { return run(() => call<void>("wallpaper_open")); }
export function nextWallpaper(): Promise<void> { return run(decodeNext); }
