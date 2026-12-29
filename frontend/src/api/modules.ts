// 模块 API：模块清单、启用 / 禁用。
//
// 内核命令见 `src-tauri/src/commands/modules.rs`。
// `modules_list` 返回的 `ModuleInfo` 正处于扩展期（cgl-libs.md 差距项 G2 / G6）：
// 除既有字段外，内核侧将补充 `version` / `source` / `display_name` / `dir`。
// 为容忍内核尚未合并的中间状态，新增字段一律声明为可选，前端不得假设其存在。

import { call } from "./core";

export type ModuleState = "stopped" | "running" | "failed";

/** 模块来源（G2：`is_builtin` 恒为 `true` 的替代标记）。 */
export type ModuleSource = "builtin" | "installed" | string;

export interface NativeInstallView {
  approved?: boolean;
  v5?: boolean;
  frontend_sdk?: number | null;
  digest: string;
  approval_id: string;
  version: string;
  source: string;
  capabilities: string[];
}

/** 模块信息（供设置页"模块"Tab 展示）。 */
export interface ModuleInfo {
  /** 模块 id，与 cgl-libs 条目 `id` 逐字相同，用于关联远端元数据。 */
  id: string;
  enabled: boolean;
  market_update_allowed?: boolean;
  native_install?: NativeInstallView;
  /** 是否为内核内置模块；旧内核恒为 `true`。 */
  is_builtin: boolean;
  state: ModuleState;
  error: string | null;
  error_code?: string | null;
  /** 是否已被沙箱停权（既有字段）。 */
  suspended?: boolean;
  /** 本地已装版本（semver）；内置模块由内核提供，未合并时为 `undefined`。 */
  version?: string;
  /** 来源标记；未合并时前端按 `is_builtin` 推断。 */
  source?: ModuleSource;
  /** 内核侧展示名；优先于远端条目的 `display_name`。 */
  display_name?: string;
  /** 模块安装目录绝对路径。 */
  dir?: string;
}

/** 模块信息列表。 */
export function modulesList(): Promise<ModuleInfo[]> {
  return call<ModuleInfo[]>("modules_list");
}

/** 切换模块启用状态（下次启动生效）。 */
/** 热重载单个模块（导入新版本或启用后调用，无需重启）。 */
export function modulesRuntimeReload(id: string): Promise<unknown> {
  return call<unknown>("modules_runtime_reload", { id });
}

/** 切换模块启用状态：附加模块即时热装载/热卸载。 */
export function modulesSetEnabled(id: string, enabled: boolean, install?: NativeInstallView): Promise<void> {
  return call<void>("modules_set_enabled", { id, enabled, nativeDigest: install?.digest, nativeApprovalId: install?.approval_id }, { timeoutMs: 120_000 });
}

export interface ModuleInstallOutcome { id: string; version: string; restart_required: boolean; package_sha256?: string; }
export interface ModuleMarketJob {
  id: number;
  module_id: string;
  name: string;
  version: string;
  state: "queued" | "downloading" | "installing" | "completed" | "failed" | "cancelled";
  task_id?: number | null;
  created_at_ms: number;
  progress?: number | null;
  update_from?: string | null;
  error?: string | null;
  outcome?: ModuleInstallOutcome | null;
}
export function moduleMarketInstallStart(id: string, version: string, updateFrom: string | null): Promise<ModuleMarketJob> {
  return call("modules_market_install_start", { id, version, updateFrom });
}
export function moduleMarketJobs(): Promise<ModuleMarketJob[]> { return call("modules_market_install_jobs"); }
export const MODULE_MARKET_JOB_KIND = "extension-market";
export const moduleMarketJobCancel = (id: number) => call<void>("modules_market_install_cancel", { id });
export const moduleMarketJobRetry = (id: number) => call<ModuleMarketJob>("modules_market_install_retry", { id });
export const moduleMarketJobRemove = (id: number) => call<void>("modules_market_install_remove", { id });
export const moduleMarketJobClear = () => call<void>("modules_market_install_clear");
export function modulesInstalledAddons(): Promise<ModuleInfo[]> { return call("modules_installed_addons"); }
export function modulesInstall(id: string): Promise<ModuleInstallOutcome> { return call("modules_install", { id }); }
/** 原生选择器在内核打开；不接受前端传入任意路径。取消返回 null。 */
export function modulesImportLocal(): Promise<ModuleInstallOutcome | null> { return call("modules_import_local"); }
export function modulesUninstall(id: string): Promise<void> { return call("modules_uninstall", { id }); }

/** 模块是否为内置（容忍内核侧 `source` 尚未合并的情况）。 */
export function isBuiltinModule(module: ModuleInfo): boolean {
  if (module.source !== undefined) return module.source === "builtin";
  return module.is_builtin;
}
