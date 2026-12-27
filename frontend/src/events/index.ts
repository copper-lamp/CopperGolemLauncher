// 事件监听封装：内核事件总线的同名事件自动桥接到前端
// （见 Rust `EventBus::publish` 的 `app.emit`），这里提供类型化订阅入口。

import { listen } from "@tauri-apps/api/event";

import type { DownloadTask } from "../api/download";
import type { AccountInfo, LoginErrorCode, LoginState } from "../api/account";
import type { UpdateStatus } from "../api/updater";
import type { JsonValue } from "../api/types";
import type { ClientInjectResult } from "../api/home";
import type { StorageCategoryScan, StorageScanSnapshot } from "../api/storage";

/** 订阅取消函数。 */
export type Unlisten = () => void;

export function onGameLaunched(handler: (payload: { name: string }) => void): Promise<Unlisten> {
  return listen<{ name: string }>("game-launched", (e) => handler(e.payload));
}

export function onGameExited(handler: (payload: { name: string; reason?: string }) => void): Promise<Unlisten> {
  return listen<{ name: string; reason?: string }>("game-exited", (e) => handler(e.payload));
}

/** 订阅下载事件（created / progress / status）。 */
export function onDownload(
  event: "created" | "progress" | "status",
  handler: (task: DownloadTask) => void,
): Promise<Unlisten> {
  return listen<DownloadTask>(`download-${event}`, (e) => handler(e.payload));
}

/** 订阅账户登录流程状态。 */
export function onAccountLoginState(
  handler: (
    state: LoginState,
    reason: string | null,
    code: LoginErrorCode | null,
    accountId: string | null
  ) => void,
): Promise<Unlisten> {
  return listen<{
    state: LoginState;
    reason: string | null;
    code: LoginErrorCode | null;
    account_id?: string;
  }>("account-login-state", (e) =>
    handler(e.payload.state, e.payload.reason, e.payload.code ?? null, e.payload.account_id ?? null),
  );
}

/** 订阅账户变化；事件同时携带完整列表，避免前端自行猜测顺序。 */
export function onAccountChanged(
  handler: (account: AccountInfo | null, accounts: AccountInfo[]) => void,
): Promise<Unlisten> {
  return listen<{ account: AccountInfo | null; accounts?: AccountInfo[] }>(
    "account-changed",
    (e) => handler(e.payload.account, e.payload.accounts ?? []),
  );
}

/** 账户与 profile 不一致（后端已隔离旧登录态）。 */
export interface ProfileMismatch {
  name: string;
  active_xuid: string | null;
  profile_xuid: string | null;
  backup: string | null;
}

export function onProfileMismatch(
  handler: (payload: ProfileMismatch) => void,
): Promise<Unlisten> {
  return listen<ProfileMismatch>("account-profile_mismatch", (e) =>
    handler(e.payload),
  );
}

/** 订阅设置变更（负载为发生变更的键值集合）。 */
export function onSettingsChanged(
  handler: (changed: Record<string, JsonValue>) => void,
): Promise<Unlisten> {
  return listen<Record<string, JsonValue>>("settings-changed", (e) =>
    handler(e.payload),
  );
}

/** 订阅版本清单变更（版本根目录切换等，开始页据此刷新清单）。 */
export function onVersionsChanged(
  handler: (payload: { gameDirectory: string }) => void,
): Promise<Unlisten> {
  return listen<{ gameDirectory: string }>("versions-changed", (e) =>
    handler(e.payload),
  );
}

/** 订阅版本安装事件（游戏下载模块发布，开始页据此刷新清单）。 */
export function onVersionInstalled(
  handler: (name: string) => void,
): Promise<Unlisten> {
  return listen<{ name: string }>("version-installed", (e) =>
    handler(e.payload.name),
  );
}

/** 订阅版本删除事件（开始页据此刷新清单）。 */
export function onVersionRemoved(
  handler: (name: string) => void,
): Promise<Unlisten> {
  return listen<{ name: string }>("version-removed", (e) =>
    handler(e.payload.name),
  );
}

/** 订阅模组变更事件（导入 / 启停 / 删除 / 清单编辑后由后端广播）。 */
export function onModsChanged(
  handler: (name: string) => void,
): Promise<Unlisten> {
  return listen<{ name: string }>("mods-changed", (e) =>
    handler(e.payload.name),
  );
}

/** 游戏下载模块：任务已投递（负载 `{ id, instance, taskId }`）。 */
export function onGameDownloadEnqueued(
  handler: (payload: { id: string; instance: string; taskId: number }) => void,
): Promise<Unlisten> {
  return listen<{ id: string; instance: string; taskId: number }>(
    "game-download-enqueued",
    (e) => handler(e.payload),
  );
}

/** 游戏下载模块：一次实例安装完成（负载 `{ id, instance }`）。 */
export function onGameDownloadInstalled(
  handler: (payload: { id: string; instance: string }) => void,
): Promise<Unlisten> {
  return listen<{ id: string; instance: string }>("game-download-installed", (e) =>
    handler(e.payload),
  );
}

/** 游戏下载安装失败，可选附加只含脱敏字段的 Store 501 分类。 */
export interface GameDownloadFailure {
  id: string;
  error: string;
  store_device_group_full?: {
    code: 501;
    instances: string[];
    gamertag: string | null;
    xuid_suffix: string | null;
  };
}
export function onGameDownloadFailed(
  handler: (payload: GameDownloadFailure) => void,
): Promise<Unlisten> {
  return listen<GameDownloadFailure>("game-download-failed", (e) => handler(e.payload));
}

/** 游戏下载模块：安装被取消（负载 `{ id, instance? }`；`instance` 缺省表示整包放弃）。 */
export function onGameDownloadCancelled(
  handler: (payload: { id: string; instance?: string }) => void,
): Promise<Unlisten> {
  return listen<{ id: string; instance?: string }>("game-download-cancelled", (e) =>
    handler(e.payload),
  );
}

/** 内容下载落点事件负载。
 *
 * 三个时点共用一个事件（后端 `content_download::announce_placement` 与安装钩子）：
 * - `kind: "download_only"` —— 投递即发。内容没装进游戏，落到了系统下载目录；
 * - `kind: "install"` —— 投递即发，附内容根不可用等原因（`notice`）；
 * - `kind: "installed"` —— 落位成功后发，附目标版本与真实落点。
 */
export interface ContentDownloadLocation {
  /** 内容 id（`install` 阶段的纯提示不带）。 */
  id?: string;
  kind?: "download_only" | "install" | "installed";
  /** 目标实例名。 */
  version?: string | null;
  /** 落点目录：`download_only` 时是下载目录，`installed` 时是真实落点。 */
  dir?: string;
  /** 下载完成的文件路径（`download_only`）。 */
  dest?: string;
  /** 投递时即知的提示。 */
  notice?: string | null;
  /** 失败原因。 */
  error?: string;
}

/** 订阅内容下载落点（前端据此弹吐司）。 */
export function onContentDownloadLocation(
  handler: (payload: ContentDownloadLocation) => void,
): Promise<Unlisten> {
  return listen<ContentDownloadLocation>("content-download-location", (e) =>
    handler(e.payload),
  );
}

export function onContentInstallProgress(
  handler: (payload: import("../modules/content-download/api").ContentInstallProgress) => void,
): Promise<Unlisten> {
  return listen<import("../modules/content-download/api").ContentInstallProgress>("content-download-install-progress", e => handler(e.payload));
}
export function onContentRecordsChanged(handler: () => void): Promise<Unlisten> {
  return listen("content-download-records-changed", handler);
}
export function onContentInstallFinished(handler: (payload: { operationId: string; outcome: import("../modules/content-download/api").LipInstallOutcome }) => void): Promise<Unlisten> {
  return listen<{ operationId: string; outcome: import("../modules/content-download/api").LipInstallOutcome }>("content-download-install-finished", e => handler(e.payload));
}

/** 订阅更新状态。 */
export function onUpdateStatus(handler: (status: UpdateStatus) => void): Promise<Unlisten> {
  return listen<UpdateStatus>("update-status", (e) => handler(e.payload));
}

/** 订阅「更新包已就绪」事件（后端在下载完成的瞬间额外发一次）。
 *
 * 单独一条通道的意义：全局提示层据此弹「立即重启」，
 * 不必去轮询下载任务，也不用在 `update-status` 里做相位推断。
 */
export function onUpdateReady(
  handler: (payload: { version: string; download_task_id: number }) => void,
): Promise<Unlisten> {
  return listen<{ version: string; download_task_id: number }>("update-ready", (e) =>
    handler(e.payload),
  );
}
/** 订阅客户端库变更（导入 / 删除 / 选中 / 开关后由后端广播）。 */
export function onClientsChanged(handler: () => void): Promise<Unlisten> {
  return listen("clients-changed", () => handler());
}

/** 订阅客户端注入结果（自动注入与「重新注入」共用一条通道）。 */
export function onClientInjectResult(
  handler: (result: ClientInjectResult) => void,
): Promise<Unlisten> {
  return listen<ClientInjectResult>("client-inject_result", (e) =>
    handler(e.payload),
  );
}

/** 存储扫描进度（后端按分类节流推送，200ms 一次）。 */
export interface StorageScanProgress {
  scanId: number;
  category: string;
  files: number;
  bytes: number;
}

export function onStorageScanProgress(
  handler: (payload: StorageScanProgress) => void,
): Promise<Unlisten> {
  return listen<StorageScanProgress>("storage-scan-progress", (e) =>
    handler(e.payload),
  );
}

/** 单个存储分类扫描完成（先到先显示的数据来源）。 */
export function onStorageCategoryScanned(
  handler: (payload: { scanId: number; category: StorageCategoryScan }) => void,
): Promise<Unlisten> {
  return listen<{ scanId: number; category: StorageCategoryScan }>(
    "storage-category-scanned",
    (e) => handler(e.payload),
  );
}

/** 整次存储扫描完成，附最终快照。 */
export function onStorageScanFinished(
  handler: (payload: { scanId: number; snapshot: StorageScanSnapshot }) => void,
): Promise<Unlisten> {
  return listen<{ scanId: number; snapshot: StorageScanSnapshot }>(
    "storage-scan-finished",
    (e) => handler(e.payload),
  );
}

/** 存储扫描整体失败。 */
export function onStorageScanFailed(
  handler: (payload: { scanId: number; error: string }) => void,
): Promise<Unlisten> {
  return listen<{ scanId: number; error: string }>("storage-scan-failed", (e) =>
    handler(e.payload),
  );
}

/** 存储清理完成，负载为释放字节数与各分类实际删除量。 */
export function onStorageCleaned(
  handler: (payload: { freedBytes: number; cleared: Record<string, number> }) => void,
): Promise<Unlisten> {
  return listen<{ freedBytes: number; cleared: Record<string, number> }>(
    "storage-cleaned",
    (e) => handler(e.payload),
  );
}

