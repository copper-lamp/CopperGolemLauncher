// APK 导入单例：任务阶段、进度、命名与取消都活在这个模块级 ref 里。
//
// 为什么在模块级而不是页面内：需求要求「切换页面也不会丢失」。组件卸载只带走
// 渲染，不带走在跑的任务；下载页与导入页读的是同一份状态。
//
// 阶段与进度映射（界面不自己猜百分比，全部来自这里）：
// - picking   0        系统文件选择器已唤起，等用户选文件；
// - copying   0–62%    安卓宿主流式写入，字节来自 apk_pick_progress.json；
// - naming    62%      文件已落到导入事务目录，等用户内联确认实例名；
// - importing 64–100%  内核 import_file：extracting → hashing → installing；
// - done      100%     卡片停留约 1.4s 后消失，并刷新实例列表；
// - failed    保留     错误文案 + 重试 / 关闭（需求要求失败有明确反馈）。
//
// 单一活跃任务：`startApkImport` 在忙碌时直接返回，内核侧还有一层单飞守卫。

import { computed, ref } from "vue";

import { isKernelApiError } from "../../api/core";
import { homeLogoSet } from "../../api/home";
import { showToast } from "../../composables/useToast";
import { t } from "../../i18n";
import {
  androidApkCancelPick,
  androidApkPickProgress,
  formatBytes,
  gameCancelApkImport,
  gameImportApk,
  gameImportProgress,
  gameInstanceCheck,
} from "./api";
import { discardApkImportTransaction, pickApkViaHost, type PickedApk } from "./apkImport";

const MB_KEY = "module.game-download";
const PICK_POLL_MS = 300;
const IMPORT_POLL_MS = 300;
/** 完成态停留时长：足够看清「已导入」，又不至于让卡片一直挂着。 */
const DONE_HOLD_MS = 1400;
/** 重名时最多尝试的后缀个数，与后端实例名校验的口径一致。 */
const MAX_NAME_SUFFIX = 30;

export type ApkImportPhase = "picking" | "copying" | "naming" | "importing" | "done" | "failed";

export interface ApkImportTask {
  phase: ApkImportPhase;
  /** 用户选中的安装包显示名。 */
  fileName: string;
  /** 安装包内版本号；`.apks` 读不到时为 null。 */
  versionName: string | null;
  /** 目标实例名（命名阶段可编辑，导入阶段为最终名）。 */
  instanceName: string;
  /** 是否在等用户确认实例名：选择器复制完成后为 true；失败重试沿用旧名时不弹窗。 */
  pendingName: boolean;
  /** 0–1；`null` 表示当前阶段给不出百分比（系统未提供文件大小等）。 */
  progress: number | null;
  /** 进度条右侧的字节文案；不确定进度时为空。 */
  meta: string;
  /** 阶段文案（已翻译）。 */
  status: string;
  error: string | null;
  cancelling: boolean;
  startedAt: number;
}

const task = ref<ApkImportTask | null>(null);
/** 当前导入任务；`null` 表示没有任务需要展示。 */
export const apkImportTask = task;
/** 是否有任务占着导入位（此时导入按钮禁用）。 */
export const apkImportBusy = computed(() => {
  const phase = task.value?.phase;
  return phase === "picking" || phase === "copying" || phase === "naming" || phase === "importing";
});

/** 选中但尚未开始导入的文件（不进响应式：路径对界面没有意义）。 */
let picked: PickedApk | null = null;
/** 本次选择事务的 requestId：读复制进度、发取消、丢弃事务都要它。 */
let pickRequestId: string | null = null;
let cancelRequested = false;
/** 世代号：新任务 / 取消 / 关闭都会自增，旧循环看到它变了就自行退出。 */
let token = 0;
/** 页面注册的实例列表刷新钩子：导入成功后调用，失败不影响导入结果。 */
let refresher: (() => Promise<unknown>) | null = null;

/** 注册实例列表刷新钩子（页面卸载时传 null 注销）。 */
export function registerApkImportRefresher(fn: (() => Promise<unknown>) | null): void {
  refresher = fn;
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    window.setTimeout(resolve, ms);
  });
}

/**
 * 由文件名推导实例名。
 *
 * 规则与后端 `meta::sanitize_instance_name`、安卓宿主 `CopperGameLayout.sanitizeInstance`
 * 保持一致：只保留 `A-Za-z0-9._-`，其余收敛为一个 `_`，首尾不留下划线 / 点 / 横线。
 * 这里只是给用户一个默认值，最终以 `gameInstanceCheck` / `gameImportApk` 返回为准。
 */
function instanceNameFrom(fileName: string): string {
  const stem = fileName.replace(/\.(apks|apk)$/i, "");
  const cleaned = stem
    .replace(/[^A-Za-z0-9._-]+/g, "_")
    .replace(/_+/g, "_")
    .replace(/^[._-]+|[._-]+$/g, "");
  if (cleaned.length === 0) return `minecraft-${Date.now()}`;
  return cleaned.slice(0, 96);
}

function share(done: number, total: number): number | null {
  if (!Number.isFinite(total) || total <= 0) return null;
  return Math.min(1, Math.max(0, done / total));
}

/** 取消信号可能来自内核 `kind=cancelled`，也可能来自宿主的取消文案。 */
function isCancelled(error: unknown): boolean {
  if (isKernelApiError(error) && error.kind === "cancelled") return true;
  const text = error instanceof Error ? error.message : String(error);
  return text.includes("取消");
}

function fail(error: unknown): void {
  const current = task.value;
  if (!current) return;
  const message = error instanceof Error ? error.message : String(error);
  current.phase = "failed";
  current.cancelling = false;
  current.progress = null;
  current.meta = "";
  current.status = t(`${MB_KEY}.import.stage_failed`);
  current.error = message;
  showToast(`${t(`${MB_KEY}.import.stage_failed`)}：${message}`, "error", 4000);
}

function finishCancelled(): void {
  token += 1;
  task.value = null;
  picked = null;
  pickRequestId = null;
  cancelRequested = false;
  showToast(t(`${MB_KEY}.import.card_cancelled_toast`));
}

/** 开始一次导入：唤起系统选择器，并立刻在下载页挂出卡片。 */
export function startApkImport(): void {
  if (apkImportBusy.value) return;
  const current = ++token;
  cancelRequested = false;
  picked = null;
  pickRequestId = null;
  task.value = {
    phase: "picking",
    fileName: "",
    versionName: null,
    instanceName: "",
    pendingName: false,
    progress: 0,
    meta: "",
    status: t(`${MB_KEY}.import.stage_picking`),
    error: null,
    cancelling: false,
    startedAt: Date.now(),
  };
  void runPick(current);
}

async function runPick(current: number): Promise<void> {
  const cancelMessage = t(`${MB_KEY}.import.cancelled`);
  let settled = false;
  try {
    const pickedPromise = pickApkViaHost(cancelMessage, {
      onRequestId: (requestId) => {
        pickRequestId = requestId;
        if (cancelRequested) void androidApkCancelPick(requestId).catch(() => {});
      },
    });
    void watchCopyProgress(current, () => settled);
    const result = await pickedPromise;
    settled = true;
    if (current !== token) return;
    if (cancelRequested) {
      if (pickRequestId) void discardApkImportTransaction(pickRequestId).catch(() => {});
      finishCancelled();
      return;
    }
    picked = result;
    const next = task.value;
    if (!next) return;
    next.phase = "naming";
    next.fileName = result.displayName;
    next.versionName = result.versionName;
    next.instanceName = instanceNameFrom(result.versionName || result.displayName);
    next.pendingName = false;
    next.progress = 0.62;
    next.meta = "";
    next.status = t(`${MB_KEY}.import.stage_naming`);
    // 预填一个真正可用的名字：重名时弹窗直接显示 -2 / -3，
    // 而不是先给原名、点确认才追加（用户实测反馈的正是这一点）。
    // 查询失败不拦路：弹窗仍打开，提交时会再解析一次。
    const base = next.instanceName;
    let suggestion = base;
    try {
      suggestion = (await freeInstanceName(base)) ?? base;
    } catch {
      suggestion = base;
    }
    if (current !== token || task.value !== next) return;
    next.instanceName = suggestion;
    next.pendingName = true;
  } catch (error) {
    settled = true;
    if (current !== token) return;
    if (cancelRequested || isCancelled(error)) {
      finishCancelled();
      return;
    }
    fail(error);
  }
}

async function watchCopyProgress(current: number, settled: () => boolean): Promise<void> {
  while (current === token && !settled()) {
    const requestId = pickRequestId;
    if (requestId) {
      try {
        const snapshot = await androidApkPickProgress(requestId);
        if (current !== token) return;
        const next = task.value;
        if (snapshot && next && (next.phase === "picking" || next.phase === "copying")) {
          next.phase = "copying";
          next.status = t(`${MB_KEY}.import.stage_copying`);
          const ratio = share(snapshot.bytesDone, snapshot.bytesTotal);
          next.progress = ratio === null ? null : 0.62 * ratio;
          next.meta = snapshot.bytesTotal > 0
            ? `${formatBytes(snapshot.bytesDone)} / ${formatBytes(snapshot.bytesTotal)}`
            : formatBytes(snapshot.bytesDone);
        }
      } catch {
        // 进度读不到不影响复制本身，下一轮再试。
      }
    }
    await delay(PICK_POLL_MS);
  }
}

/** 解析最终实例名：重名时自动追加 `-2`、`-3`……直到可用。 */
async function freeInstanceName(candidate: string): Promise<string | null> {
  const check = await gameInstanceCheck(candidate);
  if (check.available) return check.name;
  for (let suffix = 2; suffix <= MAX_NAME_SUFFIX; suffix += 1) {
    const alternative = `${candidate}-${suffix}`;
    const probe = await gameInstanceCheck(alternative);
    if (probe.available) return probe.name;
  }
  return null;
}

async function resolveInstanceName(candidate: string): Promise<string | null> {
  const next = task.value;
  if (!next) return null;
  try {
    const free = await freeInstanceName(candidate);
    if (free) return free;
    next.error = t(`${MB_KEY}.dialog.reason.taken`);
  } catch {
    next.error = t(`${MB_KEY}.dialog.reason.unknown`);
  }
  next.status = t(`${MB_KEY}.import.stage_naming`);
  return null;
}

/** 用户在内联卡片里确认实例名后开始导入。 */
export async function submitInstanceName(rawName: string): Promise<void> {
  const next = task.value;
  if (!next || next.phase !== "naming" || !picked) return;
  const candidate = rawName.trim();
  if (!candidate) {
    next.error = t(`${MB_KEY}.dialog.reason.empty`);
    return;
  }
  next.error = null;
  next.status = t(`${MB_KEY}.import.checking_name`);
  const finalName = await resolveInstanceName(candidate);
  if (!finalName || task.value !== next) return;
  next.instanceName = finalName;
  next.pendingName = false;
  next.phase = "importing";
  next.progress = 0.64;
  next.meta = "";
  next.status = t(`${MB_KEY}.import.stage_importing`);
  const current = token;
  const source = picked;
  let settled = false;
  try {
    void watchImportProgress(current, () => settled);
    const info = await gameImportApk(source.path, finalName);
    settled = true;
    if (current !== token) return;
    const done = task.value;
    if (done) {
      done.phase = "done";
      done.progress = 1;
      done.meta = "";
      done.instanceName = info.instanceName;
      done.versionName = info.packageInfo.versionName || done.versionName;
      done.status = t(`${MB_KEY}.import.stage_done`);
    }
    if (source.iconPng) {
      try {
        await homeLogoSet(info.instanceName, source.iconPng);
      } catch {
        // 图标只影响首页展示，缺了不影响实例可用。
      }
    }
    try {
      await refresher?.();
    } catch {
      // 列表刷新失败由下一次进入页面兜底。
    }
    showToast(t(`${MB_KEY}.import.card_done_toast`, { name: info.instanceName }), "success");
    window.setTimeout(() => {
      if (current === token && task.value?.phase === "done") {
        task.value = null;
        picked = null;
        pickRequestId = null;
      }
    }, DONE_HOLD_MS);
  } catch (error) {
    settled = true;
    if (current !== token) return;
    if (cancelRequested || isCancelled(error)) {
      finishCancelled();
      return;
    }
    fail(error);
  }
}

async function watchImportProgress(current: number, settled: () => boolean): Promise<void> {
  while (current === token && !settled()) {
    try {
      const snapshot = await gameImportProgress();
      if (current !== token) return;
      const next = task.value;
      if (next && next.phase === "importing") {
        if (snapshot.cancelling) next.cancelling = true;
        const ratio = share(snapshot.done, snapshot.total);
        if (snapshot.stage === "extracting") {
          next.progress = ratio === null ? 0.7 : 0.64 + 0.16 * ratio;
          next.status = t(`${MB_KEY}.import.stage_extracting`);
        } else if (snapshot.stage === "hashing") {
          next.progress = ratio === null ? 0.86 : 0.8 + 0.15 * ratio;
          next.status = t(`${MB_KEY}.import.stage_hashing`);
        } else if (snapshot.stage === "installing") {
          next.progress = 0.97;
          next.status = t(`${MB_KEY}.import.stage_finalizing`);
        }
        if (snapshot.total > 0) {
          next.meta = `${formatBytes(snapshot.done)} / ${formatBytes(snapshot.total)}`;
        }
      }
    } catch {
      // 进度读不到不影响导入本身，下一轮再试。
    }
    await delay(IMPORT_POLL_MS);
  }
}

/**
 * 取消当前导入。
 *
 * 命名阶段还没动内核：直接丢弃事务目录并收起卡片；
 * 其余阶段把取消意图交给宿主 / 内核，等它们在下个检查点返回取消，
 * 由等待方走 `finishCancelled`——避免界面先走、内核还在写。
 */
export function cancelApkImport(): void {
  const next = task.value;
  if (!next) return;
  if (next.phase === "naming") {
    const requestId = pickRequestId;
    token += 1;
    task.value = null;
    picked = null;
    pickRequestId = null;
    if (requestId) void discardApkImportTransaction(requestId).catch(() => {});
    showToast(t(`${MB_KEY}.import.card_cancelled_toast`));
    return;
  }
  if (!apkImportBusy.value) return;
  cancelRequested = true;
  next.cancelling = true;
  next.status = t(`${MB_KEY}.import.stage_cancelling`);
  if (pickRequestId && (next.phase === "picking" || next.phase === "copying")) {
    void androidApkCancelPick(pickRequestId).catch(() => {});
  }
  if (next.phase === "importing") void gameCancelApkImport().catch(() => {});
}

/** 失败后重试：沿用选中文件与实例名，重走命名解析与导入。 */
export function retryApkImport(): void {
  const next = task.value;
  if (!next || next.phase !== "failed") return;
  if (!picked) {
    startApkImport();
    return;
  }
  next.phase = "naming";
  next.pendingName = false;
  next.error = null;
  void submitInstanceName(next.instanceName || instanceNameFrom(next.fileName));
}

/** 关闭失败卡片（成功卡片到点自己消失，不需要这个入口）。 */
export function dismissApkImport(): void {
  const next = task.value;
  if (!next || next.phase !== "failed") return;
  token += 1;
  task.value = null;
  picked = null;
  pickRequestId = null;
  cancelRequested = false;
}
