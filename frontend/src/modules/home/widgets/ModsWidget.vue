<script setup lang="ts">
// 小组件 · 模组管理。
//
// 从 DefaultHome 迁移过来的原「模组管理」卡：行为必须与迁移前完全一致。
// - 安卓原版实例没有加载器，卡片换成「原生模块」，入口改为原生模块页；
// - 先出列表，联网的更新检查随后补徽标，失败不影响列表；
// - 加载中 / 失败 / 空态各自有明确文案，失败给重试；
// - 订阅 `home-content-changed` 之外的模组变更事件，保持与模组页同步。

import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { ChevronRight, Puzzle, RefreshCw, Syringe } from "@lucide/vue";

import { useI18n } from "../../../i18n";
import { usePlatform } from "../../../composables/usePlatform";
import CoSkeleton from "../../../components/ui/CoSkeleton.vue";
import { usePcMods, pcMessage } from '../pcMods';
import PcModCover from '../PcModCover.vue';
import McText from "../McText.vue";
import {
  homeModsList,
  homeModsUpdates,
  androidNativeModulesList,
  type ModView,
  type VersionView,
} from "../../../api/home";
import { onContentInstallFinished, onModsChanged } from "../../../events";

const props = defineProps<{
  selectedName: string;
  version: VersionView | null;
}>();

const { t } = useI18n();
const { isAndroid } = usePlatform();

const mods = ref<ModView[]>([]);
const androidUpdates = ref<Record<string, string>>({});
const { byFolder, status, state: pc } = usePcMods(
  () => isAndroid.value || !props.version?.loader ? '' : props.selectedName,
  () => mods.value,
  () => JSON.stringify([props.version?.loader, props.version?.game_version]),
);
const updates = computed(() => isAndroid.value ? androidUpdates.value : Object.fromEntries(
  [...byFolder.value].flatMap(([folder, entry]) => entry.status === 'available' && entry.target_version
    ? [[folder, entry.target_version]] : []),
));
const loading = ref(false);
const failed = ref(false);

/** 安卓原版实例列的是启动器侧原生模块，与加载器模组是两个数据源。 */
const showsNativeModules = computed(
  () => isAndroid.value && (props.version?.mode ?? "") === "original",
);
const titleKey = computed(() =>
  showsNativeModules.value ? "module.home.widget.mods.native_title" : "module.home.widget.mods.title",
);
const enterKey = computed(() =>
  showsNativeModules.value ? "module.home.widget.mods.native_enter" : "module.home.widget.mods.enter",
);

let disposed = false;

let generation = 0;
async function load(): Promise<void> {
  const request = ++generation;
  const name = props.selectedName;
  if (!name || (!isAndroid.value && (!props.version || props.version.name !== name || props.version.compatibility))) {
    mods.value = [];
    androidUpdates.value = {};
    failed.value = false;
    loading.value = false;
    return;
  }
  loading.value = true;
  failed.value = false;
  try {
    if (showsNativeModules.value) {
      const list = await androidNativeModulesList(name);
      if (disposed || request !== generation || name !== props.selectedName) return;
      mods.value = list;
      androidUpdates.value = {};
      return;
    }
    const result = await homeModsList(name);
    if (disposed || request !== generation || name !== props.selectedName) return;
    // 与模组页同一口径：安卓上 `preload-native` 属于原生模块，不出现在模组卡里。
    mods.value = isAndroid.value
      ? result.mods.filter((mod) => mod.mod_type !== "preload-native")
      : result.mods;
  } catch {
    if (disposed || request !== generation || name !== props.selectedName) return;
    failed.value = true;
    return;
  } finally {
    if (!disposed && request === generation && name === props.selectedName) loading.value = false;
  }
  if (name !== props.selectedName) return;
  if (!isAndroid.value) return;
  // 更新检查要联网，单独跑：先出列表，徽标随后亮。
  try {
    const list = await homeModsUpdates(name);
    if (disposed || request !== generation || name !== props.selectedName) return;
    const map: Record<string, string> = {};
    for (const item of list) map[item.folder] = item.latest_version;
    androidUpdates.value = map;
  } catch {
    if (disposed || request !== generation || name !== props.selectedName) return;
    androidUpdates.value = {};
  }
}

const modsTarget = computed(() => ({
  path: showsNativeModules.value ? "/version-settings/native-modules" : "/version-settings/mods",
  query: { name: props.selectedName },
}));

watch(
  () => [props.selectedName, showsNativeModules.value, props.version?.name, !!props.version?.compatibility] as const,
  () => {
    mods.value = [];
    androidUpdates.value = {};
    void load();
  },
  { flush: 'sync' },
);

let offInstall: (() => void) | undefined;
let offModsChanged: (() => void) | undefined;

onMounted(() => {
  void load();
  if (!isAndroid.value) void onContentInstallFinished(() => {
    if (!disposed) void load();
  }).then(off => {
    if (disposed) off();
    else offInstall = off;
  });
  void onModsChanged(name => { if (name === props.selectedName) void load(); }).then((off) => {
    if (disposed) off();
    else offModsChanged = off;
  });
});

onBeforeUnmount(() => {
  disposed = true;
  offInstall?.();
  offModsChanged?.();
});
</script>

<template>
  <div class="mods-widget">
    <header class="home-widget__head">
      <h3 class="home-widget__title">{{ t(titleKey) }}</h3>
      <RouterLink v-if="selectedName" class="home-widget__action" :to="modsTarget">
        <span>{{ t(enterKey) }}</span>
        <ChevronRight :size="14" aria-hidden="true" />
      </RouterLink>
    </header>
    <span v-if="!isAndroid && version?.loader && mods.length && !failed" class="home-widget__row-meta" role="status">{{ status }}</span>

    <CoSkeleton v-if="loading && mods.length === 0" variant="list" :rows="2" :label="t('common.loading')" />
    <div v-else-if="failed" class="home-widget__state home-widget__state--error" role="alert">
      <span>{{ t(showsNativeModules ? 'module.home.widget.mods.native_load_error' : 'module.home.widget.mods.load_error') }}</span>
      <button type="button" class="home-widget__retry" :disabled="loading" @click="load">
        <RefreshCw :size="13" :class="{ spin: loading }" />
        <span>{{ t("common.retry") }}</span>
      </button>
    </div>
    <p v-else-if="mods.length === 0" class="home-widget__state">
      {{ t("module.home.mods.empty") }}
    </p>

    <ul v-else class="home-widget__list-plain">
      <li v-for="mod in mods" :key="mod.folder" class="home-widget__row">
        <span class="home-widget__row-icon">
          <PcModCover v-if="!isAndroid" :mod="mod" :market="byFolder.get(mod.folder)?.icon" />
          <component v-else :is="showsNativeModules ? Syringe : Puzzle" :size="15" />
        </span>
        <span class="home-widget__row-main">
          <span class="home-widget__row-name"><McText :text="mod.name" /></span>
          <span class="home-widget__row-meta">{{ (!isAndroid && (byFolder.get(mod.folder)?.current_version || mod.lip_package?.version)) || mod.version }}<template v-if="!isAndroid && updates[mod.folder]"> → {{ updates[mod.folder] }}</template></span>
        </span>
        <span
          v-if="updates[mod.folder]"
          class="mod-badge"
          :title="t('module.home.widget.mods.update_hint', { version: updates[mod.folder] })"
        >
          {{ !isAndroid && (pc.expired || pc.staleKeys.has(mod.lip_package?.key || '')) ? pcMessage('stale') : t("module.home.widget.mods.update") }}
        </span>
      </li>
    </ul>
  </div>
</template>

<style scoped>
/* 列表不再自带外壳：卡面由宿主的 .home-widget 提供。 */
.mods-widget { display: grid; gap: var(--widget-section-gap); }
.home-widget__list-plain {
  display: flex;
  flex-direction: column;
  gap: 2px;
  max-height: 208px;
  overflow-y: auto;
  overscroll-behavior: contain;
  margin: 0;
  padding: 0;
  list-style: none;
}
.home-widget__list-plain .home-widget__row {
  min-height: 40px;
  padding: 4px 6px;
}
.home-widget__list-plain .home-widget__row-icon {
  width: 22px;
  height: 22px;
  background: transparent;
}

.mod-badge {
  flex-shrink: 0;
  padding: 2px 8px;
  border-radius: var(--copper-radius-full);
  background: color-mix(in srgb, var(--copper-accent) 18%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 85%, var(--copper-text));
  font-size: var(--widget-meta-size);
}

.spin {
  animation: spin 1.2s linear infinite;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}
</style>
