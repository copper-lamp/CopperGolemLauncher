// 下载 API：投递 / 快照 / 暂停 / 恢复 / 取消 / 重试 / 移除。
//
// 任务进度与状态变化经事件推送（download.created / download.progress /
// download.status），命令层仅用于主动控制与一次性快照。

import { call } from "./core";

export type DownloadStatus =
  | "queued"
  | "downloading"
  | "paused"
  | "cancelled"
  | "failed"
  | "done"
  | "installing";

/** 任务快照（与后端 `DownloadTaskView` 同构）。 */
export interface DownloadTask {
  id: number;
  filename: string | null;
  url: string;
  dest: string;
  total_bytes: number;
  downloaded_bytes: number;
  speed_bytes_per_sec: number;
  status: DownloadStatus;
  error: string | null;
  retry_count: number;
  /** 任务创建时间（Unix 毫秒）。历史区按它倒序。 */
  created_at_ms: number;
  /** 内容下载记录的唯一 id（`cf:` / `lip:` / `lla:`）。仅内容记录合成条目有。 */
  content_id?: string | null;
  /** 阶段化进度（0~1）。非空时进度条忽略字节进度（安装 / 解包等）。 */
  phase_progress: number | null;
  /** 当前阶段文案的 i18n 键（`download.stage.*`）。 */
  stage: string | null;
  /** 当前阶段的动态细节（文件名 / 计数），与 `stage` 的译文拼接展示。 */
  stage_detail: string | null;
  /** 非空表示这一行来自整合包安装任务（不是下载任务）。 */
  job_id?: number;
  /** 任务类型：`pack_install` / `pack_update`。 */
  job_kind?: string;
}

/** 整合包安装任务（与后端 `InstallJob` 同构）。 */
export interface InstallJob {
  id: number;
  kind: string;
  packId: string;
  version: string;
  instance: string;
  title: string;
  phase: string;
  phaseIndex: number;
  phaseCount: number;
  percent: number;
  /** 更细的阶段键（解包 / 装加载器）；为空时只用 phase。 */
  detail: string;
  /** 阶段里的人类可读细节（下载字节数等）。 */
  detailText: string;
  state: "queued" | "running" | "failed" | "done" | "cancelled" | "interrupted";
  error: string | null;
  failed: { field: string; reason: string }[];
  createdAt: number;
  updatedAt: number;
}

/** 提交整合包安装任务，立即返回任务快照。 */
export function packSubmit(request: {
  kind: string;
  packId: string;
  version: string;
  instance: string;
  title?: string;
}): Promise<InstallJob> {
  return call<InstallJob>("bepack_pack_submit", { request: { title: "", ...request } });
}

/** 全部安装任务（下载中心初始列表）。 */
export function packJobs(): Promise<InstallJob[]> {
  return call<InstallJob[]>("bepack_jobs");
}

export function packJobCancel(id: number): Promise<void> {
  return call<void>("bepack_job_cancel", { id });
}

export function packJobRetry(id: number): Promise<InstallJob> {
  return call<InstallJob>("bepack_job_retry", { id });
}

export function packJobRemove(id: number): Promise<void> {
  return call<void>("bepack_job_remove", { id });
}

/** 投递参数（camelCase，全可选）。 */
export interface EnqueueOptions {
  resume?: boolean;
  removeOnCancel?: boolean;
  expectedSha256?: string;
  maxRetries?: number;
  headers?: Array<[string, string]>;
  filename?: string;
  existingPolicy?: "overwrite" | "skip_if_valid";
}

/** 投递下载任务，返回任务 id。 */
export function downloadEnqueue(
  url: string,
  dest: string,
  options?: EnqueueOptions,
): Promise<number> {
  return call<number>("download_enqueue", { url, dest, options });
}

/** 全部任务快照。 */
export function downloadTasks(): Promise<DownloadTask[]> {
  return call<DownloadTask[]>("download_tasks");
}

/** 单个任务快照。 */
export function downloadTask(id: number): Promise<DownloadTask | null> {
  return call<DownloadTask | null>("download_task", { id });
}

export function downloadPause(id: number): Promise<void> {
  return call<void>("download_pause", { id });
}

export function downloadResume(id: number): Promise<void> {
  return call<void>("download_resume", { id });
}

export function downloadCancel(id: number): Promise<void> {
  return call<void>("download_cancel", { id });
}

export function downloadRetry(id: number): Promise<void> {
  return call<void>("download_retry", { id });
}

export function downloadRemove(id: number): Promise<void> {
  return call<void>("download_remove", { id });
}

/** 清空下载记录（只清终态条目），返回删除的记录数。 */
export function downloadClearHistory(): Promise<number> {
  return call<number>("download_clear_history");
}

/**
 * 在系统文件管理器中定位下载产物。
 *
 * 传路径而不是任务 id：下载中心同时列出内核任务与各模块自己的记录
 * （内容下载、游戏安装），各来源的落点只有它自己最清楚。
 */
export function downloadReveal(path: string): Promise<void> {
  return call<void>("download_reveal", { path });
}

export function downloadPauseAll(): Promise<void> {
  return call<void>("download_pause_all");
}

export function downloadResumeAll(): Promise<void> {
  return call<void>("download_resume_all");
}

/** 当前同时下载数（1~5）。 */
export function downloadConcurrency(): Promise<number> {
  return call<number>("download_concurrency");
}

/** 设置同时下载数，运行期即时生效并持久化；返回夹紧后的实际值。 */
export function downloadSetConcurrency(concurrency: number): Promise<number> {
  return call<number>("download_set_concurrency", { concurrency });
}

/** 格式化速率（字节/秒 → 可读文本）。 */
export function formatSpeed(bytesPerSec: number): string {
  if (bytesPerSec <= 0) return "0 B/s";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytesPerSec;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 ? Math.round(value) : value.toFixed(1)} ${units[unit]}/s`;
}

/** 格式化字节数。 */
export function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}
