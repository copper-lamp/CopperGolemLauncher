// 账户状态：当前账户 + 登录流程状态机。
//
// 登录流程：waiting（浏览器授权中）→ done / failed，状态经
// `account.login.state` 事件驱动；账户本体经 `account.changed` 更新。

import { readonly, ref } from "vue";

import {
  accountBeginLogin,
  accountBeginWebLogin,
  accountCancelLogin,
  accountCurrent,
  accountList,
  accountLogout,
  accountOpenLoginPage,
  accountRefreshAvatar,
  accountRemove,
  accountSelect,
  accountWamSignIn,
  type AccountInfo,
  type DeviceCodeInfo,
  type LoginErrorCode,
  type LoginState,
} from "../api/account";
import {
  onAccountChanged,
  onAccountLoginState,
  onProfileMismatch,
  type ProfileMismatch,
} from "../events";
import { useI18n } from "../i18n";
import { showToast } from "./useToast";

const account = ref<AccountInfo | null>(null);
const accounts = ref<AccountInfo[]>([]);
const loginWaiting = ref(false);
/** 登录弹窗阶段：选择验证方式 → 设备码 / 内置登录 → 结果。 */
export type LoginPhase = "idle" | "choose" | "device" | "web" | "done" | "failed";
const loginPhase = ref<LoginPhase>("idle");
/** 设备码登录阶段；`idle` 表示当前没有设备码流程。 */
const loginState = ref<LoginState | "idle">("idle");
const loginAccountId = ref<string | null>(null);
/** 登录失败/取消时后端给出的原因（仅用于日志与兜底展示）。 */
const loginReason = ref<string | null>(null);
/** 面向界面的错误码；优先于 reason 展示。 */
const loginErrorCode = ref<LoginErrorCode | null>(null);
/** 最近一次选择的登录方式，用于失败后原路重试。 */
const lastLoginMethod = ref<"device" | "web" | null>(null);
const deviceCode = ref<DeviceCodeInfo | null>(null);
const profileMismatch = ref<ProfileMismatch | null>(null);

/** 成功后短暂展示「登录成功」再收起弹层。 */
let loginDismissTimer: ReturnType<typeof setTimeout> | undefined;

function clearLoginDismissTimer() {
  if (loginDismissTimer !== undefined) {
    clearTimeout(loginDismissTimer);
    loginDismissTimer = undefined;
  }
}

function scheduleLoginDismiss() {
  clearLoginDismissTimer();
  loginDismissTimer = setTimeout(() => {
    deviceCode.value = null;
    loginState.value = "idle";
    loginPhase.value = "idle";
    loginReason.value = null;
    loginErrorCode.value = null;
    loginDismissTimer = undefined;
  }, 1500);
}

/** 重新拉取账户列表（事件未携带列表时的兜底）。 */
async function refreshAccounts(): Promise<void> {
  try {
    accounts.value = await accountList();
  } catch {
    // 列表拉取失败时保留现有内容，不把界面清空。
  }
}

/** 初始化：拉取当前账户并订阅事件。 */
/**
 * 补取头像。
 *
 * 旧版本登录写进库里的账户行没有 `avatar_url`，只靠登录时抓取的话，已登录用户
 * 必须退出重登才看得到头像。这里在启动时补一次，内核取到后会广播
 * `account.changed`，界面自动换图；取不到就安静地保留首字母兜底。
 */
async function ensureAvatar(): Promise<void> {
  try {
    const url = await accountRefreshAvatar();
    if (url && account.value) account.value = { ...account.value, avatar_url: url };
  } catch {
    // 头像不是必需品：网络不通、票据失效都只影响这一张图。
  }
}

export async function initAccount(): Promise<void> {
  try {
    const [current, list] = await Promise.all([accountCurrent(), accountList()]);
    account.value = current;
    accounts.value = list;
  } catch {
    // 内核未就绪时视为未登录。
  }
  const { t } = useI18n();
  await Promise.all([
    onAccountChanged((a, list) => {
      account.value = a;
      if (list.length > 0) {
        accounts.value = list;
      } else {
        void refreshAccounts();
      }
    }),
    onProfileMismatch((payload) => {
      profileMismatch.value = payload;
      showToast(t("account.profile_mismatch_toast"), "error", 8000);
    }),
    onAccountLoginState((state, reason, code, accountId) => {
      loginAccountId.value = accountId;
      loginState.value = state;
      loginReason.value = reason;
      loginErrorCode.value = code;
      // authorized 仍在流程中：浏览器已确认，正在换取 Xbox 票据。
      if (state === "waiting" || state === "authorized") {
        clearLoginDismissTimer();
        loginWaiting.value = true;
        return;
      }
      const wasOpen = loginPhase.value !== "idle";
      loginWaiting.value = false;
      if (state === "done") {
        loginPhase.value = "done";
        scheduleLoginDismiss();
        return;
      }
      if (state === "cancelled") {
        deviceCode.value = null;
        loginPhase.value = "idle";
        return;
      }
      // 失败时保留弹窗，让用户看到错误码对应的文案并直接重试。
      loginPhase.value = "failed";
      if (!wasOpen) {
        showToast(
          t(code ? `account.login_error_${code}` : "account.login_status_failed"),
          "error",
        );
      }
    }),
  ]);

  if (account.value && !account.value.avatar_url) void ensureAvatar();
}

export function useAccount() {
  const { t } = useI18n();

  function resetLogin() {
    clearLoginDismissTimer();
    loginWaiting.value = false;
    deviceCode.value = null;
    loginState.value = "idle";
    loginPhase.value = "idle";
    loginReason.value = null;
    loginErrorCode.value = null;
  }

  /**
   * 打开登录弹窗：只展示验证方式，不发起任何网络请求，也不打开浏览器。
   */
  function openLogin() {
    if (loginWaiting.value) return;
    resetLogin();
    lastLoginMethod.value = null;
    loginPhase.value = "choose";
  }

  /** 系统浏览器方式：先取设备码，用户点击后才打开浏览器。 */
  async function startDeviceLogin(accountId?: string) {
    if (loginWaiting.value) return;
    lastLoginMethod.value = "device";
    deviceCode.value = null;
    loginPhase.value = "device";
    loginState.value = "waiting";
    loginReason.value = null;
    loginErrorCode.value = null;
    try {
      const info = await accountBeginLogin(accountId);
      // 请求返回前用户已关闭弹层：撤销刚建立的流程，避免后台任务残留。
      if (loginPhase.value !== "device") {
        void cancelLogin();
        return;
      }
      loginWaiting.value = true;
      deviceCode.value = info;
      showToast(t("account.login_code_ready"), "info", 6000);
    } catch (error) {
      if (loginPhase.value !== "device") return;
      loginWaiting.value = false;
      loginPhase.value = "failed";
      loginErrorCode.value = loginErrorCode.value ?? "unknown";
      console.warn("[account] begin device login failed", error);
    }
  }

  /** 内置登录方式：后端生成授权链接并打开应用内 WebView。 */
  async function startWebLogin() {
    if (loginWaiting.value) return;
    lastLoginMethod.value = "web";
    loginPhase.value = "web";
    loginState.value = "waiting";
    loginReason.value = null;
    loginErrorCode.value = null;
    try {
      await accountBeginWebLogin();
      // 请求返回前用户已关闭弹层：撤销刚建立的流程，避免后台任务残留。
      if (loginPhase.value !== "web") {
        void cancelLogin();
        return;
      }
      loginWaiting.value = true;
    } catch (error) {
      if (loginPhase.value !== "web") return;
      loginWaiting.value = false;
      loginPhase.value = "failed";
      loginErrorCode.value = loginErrorCode.value ?? "unknown";
      console.warn("[account] begin web login failed", error);
    }
  }

  /** 失败后按上一次选择的方式重试；先清掉可能残留的后端流程。 */
  async function retryLogin() {
    const method = lastLoginMethod.value;
    await cancelLogin();
    if (method === "web") await startWebLogin();
    else await startDeviceLogin();
  }

  /** 内置登录失败时一键切到系统浏览器。 */
  async function switchToDeviceLogin() {
    await cancelLogin();
    await startDeviceLogin();
  }

  /** 设备码阶段改用内置登录：先撤销设备码流程，避免两个流程互斥冲突。 */
  async function switchToWebLogin() {
    await cancelLogin();
    await startWebLogin();
  }

  /** 取消当前登录；无论后端流程是否已结束都关闭弹窗。 */
  async function cancelLogin() {
    try {
      await accountCancelLogin();
    } catch (error) {
      // 取消是幂等操作：流程可能已经成功或失败，不应因此阻止用户关闭弹层。
      console.warn("[account] cancel login failed", error);
    }
    resetLogin();
    lastLoginMethod.value = null;
  }

  /** 重新打开设备码授权页；`inApp` 为 true 时在应用内 WebView 打开。 */
  async function openLoginPage(inApp: boolean) {
    try {
      await accountOpenLoginPage(inApp);
    } catch (error) {
      console.warn("[account] open login page failed", error);
      showToast(t("account.login_open_browser_failed"), "error");
    }
  }

  /** 关闭已结束的登录弹层；流程仍在进行时必须先取消。 */
  function dismissLogin() {
    if (loginWaiting.value) return;
    resetLogin();
  }

  /**
 * Microsoft 账户授权（WAM）。
 *
 * 会弹出系统账户界面并阻塞到用户完成或取消，因此与设备码登录共用
 * `loginWaiting`，避免两条流程并发互相顶掉状态。
 */
async function beginWamSignIn() {
    if (loginWaiting.value) return;
    loginWaiting.value = true;
    try {
      account.value = await accountWamSignIn();
      await refreshAccounts();
      showToast(t("account.store_authorized"), "success");
    } catch (e) {
      showToast(String(e), "error");
    } finally {
      loginWaiting.value = false;
    }
  }

  async function logout() {
    try {
      await accountLogout();
      await refreshAccounts();
      showToast(t("common.success"), "success");
    } catch (e) {
      showToast(String(e), "error");
    }
  }

  /** 切换当前启动账户。 */
  async function selectAccount(accountId: string) {
    try {
      account.value = await accountSelect(accountId);
      await refreshAccounts();
    } catch (e) {
      showToast(String(e), "error");
    }
  }

  /** 删除账户；删掉当前账户时内核会自动切到下一个。 */
  async function removeAccount(accountId: string) {
    try {
      await accountRemove(accountId);
      account.value = await accountCurrent();
      await refreshAccounts();
    } catch (e) {
      showToast(String(e), "error");
    }
  }

  return {
    account: readonly(account),
    accounts: readonly(accounts),
    loginWaiting: readonly(loginWaiting),
    loginPhase: readonly(loginPhase),
    loginState: readonly(loginState),
    loginAccountId: readonly(loginAccountId),
    loginReason: readonly(loginReason),
    loginErrorCode: readonly(loginErrorCode),
    lastLoginMethod: readonly(lastLoginMethod),
    deviceCode: readonly(deviceCode),
    profileMismatch: readonly(profileMismatch),
    clearProfileMismatch: () => {
      profileMismatch.value = null;
    },
    openLogin,
    startDeviceLogin,
    startWebLogin,
    retryLogin,
    switchToDeviceLogin,
    switchToWebLogin,
    cancelLogin,
    openLoginPage,
    dismissLogin,
    beginWamSignIn,
    logout,
    selectAccount,
    removeAccount,
  };
}
