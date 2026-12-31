// 内核命令统一封装：invoke 包装 + 错误归一化 + 无响应保护。
//
// 后端命令均返回 `CommandResult<T>`；出错时 payload 为
// `{ kind: string, message: string }`（见 Rust `CommandError`），
// 这里统一抛 `KernelApiError`，业务层捕获后做 Toast / 弹窗反馈。
//
// # 为什么必须有无响应保护（安卓卡加载事故的直接结论）
//
// Tauri 的 `invoke` 在 IPC 桥缺失时既不 resolve 也不 reject（见 `boot.ts`），
// 而业务代码普遍写成「await 成功才把 loading 置回 false」。两者相叠的结果就是
// 界面永远停在加载态、点哪都没反应，且**没有任何错误冒出来**。
// 因此这里给每个调用加默认超时：无响应必须变成一条明确错误，而不是无限等待。
//
// 超时值按「内核真实耗时」分级，而不是一律取最小值：
// - 普通命令（读设置 / 列表 / 状态查询）等待时间远小于一秒，默认上限足够宽裕；
// - 网络、解包、安装等命令必须显式声明更长的预算（见 `LONG_RUNNING_COMMANDS`），
//   否则会把正常的长任务误判为无响应。

import { invoke } from "@tauri-apps/api/core";
import { reportError, safeContext, type ErrorContext } from '../services/errtips';

import { waitForIpcBridge } from "../boot";

/** 后端命令错误（与 Rust `CommandError` 同构）。 */
export interface CommandErrorPayload {
  kind: string;
  message: string;
  context?: ErrorContext;
}

/** 命令调用错误。 */
export class KernelApiError extends Error {
  readonly kind: string;
  readonly context: ErrorContext;

  constructor(payload: CommandErrorPayload) {
    super(payload.message);
    this.name = "KernelApiError";
    this.kind = payload.kind;
    this.context = safeContext(payload.context ?? {});
  }
}

/** 判断是否为后端命令错误。 */
export function isKernelApiError(e: unknown): e is KernelApiError {
  return e instanceof KernelApiError;
}

/** 默认无响应上限：普通命令够用，且远早于用户失去耐心。 */
const DEFAULT_TIMEOUT_MS = 30_000;

/**
 * 长任务命令的显式预算（毫秒）。
 *
 * 这些命令会联网、解包或跑安装流水线，耗时以分钟计：给它们 30 秒的默认值
 * 会把正常任务误报成「无响应」。名单**必须**随新增长任务命令同步，
 * 因此这里只登记真正会长时间阻塞的那几个，而不是把所有命令都放宽。
 */
const LONG_RUNNING_COMMANDS: Record<string, number> = {
  game_dependencies_probe: 120_000,
  game_dependencies_install: 1_200_000,
  // 商店 / 微软账户往返（含设备注册与重定向）。
  account_begin_login: 180_000,
  account_wam_sign_in: 180_000,
  account_windows_retry_store: 240_000,
  account_refresh: 120_000,
  // 安装流水线（校验整包、解包、注册版本）与整包重装。
  game_download_install: 900_000,
  game_download_import_apk: 900_000,
  // Android backup includes the system save picker and streaming the full instance.
  game_download_backup_instance: 7_200_000,
  home_content_export: 7_200_000,
  // Play 登录在宿主内最多等待 180 秒，随后还需完成账号会话初始化。
  play_sign_in: 360_000,
  play_details: 180_000,
  play_version_catalog: 120_000,
  // Play 下载命令在文件全部下载完成后才返回；进度走独立事件。
  play_download: 7_200_000,
  play_download_version: 7_200_000,
  play_install: 900_000,
  // 下载与安装共用的长任务投递。
  download_enqueue: 120_000,
  // 内容下载：远端清单 / 详情 / 文档 / 环境探测（均带网络往返）。
  content_download_list: 120_000,
  content_download_detail: 120_000,
  content_download_file_stats: 120_000,
  content_download_readme: 120_000,
  content_download_repository_document: 40_000,
  content_download_game_versions: 120_000,
  content_download_download: 120_000,
  content_download_lip_env: 300_000,
  content_download_lip_install: 600_000,
  // 游戏启动：准备运行时并唤起游戏进程 / Activity。
  home_launch: 300_000,
  // 元数据源刷新（索引 + 分片下载与校验）。
  registry_refresh: 300_000,
  // 更新检查与安装：检查是单次 GitHub 往返；投递需回读摘要资产，预算同下载。
  updater_check: 120_000,
  updater_download: 120_000,
  updater_install: 900_000,
  // 附加模块安装（下载 + 解包 + 校验）。
  modules_install: 600_000,
  // 附加模块后端调用：模块自定义命令耗时未知，按长任务处理。
  module_invoke: 600_000,
};

/**
 * 调用前等待宿主 IPC 桥出现的上限。
 *
 * 取值与引导里的桥探测同量级（引导探测 10s）：这里只为覆盖「初始化脚本略晚于
 * 应用脚本」的启动竞态，不为「桥永远不来」买单——那属于硬故障，应尽快报错。
 */
const BRIDGE_WAIT_MS = 2000;

/** 单次调用的可选项。 */
export interface CallOptions {
  /** 覆盖无响应上限（毫秒）。 */
  timeoutMs?: number;
  /** Background probes present failures inline, without a global notification. */
  silent?: boolean;
}

/** 该命令的无响应上限。 */
function timeoutFor(cmd: string, overrides?: CallOptions): number {
  if (overrides?.timeoutMs !== undefined) return overrides.timeoutMs;
  return LONG_RUNNING_COMMANDS[cmd] ?? DEFAULT_TIMEOUT_MS;
}

/**
 * 调用内核命令，统一错误归一化为 `KernelApiError`。
 *
 * 三种失败都归一到同一个错误类型，业务层不必分别处理：
 * - 宿主 IPC 桥缺失 → kind: "ipc-unavailable"（见下文的早期返回）；
 * - 后端明确报错 → 原样保留 `kind` / `message`；
 * - 超时无响应 → `kind: "timeout"`，消息里带上命令名与等待时长，
 *   便于用户反馈时直接说明是哪一步卡住。
 */
export async function call<T>(
  cmd: string,
  args?: Record<string, unknown>,
  options?: CallOptions,
): Promise<T> {
  const budget = timeoutFor(cmd, options);
  let timer = 0;
  const timeout = new Promise<never>((_, reject) => {
    timer = window.setTimeout(() => {
      reject(
        new KernelApiError({
          kind: "timeout",
          message: `内核命令 ${cmd} 在 ${budget}ms 内没有响应`,
          context: { code: 'ipc_timeout', source: 'frontend', timeout_scope: 'ipc', operation: cmd },
        }),
      );
    }, budget);
  });

  try {
    // 关键：桥缺失时 **必须** 在调用之前就返回错误，不能交给 invoke 去等。
    //
    // `@tauri-apps/api` 的 invoke 在桥缺失时会把调用压进队列并每 50ms 轮询
    // `window.__TAURI_INTERNALS__.ipc`（Tauri `scripts/core.js`）。那个 Promise
    // **永不 settle**，于是 `Promise.race` 永远等不到超时分支——实测 120s 仍停在
    // 加载态。超时保护只对「已发出的调用」有效，桥没起来这条路径必须在源头拦住。
    if (!(await waitForIpcBridge(BRIDGE_WAIT_MS))) {
      throw new KernelApiError({
        kind: "ipc-unavailable",
        message: `宿主 IPC 桥未注入，内核命令 ${cmd} 无法送达`,
        context: { code: 'ipc_unavailable', source: 'frontend', operation: cmd },
      });
    }
    return await Promise.race([invoke<T>(cmd, args), timeout]);
  } catch (e) {
    const error = e instanceof KernelApiError ? e
      : typeof e === 'object' && e !== null && 'kind' in e && 'message' in e
        ? new KernelApiError(e as unknown as CommandErrorPayload)
        : new KernelApiError({ kind: 'invoke', message: typeof e === 'string' ? e : String(e) });
    if (!options?.silent) reportError(error, { operation: cmd });
    throw error;
  } finally {
    // 命令成功返回后必须清掉定时器：否则它会在后台把进程多留 30 秒，
    // 移动端还可能因此被系统判定为后台活跃。
    window.clearTimeout(timer);
  }
}
