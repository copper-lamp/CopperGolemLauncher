// 账户 API：当前账户、发起登录、退出登录、刷新、取启动凭证。
//
// 登录流程状态经 `account.login.state` 事件推送；账户变化经 `account.changed`。

import type { JsonValue } from "./types";
import { call } from "./core";

/** 账户公开信息。 */
export interface AccountInfo {
  id: string;
  gamertag: string;
  xuid: string | null;
  /** WAM 的 WebAccount.Id（PUID）；只用于取票，不参与 profile 比对。 */
  wam_account_id?: string | null;
  /** Xbox 档案头像 URL；未取到时为 null，界面回退成 gamertag 首字母。 */
  avatar_url?: string | null;
  /** Microsoft 账户对象 ID（XAL 使用）。 */
  msa_user_id?: string | null;
  /** 是否为当前启动账户。 */
  active?: boolean;
  needs_login?: boolean;
}

/** 设备码信息（前端展示授权链接与用户码）。 */
export interface DeviceCodeInfo {
  user_code: string;
  verification_uri: string;
  /** 带一次性代码的完整授权链接（浏览器打开后自动填入用户码）。 */
  verification_uri_complete: string;
  message: string;
  expires_in_sec: number;
}

/** 登录流程状态。 */
export type LoginState = "waiting" | "authorized" | "done" | "failed" | "cancelled";

/** 面向界面的登录错误码；技术原因只写日志。 */
export type LoginErrorCode =
  | "network"
  | "timeout"
  | "proxy"
  | "declined"
  | "expired"
  | "invalid_code"
  | "account_mismatch"
  | "config"
  | "server"
  | "web_network"
  | "web_ssl"
  | "web_blocked"
  | "web_passkey"
  | "unknown";

/** 内置登录的授权信息。 */
export interface WebLoginInfo {
  authorize_url: string;
  redirect_uri: string;
}

/** 当前启动账户。 */
export function accountCurrent(): Promise<AccountInfo | null> {
  return call<AccountInfo | null>("account_current");
}

/** 全部已登录账户（当前启动账户排在最前）。 */
export function accountList(): Promise<AccountInfo[]> {
  return call<AccountInfo[]>("account_list");
}

/** 切换当前启动账户。 */
export function accountSelect(accountId: string): Promise<AccountInfo> {
  return call<AccountInfo>("account_select", { accountId });
}

/** 删除一个账户（凭证、数据库记录与 XAL 目录一起清除）。 */
export function accountRemove(accountId: string): Promise<void> {
  return call<void>("account_remove", { accountId });
}

/** 发起设备码登录：返回授权信息，后台自动轮询。不会自动打开浏览器。 */
export function accountBeginLogin(accountId?: string): Promise<DeviceCodeInfo> {
  return call<DeviceCodeInfo>("account_begin_login", { accountId: accountId ?? null });
}

/**
 * 发起内置授权码登录：后端生成 state 与授权链接，并打开应用内 WebView。
 *
 * 只有 Android 支持；桌面端继续使用 WAM。
 */
export function accountBeginWebLogin(): Promise<WebLoginInfo> {
  return call<WebLoginInfo>("account_begin_web_login");
}

/**
 * 重新打开当前登录流程的授权页。
 *
 * `inApp` 为 true 时在应用内 WebView 打开，用于系统浏览器不可用的情况。
 */
export function accountOpenLoginPage(inApp: boolean): Promise<void> {
  return call<void>("account_open_login_page", { inApp });
}

/** 取消当前设备码登录；后台轮询会在下一个检查点退出。 */
export function accountCancelLogin(): Promise<void> {
  return call<void>("account_cancel_login");
}

/** Microsoft 账户授权（WAM）：弹出系统账户界面，返回选定账户身份。 */
export function accountWamSignIn(): Promise<AccountInfo> {
  return call<AccountInfo>("account_wam_sign_in");
}

/** 退出登录。 */
export function accountLogout(): Promise<void> {
  return call<void>("account_logout");
}

/**
 * 补齐账户头像：内核会在缺少头像时重新换票取一次（老账户行没有头像）。
 *
 * 取不到返回 `null`，调用方继续用首字母兜底，不要当成错误弹提示。
 */
export function accountRefreshAvatar(): Promise<string | null> {
  return call<string | null>("account_refresh_avatar");
}

/** 刷新当前账户令牌。 */
export function accountRefresh(): Promise<void> {
  return call<void>("account_refresh");
}

/** 取当前账户的 MSA + XSTS 凭证（供启动游戏使用）。 */
export function accountCredentials(): Promise<JsonValue> {
  return call<JsonValue>("account_credentials");
}
