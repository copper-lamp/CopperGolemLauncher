// GitHub 统一加速设置 API：读取快照、切换开关/模式、选节点、维护自定义前缀、测速。
//
// 测速命令立即返回，进度通过 `github-proxy-probe` 事件推送；只有事件桥不可用时
// 页面才会在测速期间用快照轮询兜底。事件字段与内核 `services::github_proxy` 的
// json! 载荷同构。

import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call } from "./core";

/** 能力标识：api / raw / git / asset。 */
export type GithubCapability = "api" | "raw" | "git" | "asset";

/** 节点视图（与后端 `ProxyNodeView` 同构，camelCase）。 */
export interface GithubProxyNode {
  id: string;
  label: string;
  provider: string;
  prefix: string;
  builtin: boolean;
  capabilities: GithubCapability[];
  /** 能力 -> 延迟毫秒；无数据为 null。 */
  latencyMs: Record<string, number | null>;
  /** 能力 -> 是否可用；无数据为 null。 */
  available: Record<string, boolean | null>;
  /** 能力 -> 最近失败原因。 */
  errors: Record<string, string | null>;
}

/** 当前配置与测速结果快照（与后端 `GithubProxySnapshot` 同构）。 */
export interface GithubProxySnapshot {
  enabled: boolean;
  mode: "auto" | "manual";
  selected: string;
  region: string;
  regionSource: string;
  nodes: GithubProxyNode[];
  probeRunning: boolean;
  probeStartedAt: number | null;
  probeDone: number;
  probeTotal: number;
  probedAt: number | null;
  probeFresh: boolean;
}

/** 单条测速事件。开始与结束事件的 nodeId 为 null。 */
export interface GithubProxyProbeEvent {
  running: boolean;
  nodeId: string | null;
  kind: GithubCapability | null;
  ok: boolean | null;
  latencyMs: number | null;
  status: number | null;
  error: string | null;
  done: number;
  total: number;
  cancelled?: boolean;
}

/** 当前快照。 */
export function githubProxySnapshot(): Promise<GithubProxySnapshot> {
  return call<GithubProxySnapshot>("github_proxy_snapshot");
}

/** 启用 / 关闭 GitHub 加速（关闭后全部直连）。 */
export function githubProxySetEnabled(enabled: boolean): Promise<GithubProxySnapshot> {
  return call<GithubProxySnapshot>("github_proxy_set_enabled", { enabled });
}

/** 切换 auto / manual。 */
export function githubProxySetMode(mode: "auto" | "manual"): Promise<GithubProxySnapshot> {
  return call<GithubProxySnapshot>("github_proxy_set_mode", { mode });
}

/** 手动模式固定节点。 */
export function githubProxySetSelected(id: string): Promise<GithubProxySnapshot> {
  return call<GithubProxySnapshot>("github_proxy_set_selected", { id });
}

/** 新增自定义前缀，返回保存后的列表。 */
export function githubProxyAddCustom(prefix: string): Promise<string[]> {
  return call<string[]>("github_proxy_add_custom", { prefix });
}

/** 删除自定义前缀，返回保存后的列表。 */
export function githubProxyRemoveCustom(prefix: string): Promise<string[]> {
  return call<string[]>("github_proxy_remove_custom", { prefix });
}

/** 启动测速；缓存新鲜且 force=false 时内核直接返回。 */
export function githubProxyProbe(force = false): Promise<void> {
  return call<void>("github_proxy_probe", { force });
}

/** 取消正在进行的测速。 */
export function githubProxyCancelProbe(): Promise<void> {
  return call<void>("github_proxy_cancel_probe");
}

/** 监听测速进度，返回取消监听的函数。 */
export async function listenGithubProxyProbe(
  handler: (event: GithubProxyProbeEvent) => void,
): Promise<UnlistenFn> {
  return listen<GithubProxyProbeEvent>("github-proxy-probe", (event) => handler(event.payload));
}
