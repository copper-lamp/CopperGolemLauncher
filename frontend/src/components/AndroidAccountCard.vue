<script setup lang="ts">
import { ref, computed, onBeforeUnmount, onMounted, watch } from "vue";
import {
  UserRound,
  LogOut,
  LoaderCircle,
  Check,
  Trash2,
  Plus,
  Copy,
  ExternalLink,
} from "@lucide/vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { showToast } from "../composables/useToast";
import { useAccount } from "../composables/useAccount";
import { useAccountPanel } from "../composables/useAccountPanel";
import { useI18n } from "../i18n";
import { useNetworkStatus } from "../composables/useNetworkStatus";
import {
  playAccountStatus,
  playErrorKey,
  playSignIn,
  playSignOut,
  type PlayAccountStatus,
} from "../modules/game-download/playApi";

const { t } = useI18n();
const { connected } = useNetworkStatus();
const {
  account,
  accounts,
  loginWaiting,
  deviceCode,
  beginLogin,
  logout,
  selectAccount,
  removeAccount,
} = useAccount();
const { open, section, hide, show } = useAccountPanel();
const broken = ref<Record<string, boolean>>({});
const playStatus = ref<PlayAccountStatus | null>(null);
const playBusy = ref(false);
const playError = ref("");
let unlistenPlay: UnlistenFn | undefined;

function describePlayError(error: unknown): string {
  const key = playErrorKey(error);
  if (key) return t(`account.android.play_errors.${key}`);
  return String(error).replace(/^Error:\s*/, "");
}

async function loadPlayStatus() {
  try {
    playStatus.value = await playAccountStatus();
    playError.value = "";
  } catch (error) {
    playStatus.value = { signedIn: false, email: null, gsfId: null };
    playError.value = describePlayError(error);
  }
}

async function signInGoogle() {
  if (playBusy.value) return;
  playBusy.value = true;
  playError.value = "";
  try {
    playStatus.value = await playSignIn();
  } catch (error) {
    playError.value = describePlayError(error);
  } finally {
    playBusy.value = false;
  }
}

async function signOutGoogle() {
  if (playBusy.value || !window.confirm(t("account.android.play_logout_confirm"))) return;
  playBusy.value = true;
  playError.value = "";
  try {
    await playSignOut();
    playStatus.value = { signedIn: false, email: null, gsfId: null };
  } catch (error) {
    playError.value = describePlayError(error);
  } finally {
    playBusy.value = false;
  }
}

onMounted(async () => {
  await loadPlayStatus();
  unlistenPlay = await listen("play.account.changed", () => {
    void loadPlayStatus();
  });
});

onBeforeUnmount(() => {
  unlistenPlay?.();
});
const avatarUrl = computed(() => account.value?.avatar_url?.trim() || null);
const avatarText = computed(() => account.value?.gamertag?.trim().charAt(0).toUpperCase() || null);
watch(avatarUrl, () => { broken.value = {}; });

function initialOf(gamertag: string): string {
  return gamertag.trim().charAt(0).toUpperCase();
}

async function openDevicePage() {
  if (!deviceCode.value) return;
  try {
    await openUrl(deviceCode.value.verification_uri);
  } catch (error) {
    showToast(String(error).replace(/^Error:\s*/, ""), "error");
  }
}

async function copyDeviceCode() {
  if (!deviceCode.value) return;
  try {
    await navigator.clipboard.writeText(deviceCode.value.user_code);
    showToast(t("account.login_code_copied"), "success");
  } catch {
    showToast(t("account.login_copy_failed"), "error");
  }
}

function toggle() {
  if (!loginWaiting.value) {
    if (open.value) hide();
    else show("xbox");
  }
}

async function signOut() {
  if (!window.confirm(t("account.android.logout_all_confirm"))) return;
  hide();
  await logout();
}

async function remove(itemId: string, name: string) {
  if (!window.confirm(t("account.android.remove_confirm", { name }))) return;
  await removeAccount(itemId);
}
</script>

<template>
  <div class="android-account">
    <button class="android-account__trigger" :aria-expanded="open" :title="t('account.android.title')" @click="toggle">
      <LoaderCircle v-if="loginWaiting" :size="16" class="spin" />
      <img v-else-if="avatarUrl && !broken[account?.id ?? '']" :src="avatarUrl" alt="" referrerpolicy="no-referrer" @error="broken[account?.id ?? ''] = true" />
      <span v-else-if="avatarText" class="android-account__initial">{{ avatarText }}</span>
      <UserRound v-else :size="18" />
      <span>{{ t("account.android.title") }}</span>
      <span class="android-account__network" :class="{ 'android-account__network--online': connected === true }" :aria-label="t(connected === true ? 'account.network_available' : connected === false ? 'account.network_offline' : 'account.network_unknown')" />
    </button>
    <Transition name="pop">
      <section v-if="open" class="android-account__panel" :aria-label="t('account.android.title')">
        <header class="android-account__heading">{{ t("account.android.title") }}</header>
        <section
          class="android-account__provider"
          :class="{ 'android-account__provider--focus': section === 'play' }"
        >
          <div class="android-account__provider-head">
            <div class="android-account__identity">
              <strong>{{ t("account.android.play_title") }}</strong>
              <span class="android-account__muted">
                {{ playStatus?.signedIn ? playStatus.email : t("account.android.play_not_signed_in") }}
              </span>
            </div>
          </div>
          <p v-if="!playStatus?.signedIn" class="android-account__hint">
            {{ t("account.android.play_login_hint") }}
          </p>
          <p v-if="playError" class="android-account__hint android-account__hint--error" role="alert">
            {{ playError }}
          </p>
          <button
            v-if="!playStatus?.signedIn"
            class="android-account__action android-account__action--primary"
            :disabled="playBusy"
            @click="signInGoogle"
          >
            <LoaderCircle v-if="playBusy" :size="16" class="spin" />
            <Plus v-else :size="16" />
            <span>{{ t("account.android.play_login") }}</span>
          </button>
          <button v-else class="android-account__action" :disabled="playBusy" @click="signOutGoogle">
            <LoaderCircle v-if="playBusy" :size="16" class="spin" />
            <LogOut v-else :size="16" />
            <span>{{ t("account.android.play_logout") }}</span>
          </button>
        </section>
        <section class="android-account__provider">
          <div class="android-account__provider-head">
            <div class="android-account__identity">
              <strong>{{ t("account.android.xbox_title") }}</strong>
              <span class="android-account__muted">
                {{ accounts.length ? t("account.android.signed_count", { count: accounts.length }) : t("account.not_logged_in") }}
              </span>
            </div>
          </div>
          <ul v-if="accounts.length" class="android-account__list">
            <li v-for="item in accounts" :key="item.id" class="android-account__row" :class="{ 'android-account__row--active': item.active }">
              <span class="android-account__avatar">
                <img v-if="item.avatar_url && !broken[item.id]" :src="item.avatar_url" alt="" referrerpolicy="no-referrer" @error="broken[item.id] = true" />
                <span v-else>{{ initialOf(item.gamertag) }}</span>
              </span>
              <div class="android-account__identity">
                <strong>{{ item.gamertag }}</strong>
                <span v-if="item.xuid" class="android-account__muted">{{ t("account.android.xuid") }} {{ item.xuid }}</span>
              </div>
              <span v-if="item.active" class="android-account__current" :title="t('account.android.current')">
                <Check :size="15" />
              </span>
              <button
                v-else
                class="android-account__icon-button"
                :disabled="loginWaiting"
                :title="t('account.android.switch')"
                @click="selectAccount(item.id)"
              >
                <Check :size="15" />
              </button>
              <button
                class="android-account__icon-button android-account__icon-button--danger"
                :disabled="loginWaiting"
                :title="t('account.android.remove')"
                @click="remove(item.id, item.gamertag)"
              >
                <Trash2 :size="15" />
              </button>
            </li>
          </ul>
          <p v-else class="android-account__hint">{{ t("account.android.empty") }}</p>
          <button class="android-account__action android-account__action--primary" :disabled="loginWaiting" @click="beginLogin">
            <LoaderCircle v-if="loginWaiting" :size="16" class="spin" />
            <Plus v-else :size="16" />
            <span>{{ t("account.android.add_account") }}</span>
          </button>
          <div v-if="deviceCode" class="android-account__device">
            <p class="android-account__device-hint">{{ t("account.login_device_hint") }}</p>
            <button class="android-account__device-code" type="button" @click="copyDeviceCode">
              {{ deviceCode.user_code }}
            </button>
            <div class="android-account__device-actions">
              <button class="android-account__action android-account__action--primary" type="button" @click="openDevicePage">
                <ExternalLink :size="16" />
                <span>{{ t("account.login_open_browser") }}</span>
              </button>
              <button class="android-account__action" type="button" @click="copyDeviceCode">
                <Copy :size="16" />
                <span>{{ t("account.login_copy_code") }}</span>
              </button>
            </div>
          </div>
          <button v-if="accounts.length" class="android-account__action" :disabled="loginWaiting" @click="signOut">
            <LogOut :size="16" />
            <span>{{ t("account.android.logout_all") }}</span>
          </button>
        </section>
      </section>
    </Transition>
  </div>
</template>

<style scoped>
.android-account { position: relative; display: flex; align-items: center; }
.android-account__trigger { display: flex; align-items: center; gap: 7px; height: 34px; padding: 0 10px; border: 0; border-radius: var(--copper-radius-full); background: transparent; color: var(--copper-text-secondary); font-size: var(--copper-font-size-sm); cursor: pointer; }
.android-account__trigger:hover { background: var(--copper-surface-2); color: var(--copper-text); }
.android-account__trigger img, .android-account__initial { width: 24px; height: 24px; border-radius: 50%; object-fit: cover; background: var(--copper-surface-2); display: grid; place-items: center; }
.android-account__network { width: 7px; height: 7px; flex: 0 0 7px; border-radius: 50%; background: var(--copper-text-disabled); }
.android-account__network--online { background: var(--copper-success); }
.android-account__panel { position: absolute; z-index: 100; top: calc(100% + 6px); right: 0; width: min(360px, calc(100vw - 16px)); padding: var(--copper-space-3); border-radius: var(--copper-radius-card); background: var(--copper-surface); box-shadow: var(--copper-shadow-card); }
.android-account__heading { padding: 2px var(--copper-space-2) var(--copper-space-3); font-size: var(--copper-font-size-md); font-weight: 650; }
.android-account__provider { padding: var(--copper-space-3) var(--copper-space-2); border-radius: var(--copper-radius-md); background: var(--copper-surface-2); }
.android-account__provider + .android-account__provider { margin-top: var(--copper-space-2); }
.android-account__provider--focus { background: var(--copper-surface-3); box-shadow: var(--copper-shadow-card); }
.android-account__provider-head { display: flex; align-items: center; gap: var(--copper-space-2); min-width: 0; }
.android-account__identity { display: flex; flex: 1; flex-direction: column; min-width: 0; gap: 3px; }
.android-account__identity strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--copper-font-size-sm); }
.android-account__muted, .android-account__detail { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.android-account__status { flex-shrink: 0; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.android-account__hint { margin: var(--copper-space-2) 0 0; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); line-height: 1.5; }
.android-account__hint--error { color: var(--copper-danger); }
.android-account__list { display: flex; flex-direction: column; gap: var(--copper-space-1); margin: var(--copper-space-2) 0 0; padding: 0; list-style: none; }
.android-account__row { display: flex; align-items: center; gap: var(--copper-space-2); min-height: 44px; padding: 4px var(--copper-space-1); border-radius: var(--copper-radius-md); background: var(--copper-surface); }
.android-account__row--active { background: var(--copper-surface-3); }
.android-account__avatar { display: grid; flex: 0 0 30px; width: 30px; height: 30px; place-items: center; overflow: hidden; border-radius: 50%; background: var(--copper-surface-3); font-size: var(--copper-font-size-sm); font-weight: 600; }
.android-account__avatar img { width: 100%; height: 100%; object-fit: cover; }
.android-account__current { display: grid; flex: 0 0 28px; width: 28px; height: 28px; place-items: center; color: var(--copper-success); }
.android-account__icon-button { display: grid; flex: 0 0 28px; width: 28px; height: 28px; place-items: center; border: 0; border-radius: var(--copper-radius-sm); background: transparent; color: var(--copper-text-secondary); cursor: pointer; }
.android-account__icon-button:hover { background: var(--copper-hover); color: var(--copper-text); }
.android-account__icon-button--danger:hover { color: var(--copper-danger); }
.android-account__icon-button:disabled { opacity: .55; cursor: default; }
.android-account__detail { display: flex; justify-content: space-between; gap: var(--copper-space-2); margin-top: var(--copper-space-2); }
.android-account__detail code { overflow: hidden; text-overflow: ellipsis; }
.android-account__action { display: flex; align-items: center; justify-content: center; gap: var(--copper-space-2); width: 100%; min-height: var(--copper-control-h); margin-top: var(--copper-space-2); padding: 0 var(--copper-space-2); border: 0; border-radius: var(--copper-radius-md); background: transparent; color: var(--copper-text); cursor: pointer; }
.android-account__action:hover { background: var(--copper-hover); }
.android-account__action--primary { background: var(--copper-surface-3); font-weight: 550; }
.android-account__action:disabled { opacity: .55; cursor: default; }
.android-account__device { margin-top: var(--copper-space-2); padding: var(--copper-space-3); border-radius: var(--copper-radius-md); background: var(--copper-surface-2); box-shadow: var(--copper-shadow-inset); }
.android-account__device-hint { margin: 0; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); line-height: 1.5; }
.android-account__device-code { display: block; width: 100%; margin-top: var(--copper-space-2); padding: var(--copper-space-2); border: 0; border-radius: var(--copper-radius-sm); background: var(--copper-surface); color: var(--copper-text); font: 600 20px/1.2 var(--copper-font-mono, monospace); letter-spacing: .14em; text-align: center; cursor: pointer; box-shadow: var(--copper-shadow-raised); }
.spin { animation: spin 1.2s linear infinite; }
@keyframes spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .spin { animation-duration: 2.4s; } }
</style>
