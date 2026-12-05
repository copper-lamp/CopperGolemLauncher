// 账户状态：当前账户 + 登录流程状态机。
//
// 登录流程：waiting（浏览器授权中）→ done / failed，状态经
// `account.login.state` 事件驱动；账户本体经 `account.changed` 更新。

import { readonly, ref } from "vue";

import {
  accountBeginLogin,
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
/** 设备码登录阶段；`idle` 表示当前没有设备码流程。 */
const loginState = ref<LoginState | "idle">("idle");
/** 登录失败/取消时后端给出的原因。 */
const loginReason = ref<string | null>(null);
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
    loginReason.value = null;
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
    onAccountLoginState((state, reason) => {
      loginState.value = state;
      loginReason.value = reason;
      // authorized 仍在流程中：浏览器已确认，正在换取 Xbox 票据。
      if (state === "waiting" || state === "authorized") {
        clearLoginDismissTimer();
        loginWaiting.value = true;
        return;
      }
      loginWaiting.value = false;
      // 失败时保留设备码，让安卓登录弹层能展示失败原因并直接重试；成功时
      // 短暂展示成功状态，取消则立即关闭。
      if (state === "done") {
        scheduleLoginDismiss();
      } else {
        clearLoginDismissTimer();
      }
      if (state === "cancelled") {
        deviceCode.value = null;
      }
      if (state === "failed") {
        showToast(reason ?? t("account.login_status_failed"), "error");
      }
    }),
  ]);

  if (account.value && !account.value.avatar_url) void ensureAvatar();
}

export function useAccount() {
  const { t } = useI18n();

  async function beginLogin() {
    if (loginWaiting.value) return;
    try {
      loginState.value = "waiting";
      loginReason.value = null;
      const info = await accountBeginLogin();
      loginWaiting.value = true;
      // 浏览器可能被系统拦截；把用户码留在界面里，用户仍可手动打开授权页。
      deviceCode.value = info;
      showToast(t("account.login_begin_hint"), "info", 6000);
    } catch (e) {
      loginState.value = "idle";
      deviceCode.value = null;
      showToast(String(e), "error");
    }
  }

  /** 取消当前设备码登录；无论后端流程是否已结束都关闭界面。 */
  async function cancelLogin() {
    try {
      await accountCancelLogin();
    } catch (error) {
      // 取消是幂等操作：流程可能已经成功或失败，不应因此阻止用户关闭弹层。
      console.warn("[account] cancel login failed", error);
    }
    clearLoginDismissTimer();
    loginWaiting.value = false;
    deviceCode.value = null;
    loginState.value = "idle";
    loginReason.value = null;
  }

  /** 重新打开授权页；`inApp` 为 true 时在应用内 WebView 打开。 */
  async function openLoginPage(inApp: boolean) {
    try {
      await accountOpenLoginPage(inApp);
    } catch (e) {
      showToast(String(e).replace(/^Error:\s*/, ""), "error");
    }
  }

  /** 关闭已结束的登录弹层；流程仍在进行时必须先取消。 */
  function dismissLogin() {
    if (loginWaiting.value) return;
    clearLoginDismissTimer();
    deviceCode.value = null;
    loginState.value = "idle";
    loginReason.value = null;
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
    loginState: readonly(loginState),
    loginReason: readonly(loginReason),
    deviceCode: readonly(deviceCode),
    profileMismatch: readonly(profileMismatch),
    clearProfileMismatch: () => {
      profileMismatch.value = null;
    },
    beginLogin,
    cancelLogin,
    openLoginPage,
    dismissLogin,
    beginWamSignIn,
    logout,
    selectAccount,
    removeAccount,
  };
}
