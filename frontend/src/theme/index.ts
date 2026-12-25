// 主题运行时：响应式状态 + 立即应用 + 内核同步。
//
// - `themeState` 为响应式状态（mode / accent），设置页与其它视图共用。
// - 写入（setThemeMode / setAccent）**先本地立即应用**，再异步写回内核；
//   事件（`settings-changed`）仅作为外部来源（其它窗口 / 模块 / 后端）的校准。
// - mode：dark / light 写入 html[data-theme]；time 按本地时间；auto 跟随系统偏好。
// - accent：#RRGGBB 写入 --copper-accent，并计算可读前景色。

import { reactive } from "vue";
import { initVisualPreferences } from "../composables/useVisualPreferences";

initVisualPreferences();

import { onSettingsChanged } from "../events";
import { themeSnapshot, themeSetMode, themeSetAccent, type ThemeMode } from "../api/theme";

export type { ThemeMode } from "../api/theme";

const root = document.documentElement;

const palettes = {
  "#c97b3d": { name: "orange", light: "#ad5814", preview: "#e08325", dark: "#b45f16", ink: "#ffffff", lightPreview: "#e08325" },
  "#d9a441": { name: "gold", light: "#ffbd23", preview: "#ffdc66", dark: "#ffc941", ink: "#241a06", lightText: "#6c4800" },
  "#c2554f": { name: "red", light: "#bf243a", preview: "#ff7584", dark: "#c32f43", ink: "#ffffff" },
  "#b8557f": { name: "pink", light: "#cb1476", preview: "#ff78cb", dark: "#c92379", ink: "#ffffff" },
  "#8d6bd1": { name: "purple", light: "#7135bc", preview: "#c5a1ff", dark: "#7945bf", ink: "#ffffff" },
  "#5b7fd4": { name: "blue", light: "#2255c3", preview: "#8ab2ff", dark: "#305fca", ink: "#ffffff" },
  "#3f9bc4": { name: "cyan", light: "#006bad", preview: "#8dd9ff", dark: "#126ba9", ink: "#ffffff" },
  "#43a08a": { name: "teal", light: "#00735c", preview: "#51e0bb", dark: "#007b63", ink: "#ffffff" },
  "#5f9c4a": { name: "green", light: "#277227", preview: "#8de57f", dark: "#2d7c2c", ink: "#ffffff" },
  "#7c8794": { name: "slate", light: "#3a5e83", preview: "#a7c7ee", dark: "#476888", ink: "#ffffff" },
} as const;

function accentPreset(base: string) {
  const key = base.toLowerCase() as keyof typeof palettes;
  return Object.prototype.hasOwnProperty.call(palettes, key) ? palettes[key] : undefined;
}

export const accentPresets = Object.entries(palettes).map(([value, palette]) => ({ value, ...palette }));

export function displayAccent(base: string, mode: "dark" | "light"): string {
  const palette = accentPreset(base);
  if (palette) return palette[mode];
  return mode === "light" ? base : whiteAccent(accentRgb(base));
}

function luminance([r, g, b]: number[]): number {
  const linear = (channel: number) => {
    const srgb = channel / 255;
    return srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

function accentRgb(color: string): number[] {
  return [1, 3, 5].map(offset => parseInt(color.slice(offset, offset + 2), 16));
}

export function accentInk(color: string): string {
  const light = luminance(accentRgb(color));
  return (light + 0.05) / 0.05 >= 1.05 / (light + 0.05) ? "#000000" : "#ffffff";
}

/** 白字按钮优先保留原强调色；必要时按相同比例压暗 RGB。 */
function whiteAccent(rgb: number[]): string {
  const maxLuminance = 1.05 / 4.5 - 0.05;
  let channels = rgb;
  if (luminance(rgb) > maxLuminance) {
    let low = 0;
    let high = 1;
    for (let i = 0; i < 10; i++) {
      const mid = (low + high) / 2;
      const candidate = rgb.map(value => Math.floor(value * mid));
      if (luminance(candidate) <= maxLuminance) low = mid;
      else high = mid;
    }
    channels = rgb.map(value => Math.floor(value * low));
  }
  return `#${channels.map(value => value.toString(16).padStart(2, "0")).join("")}`;
}

const darkMedia = window.matchMedia("(prefers-color-scheme: dark)");
let timeTimer: number | undefined;
function timeTheme(): "dark" | "light" {
  const now = new Date();
  const minutes = now.getHours() * 60 + now.getMinutes();
  return minutes >= 7 * 60 && minutes < 20 * 60 ? "light" : "dark";
}
/** 下一个 07:00 / 20:00 边界（本地时间）。 */
function nextTimeBoundary(): number {
  const now = new Date();
  const minutes = now.getHours() * 60 + now.getMinutes();
  const next = new Date(now);
  if (minutes < 7 * 60) {
    next.setHours(7, 0, 0, 0);
  } else if (minutes < 20 * 60) {
    next.setHours(20, 0, 0, 0);
  } else {
    next.setDate(next.getDate() + 1);
    next.setHours(7, 0, 0, 0);
  }
  return next.getTime();
}

function scheduleTimeTheme(): void {
  if (timeTimer !== undefined) window.clearTimeout(timeTimer);
  timeTimer = undefined;
  if (themeState.mode !== "time") return;
  const delay = Math.max(1000, nextTimeBoundary() - Date.now());
  timeTimer = window.setTimeout(() => {
    applyMode("time");
    scheduleTimeTheme();
  }, delay);
}

/** 响应式主题状态：默认与内核默认一致，启动时被快照覆盖。 */
export const themeState = reactive<{ mode: ThemeMode; accent: string; resolvedMode: "dark" | "light" }>({
  mode: "dark",
  resolvedMode: "dark",
  accent: "#c97b3d",
});

function applyMode(mode: ThemeMode) {
  const resolved =
    mode === "auto" ? (darkMedia.matches ? "dark" : "light") : mode === "time" ? timeTheme() : mode;
  themeState.resolvedMode = resolved;
  root.dataset.theme = resolved;
  root.dataset.themeMode = mode;
  applyAccent(themeState.accent);
  scheduleTimeTheme();
}

function applyAccent(accent: string) {
  const value = accent.replace(/^#/, "");
  const hex = /^[0-9a-f]{6}$/i.test(value) ? value : "c97b3d";
  const mode = themeState.resolvedMode;
  const base = `#${hex}`;
  const palette = accentPreset(base);
  const color = displayAccent(base, mode);
  const ink = palette?.ink ?? (mode === "dark" ? "#ffffff" : accentInk(color));
  const preview = mode === "dark" ? palette?.preview ?? color : palette && "lightPreview" in palette ? palette.lightPreview : color;
  const text = mode === "light" ? palette && "lightText" in palette ? palette.lightText : color : preview;
  root.style.setProperty("--copper-accent", color);
  root.style.setProperty("--copper-accent-foreground", ink);
  root.style.setProperty("--copper-accent-preview", preview);
  root.style.setProperty("--copper-accent-text", text);
  root.style.setProperty("--copper-accent-action-bg", palette || mode === "dark" ? color : whiteAccent(accentRgb(color)));
  root.style.setProperty("--copper-accent-action-fg", palette?.ink ?? "#ffffff");
}

/** 把当前状态渲染到 document。 */
function render() {
  applyMode(themeState.mode);
}

/** 初始化：拉取快照、应用主题，并监听系统偏好与外部变更。 */
export async function initTheme(): Promise<void> {
  try {
    const snap = await themeSnapshot();
    themeState.mode = snap.mode;
    themeState.accent = snap.accent;
  } catch {
    // 内核未就绪时保持默认令牌。
  }
  render();

  darkMedia.addEventListener("change", () => {
    // 仅 auto 模式跟随系统切换。
    if (themeState.mode === "auto") applyMode("auto");
  });

  // 系统休眠/唤醒后计时器可能晚到：回到前台时按当前时间重新判定。
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && themeState.mode === "time") applyMode("time");
  });

  await onSettingsChanged((changed) => {
    let dirty = false;
    if ("theme.mode" in changed) {
      const mode = changed["theme.mode"];
      if (mode === "dark" || mode === "light" || mode === "time" || mode === "auto") {
        themeState.mode = mode;
        dirty = true;
      }
    }
    if ("theme.accent" in changed) {
      const accent = changed["theme.accent"];
      if (typeof accent === "string") {
        themeState.accent = accent;
        dirty = true;
      }
    }
    if (dirty) render();
  });
}

/** 设置主题模式：本地立即生效，再异步写回内核（事件兜底校准）。 */
export async function setThemeMode(mode: ThemeMode): Promise<void> {
  themeState.mode = mode;
  render();
  try {
    await themeSetMode(mode);
  } catch {
    // 写回失败不影响本地生效；内核就绪后由事件校准。
  }
}

/** 设置强调色：本地立即生效，再异步写回内核。 */
export async function setAccent(hex: string): Promise<void> {
  themeState.accent = hex;
  render();
  try {
    await themeSetAccent(hex);
  } catch {
    // 同上。
  }
}
