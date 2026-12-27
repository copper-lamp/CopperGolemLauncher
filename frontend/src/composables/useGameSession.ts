// 游戏会话状态：全局单例，跟踪「未启动 / 启动中 / 运行中」。
//
// 为什么放全局而不是 `HomePage` 的局部状态：按钮形态（启动 → 退出）取决于
// **游戏进程的真实状态**，而用户在游戏运行期间可以随意切换页面。把状态留在
// 开始页里，用户从设置页回来时按钮就会退回「启动」，进而允许对已在运行的
// 实例再启动一次。
//
// 内核事件负责会话迁移；`home_game_running` 用于恢复已有会话、
// 以及在结束命令后对齐实时状态。内核也会接管已在运行的进程的退出监控。
import { ref } from "vue";

import { homeGameRunning } from "../api/home";
import { onGameExited, onGameLaunched } from "../events";
import { currentPlatform } from "./usePlatform";
import { sessionEvent } from "./useRunningInstances";

/** 会话状态。 */
export type GameSessionState = "idle" | "launching" | "running";

/** 当前状态。 */
export const gameSessionState = ref<GameSessionState>("idle");
/** 状态所属的实例名；`idle` 时为空串。 */
export const gameSessionName = ref("");

let started = false;
let stateRevision = 0;
let syncRequest = 0;

/** 进入「启动中」；同一时刻只允许一个启动流程。 */
export function beginLaunch(name: string): void {
  stateRevision += 1;
  gameSessionName.value = name;
  gameSessionState.value = "launching";
}

/** 回到「未启动」。 */
export function endSession(): void {
  stateRevision += 1;
  gameSessionState.value = "idle";
  gameSessionName.value = "";
}

/** 该实例当前是否处于启动中或运行中（用于按钮形态与禁用）。 */
export function isSessionBusy(name: string): boolean {
  return gameSessionState.value !== "idle" && gameSessionName.value === name;
}

/**
 * 与真实进程状态对齐一次。
 *
 * 只在「非启动中」时覆盖：启动确认窗口内进程可能还没起来，此时用一次
 * `false` 覆盖会把刚点下的启动直接判成失败。
 */
export async function syncSessionState(name: string): Promise<void> {
  if (currentPlatform() === "android-arm64" || !name || gameSessionState.value === "launching") return;
  const revision = stateRevision;
  const request = ++syncRequest;
  try {
    const running = await homeGameRunning(name);
    if (revision !== stateRevision || request !== syncRequest) return;
    if (running) {
      gameSessionName.value = name;
      gameSessionState.value = "running";
    } else if (gameSessionName.value === name) {
      endSession();
    }
  } catch {
    // 探测失败（版本目录不可用等）时保持现状，不打断界面。
  }
}

/** 订阅内核事件，挂载一次即可（重复调用无副作用）。 */
export async function initGameSession(): Promise<void> {
  if (started || currentPlatform() === "android-arm64") return;
  started = true;

  await Promise.all([
    onGameLaunched(({ name }) => {
      sessionEvent(name, true);
      stateRevision += 1;
      gameSessionName.value = name;
      gameSessionState.value = "running";
    }),
    onGameExited(({ name }) => {
      sessionEvent(name, false);
      // 只接受属于当前会话的退出，避免启动 A 时收到 B 的退出把状态清掉。
      if (gameSessionName.value === name) endSession();
      else if (!gameSessionName.value) stateRevision += 1;
    }),
  ]);
}
