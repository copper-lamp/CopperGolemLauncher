// i18n 运行时：以本地语言包同步启动，随后用内核 catalog（含模块语言包）覆盖。
//
// 回退链与后端一致：目标语言 → en-US → 键名。`t` 支持 `{name}` 插值。

import { ref, shallowReactive } from "vue";

import { i18nCatalog, i18nCurrentLocale, i18nSetLocale } from "../api/i18n";
import type { JsonValue } from "../api/types";

import zhCN from "../locales/zh-CN.json";
import enUS from "../locales/en-US.json";

// 模块语言包（与后端 `I18nService` 的 `module.<id>.*` 命名空间一致）：
// 内核 catalog 不可用（启动早期 / 浏览器调试）时前端本地兜底，
// 文件仍为单一数据源 —— 后端经 include_str 注册同一批文件。
import homeZhCN from "../modules/home/locales/zh-CN.json";
import homeEnUS from "../modules/home/locales/en-US.json";
import contentDownloadZhCN from "../modules/content-download/locales/zh-CN.json";
import contentDownloadEnUS from "../modules/content-download/locales/en-US.json";
import gameDownloadZhCN from "../modules/game-download/locales/zh-CN.json";
import gameDownloadEnUS from "../modules/game-download/locales/en-US.json";

const FALLBACK_LOCALE = "en-US";

const MODULE_LOCALES: Record<string, Record<string, JsonValue>> = {
  home: { "zh-CN": homeZhCN, "en-US": homeEnUS },
  "content-download": { "zh-CN": contentDownloadZhCN, "en-US": contentDownloadEnUS },
  "game-download": { "zh-CN": gameDownloadZhCN, "en-US": gameDownloadEnUS },
};

function withModulePacks(
  locale: string,
  base: Record<string, JsonValue>,
): Record<string, JsonValue> {
  const packs: Record<string, JsonValue> = {};
  for (const [moduleId, packByLocale] of Object.entries(MODULE_LOCALES)) {
    packs[moduleId] = packByLocale[locale] ?? packByLocale[FALLBACK_LOCALE];
  }
  return { ...base, module: packs };
}

const LOCAL_CATALOGS: Record<string, Record<string, JsonValue>> = {
  "zh-CN": withModulePacks("zh-CN", zhCN as unknown as Record<string, JsonValue>),
  "en-US": withModulePacks("en-US", enUS as unknown as Record<string, JsonValue>),
};

/** Runtime addon packs keyed by descriptor namespace; never overlay host namespaces. */
const addonPacks = shallowReactive(new Map<string, Record<string, Record<string, string>>>());
export function registerAddonI18n(namespace: string, packs: Record<string, Record<string, string>>): () => void {
  if (!/^[a-z0-9][a-z0-9-]*$/.test(namespace) || Object.keys(MODULE_LOCALES).includes(namespace)) throw new Error("Invalid or reserved module namespace");
  const clean: Record<string, Record<string, string>> = {};
  for (const [language, values] of Object.entries(packs)) {
    if (!/^[a-zA-Z0-9-]+$/.test(language)) throw new Error("Invalid locale");
    clean[language] = Object.fromEntries(Object.entries(values).map(([key, value]) => {
      if (!key || typeof value !== "string") throw new Error("Invalid module translation");
      return [key, value];
    }));
  }
  if (addonPacks.has(namespace)) throw new Error("Module translation namespace is already registered");
  addonPacks.set(namespace, clean);
  return () => { if (addonPacks.get(namespace) === clean) addonPacks.delete(namespace); };
}
export function translateAddon(namespace: string, key: string, params?: Record<string, string | number>): string {
  const packs = addonPacks.get(namespace);
  const text = packs?.[currentLocale.value]?.[key] ?? packs?.[FALLBACK_LOCALE]?.[key] ?? key;
  return text.replace(/\{(\w+)\}/g, (match, name: string) => params && name in params ? String(params[name]) : match);
}

const currentLocale = ref<string>(FALLBACK_LOCALE);
const catalog = ref<Record<string, JsonValue>>(
  LOCAL_CATALOGS[FALLBACK_LOCALE],
);

/** 当前语言（响应式）。 */
export function useLocaleRef() {
  return currentLocale;
}

/** Recovery cannot read kernel settings; use the WebView language and local packs only. */
export function initLocalI18n(): void {
  currentLocale.value = /^zh(?:-|$)/i.test(navigator.language) ? "zh-CN" : FALLBACK_LOCALE;
  catalog.value = LOCAL_CATALOGS[currentLocale.value];
}

/** 初始化：读取当前语言并加载目录。 */
export async function initI18n(): Promise<void> {
  try {
    const locale = await i18nCurrentLocale();
    currentLocale.value = locale;
  } catch {
    // 内核未就绪时保持默认语言。
  }
  await loadCatalog(currentLocale.value);
}

/** 深层覆盖：远程对象覆盖本地同键；两边都是对象时递归，避免整包替换。 */
function deepOverlay(
  local: Record<string, JsonValue>,
  remote: Record<string, JsonValue>,
): Record<string, JsonValue> {
  const result: Record<string, JsonValue> = { ...local };
  for (const [key, value] of Object.entries(remote)) {
    const current = result[key];
    result[key] =
      current && typeof current === "object" && !Array.isArray(current) &&
      value && typeof value === "object" && !Array.isArray(value)
        ? deepOverlay(
            current as Record<string, JsonValue>,
            value as Record<string, JsonValue>,
          )
        : value;
  }
  return result;
}

/** 合并模块语言包：逐模块、逐键覆盖，远程缺失的键保留本地文案。 */
function mergeModulePacks(
  local: Record<string, JsonValue>,
  remote: Record<string, JsonValue>,
): Record<string, JsonValue> {
  const result: Record<string, JsonValue> = { ...local };
  for (const [moduleId, pack] of Object.entries(remote)) {
    const current = result[moduleId];
    result[moduleId] =
      current && typeof current === "object" && !Array.isArray(current) &&
      pack && typeof pack === "object" && !Array.isArray(pack)
        ? deepOverlay(
            current as Record<string, JsonValue>,
            pack as Record<string, JsonValue>,
          )
        : pack;
  }
  return result;
}

/** 加载某语言目录（本地兜底 + 内核覆盖）。 */
async function loadCatalog(locale: string): Promise<void> {
  const base: Record<string, JsonValue> = {
    ...(LOCAL_CATALOGS[locale] ?? LOCAL_CATALOGS[FALLBACK_LOCALE]),
  };
  try {
    const remote = await i18nCatalog(locale);
    const merged: Record<string, JsonValue> = { ...base };
    // `module` 命名空间按模块逐键合并：模块语言包被内核 `include_str!` 编进二进制，
    // dev 下改了 JSON 而内核没重编时，远程包会比本地包旧。若整包覆盖，新增键会掉到
    // en-US 兜底（中文界面冒出英文），所以这里逐层合并、本地包补远程缺失的键。
    const remoteModule = remote?.module;
    if (remoteModule && typeof remoteModule === "object") {
      merged.module = mergeModulePacks(
        base.module && typeof base.module === "object"
          ? (base.module as Record<string, JsonValue>)
          : {},
        remoteModule as Record<string, JsonValue>,
      );
    }
    // 其余顶层键用内核目录覆盖。
    for (const key of Object.keys(remote)) {
      if (key !== "module") merged[key] = remote[key];
    }
    catalog.value = merged;
  } catch {
    // 内核不可用时用本地语言包。
    catalog.value = base;
  }
}

/** 切换语言并持久化。 */
export async function setLocale(locale: string): Promise<void> {
  currentLocale.value = locale;
  await loadCatalog(locale);
  try {
    await i18nSetLocale(locale);
  } catch {
    // 持久化失败不阻塞界面切换。
  }
}

/** 支持的基准语言。 */
export function supportedLocales(): string[] {
  return Object.keys(LOCAL_CATALOGS);
}

/** 点分路径查询嵌套对象。 */
function lookup(root: Record<string, JsonValue>, key: string): JsonValue | undefined {
  let current: JsonValue | undefined = root;
  for (const part of key.split(".")) {
    if (current === null || typeof current !== "object" || Array.isArray(current)) {
      return undefined;
    }
    current = (current as Record<string, JsonValue>)[part];
  }
  return current;
}

function rawText(key: string): string | undefined {
  if (key.startsWith("module.")) {
    const [, namespace, ...parts] = key.split(".");
    const flat = parts.join(".");
    const packs = addonPacks.get(namespace);
    const value = packs?.[currentLocale.value]?.[flat] ?? packs?.[FALLBACK_LOCALE]?.[flat];
    if (typeof value === "string") return value;
  }
  const direct = lookup(catalog.value, key);
  if (typeof direct === "string") return direct;
  if (currentLocale.value !== FALLBACK_LOCALE) {
    const fallback = lookup(LOCAL_CATALOGS[FALLBACK_LOCALE], key);
    if (typeof fallback === "string") return fallback;
  }
  return undefined;
}

/** 翻译：`t("settings.general.language")`，支持 `{param}` 插值。 */
export function t(key: string, params?: Record<string, string | number>): string {
  const text = rawText(key) ?? key;
  if (!params) return text;
  return text.replace(/\{(\w+)\}/g, (match, name: string) =>
    name in params ? String(params[name]) : match,
  );
}

/** 可组合式 i18n。 */
export function useI18n() {
  return { locale: currentLocale, t, setLocale, supportedLocales };
}
