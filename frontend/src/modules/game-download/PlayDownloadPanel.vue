<script setup lang="ts">
// Android 下载页的 Google Play 区块。
//
// 与 PC 清单页共用页面外壳与卡片风格；这里只补充「账号 / 正版版本 / 已下载」
// 三段，不另做一套商店界面。Play 协议与校验全部在 Rust，组件只负责呈现。

import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import {
  Download,
  LoaderCircle,
  LogOut,
  PackageCheck,
  Play,
  Trash2,
  UserRound,
} from "@lucide/vue";
import { listen } from "@tauri-apps/api/event";

import CoButton from "../../components/ui/CoButton.vue";
import CoTextField from "../../components/ui/CoTextField.vue";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";
import {
  playAccountStatus,
  playCancelDownload,
  playDeleteDownload,
  playDetails,
  playDownload,
  playDownloaded,
  playErrorKey,
  playInstall,
  playSignIn,
  playSignOut,
  type PlayAccountStatus,
  type PlayAppDetails,
  type PlayDownloadEvent,
  type PlayDownloadedVersion,
} from "./playApi";

const MB_KEY = "module.game-download";
const { t } = useI18n();

const account = ref<PlayAccountStatus | null>(null);
const details = ref<PlayAppDetails | null>(null);
const downloaded = ref<PlayDownloadedVersion[]>([]);
const loading = ref(false);
const busy = ref(false);
const errorText = ref("");
const progress = ref<PlayDownloadEvent | null>(null);

/** 正在输入实例名的下载版本（0 表示没有展开）。 */
const namingCode = ref(0);
const nameInput = ref("");
const installing = ref(false);

const downloading = computed(
  () => progress.value !== null && !["done", "failed", "cancelled"].includes(progress.value.state),
);
const progressPercent = computed(() => {
  const value = progress.value;
  if (!value || value.bytesTotal <= 0) return 0;
  return Math.min(100, Math.round((value.bytesDone * 100) / value.bytesTotal));
});
const progressLabel = computed(() => {
  const value = progress.value;
  if (!value) return "";
  if (value.state === "resolving") return t(`${MB_KEY}.play.resolving`);
  if (value.state === "verifying") return t(`${MB_KEY}.play.verifying`);
  return `${progressPercent.value}%`;
});

function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "—";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

function describeError(error: unknown): string {
  const key = playErrorKey(error);
  if (key) return t(`${MB_KEY}.play.errors.${key}`);
  return String(error).replace(/^Error:\s*/, "");
}

async function loadAccount() {
  try {
    account.value = await playAccountStatus();
  } catch (error) {
    errorText.value = describeError(error);
  }
}

async function loadDetails() {
  if (!account.value?.signedIn) return;
  try {
    details.value = await playDetails();
  } catch (error) {
    errorText.value = describeError(error);
  }
}

async function loadDownloaded() {
  try {
    downloaded.value = await playDownloaded();
  } catch (error) {
    errorText.value = describeError(error);
  }
}

async function refresh() {
  loading.value = true;
  errorText.value = "";
  await loadAccount();
  await Promise.all([loadDetails(), loadDownloaded()]);
  loading.value = false;
}

async function signIn() {
  if (busy.value) return;
  busy.value = true;
  errorText.value = "";
  try {
    account.value = await playSignIn();
    showToast(t(`${MB_KEY}.play.sign_in_success`), "success");
    await Promise.all([loadDetails(), loadDownloaded()]);
  } catch (error) {
    account.value = { signedIn: false, email: null, gsfId: null };
    errorText.value = describeError(error);
  } finally {
    busy.value = false;
  }
}

async function signOut() {
  if (busy.value) return;
  busy.value = true;
  try {
    await playSignOut();
    account.value = { signedIn: false, email: null, gsfId: null };
    details.value = null;
    progress.value = null;
    errorText.value = "";
  } catch (error) {
    errorText.value = describeError(error);
  } finally {
    busy.value = false;
  }
}

async function downloadLatest() {
  if (!details.value || busy.value) return;
  busy.value = true;
  errorText.value = "";
  const target = details.value;
  progress.value = {
    versionCode: target.versionCode,
    versionName: target.versionName,
    state: "resolving",
    bytesDone: 0,
    bytesTotal: 0,
    error: null,
  };
  try {
    await playDownload(target);
    showToast(t(`${MB_KEY}.play.download_done`), "success");
    await loadDownloaded();
  } catch (error) {
    errorText.value = describeError(error);
  } finally {
    busy.value = false;
    progress.value = null;
  }
}

async function cancelDownload() {
  if (!progress.value) return;
  try {
    await playCancelDownload(progress.value.versionCode);
  } catch (error) {
    errorText.value = describeError(error);
  }
}

function beginInstall(record: PlayDownloadedVersion) {
  namingCode.value = record.versionCode;
  nameInput.value = `Minecraft-${record.versionName}`.replace(/[\\/:*?"<>|]/g, "-");
}

async function confirmInstall(record: PlayDownloadedVersion) {
  const name = nameInput.value.trim();
  if (!name || installing.value) return;
  installing.value = true;
  errorText.value = "";
  try {
    const result = await playInstall(record.versionCode, name);
    namingCode.value = 0;
    showToast(t(`${MB_KEY}.play.installed`, { name: result.instanceName }), "success");
  } catch (error) {
    errorText.value = describeError(error);
  } finally {
    installing.value = false;
  }
}

async function removeDownload(record: PlayDownloadedVersion) {
  if (!window.confirm(t(`${MB_KEY}.play.delete_confirm`, { version: record.versionName }))) return;
  try {
    await playDeleteDownload(record.versionCode);
    await loadDownloaded();
    showToast(t(`${MB_KEY}.play.deleted`), "success");
  } catch (error) {
    errorText.value = describeError(error);
  }
}

const unlisteners: Array<() => void> = [];

onMounted(async () => {
  unlisteners.push(
    await listen<PlayDownloadEvent>("play-download", (event) => {
      if (!details.value || event.payload.versionCode !== details.value.versionCode) return;
      progress.value = event.payload;
      if (event.payload.state === "failed" && event.payload.error) {
        errorText.value = describeError(event.payload.error);
      }
      if (event.payload.state === "done") void loadDownloaded();
    }),
  );
  unlisteners.push(
    await listen("play-account-changed", () => {
      void loadAccount();
    }),
  );
  await refresh();
});

onBeforeUnmount(() => {
  for (const unlisten of unlisteners) unlisten();
  unlisteners.length = 0;
});
</script>

<template>
  <section class="play-panel">
    <header class="play-panel__head">
      <span class="play-panel__mark"><Play :size="18" /></span>
      <div class="play-panel__title">
        <strong>{{ t(`${MB_KEY}.play.title`) }}</strong>
        <small v-if="account?.signedIn">
          {{ t(`${MB_KEY}.play.signed_in_as`, { email: account.email ?? "" }) }}
        </small>
        <small v-else>{{ t(`${MB_KEY}.play.not_signed_in`) }}</small>
      </div>
      <CoButton
        v-if="account?.signedIn"
        size="sm"
        variant="ghost"
        :disabled="busy"
        @click="signOut"
      >
        <LogOut :size="15" />
        {{ t(`${MB_KEY}.play.sign_out`) }}
      </CoButton>
      <CoButton v-else size="sm" variant="primary" :disabled="busy || loading" @click="signIn">
        <UserRound :size="15" />
        {{ t(`${MB_KEY}.play.sign_in`) }}
      </CoButton>
    </header>

    <p v-if="!account?.signedIn" class="play-panel__hint">{{ t(`${MB_KEY}.play.sign_in_hint`) }}</p>

    <p v-if="errorText" class="play-panel__error" role="alert">{{ errorText }}</p>

    <template v-if="account?.signedIn">
      <div v-if="details" class="play-card">
        <div class="play-card__info">
          <strong>{{ details.title }}</strong>
          <span>
            {{ details.versionName }} · {{ formatSize(details.downloadSize) }}
            <template v-if="details.updatedOn"> · {{ details.updatedOn }}</template>
          </span>
        </div>
        <div class="play-card__actions">
          <CoButton v-if="downloading" size="sm" variant="secondary" @click="cancelDownload">
            <LoaderCircle :size="15" class="spin" />
            {{ t(`${MB_KEY}.play.cancel`) }}
          </CoButton>
          <CoButton v-else size="sm" variant="primary" :disabled="busy || loading" @click="downloadLatest">
            <Download :size="15" />
            {{ t(`${MB_KEY}.play.download`) }}
          </CoButton>
        </div>
        <div v-if="downloading" class="play-progress">
          <div class="play-progress__track">
            <div class="play-progress__fill" :style="{ width: `${progressPercent}%` }" />
          </div>
          <span>{{ progressLabel }}</span>
        </div>
      </div>
      <div v-else-if="loading" class="play-panel__hint">
        <LoaderCircle :size="15" class="spin" />
        {{ t("common.loading") }}
      </div>

      <div v-if="downloaded.length" class="play-downloads">
        <p class="play-panel__label">{{ t(`${MB_KEY}.play.downloaded`) }}</p>
        <div v-for="record in downloaded" :key="record.versionCode" class="play-download-row">
          <div class="play-download-row__info">
            <strong>{{ record.versionName }}</strong>
            <span>{{ formatSize(record.size) }}</span>
          </div>
          <div class="play-download-row__actions">
            <template v-if="namingCode === record.versionCode">
              <CoTextField
                v-model="nameInput"
                :placeholder="t(`${MB_KEY}.play.instance_name`)"
                :disabled="installing"
                @enter="confirmInstall(record)"
              />
              <CoButton size="sm" variant="primary" :disabled="installing || !nameInput.trim()" @click="confirmInstall(record)">
                {{ t(`${MB_KEY}.play.confirm`) }}
              </CoButton>
              <CoButton size="sm" variant="ghost" :disabled="installing" @click="namingCode = 0">
                {{ t(`${MB_KEY}.play.cancel_action`) }}
              </CoButton>
            </template>
            <template v-else>
              <CoButton size="sm" variant="primary" :disabled="busy || installing" @click="beginInstall(record)">
                <PackageCheck :size="15" />
                {{ t(`${MB_KEY}.play.install`) }}
              </CoButton>
              <CoButton size="sm" variant="ghost" :disabled="busy || installing" @click="removeDownload(record)">
                <Trash2 :size="15" />
              </CoButton>
            </template>
          </div>
        </div>
      </div>
    </template>
  </section>
</template>

<style scoped>
.play-panel {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-lg);
  background: var(--copper-surface-1);
  box-shadow: var(--copper-shadow-subtle);
}
.play-panel__head { display: flex; align-items: center; gap: var(--copper-space-3); }
.play-panel__mark {
  display: grid; place-items: center; width: 34px; height: 34px;
  border-radius: var(--copper-radius-sm);
  background: color-mix(in srgb, var(--copper-accent) 12%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 88%, var(--copper-text));
}
.play-panel__title { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.play-panel__title strong { font-size: var(--copper-font-size-md); font-weight: 500; }
.play-panel__title small { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.play-panel__hint { margin: 0; display: flex; align-items: center; gap: var(--copper-space-2); color: var(--copper-text-secondary); font-size: var(--copper-font-size-sm); }
.play-panel__error { margin: 0; color: var(--copper-danger); font-size: var(--copper-font-size-sm); }
.play-panel__label { margin: 0; color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.play-card {
  display: grid;
  grid-template-columns: 1fr auto;
  gap: var(--copper-space-2) var(--copper-space-3);
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
}
.play-card__info { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.play-card__info strong { font-weight: 500; }
.play-card__info span { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.play-card__actions { display: flex; align-items: center; gap: var(--copper-space-2); }
.play-progress { grid-column: 1 / -1; display: flex; align-items: center; gap: var(--copper-space-2); font-size: var(--copper-font-size-xs); color: var(--copper-text-secondary); }
.play-progress__track { flex: 1; height: 6px; border-radius: 999px; background: var(--copper-surface-1); overflow: hidden; }
.play-progress__fill { height: 100%; border-radius: 999px; background: var(--copper-accent); transition: width 0.3s ease; }
.play-downloads { display: flex; flex-direction: column; gap: var(--copper-space-2); }
.play-download-row {
  display: flex; align-items: center; gap: var(--copper-space-3);
  padding: var(--copper-space-2) var(--copper-space-3);
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
}
.play-download-row__info { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.play-download-row__info strong { font-weight: 500; }
.play-download-row__info span { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.play-download-row__actions { display: flex; align-items: center; gap: var(--copper-space-2); flex-wrap: wrap; justify-content: flex-end; }
.spin { animation: play-spin 1s linear infinite; }
@keyframes play-spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .spin { animation: none; } }
</style>
