<script setup lang="ts">
// Android 设备码登录底部弹层。
//
// 设计目标：把「代码 + 状态 + 兜底入口」收拢到一个不依赖浏览器是否成功打开的
// 界面里。浏览器自动打开失败、用户关掉浏览器、或设备没有可用浏览器时，都能在
// 这里复制代码、重新打开授权页、改用应用内 WebView，或直接取消登录。

import { computed, onBeforeUnmount, ref, watch } from "vue";
import {
  AlertCircle,
  AppWindow,
  CheckCircle2,
  Copy,
  ExternalLink,
  Globe,
  LoaderCircle,
  X,
} from "@lucide/vue";

import { useAccount } from "../composables/useAccount";
import { showToast } from "../composables/useToast";
import { useI18n } from "../i18n";

const { t } = useI18n();
const {
  cancelLogin,
  deviceCode,
  dismissLogin,
  lastLoginMethod,
  loginErrorCode,
  loginPhase,
  loginState,
  loginWaiting,
  openLoginPage,
  retryLogin,
  startDeviceLogin,
  startWebLogin,
  switchToDeviceLogin,
  switchToWebLogin,
} = useAccount();

const visible = computed(() => loginPhase.value !== "idle");
const choosing = computed(() => loginPhase.value === "choose");
const device = computed(() => loginPhase.value === "device");
const web = computed(() => loginPhase.value === "web");
const done = computed(() => loginPhase.value === "done");
const failed = computed(() => loginPhase.value === "failed");
const waiting = computed(() => loginState.value === "waiting");
const authorized = computed(() => loginState.value === "authorized");
const inProgress = computed(() => waiting.value || authorized.value);
const webFallback = computed(
  () =>
    lastLoginMethod.value === "web" ||
    Boolean(loginErrorCode.value?.startsWith("web_")),
);
const errorText = computed(() =>
  loginErrorCode.value
    ? t(`account.login_error_${loginErrorCode.value}`)
    : t("account.login_status_failed"),
);

const now = ref(Date.now());
const expiresAt = ref(0);
let timer: number | undefined;

function stopTimer() {
  if (timer !== undefined) {
    window.clearInterval(timer);
    timer = undefined;
  }
}

function startTimer() {
  stopTimer();
  timer = window.setInterval(() => {
    now.value = Date.now();
  }, 1000);
}

// 设备码有效期由后端返回；用户码变化即视为新流程，重新计时。
watch(
  () => deviceCode.value,
  (info) => {
    if (!info) {
      stopTimer();
      expiresAt.value = 0;
      return;
    }
    expiresAt.value = Date.now() + info.expires_in_sec * 1000;
    now.value = Date.now();
    startTimer();
  },
  { immediate: true },
);

watch(loginState, (state) => {
  if (state === "waiting" && device.value) startTimer();
  else stopTimer();
});

onBeforeUnmount(stopTimer);

const remainingSec = computed(() =>
  Math.max(0, Math.round((expiresAt.value - now.value) / 1000)),
);
const expired = computed(() => expiresAt.value > 0 && remainingSec.value <= 0);
const countdown = computed(() => {
  const minutes = Math.floor(remainingSec.value / 60);
  const seconds = remainingSec.value % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
});

const statusText = computed(() => {
  if (done.value) return t("account.login_status_done");
  if (failed.value) return t("account.login_status_failed");
  if (authorized.value) return t("account.login_status_authorized");
  if (web.value) return t("account.login_web_waiting");
  if (choosing.value) return t("account.login_choose_status");
  return t("account.login_status_waiting");
});

async function copyCode() {
  const code = deviceCode.value?.user_code;
  if (!code) return;
  try {
    await navigator.clipboard.writeText(code);
    showToast(t("account.login_code_copied"), "success");
  } catch {
    showToast(t("account.login_copy_failed"), "error");
  }
}

async function reopenBrowser() {
  await openLoginPage(false);
}

async function cancel() {
  await cancelLogin();
}

function closeSheet() {
  if (done.value) {
    dismissLogin();
    return;
  }
  void cancel();
}

async function retry() {
  if (loginWaiting.value) return;
  await retryLogin();
}

async function useWebLogin() {
  await switchToWebLogin();
}

async function useBrowserLogin() {
  await switchToDeviceLogin();
}
</script>

<template>
  <Teleport to="body">
    <Transition name="login-sheet">
      <div
        v-if="visible"
        class="login-sheet"
        role="dialog"
        aria-modal="true"
        :aria-label="t('account.login_sheet_title')"
      >
        <button
          class="login-sheet__backdrop"
          type="button"
          :aria-label="t('account.login_cancel')"
          @click="closeSheet"
        />
        <section class="login-sheet__panel">
          <header class="login-sheet__head">
            <div class="login-sheet__heading">
              <strong>{{ t("account.login_sheet_title") }}</strong>
              <span
                class="login-sheet__status"
                :class="
                  done
                    ? 'login-sheet__status--done'
                    : failed
                      ? 'login-sheet__status--failed'
                      : ''
                "
              >
                <LoaderCircle
                  v-if="inProgress || choosing"
                  :size="13"
                  class="spin"
                />
                <CheckCircle2 v-else-if="done" :size="13" />
                <AlertCircle v-else-if="failed" :size="13" />
                <Globe v-else :size="13" />
                {{ statusText }}
              </span>
            </div>
            <button
              class="login-sheet__close"
              type="button"
              :aria-label="t('account.login_cancel')"
              @click="closeSheet"
            >
              <X :size="18" />
            </button>
          </header>

          <!-- 第一步：选择验证方式。不发起网络请求，也不打开浏览器。 -->
          <template v-if="choosing">
            <p class="login-sheet__hint">{{ t("account.login_choose_hint") }}</p>
            <div class="login-sheet__methods">
              <button
                class="login-sheet__method"
                type="button"
                @click="startDeviceLogin()"
              >
                <span class="login-sheet__method-icon"><Globe :size="20" /></span>
                <span class="login-sheet__method-copy">
                  <strong>{{ t("account.login_method_browser") }}</strong>
                  <span>{{ t("account.login_method_browser_hint") }}</span>
                </span>
              </button>
              <button
                class="login-sheet__method"
                type="button"
                @click="startWebLogin"
              >
                <span class="login-sheet__method-icon">
                  <AppWindow :size="20" />
                </span>
                <span class="login-sheet__method-copy">
                  <strong>{{ t("account.login_method_in_app") }}</strong>
                  <span>{{ t("account.login_method_in_app_hint") }}</span>
                </span>
              </button>
            </div>
            <p class="login-sheet__hint login-sheet__hint--muted">
              {{ t("account.login_method_passkey_hint") }}
            </p>
          </template>

          <!-- 系统浏览器 / 设备码 -->
          <template v-else-if="device">
            <p class="login-sheet__hint">{{ t("account.login_device_hint") }}</p>
            <div v-if="deviceCode" class="login-sheet__code-block">
              <span class="login-sheet__code-label">
                {{ t("account.login_code_hint") }}
              </span>
              <button class="login-sheet__code" type="button" @click="copyCode">
                {{ deviceCode.user_code }}
              </button>
              <div class="login-sheet__meta">
                <span v-if="waiting">
                  {{
                    expired
                      ? t("account.login_expired")
                      : t("account.login_expires_in", { time: countdown })
                  }}
                </span>
                <span v-else-if="failed">{{ t("account.login_try_again") }}</span>
                <span class="login-sheet__copy-hint">
                  <Copy :size="12" />
                  {{ t("account.login_copy_code") }}
                </span>
              </div>
            </div>
            <div v-else class="login-sheet__web-status">
              <LoaderCircle :size="18" class="spin" />
              <span>{{ t("account.login_code_loading") }}</span>
            </div>
            <div class="login-sheet__actions">
              <button
                class="login-sheet__button login-sheet__button--primary"
                type="button"
                :disabled="!deviceCode || expired"
                @click="reopenBrowser"
              >
                <ExternalLink :size="16" />
                <span>{{ t("account.login_open_browser") }}</span>
              </button>
              <button
                class="login-sheet__button"
                type="button"
                :disabled="expired"
                @click="useWebLogin"
              >
                <AppWindow :size="16" />
                <span>{{ t("account.login_use_in_app") }}</span>
              </button>
            </div>
          </template>

          <!-- 内置登录 -->
          <template v-else-if="web">
            <p class="login-sheet__hint">{{ t("account.login_web_hint") }}</p>
            <div class="login-sheet__web-status">
              <LoaderCircle v-if="inProgress" :size="18" class="spin" />
              <CheckCircle2 v-else-if="authorized" :size="18" />
              <span>
                {{
                  authorized
                    ? t("account.login_status_authorized")
                    : t("account.login_web_waiting")
                }}
              </span>
            </div>
            <div class="login-sheet__actions">
              <button
                class="login-sheet__button"
                type="button"
                @click="useBrowserLogin"
              >
                <Globe :size="16" />
                <span>{{ t("account.login_switch_browser") }}</span>
              </button>
            </div>
          </template>

          <!-- 结果 -->
          <template v-else-if="done">
            <p class="login-sheet__hint login-sheet__hint--success">
              {{ t("account.login_status_done") }}
            </p>
          </template>
          <template v-else-if="failed">
            <p
              class="login-sheet__hint login-sheet__hint--error"
              role="alert"
            >
              {{ errorText }}
            </p>
            <div class="login-sheet__actions">
              <button
                class="login-sheet__button login-sheet__button--primary"
                type="button"
                :disabled="loginWaiting"
                @click="retry"
              >
                <ExternalLink :size="16" />
                <span>{{ t("account.login_retry") }}</span>
              </button>
              <button
                v-if="webFallback"
                class="login-sheet__button"
                type="button"
                :disabled="loginWaiting"
                @click="useBrowserLogin"
              >
                <Globe :size="16" />
                <span>{{ t("account.login_switch_browser") }}</span>
              </button>
            </div>
          </template>

          <button
            v-if="!done"
            class="login-sheet__cancel"
            type="button"
            @click="closeSheet"
          >
            <X :size="16" />
            <span>{{ t("account.login_cancel") }}</span>
          </button>
        </section>
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.login-sheet {
  position: fixed;
  z-index: 220;
  inset: 0;
  display: flex;
  align-items: flex-end;
  justify-content: center;
}
.login-sheet__backdrop {
  position: absolute;
  inset: 0;
  border: 0;
  background: rgb(0 0 0 / 45%);
  cursor: pointer;
}
.login-sheet__panel {
  position: relative;
  box-sizing: border-box;
  width: 100%;
  max-width: 520px;
  max-height: 88dvh;
  overflow-y: auto;
  padding: var(--copper-space-4) var(--copper-space-4)
    calc(var(--copper-space-4) + env(safe-area-inset-bottom, 0px));
  border-radius: var(--copper-radius-card) var(--copper-radius-card) 0 0;
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  box-shadow: var(--copper-shadow-card);
}
.login-sheet__head {
  display: flex;
  align-items: flex-start;
  gap: var(--copper-space-2);
}
.login-sheet__heading {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}
.login-sheet__heading strong {
  font-size: var(--copper-font-size-md);
  font-weight: 650;
}
.login-sheet__status {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}
.login-sheet__status--failed {
  color: var(--copper-danger);
}
.login-sheet__status--done {
  color: var(--copper-success);
}
.login-sheet__close {
  display: grid;
  flex: 0 0 32px;
  width: 32px;
  height: 32px;
  place-items: center;
  border: 0;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
}
.login-sheet__close:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}
.login-sheet__hint {
  margin: var(--copper-space-3) 0 0;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  line-height: 1.55;
}
.login-sheet__hint--muted {
  color: var(--copper-text-disabled);
}
.login-sheet__hint--error {
  color: var(--copper-danger);
}
.login-sheet__hint--success {
  color: var(--copper-success);
}
.login-sheet__methods {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  margin-top: var(--copper-space-3);
}
.login-sheet__method {
  display: flex;
  align-items: flex-start;
  gap: var(--copper-space-3);
  width: 100%;
  padding: var(--copper-space-3);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  text-align: left;
  cursor: pointer;
  box-shadow: var(--copper-shadow-raised);
}
.login-sheet__method:hover {
  background: var(--copper-surface-3);
}
.login-sheet__method:active {
  box-shadow: var(--copper-shadow-inset);
}
.login-sheet__method-icon {
  display: grid;
  flex: 0 0 34px;
  width: 34px;
  height: 34px;
  place-items: center;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface);
  color: var(--copper-text-secondary);
}
.login-sheet__method-copy {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
}
.login-sheet__method-copy strong {
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
}
.login-sheet__method-copy span {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  line-height: 1.5;
}
.login-sheet__web-status {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  margin-top: var(--copper-space-3);
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  box-shadow: var(--copper-shadow-inset);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
}
.login-sheet__error {
  margin: var(--copper-space-2) 0 0;
  color: var(--copper-danger);
  font-size: var(--copper-font-size-xs);
  line-height: 1.5;
}
.login-sheet__code-block {
  margin-top: var(--copper-space-3);
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  box-shadow: var(--copper-shadow-inset);
}
.login-sheet__code-label {
  display: block;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}
.login-sheet__code {
  display: block;
  width: 100%;
  margin-top: var(--copper-space-2);
  padding: var(--copper-space-2) var(--copper-space-3);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface);
  color: var(--copper-text);
  font: 700 clamp(24px, 8vw, 34px) / 1.2 var(--copper-font-mono, monospace);
  letter-spacing: 0.16em;
  text-align: center;
  cursor: pointer;
  box-shadow: var(--copper-shadow-raised);
}
.login-sheet__code:active {
  box-shadow: var(--copper-shadow-inset);
}
.login-sheet__meta {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--copper-space-2);
  margin-top: var(--copper-space-2);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}
.login-sheet__copy-hint {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.login-sheet__actions {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  margin-top: var(--copper-space-3);
}
.login-sheet__button {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-2);
  width: 100%;
  min-height: var(--copper-control-h);
  padding: 0 var(--copper-space-3);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  cursor: pointer;
}
.login-sheet__button:hover {
  background: var(--copper-surface-3);
}
.login-sheet__button--primary {
  background: var(--copper-surface-3);
  font-weight: 550;
  box-shadow: var(--copper-shadow-raised);
}
.login-sheet__button:disabled {
  opacity: 0.55;
  cursor: default;
}
.login-sheet__cancel {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-2);
  width: 100%;
  min-height: var(--copper-control-h);
  margin-top: var(--copper-space-2);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: transparent;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
  cursor: pointer;
}
.login-sheet__cancel:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}
.spin {
  animation: spin 1.2s linear infinite;
}
@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}
.login-sheet-enter-active,
.login-sheet-leave-active {
  transition: opacity 0.18s ease;
}
.login-sheet-enter-active .login-sheet__panel,
.login-sheet-leave-active .login-sheet__panel {
  transition: transform 0.22s ease;
}
.login-sheet-enter-from,
.login-sheet-leave-to {
  opacity: 0;
}
.login-sheet-enter-from .login-sheet__panel,
.login-sheet-leave-to .login-sheet__panel {
  transform: translateY(24px);
}
@media (prefers-reduced-motion: reduce) {
  .login-sheet-enter-active,
  .login-sheet-leave-active,
  .login-sheet-enter-active .login-sheet__panel,
  .login-sheet-leave-active .login-sheet__panel {
    transition: none;
  }
  .spin {
    animation-duration: 2.4s;
  }
}
</style>
