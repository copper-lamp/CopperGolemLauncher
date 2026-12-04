// 实例加载器 API：状态 / 版本 / 安装 / 卸载 / 中断恢复。
//
// 后端结构体为 camelCase（`#[serde(rename_all = "camelCase")]`），
// 与 Tauri v2 的参数转换一致；字段名不要改成 snake_case。

import { invoke } from "@tauri-apps/api/core";

export interface LoaderBlocker {
  code: string;
  detail: string;
}

export interface LoaderStatus {
  instance: string;
  workspace: string;
  platform: string;
  installed: boolean;
  version: string | null;
  pendingRecovery: boolean;
  remoteInstallAvailable: boolean;
  localInstallAvailable: boolean;
  blockers: LoaderBlocker[];
}

export interface LoaderVersionOption {
  version: string;
  compatible: boolean;
}

export interface LoaderVersions {
  instance: string;
  gameVersion: string;
  platform: string;
  versions: LoaderVersionOption[];
  reason: string | null;
  detail: string | null;
}

export function loaderStatus(instance: string): Promise<LoaderStatus> {
  return invoke<LoaderStatus>("loader_status", { instance });
}

export function loaderVersions(instance: string): Promise<LoaderVersions> {
  return invoke<LoaderVersions>("loader_versions", { instance });
}

/**
 * 安装/更新加载器。
 *
 * `packagePath` 非空时安装本地包；此时 `version` 被忽略。
 */
export function loaderInstall(
  instance: string,
  version?: string | null,
  packagePath?: string | null,
): Promise<LoaderStatus> {
  return invoke<LoaderStatus>("loader_install", {
    instance,
    version: version ?? null,
    packagePath: packagePath ?? null,
  });
}

export function loaderUninstall(instance: string): Promise<LoaderStatus> {
  return invoke<LoaderStatus>("loader_uninstall", { instance });
}

export function loaderRecover(instance: string): Promise<LoaderStatus> {
  return invoke<LoaderStatus>("loader_recover", { instance });
}
