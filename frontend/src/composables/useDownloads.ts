// 下载列表状态：初始化拉取快照 + 订阅引擎事件增量更新。
//
// 供下载悬浮窗与下载页共用；模块投递任务后此处自动出现。

import { computed, readonly, ref } from "vue";

import {
  downloadTasks,
  type DownloadStatus,
  type DownloadTask,
  downloadPause,
  downloadResume,
  downloadCancel,
  downloadRetry,
  downloadRemove,
  downloadPauseAll,
  downloadResumeAll,
  downloadConcurrency,
  downloadSetConcurrency,
} from "../api/download";
import { listen } from "@tauri-apps/api/event";

import {
  packJobCancel,
  packJobRemove,
  packJobRetry,
  packJobs,
  type InstallJob,
} from "../api/download";
import {
  LOADER_JOB_KIND,
  loaderJobCancel,
  loaderJobClear,
  loaderJobRemove,
  loaderJobRetry,
  loaderJobs as fetchLoaderJobs,
  type LoaderJob,
} from "../api/loader";
import { MODULE_MARKET_JOB_KIND, moduleMarketJobCancel, moduleMarketJobClear, moduleMarketJobRemove, moduleMarketJobRetry, moduleMarketJobs, type ModuleMarketJob } from "../api/modules";
import { onDownload } from "../events";
import { showToast } from "./useToast";

const coreTasks = ref<DownloadTask[]>([]);
/**
 * 前端合成的“复用本地整包”安装条目。
 *
 * 复用整包时后端直接进安装、不创建下载任务，下载引擎不会发 created/progress。
 * 这里补一条 installing 行，让下载列表仍出现该项目并播放安装动画，只是跳过下载。
 */
/** 整合包安装任务（与下载任务同列表展示）。 */
const jobs = ref<InstallJob[]>([]);
/** 加载器安装任务（与下载任务同列表展示）。 */
const marketJobs = ref<ModuleMarketJob[]>([]);
let marketRevision = 0;
const loaderJobsState = ref<LoaderJob[]>([]);
const installOverlays = ref<DownloadTask[]>([]);
let overlaySeq = 1;

/** 任务状态映射：运行中的安装任务用 installing，让列表按「进行中」渲染。 */
function jobStatus(state: InstallJob["state"]): DownloadStatus {
  if (state === "queued") return "queued";
  if (state === "running") return "installing";
  if (state === "done") return "done";
  if (state === "cancelled") return "cancelled";
  return "failed";
}

/** 安装任务 → 下载条目：与普通下载行同一外观，只是阶段会走更多步。 */
function jobTask(job: InstallJob): DownloadTask {
  return {
    id: -1_000_000 - job.id,
    filename: job.title,
    url: "packjob://" + job.id,
    dest: "",
    total_bytes: 0,
    downloaded_bytes: 0,
    speed_bytes_per_sec: 0,
    status: jobStatus(job.state),
    error: job.error,
    retry_count: 0,
    created_at_ms: job.createdAt,
    phase_progress: job.percent / 100,
    stage: job.detail || "download.pack.stage." + job.phase,
    stage_detail: job.detailText || job.version + " · " + job.instance,
    job_id: job.id,
    job_kind: job.kind,
  };
}

const tasks = computed<DownloadTask[]>(() => [
  ...coreTasks.value,
  ...jobs.value.map(jobTask),
  ...loaderJobsState.value.map(loaderJobTask),
  ...marketJobs.value.map(marketJobTask),
  ...installOverlays.value,
]);

function marketJobTask(job: ModuleMarketJob): DownloadTask {
  const status = job.state === "completed" ? "done" : job.state;
  return {
    id: -3_000_000 - job.id, filename: job.name, url: "extensionjob://" + job.id, dest: "",
    total_bytes: 0, downloaded_bytes: 0, speed_bytes_per_sec: 0, retry_count: 0,
    status, error: job.error ?? null, created_at_ms: job.created_at_ms, phase_progress: job.progress ?? null,
    stage: "download.stage.extension_" + job.state,
    stage_detail: job.update_from ? job.update_from + " → " + job.version : job.version,
    job_id: job.id, job_kind: MODULE_MARKET_JOB_KIND,
  };
}

function loaderJobStatus(state: LoaderJob["state"]): DownloadStatus {
  if (state === "queued") return "queued";
  if (state === "running") return "installing";
  if (state === "done") return "done";
  if (state === "cancelled") return "cancelled";
  return "failed";
}

/** 加载器任务 → 下载条目：标题写加载器与版本，副标题写实例。 */
function loaderJobTask(job: LoaderJob): DownloadTask {
  return {
    id: -2_000_000 - job.id,
    filename: `LeviLamina ${job.version}`,
    url: "loaderjob://" + job.id,
    dest: "",
    total_bytes: 0,
    downloaded_bytes: 0,
    speed_bytes_per_sec: 0,
    status: loaderJobStatus(job.state),
    error: job.error,
    retry_count: 0,
    created_at_ms: job.createdAt,
    phase_progress: job.progress,
    stage: job.stage || "download.stage.loader_preparing",
    stage_detail: job.detail || `${job.version} · ${job.instance}`,
    job_id: job.id,
    job_kind: job.kind,
  };
}

function upsertLoaderJob(job: LoaderJob) {
  const index = loaderJobsState.value.findIndex((item) => item.id === job.id);
  if (index >= 0) loaderJobsState.value[index] = job;
  else loaderJobsState.value.push(job);
}

function upsertJob(job: InstallJob) {
  const index = jobs.value.findIndex((item) => item.id === job.id);
  if (index >= 0) jobs.value[index] = job;
  else jobs.value.push(job);
}

async function refreshJobs(): Promise<void> {
  const revision = marketRevision;
  const [nextJobs, nextLoaderJobs, nextMarketJobs] = await Promise.allSettled([
    packJobs(),
    fetchLoaderJobs(),
    moduleMarketJobs(),
  ]);
  if (nextMarketJobs.status === "fulfilled" && revision === marketRevision) marketJobs.value = nextMarketJobs.value;
  if (nextJobs.status === "fulfilled") jobs.value = nextJobs.value;
  if (nextLoaderJobs.status === "fulfilled") loaderJobsState.value = nextLoaderJobs.value;
}
const concurrency = ref(3);
let concurrencyRevision = 0;
const initialized = ref(false);

function upsert(task: DownloadTask) {
  const index = coreTasks.value.findIndex((t) => t.id === task.id);
  if (index >= 0) {
    coreTasks.value[index] = task;
  } else {
    coreTasks.value.push(task);
  }
}

/** 安装任务开始（复用整包）时补一条可见条目。 */
export function announceInstall(instance: string): void {
  const id = -overlaySeq++;
  const task: DownloadTask = {
    id,
    filename: instance,
    url: `install://${instance}`,
    dest: "",
    total_bytes: 0,
    downloaded_bytes: 0,
    speed_bytes_per_sec: 0,
    status: "installing",
    error: null,
    retry_count: 0,
    created_at_ms: Date.now(),
    phase_progress: null,
    stage: "download.stage.install_reusing",
    stage_detail: instance,
  };
  installOverlays.value = [...installOverlays.value, task];
}

function dropInstallOverlay(id: number): void {
  installOverlays.value = installOverlays.value.filter((item) => item.id !== id);
}

/** 安装完成：移除对应实例的合成条目。 */
export function finishInstallOverlay(instance: string): void {
  for (const item of [...installOverlays.value]) {
    if (item.filename === instance) dropInstallOverlay(item.id);
  }
}

/** 安装失败/取消：清掉所有合成条目，避免永远停在“安装中”。 */
export function clearInstallOverlays(): void {
  for (const item of [...installOverlays.value]) dropInstallOverlay(item.id);
}

/** 拉取全量快照（控制类操作后调用）。 */
async function refresh(): Promise<void> {
  try {
    coreTasks.value = await downloadTasks();
  } catch {
    // 内核未就绪时保留现有列表。
  }
}

/** 初始化：拉取任务快照并订阅增量事件。 */
export async function initDownloads(): Promise<void> {
  if (initialized.value) return;
  initialized.value = true;
  const buffered = new Map<number, DownloadTask>();
  const pendingPacks = new Map<number, InstallJob>();
  const pendingLoaders = new Map<number, LoaderJob>();
  let loading = true;
  const receive = (task: DownloadTask) => {
    if (loading) buffered.set(task.id, task);
    else upsert(task);
  };
  const listeners = await Promise.allSettled([
    onDownload("created", receive), onDownload("progress", receive), onDownload("status", receive),
    listen<ModuleMarketJob>("module-market-install-job", ({ payload }) => {
      marketRevision++;
      marketJobs.value = [...marketJobs.value.filter(job => job.id !== payload.id), payload];
    }),
    listen<InstallJob>("bepack-job", ({ payload }) => {
      if (loading) pendingPacks.set(payload.id, payload);
      upsertJob(payload);
    }),
    listen<LoaderJob>("loader-job", ({ payload }) => {
      if (loading) pendingLoaders.set(payload.id, payload);
      upsertLoaderJob(payload);
    }),
  ]);
  await Promise.all([
    downloadTasks().then(tasks => { coreTasks.value = tasks; }).catch(() => { /* retain event state */ }),
    refreshJobs(),
  ]);
  loading = false;
  for (const task of buffered.values()) upsert(task);
  for (const job of pendingPacks.values()) upsertJob(job);
  for (const job of pendingLoaders.values()) upsertLoaderJob(job);
  const failures = listeners.flatMap(result => result.status === "rejected" ? [result.reason] : []);
  if (failures.length) throw new AggregateError(failures, "Download task subscriptions incomplete");
}

/** 独立读取设置，不参与任务或首页就绪。 */
export async function initDownloadConcurrency(): Promise<void> {
  const revision = concurrencyRevision;
  const value = await downloadConcurrency();
  if (revision === concurrencyRevision) concurrency.value = value;
}

/** 活跃任务数（下载中 + 排队中）。 */
function activeCount(): number {
  return tasks.value.filter(
    (t) =>
      t.status === "downloading" ||
      t.status === "queued" ||
      t.status === "installing",
  ).length;
}

export function useDownloads() {
  return {
    tasks: readonly(tasks),
    concurrency: readonly(concurrency),
    activeCount,
    /** 重拉全量快照（批量操作后由调用方决定何时刷新）。 */
    refresh,
    refreshJobs,
    upsertJob,
    async cancelJob(kind: string | undefined, id: number) {
      try {
        if (kind === LOADER_JOB_KIND) await loaderJobCancel(id);
        else if (kind === MODULE_MARKET_JOB_KIND) await moduleMarketJobCancel(id);
        else await packJobCancel(id);
        await refreshJobs();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async retryJob(kind: string | undefined, id: number) {
      try {
        if (kind === LOADER_JOB_KIND) await loaderJobRetry(id);
        else if (kind === MODULE_MARKET_JOB_KIND) await moduleMarketJobRetry(id);
        else await packJobRetry(id);
        await refreshJobs();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async removeJob(kind: string | undefined, id: number) {
      try {
        if (kind === LOADER_JOB_KIND) await loaderJobRemove(id);
        else if (kind === MODULE_MARKET_JOB_KIND) await moduleMarketJobRemove(id);
        else await packJobRemove(id);
        await refreshJobs();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async clearJobs() {
      // 加载器任务由加载器模块清理；整合包任务暂不提供批量清理。
      try {
        await Promise.all([loaderJobClear(), moduleMarketJobClear()]);
        await refreshJobs();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async setConcurrency(value: number) {
      try {
        const saved = await downloadSetConcurrency(value);
        concurrencyRevision++;
        concurrency.value = saved;
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async pause(id: number) {
      try {
        await downloadPause(id);
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async resume(id: number) {
      try {
        await downloadResume(id);
        await refresh();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async cancel(id: number) {
      try {
        await downloadCancel(id);
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async retry(id: number) {
      try {
        await downloadRetry(id);
        await refresh();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async remove(id: number) {
      try {
        await downloadRemove(id);
        // 移除会同时删掉内存任务与持久化记录，而这两者都不发事件
        // （引擎的 remove 是静默的）。不重拉的话这一行会一直留在界面上，
        // 表现为「点删除没反应」。
        await refresh();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async pauseAll() {
      try {
        await downloadPauseAll();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
    async resumeAll() {
      try {
        await downloadResumeAll();
      } catch (e) {
        showToast(String(e), "error");
      }
    },
  };
}
