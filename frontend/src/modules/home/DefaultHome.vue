<script setup lang="ts">
// 开始页 · 默认模式：启动区、列表区与小组件栏。
//
// 本轮版面对齐设计稿第 7 屏，并统一遵守「无描边」：所有分块靠底色阶差 + 阴影分层。
//
// - 启动区：矩形卡片，**不写"启动"标题**。上半是实例切换（图标 + 名字），
//   下半是「开始游戏 / 退出」与「详情」（详情只有图标）。
// - 列表区：拆到 WorldCards.vue —— 可拖拽排序、可置顶、单张手风琴展开；
//   这里只保留标题 / 重扫 / 加载 / 错误 / 空态。
// - 小组件栏由独立宿主管理，不依赖模组列表是否有数据。
//
// 文本统一经 `McText` 渲染：世界名 / 服务器名 / 模组名里的 § 样式码不能原样漏出来。

import { computed, onMounted, ref, watch } from "vue";
import {
  ArrowRight,
  Play,
  PlugZap,
  RefreshCw,
  Square,
  LoaderCircle,
  Settings2,
  Syringe,
} from "@lucide/vue";

import { useI18n } from "../../i18n";
import { useToast } from "../../composables/useToast";
import CoInstanceSelect from "../../components/ui/CoInstanceSelect.vue";
import { compatSourceLabel } from "./compatSourceLabel";
import { isInstanceRunning, refreshRunningInstances } from "../../composables/useRunningInstances";
import CoSkeleton from "../../components/ui/CoSkeleton.vue";
import HomeWidgets from "./widgets/HomeWidgets.vue";
import WorldCards from "./WorldCards.vue";
import HomeHeading from "./HomeHeading.vue";
import {
  homeConnectServer,
  homeLaunchWorld,
  homeDashboardEntries,
  type ClientView,
  type DashboardEntry,
  type VersionView,
} from "../../api/home";
import { usePlatform } from "../../composables/usePlatform";
import type { GameSessionState } from "../../composables/useGameSession";

const props = defineProps<{
  versions: VersionView[];
  takeInitialDashboard?: () => Promise<{ entries: DashboardEntry[] } | { error: unknown }> | undefined;
  selectedName: string;
  session: GameSessionState;
  launching: boolean;
  running: boolean;
  stopping: boolean;
  welcome: string;
  editionBadge: string;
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
const { info: showInfo, error: showError } = useToast();
const { isAndroid, isWindows } = usePlatform();

// ---------------------------------------------------------------- 实例选择

const versionOptions = computed(() =>
  props.versions.map((v) => ({
    value: v.name,
    label: isWindows.value ? v.display_name ?? v.name : v.name,
    sourceBadge: isWindows.value ? compatSourceLabel(v.source) : undefined,
    icon: v.logo_data_url,
    runningLabel: isInstanceRunning(v.name) ? t("module.home.widget.fixed.running") : undefined,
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

let loadRevision = 0;
async function load(initial = false) {
  const revision = ++loadRevision;
  loading.value = true;
  loadError.value = null;
  try {
    const prefetched = initial ? props.takeInitialDashboard?.() : undefined;
    const result = prefetched ? await prefetched : { entries: await homeDashboardEntries() };
    if ("error" in result) throw result.error;
    if (revision === loadRevision) entries.value = result.entries;
  } catch (e) {
    if (revision === loadRevision) loadError.value = String(e).replace(/^Error:\s*/, "");
  } finally {
    if (revision === loadRevision) loading.value = false;
  }
}

function detailOf(name: string, event: MouseEvent) {
  if (name && event.isTrusted) performance.mark("copper:home:detail-input");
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

const currentVersion = computed(() => props.versions.find((version) => version.name === props.selectedName) ?? null);
onMounted(() => void load(true));

watch(
  () => props.versions.length,
  () => void load(),
);
</script>

<template>
  <div class="dash">
    <div class="dash__main">
      <HomeHeading align="start" :badge="editionBadge" :subtitle="welcome" />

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
            @open="refreshRunningInstances"
            variant="block"
            class="launch__select"
            @update:model-value="emit('select', $event)"
          />
        </div>
        <CoInstanceSelect
          v-else
          :model-value="selectedName"
          :options="versionOptions"
          @open="refreshRunningInstances"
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
            @click="detailOf(selectedName, $event)"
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
            @click="load()"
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

    <aside class="dash__widgets">
      <HomeWidgets :selected-name="selectedName" :version="currentVersion" :versions="versions" :stopping="stopping" @select-instance="emit('select', $event)" @stop-instance="emit('stop', $event)" />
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

/* ---------------------------------------------------------------- 启动区 */

/* 矩形卡片：无描边，底色阶差 + 阴影分层。 */
.launch {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-panel);
  -webkit-backdrop-filter: var(--copper-material-panel-filter);
  backdrop-filter: var(--copper-material-panel-filter);
  box-shadow: var(--copper-shadow-card);
}

/* The launch panel is a stacking context because of backdrop-filter.
 * Raise the panel itself so its open menu receives input above the world list. */
.launch:has(.instance-select--open, [role="listbox"]) {
  z-index: 3;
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
  color: var(--copper-accent-text);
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
  box-shadow: var(--copper-shadow-raised);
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
  background: var(--copper-material-control);
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  white-space: nowrap;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .launch__reinject:hover:not(:disabled) {
    background-color: var(--copper-material-control-hover);
    color: var(--copper-text);
  }
}
.launch__reinject:active:not(:disabled) { background-color: var(--copper-material-control-pressed); }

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
  background: var(--copper-material-control);
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .launch__detail:hover {
    background-color: var(--copper-material-control-hover);
    color: var(--copper-text);
  }
}
.launch__detail:active:not(:disabled) { background-color: var(--copper-material-control-pressed); }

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
  font-family: var(--copper-font-display);
  font-size: var(--copper-type-section-title);
  font-weight: var(--copper-weight-semibold);
  line-height: var(--copper-leading-tight);
  overflow-wrap: anywhere;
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

.dash.home-page__content--expanded {
  grid-template-columns: repeat(2, minmax(0, 1fr));
}

.dash.home-page__content--expanded .dash__widgets {
  container: home-widget-rail / inline-size;
}

@container home-widget-rail (min-width: 460px) {
  .dash__widgets :deep(.home-widgets__list) {
    --widget-masonry: 1;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    grid-auto-rows: 1px;
    row-gap: 0;
    align-items: start;
  }

  .dash__widgets :deep(.home-widgets__list > .home-widget) {
    grid-column: var(--widget-column, auto);
    grid-row: var(--widget-row, auto);
  }
}

@container (max-width: 760px) {
  .dash, .dash.home-page__content--expanded {
    grid-template-columns: minmax(0, 1fr);
  }
}

@container home-desktop (min-width: 1100px) {
  .dash:not(.home-page__content--expanded) {
    grid-template-columns: minmax(0, 2fr) minmax(0, 1fr);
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
