<script setup lang="ts">
// 开始页 · 默认模式：左侧启动区 + 列表区，右侧小组件栏。
//
// 本轮版面对齐设计稿第 7 屏，并统一遵守「无描边」：所有分块靠底色阶差 + 阴影分层。
//
// - 启动区：矩形卡片，**不写"启动"标题**。上半是实例切换（图标 + 名字），
//   下半是「开始游戏 / 退出」与「详情」（详情只有图标）。
// - 列表区：拆到 WorldCards.vue —— 可拖拽排序、可置顶、单张手风琴展开；
//   这里只保留标题 / 重扫 / 加载 / 错误 / 空态。
// - 小组件：本轮只落地「模组管理」——标题 + 进入，列表最多同屏 5 行，超出滚动，
//   可更新的模组带徽标。
//
// 文本统一经 `McText` 渲染：世界名 / 服务器名 / 模组名里的 § 样式码不能原样漏出来。

import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useRouter } from "vue-router";
import {
  ArrowRight,
  Play,
  PlugZap,
  RefreshCw,
  Square,
  LoaderCircle,
  Settings2,
  ChevronRight,
  Puzzle,
  Syringe,
} from "@lucide/vue";

import { useI18n } from "../../i18n";
import { useToast } from "../../composables/useToast";
import CoInstanceSelect from "../../components/ui/CoInstanceSelect.vue";
import CoSkeleton from "../../components/ui/CoSkeleton.vue";
import McText from "./McText.vue";
import WorldCards from "./WorldCards.vue";
import {
  homeConnectServer,
  homeLaunchWorld,
  homeDashboardEntries,
  homeModsList,
  homeModsUpdates,
  androidNativeModulesList,
  type ClientView,
  type DashboardEntry,
  type ModView,
  type VersionView,
} from "../../api/home";
import { onModsChanged } from "../../events";
import { usePlatform } from "../../composables/usePlatform";
import type { GameSessionState } from "../../composables/useGameSession";

const props = defineProps<{
  versions: VersionView[];
  selectedName: string;
  session: GameSessionState;
  launching: boolean;
  running: boolean;
  stopping: boolean;
  welcome: string;
  /** 客户端模式：开启后版本切换变成「客户端 -> 注入 -> 实例」两个下拉框。 */
  clientMode: boolean;
  clients: ClientView[];
  selectedClientId: string;
  reinjecting: boolean;
  /** 「重新注入」按钮是否可见（客户端模式 + 进程已创建）。 */
  reinjectVisible: boolean;
}>();

const emit = defineEmits<{
  select: [name: string];
  launch: [name: string];
  stop: [name: string];
  detail: [name: string];
  selectClient: [id: string];
  reinject: [];
}>();

const { t } = useI18n();
const router = useRouter();
const { info: showInfo, error: showError } = useToast();
const { isAndroid } = usePlatform();

// ---------------------------------------------------------------- 实例选择

const versionOptions = computed(() =>
  props.versions.map((v) => ({
    value: v.name,
    label: v.name,
    icon: v.logo_data_url,
  })),
);

/** 客户端下拉框选项（只有文件仍在的客户端可选）。 */
const clientOptions = computed(() =>
  props.clients
    .filter((client) => client.available)
    .map((client) => ({ value: client.id, label: client.name, icon: /latite/i.test(client.name) ? "/latite.png" : null })),
);

// ---------------------------------------------------------------- 列表区

const entries = ref<DashboardEntry[]>([]);
const loading = ref(true);
const loadError = ref<string | null>(null);

async function load() {
  loading.value = true;
  loadError.value = null;
  try {
    entries.value = await homeDashboardEntries();
  } catch (e) {
    loadError.value = String(e).replace(/^Error:\s*/, "");
  } finally {
    loading.value = false;
  }
}

function detailOf(name: string) {
  emit("detail", name);
}

/** 展开卡点「启动」：先把实例切到该条目所属实例，再启动。 */
async function launchEntry(entry: DashboardEntry) {
  if (entry.kind === "server") {
    if (!entry.server_address || !entry.server_port) {
      showError(t("module.home.default.server_target_missing"));
      return;
    }
    try {
      await homeConnectServer(entry.version, entry.server_address, entry.server_port);
      showInfo(t(isAndroid.value
        ? "module.home.default.server_started_android"
        : "module.home.default.server_started_windows", { instance: entry.version }));
    } catch (error) {
      showError(String(error));
    }
    return;
  }
  if (entry.detail) {
    try {
      await homeLaunchWorld(entry.version, entry.detail);
      showInfo(t("module.home.default.world_request_sent"));
    } catch (error) {
      showError(String(error));
    }
    return;
  }
  if (props.selectedName !== entry.version) emit("select", entry.version);
  emit("launch", entry.version);
}

// ---------------------------------------------------------------- 模组小组件

const mods = ref<ModView[]>([]);
/**
 * 安卓原版实例没有加载器，卡片要换成「原生模块」：
 * 列的是启动器侧 Android 原生模块，入口也必须是原生模块页，
 * 不能和加载器模组页共用同一个入口（两边数据源完全不同）。
 */
const currentMode = computed(() => props.versions.find((v) => v.name === props.selectedName)?.mode ?? "");
const showsNativeModules = computed(() => isAndroid.value && currentMode.value === "original");
const modsLoading = ref(false);
const modsError = ref(false);
const updates = ref<Record<string, string>>({});

let disposeMods: (() => void) | null = null;

async function loadMods() {
  const name = props.selectedName;
  if (!name) {
    mods.value = [];
    updates.value = {};
    modsError.value = false;
    modsLoading.value = false;
    return;
  }
  modsLoading.value = true;
  modsError.value = false;
  try {
    // 原版实例没有加载器：列启动器侧原生模块，避免显示“未安装模组”而误导。
    if (showsNativeModules.value) {
      const list = await androidNativeModulesList(name);
      if (name !== props.selectedName) return;
      mods.value = list;
      updates.value = {};
      if (name === props.selectedName) modsLoading.value = false;
      return;
    }
    const result = await homeModsList(name);
    if (name !== props.selectedName) return;
    // 与模组管理页同一口径：安卓上 `preload-native` 属于原生模块，
    // 不能出现在「模组」卡片里，否则两边列表对不上。
    mods.value = isAndroid.value
      ? result.mods.filter((mod) => mod.mod_type !== "preload-native")
      : result.mods;
  } catch {
    if (name !== props.selectedName) return;
    modsError.value = true;
  } finally {
    if (name === props.selectedName) modsLoading.value = false;
  }
  if (name !== props.selectedName || modsError.value) return;
  // 更新检查要联网，单独跑：先出列表，徽标随后亮。
  try {
    const list = await homeModsUpdates(name);
    if (name !== props.selectedName) return;
    const map: Record<string, string> = {};
    for (const item of list) map[item.folder] = item.latest_version;
    updates.value = map;
  } catch {
    updates.value = {};
  }
}

function openMods() {
  if (!props.selectedName) return;
  void router.push({
    path: showsNativeModules.value ? "/version-settings/native-modules" : "/version-settings/mods",
    query: { name: props.selectedName },
  });
}

watch(
  () => props.selectedName,
  () => void loadMods(),
);

onMounted(async () => {
  await load();
  await loadMods();
  disposeMods = await onModsChanged((name) => {
    if (name === props.selectedName) void loadMods();
  });
});

onUnmounted(() => {
  disposeMods?.();
  disposeMods = null;
});

watch(
  () => props.versions.length,
  () => void load(),
);
</script>

<template>
  <div class="dash">
    <div class="dash__main">
      <h1 class="dash__welcome">{{ welcome }}</h1>

      <!-- 启动区：矩形，无"启动"标题；上切换实例，下开始游戏 + 详情 -->
      <section class="launch">
        <!-- 客户端模式：客户端 -> 注入 -> 实例；关闭时保持单个实例下拉框。 -->
        <div v-if="clientMode" class="launch__selects">
          <CoInstanceSelect
            :model-value="selectedClientId"
            :options="clientOptions"
            :icon="PlugZap"
            :placeholder="t('module.home.client.client_select')"
            variant="block"
            class="launch__select"
            @update:model-value="emit('selectClient', $event)"
          />
          <span class="launch__inject" :title="t('module.home.client.inject_arrow')">
            <Syringe :size="15" :stroke-width="1.9" />
            <ArrowRight :size="13" :stroke-width="2.2" />
          </span>
          <CoInstanceSelect
            :model-value="selectedName"
            :options="versionOptions"
            variant="block"
            class="launch__select"
            @update:model-value="emit('select', $event)"
          />
        </div>
        <CoInstanceSelect
          v-else
          :model-value="selectedName"
          :options="versionOptions"
          variant="block"
          @update:model-value="emit('select', $event)"
        />
        <div class="launch__row">
          <button
            type="button"
            class="launch__play"
            :class="{ 'is-stop': running }"
            :disabled="launching || stopping"
            @click="running ? emit('stop', selectedName) : emit('launch', selectedName)"
          >
            <LoaderCircle v-if="launching" :size="17" class="spin" />
            <Square v-else-if="running" :size="14" />
            <Play v-else :size="16" />
            <span>{{ running ? t("module.home.stop") : t("module.home.play") }}</span>
          </button>
          <button
            v-if="reinjectVisible"
            type="button"
            class="launch__reinject"
            :title="t('module.home.client.retry_inject')"
            :aria-label="t('module.home.client.retry_inject')"
            :disabled="reinjecting"
            @click="emit('reinject')"
          >
            <RefreshCw :size="16" :class="{ spin: reinjecting }" />
            <span>{{ t("module.home.client.retry_inject") }}</span>
          </button>
          <button
            type="button"
            class="launch__detail"
            :title="t('module.home.detail')"
            :aria-label="t('module.home.detail')"
            @click="detailOf(selectedName)"
          >
            <Settings2 :size="18" />
          </button>
        </div>
      </section>

      <!-- 列表区 -->
      <section class="list" :aria-busy="loading">
        <header class="list__head">
          <h2 class="list__title">{{ t("module.home.default.list") }}</h2>
          <button
            type="button"
            class="list__rescan"
            :title="t('module.home.default.rescan')"
            :aria-label="t('module.home.default.rescan')"
            @click="load"
          >
            <RefreshCw :size="16" :class="{ spin: loading }" />
          </button>
        </header>

        <CoSkeleton v-if="loading && !entries.length" variant="list" :rows="3" :label="t('module.home.default.scanning')" />
        <p v-else-if="loadError" class="list__state list__state--error">
          {{ t("module.home.default.scan_failed", { message: loadError }) }}
        </p>
        <p v-else-if="entries.length === 0" class="list__state">
          {{ t("module.home.default.empty") }}
        </p>

        <WorldCards v-else :entries="entries" :busy="launching || stopping" @launch="launchEntry" />
      </section>
    </div>

    <!-- 小组件区：本轮只落地模组管理 -->
    <aside v-if="modsLoading || modsError || mods.length" class="dash__widgets">
      <section class="widget">
        <header class="widget__head">
          <h3 class="widget__title">{{ t(showsNativeModules ? "module.home.widget.mods.native_title" : "module.home.widget.mods.title") }}</h3>
          <button type="button" class="widget__enter" @click="openMods">
            <span>{{ t(showsNativeModules ? "module.home.widget.mods.native_enter" : "module.home.widget.mods.enter") }}</span>
            <ChevronRight :size="14" />
          </button>
        </header>

        <CoSkeleton v-if="modsLoading && mods.length === 0" variant="list" :rows="2" :label="t('common.loading')" />
        <div v-else-if="modsError" class="widget__state widget__state--error" role="alert">
          <span>{{ t(showsNativeModules ? "module.home.widget.mods.native_load_error" : "module.home.widget.mods.load_error") }}</span>
          <button type="button" class="widget__retry" :disabled="modsLoading" @click="loadMods">
            <RefreshCw :size="13" :class="{ spin: modsLoading }" />
            <span>{{ t("common.retry") }}</span>
          </button>
        </div>
        <p v-else-if="mods.length === 0" class="widget__state">
          {{ t("module.home.mods.empty") }}
        </p>

        <ul v-else class="widget__list">
          <li v-for="mod in mods" :key="mod.folder" class="mod">
            <span class="mod__icon">
              <component :is="showsNativeModules ? Syringe : Puzzle" :size="15" />
            </span>
            <span class="mod__main">
              <span class="mod__name"><McText :text="mod.name" /></span>
              <span class="mod__meta">{{ mod.version }}</span>
            </span>
            <span
              v-if="updates[mod.folder]"
              class="mod__badge"
              :title="t('module.home.widget.mods.update_hint', { version: updates[mod.folder] })"
            >
              {{ t("module.home.widget.mods.update") }}
            </span>
          </li>
        </ul>
      </section>
    </aside>
  </div>
</template>

<style scoped>
.dash {
  display: grid;
  /* 左右 6 : 4。 */
  grid-template-columns: minmax(0, 3fr) minmax(0, 2fr);
  gap: var(--copper-space-5);
  align-items: start;
  padding-top: var(--copper-space-2);
}

.dash__main {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-5);
}

.dash__welcome {
  font-size: 26px;
  font-weight: 700;
  line-height: 1.3;
}

/* ---------------------------------------------------------------- 启动区 */

/* 矩形卡片：无描边，底色阶差 + 阴影分层。 */
.launch {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface);
  box-shadow: var(--copper-shadow-card);
}

.launch__selects {
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
}

.launch__select {
  flex: 1;
  min-width: 0;
}

/* 注入方向提示：客户端 -> 实例。无描边，只用强调色与箭头表达方向。 */
.launch__inject {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  gap: 1px;
  padding: 0 2px;
  color: var(--copper-accent);
  opacity: 0.85;
}

.launch__row {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
}

.launch__play {
  flex: 1;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-2);
  height: 52px;
  border: none;
  border-radius: var(--copper-radius-md);
  background: var(--copper-accent);
  color: var(--copper-accent-foreground);
  font-family: inherit;
  font-size: 15px;
  font-weight: 600;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.launch__play:hover:not(:disabled) {
  background: color-mix(in srgb, var(--copper-accent) 88%, #fff);
}

.launch__play:active:not(:disabled) {
  transform: translateY(1px);
}

.launch__play.is-stop {
  background: var(--copper-danger);
  color: #fff;
}

.launch__play:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}

.launch__reinject {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 52px;
  padding: 0 var(--copper-space-3);
  border: none;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  white-space: nowrap;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.launch__reinject:hover:not(:disabled) {
  background: var(--copper-surface-3);
  color: var(--copper-text);
}

.launch__reinject:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}

.launch__detail {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 52px;
  height: 52px;
  border: none;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.launch__detail:hover {
  background: var(--copper-surface-3);
  color: var(--copper-text);
}

/* ---------------------------------------------------------------- 列表区 */

.list {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
}

.list__head {
  display: flex;
  align-items: baseline;
  gap: var(--copper-space-2);
  padding: 0 var(--copper-space-1);
}

.list__title {
  font-size: var(--copper-font-size-lg);
  font-weight: 600;
}

.list__hint {
  color: var(--copper-text-disabled);
  font-size: var(--copper-font-size-xs);
}

.list__rescan {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border: none;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing), color var(--copper-duration-fast) var(--copper-easing);
}

.list__rescan:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.list__state {
  padding: var(--copper-space-5);
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
  text-align: center;
}

.list__state--error {
  color: var(--copper-danger);
}

/* ---------------------------------------------------------------- 小组件 */

.dash__widgets {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  min-width: 0;
}

.widget {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface);
  box-shadow: var(--copper-shadow-card);
}

.widget__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--copper-space-2);
}

.widget__title {
  font-size: var(--copper-font-size-md);
  font-weight: 600;
}

.widget__enter {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  height: 28px;
  padding: 0 var(--copper-space-2);
  border: none;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-xs);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.widget__enter:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.widget__state {
  padding: var(--copper-space-3);
  color: var(--copper-text-disabled);
  font-size: var(--copper-font-size-xs);
  text-align: center;
}

/* 读取失败不冒充“没有模组”：给出真实原因与重试入口。 */
.widget__state--error {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: var(--copper-space-2);
  margin: 0 calc(-1 * var(--copper-space-2));
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  box-shadow: var(--copper-shadow-subtle);
  color: var(--copper-danger);
}

.widget__retry {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  height: 26px;
  padding: 0 var(--copper-space-2);
  border: none;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-3);
  color: var(--copper-text);
  font-family: inherit;
  font-size: var(--copper-font-size-xs);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    box-shadow var(--copper-duration-fast) var(--copper-easing),
    opacity var(--copper-duration-fast) var(--copper-easing);
}

.widget__retry:hover:not(:disabled) {
  background: var(--copper-hover);
  box-shadow: var(--copper-shadow-raised);
}

.widget__retry:disabled {
  opacity: 0.55;
  cursor: default;
}

/* 列表最多同屏 5 行（5 × 48 + 间隙），超出在框内滚动。 */
.widget__list {
  list-style: none;
  max-height: 250px;
  overflow-y: auto;
  overscroll-behavior: contain;
  display: flex;
  flex-direction: column;
  gap: 2px;
  margin: 0 calc(-1 * var(--copper-space-2));
  padding: 0 var(--copper-space-2);
}

.mod {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  min-height: 48px;
  padding: 0 var(--copper-space-1);
  border-radius: var(--copper-radius-sm);
}

.mod:hover {
  background: var(--copper-hover);
}

.mod__icon {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 30px;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
}

.mod__main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 1px;
}

.mod__name {
  overflow: hidden;
  font-size: var(--copper-font-size-sm);
  white-space: nowrap;
  text-overflow: ellipsis;
}

.mod__meta {
  overflow: hidden;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  white-space: nowrap;
  text-overflow: ellipsis;
}

.mod__badge {
  flex-shrink: 0;
  padding: 2px 8px;
  border-radius: var(--copper-radius-full);
  background: color-mix(in srgb, var(--copper-accent) 18%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 85%, var(--copper-text));
  font-size: var(--copper-font-size-xs);
}

@container (max-width: 760px) {
  .dash {
    grid-template-columns: minmax(0, 1fr);
  }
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