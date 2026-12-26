<script setup lang="ts">
// 实例 · 加载器区块（原生模组页顶部）。
//
// 只负责「实例级加载器」：状态、版本、安装/更新、卸载与中断恢复。
// 模组文件的启用/停用仍由下方原生模块列表负责。
//
// 平台说明：Android 上游当前可能没有构建，此时远程版本为空并展示原因，
// 但仍允许安装本地构建的客户端包（本地包同样要经过平台条目校验）。

import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { Boxes, CircleAlert, Download, RefreshCw, Trash2 } from "@lucide/vue";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { openUrl as openExternal } from "@tauri-apps/plugin-opener";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import CoButton from "../../components/ui/CoButton.vue";
import CoDropdown from "../../components/ui/CoDropdown.vue";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";
import { usePlatform } from "../../composables/usePlatform";
import { androidApkPickResult } from "../game-download/api";
import {
  loaderInstall,
  loaderJobSubmit,
  loaderRecover,
  loaderStatus,
  loaderUninstall,
  loaderVersions,
  type LoaderStatus,
  type LoaderVersions,
} from "../../api/loader";

const props = defineProps<{ instance: string }>();

const { t } = useI18n();
const { isAndroid } = usePlatform();

const status = ref<LoaderStatus | null>(null);
const catalog = ref<LoaderVersions | null>(null);
const selected = ref("");
const loading = ref(false);
const busy = ref(false);
const progress = ref<{ percent: number | null; item: string | null } | null>(null);
const errorText = ref("");

const options = computed(() =>
  (catalog.value?.versions ?? []).map((option) => ({
    value: option.version,
    label: option.version,
  })),
);

const reasonText = computed(() => {
  const reason = catalog.value?.reason;
  if (!reason) return "";
  const key = `module.home.loader.reason.${reason}`;
  const text = t(key);
  return text === key ? (catalog.value?.detail ?? reason) : text;
});

const installedLabel = computed(() =>
  status.value?.installed
    ? t("module.home.loader.installed", { version: status.value.version ?? "" })
    : t("module.home.loader.not_installed"),
);

const platformLabel = computed(() => status.value?.platform ?? "");

async function loadStatus() {
  try {
    status.value = await loaderStatus(props.instance);
  } catch (error) {
    errorText.value = String(error).replace(/^Error:\s*/, "");
  }
}

async function loadCatalog() {
  try {
    catalog.value = await loaderVersions(props.instance);
    if (!selected.value || !catalog.value.versions.some((item) => item.version === selected.value)) {
      selected.value = catalog.value.versions[0]?.version ?? "";
    }
  } catch (error) {
    catalog.value = null;
    errorText.value = String(error).replace(/^Error:\s*/, "");
  }
}

async function refresh() {
  if (!props.instance) return;
  loading.value = true;
  errorText.value = "";
  await Promise.all([loadStatus(), loadCatalog()]);
  loading.value = false;
}

async function run(action: () => Promise<LoaderStatus>, successKey: string) {
  if (busy.value) return;
  busy.value = true;
  errorText.value = "";
  progress.value = null;
  try {
    status.value = await action();
    showToast(t(successKey), "success");
    await loadCatalog();
  } catch (error) {
    errorText.value = String(error).replace(/^Error:\s*/, "");
    showToast(errorText.value, "error");
  } finally {
    busy.value = false;
    progress.value = null;
  }
}

async function installSelected() {
  if (!selected.value || busy.value) return;
  // 远程安装投递到下载中心，进度与结果由任务条目统一展示。
  busy.value = true;
  errorText.value = "";
  try {
    await loaderJobSubmit(props.instance, selected.value, false);
    showToast(t("module.home.loader.job_submitted"), "success");
  } catch (error) {
    errorText.value = String(error).replace(/^Error:\s*/, "");
    showToast(errorText.value, "error");
  } finally {
    busy.value = false;
  }
}

async function recoverPending() {
  await run(() => loaderRecover(props.instance), "module.home.loader.recovered");
}

async function uninstall() {
  if (!window.confirm(t("module.home.loader.uninstall_confirm"))) return;
  await run(() => loaderUninstall(props.instance), "module.home.loader.uninstalled");
}

/**
 * Android：复用宿主已有的 SAF 管道，把所选文件复制到应用私有事务目录。
 *
 * 返回事务请求 id，调用方在安装完成后负责清理事务目录（安装引擎会先把包读进
 * 缓存，清理不会截断正在进行的安装）。
 */
async function pickLocalPackageAndroid(): Promise<{ path: string; requestId: string }> {
  const requestId = crypto.randomUUID();
  await invoke("game_download_prepare_apk_import", { requestId });
  await openExternal(`coppergolem://import-apk?request_id=${encodeURIComponent(requestId)}`);
  const deadline = Date.now() + 180_000;
  try {
    while (Date.now() < deadline) {
      await new Promise((resolve) => window.setTimeout(resolve, 400));
      const result = await androidApkPickResult(requestId);
      if (!result) continue;
      if (result.error) throw new Error(result.error);
      if (!result.path) throw new Error("没有返回可用路径");
      return { path: result.path, requestId };
    }
    throw new Error("选择文件超时");
  } catch (error) {
    await invoke("game_download_discard_apk_import", { requestId }).catch(() => {});
    throw error;
  }
}

async function installLocal() {
  if (busy.value) return;
  busy.value = true;
  errorText.value = "";
  let transactionId: string | null = null;
  try {
    let path: string;
    if (isAndroid.value) {
      const picked = await pickLocalPackageAndroid();
      transactionId = picked.requestId;
      path = picked.path;
    } else {
      const picked = await openDialog({
        multiple: false,
        filters: [{ name: t("module.home.loader.local_filter"), extensions: ["zip", "levipack"] }],
      });
      if (typeof picked !== "string" || !picked) return;
      path = picked;
    }
    status.value = await loaderInstall(props.instance, null, path);
    showToast(t("module.home.loader.installed_toast"), "success");
    await loadCatalog();
  } catch (error) {
    errorText.value = String(error).replace(/^Error:\s*/, "");
    showToast(errorText.value, "error");
  } finally {
    busy.value = false;
    if (transactionId) {
      await invoke("game_download_discard_apk_import", { requestId: transactionId }).catch(() => {});
    }
  }
}

let unlisten: (() => void) | null = null;
let unlistenChanged: (() => void) | null = null;

onMounted(async () => {
  unlisten = await listen<{
    instance: string;
    stage: string;
    percent: number | null;
    item: string | null;
  }>("loader-progress", (event) => {
    if (event.payload.instance !== props.instance) return;
    progress.value = { percent: event.payload.percent, item: event.payload.item };
  });
  unlistenChanged = await listen<{ instance: string }>("loader-changed", (event) => {
    if (event.payload.instance !== props.instance) return;
    void refresh();
  });
  await refresh();
});

onBeforeUnmount(() => {
  unlisten?.();
  unlisten = null;
  unlistenChanged?.();
  unlistenChanged = null;
});

watch(
  () => props.instance,
  () => void refresh(),
);
</script>

<template>
  <section class="loader-panel">
    <header class="loader-panel__head">
      <span class="loader-panel__icon"><Boxes :size="18" /></span>
      <div class="loader-panel__title">
        <strong>{{ t("module.home.loader.title") }}</strong>
        <small>{{ installedLabel }}<template v-if="platformLabel"> · {{ platformLabel }}</template></small>
      </div>
      <button
        type="button"
        class="loader-panel__refresh"
        :title="t('module.home.loader.refresh')"
        :disabled="loading || busy"
        @click="refresh"
      >
        <RefreshCw :size="16" :class="{ spinning: loading }" />
      </button>
    </header>

    <div v-if="status?.pendingRecovery" class="loader-panel__notice">
      <CircleAlert :size="16" />
      <span>{{ t("module.home.loader.pending_recovery") }}</span>
      <CoButton size="sm" variant="secondary" :disabled="busy" @click="recoverPending">
        {{ t("module.home.loader.recover") }}
      </CoButton>
    </div>

    <div v-else-if="!status?.installed" class="loader-panel__install">
      <CoDropdown
        v-model="selected"
        :label="t('module.home.loader.version')"
        :options="options"
        :placeholder="t('module.home.loader.version_placeholder')"
        :empty-text="reasonText || t('module.home.loader.no_versions')"
        :disabled="busy || !catalog || catalog.versions.length === 0"
      />
      <div class="loader-panel__actions">
        <CoButton
          size="sm"
          variant="primary"
          :disabled="busy || !selected || !catalog?.versions.length"
          @click="installSelected"
        >
          <Download :size="15" />
          {{ t("module.home.loader.install") }}
        </CoButton>
        <CoButton v-if="status?.localInstallAvailable" size="sm" variant="secondary" :disabled="busy" @click="installLocal">
          {{ t("module.home.loader.install_local") }}
        </CoButton>
      </div>
    </div>

    <div v-else class="loader-panel__installed">
      <CoDropdown
        v-model="selected"
        :label="t('module.home.loader.version')"
        :options="options"
        :placeholder="t('module.home.loader.version_placeholder')"
        :empty-text="reasonText || t('module.home.loader.no_versions')"
        :disabled="busy || !catalog || catalog.versions.length === 0"
      />
      <div class="loader-panel__actions">
        <CoButton
          size="sm"
          variant="primary"
          :disabled="busy || !selected || !catalog?.versions.length"
          @click="installSelected"
        >
          <RefreshCw :size="15" />
          {{ t("module.home.loader.update") }}
        </CoButton>
        <CoButton v-if="status?.localInstallAvailable" size="sm" variant="secondary" :disabled="busy" @click="installLocal">
          {{ t("module.home.loader.install_local") }}
        </CoButton>
        <CoButton size="sm" variant="danger" :disabled="busy" @click="uninstall">
          <Trash2 :size="15" />
          {{ t("module.home.loader.uninstall") }}
        </CoButton>
      </div>
    </div>

    <p v-if="reasonText && !catalog?.versions.length" class="loader-panel__hint">{{ reasonText }}</p>
    <p v-if="errorText" class="loader-panel__error">{{ errorText }}</p>
    <div v-if="busy || progress" class="loader-panel__progress">
      <span>{{ progress?.item ?? t("module.home.loader.working") }}</span>
      <span v-if="progress?.percent != null">{{ Math.round(progress.percent * 100) }}%</span>
    </div>
  </section>
</template>

<style scoped>
.loader-panel {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  padding: var(--copper-space-3) var(--copper-space-4);
  border-radius: var(--copper-radius-lg);
  background: var(--copper-material-inset, var(--copper-surface-1));
  box-shadow: var(--copper-shadow-subtle);
}
.loader-panel__head { display: flex; align-items: center; gap: var(--copper-space-3); }
.loader-panel__icon {
  display: grid; place-items: center; width: 34px; height: 34px;
  border-radius: var(--copper-radius-sm);
  background: color-mix(in srgb, var(--copper-accent) 12%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 88%, var(--copper-text));
}
.loader-panel__title { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.loader-panel__title strong { font-size: var(--copper-font-size-md); font-weight: 500; }
.loader-panel__title small { color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs); }
.loader-panel__refresh {
  display: grid; place-items: center; width: 30px; height: 30px;
  border: 0; border-radius: var(--copper-radius-sm);
  background: transparent; color: var(--copper-text-secondary); cursor: pointer;
}
.loader-panel__refresh:hover { background: var(--copper-hover); color: var(--copper-text); }
.loader-panel__install,
.loader-panel__installed { display: flex; flex-direction: column; gap: var(--copper-space-2); }
.loader-panel__actions { display: flex; flex-wrap: wrap; gap: var(--copper-space-2); }
.loader-panel__notice {
  display: flex; align-items: center; gap: var(--copper-space-2);
  padding: var(--copper-space-2) var(--copper-space-3);
  border-radius: var(--copper-radius-md);
  background: color-mix(in srgb, var(--copper-warning) 14%, transparent);
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
}
.loader-panel__notice span { flex: 1; }
.loader-panel__hint,
.loader-panel__error { margin: 0; font-size: var(--copper-font-size-xs); }
.loader-panel__hint { color: var(--copper-text-secondary); }
.loader-panel__error { color: var(--copper-danger); }
.loader-panel__progress {
  display: flex; justify-content: space-between; gap: var(--copper-space-2);
  color: var(--copper-text-secondary); font-size: var(--copper-font-size-xs);
}
.spinning { animation: loader-spin 1s linear infinite; }
@keyframes loader-spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .spinning { animation: none; } }
</style>
