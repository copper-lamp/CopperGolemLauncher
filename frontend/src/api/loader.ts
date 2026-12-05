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

// ---------------------------------------------------------------- 下载中心任务

/** 加载器安装任务（与后端 `LoaderJob` 同构）。 */
export interface LoaderJob {
  id: number;
  kind: string;
  instance: string;
  version: string;
  force: boolean;
  state: "queued" | "running" | "done" | "failed" | "cancelled" | "interrupted";
  /** 当前阶段的 i18n 键（`download.stage.*`）。 */
  stage: string;
  progress: number | null;
  detail: string;
  error: string | null;
  createdAt: number;
  updatedAt: number;
}

export const LOADER_JOB_KIND = "loader_install";

export function loaderJobs(): Promise<LoaderJob[]> {
  return invoke<LoaderJob[]>("loader_jobs");
}

/** 投递安装 / 重装 / 升级任务；`force=true` 表示同版本也重新覆盖。 */
export function loaderJobSubmit(
  instance: string,
  version: string,
  force: boolean,
): Promise<LoaderJob> {
  return invoke<LoaderJob>("loader_job_submit", { instance, version, force });
}

export function loaderJobCancel(id: number): Promise<void> {
  return invoke<void>("loader_job_cancel", { id });
}

export function loaderJobRetry(id: number): Promise<LoaderJob> {
  return invoke<LoaderJob>("loader_job_retry", { id });
}

export function loaderJobRemove(id: number): Promise<void> {
  return invoke<void>("loader_job_remove", { id });
}

export function loaderJobClear(): Promise<void> {
  return invoke<void>("loader_job_clear");
}
