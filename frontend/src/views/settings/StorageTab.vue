<script setup lang="ts">
// 储存位置（一级页）：目录设置；Windows 的用量图表在清理储存子页。
//
// 清理是独立子路由 settings-storage-cleanup，面包屑因此能拼出
// 「设置 → 储存位置 → 清理储存」；非 Windows 保留本页的用量图表。
//
// 用量扫描完全交给后端后台线程：本页只订阅快照与事件，进入页面时投递一次扫描，
// 分类结果谁先完成谁先显示，页面本身从不等待整轮扫盘。

import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { open } from "@tauri-apps/plugin-dialog";
import { ChevronRight, CircleAlert, Trash2 } from "@lucide/vue";

import StorageUsageCard from "../../components/ui/StorageUsageCard.vue";
import CoButton from "../../components/ui/CoButton.vue";
import CoTextField from "../../components/ui/CoTextField.vue";
import SettingSection from "./SettingSection.vue";
import SettingRow from "./SettingRow.vue";
import SettingsContributions from "./SettingsContributions.vue";
import { useSettings } from "../../composables/useSettings";
import { useI18n } from "../../i18n";
import { showToast } from "../../composables/useToast";
import { storageOpenDirectory, storageStatus, type StorageDirectory } from "../../api/storage";
import { useStorageScan } from "../../composables/useStorageScan";
import { usePlatform } from "../../composables/usePlatform";
import { androidStorageStatus } from "../../composables/useAndroidStorageStatus";
import AndroidStorageNotice from "../../components/AndroidStorageNotice.vue";

const { t } = useI18n();
const { get, set } = useSettings();
const router = useRouter();

const resolvedRoot = ref("");
const environmentOverride = ref(false);
const { isAndroid, isMobile, isWindows } = usePlatform();
const nativeDirLabel = computed(() => isWindows.value ? "settings.storage.copper_dir" : "settings.storage.game_dir");
const compatDirs = [
  { key: "game.compat_levi_directory", label: "settings.storage.compat_levi_dir", directory: "levilauncher" },
  { key: "game.compat_bb_directory", label: "settings.storage.compat_bb_dir", directory: "bedrockboot" },
] as const;
const { init: initScan } = useStorageScan();

const gameDir = computed({
  get: () => get<string>("game.directory", ""),
  set: (value: string) => void set("game.directory", value),
});

// 目录解析与设置状态和扫盘无关，单独加载，不参与用量卡片的加载态。
async function loadRootState() {
  if (isAndroid.value) return;
  try {
    const status = await storageStatus();
    resolvedRoot.value = status.versions;
    environmentOverride.value = status.environmentOverride;
  } catch (e) {
    showToast(String(e), "error");
  }
}

async function pickFolder(key = "game.directory") {
  try {
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected === "string" && selected) await set(key, selected);
  } catch (e) {
    showToast(String(e), "error");
  }
}

function resetDir() {
  gameDir.value = "";
  void loadRootState();
}

async function reveal(directory: StorageDirectory) {
  try {
    await storageOpenDirectory(directory);
  } catch (e) {
    showToast(e instanceof Error ? e.message : String(e), "error");
  }
}

function openCleanup() {
  void router.push({ name: "settings-storage-cleanup" });
}

// 用量只统计缓存与日志，不包含游戏本体与存档，所以目录变化只需要刷新解析结果。
let refreshTimer: ReturnType<typeof setTimeout> | undefined;
watch(isAndroid, () => {
  if (!isAndroid.value) void loadRootState();
});
watch(gameDir, () => {
  if (refreshTimer !== undefined) clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => void loadRootState(), 300);
});
onBeforeUnmount(() => {
  if (refreshTimer !== undefined) clearTimeout(refreshTimer);
});

onMounted(() => {
  void loadRootState();
  if (!isWindows.value) void initScan();
});
</script>

<template>
  <div class="storage-tab">
    <div v-if="isWindows" class="storage-tab__cleanup-link" data-settings-anchor="storage-usage" tabindex="-1">
      <CoButton data-settings-anchor="storage-cleanup" variant="secondary" @click="openCleanup">
        <Trash2 :size="16" aria-hidden="true" />
        <span>{{ t("settings.storage.usage.title") }}</span>
        <ChevronRight :size="16" aria-hidden="true" />
      </CoButton>
    </div>

    <SettingSection v-if="!isAndroid" :title-key="nativeDirLabel">
      <SettingRow wide :label-key="nativeDirLabel" hint-key="settings.storage.game_dir_hint">
        <div class="game-dir__row">
          <CoTextField
            class="game-dir__field"
            :model-value="gameDir"
            :placeholder="t('settings.storage.game_dir_default')"
            :disabled="environmentOverride"
            @update:model-value="gameDir = $event"
          />
          <CoButton variant="secondary" size="sm" @click="reveal('copper')"><span>{{ t("settings.storage.open") }}</span></CoButton>
          <CoButton variant="secondary" size="sm" :disabled="environmentOverride" @click="pickFolder()"><span>{{ t("settings.storage.browse") }}</span></CoButton>
          <CoButton variant="ghost" size="sm" :disabled="environmentOverride" @click="resetDir"><span>{{ t("settings.storage.reset") }}</span></CoButton>
        </div>
      </SettingRow>
      <p v-if="(gameDir.trim() && resolvedRoot !== gameDir.trim()) || environmentOverride" class="game-dir__warn">{{ t("settings.storage.overridden") }}</p>
    </SettingSection>

    <AndroidStorageNotice v-if="androidStorageStatus?.mode === 'legacy'" placement="settings" />

    <template v-if="isWindows">
      <SettingSection v-for="entry in compatDirs" :key="entry.key" :title-key="entry.label">
        <SettingRow wide :label-key="entry.label" hint-key="settings.storage.compat_dir_hint">
          <div class="game-dir__row">
            <CoTextField class="game-dir__field" :model-value="get<string>(entry.key, '')" :placeholder="t('settings.storage.compat_dir_unset')" :aria-label="t(entry.label)" readonly />
            <CoButton variant="secondary" size="sm" :disabled="!get<string>(entry.key, '')" @click="reveal(entry.directory)"><span>{{ t("settings.storage.open") }}</span></CoButton>
            <CoButton variant="secondary" size="sm" @click="pickFolder(entry.key)"><span>{{ t("settings.storage.browse") }}</span></CoButton>
            <CoButton variant="ghost" size="sm" :disabled="!get<string>(entry.key, '')" @click="set(entry.key, '')"><span>{{ t("settings.storage.compat_dir_clear") }}</span></CoButton>
          </div>
        </SettingRow>
      </SettingSection>
    </template>

    <StorageUsageCard v-if="!isWindows" data-settings-anchor="storage-usage" tabindex="-1" :aria-label="t('settings.storage.usage.title')" />

    <div v-if="!isWindows" class="storage-tab__footer">
      <p class="storage-tab__note">{{ t("settings.storage.cleanup.lead") }}</p>
      <CoButton data-settings-anchor="storage-cleanup" variant="primary" @click="openCleanup">
        <Trash2 :size="16" /><span>{{ t("settings.storage.cleanup.title") }}</span>
      </CoButton>
    </div>

    <SettingsContributions v-if="!isMobile" category="storage" />

    <div v-if="isWindows" class="storage-tab__compat-note">
      <CircleAlert :size="20" aria-hidden="true" />
      <p>{{ t("settings.storage.compat_migration_hint") }}</p>
    </div>
  </div>
</template>

<style scoped>
.storage-tab{display:grid;gap:var(--copper-space-4);max-width:840px}
.game-dir__row{display:flex;align-items:center;gap:var(--copper-space-2);flex-wrap:wrap}
.game-dir__field{flex:1 1 240px;min-width:180px}
.game-dir__warn{margin:0 var(--copper-space-2) var(--copper-space-2);font-size:var(--copper-font-size-xs);overflow-wrap:anywhere;color:var(--copper-warning)}
.storage-tab__footer{display:flex;align-items:center;justify-content:space-between;gap:var(--copper-space-3);flex-wrap:wrap}
.storage-tab__note{margin:0;font-size:var(--copper-font-size-sm);color:var(--copper-text-secondary)}
.storage-tab__cleanup-link{display:flex;justify-content:flex-end}
.storage-tab__compat-note{display:flex;align-items:flex-start;gap:var(--copper-space-3);padding:var(--copper-space-4);border-radius:var(--copper-radius-md);background:color-mix(in srgb,var(--copper-success) 13%,transparent);color:var(--copper-text)}
.storage-tab__compat-note svg{flex:none;color:var(--copper-success)}
.storage-tab__compat-note p{margin:0;font-size:var(--copper-font-size-sm)}
</style>
