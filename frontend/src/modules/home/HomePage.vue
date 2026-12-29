<script setup lang="ts">
// 开始页 · 简洁模式（V3）：欢迎语 + 胶囊操作条。
//
// - 欢迎语共 20 条，按本地时间每 6 小时换一条：用「当前时刻 / 6h」取槽位，
//   不需要持久化，也不会因为重启而跳回第一条；分钟级定时器只负责跨槽时刷新。
// - 胶囊操作条：左侧版本选择（单版本时退化为纯文本），右侧「详情」与「启动」。
//   版本选择即当前实例，必须落盘（content download 的落点取自它）。
// - 启动中在操作条下方显示内核随机提示；运行中主按钮变为「退出游戏」。
// - 默认模式（启动区 / 世界与服务器 / 小组件）由 DefaultHome 渲染。
//
// CoPage 提供页面留白；首页自管滚动，并按桌面内容区的实际宽度切换布局。

import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { ArrowRight, Download, Play, PlugZap, RefreshCw, Settings2, Square, Syringe } from "@lucide/vue";

import { useI18n } from "../../i18n";
import { ensureGamePrerequisites } from "../../composables/useGamePrerequisites";
import { showToast } from "../../composables/useToast";
import { useSettings } from "../../composables/useSettings";
import { useAccount } from "../../composables/useAccount";
import { usePlatform } from "../../composables/usePlatform";
import { androidStorageStatus } from "../../composables/useAndroidStorageStatus";
import AndroidStorageNotice from "../../components/AndroidStorageNotice.vue";
import {
  beginLaunch,
  endSession,
  gameSessionState,
  gameSessionName,
  syncSessionState,
  type GameSessionState,
} from "../../composables/useGameSession";
import TipsRotator from "../../components/TipsRotator.vue";
import CoButton from "../../components/ui/CoButton.vue";
import CoSkeleton from "../../components/ui/CoSkeleton.vue";
import CoRingProgress from "../../components/ui/CoRingProgress.vue";
import CoSegmented from "../../components/ui/CoSegmented.vue";
import CoInstanceSelect from "../../components/ui/CoInstanceSelect.vue";
import { compatSourceLabel } from "./compatSourceLabel";
import { isInstanceRunning, refreshRunningInstances, useRunningInstances } from "../../composables/useRunningInstances";
import CoPage from "../../components/layout/CoPage.vue";
import DefaultHome from "./DefaultHome.vue";
import HomeHeading from "./HomeHeading.vue";
import { useWindowMaximized } from "../../composables/useWindowMaximized";
import { compatibilityReason, useCompatibilityText } from '../../services/compatibility-messages';
import {
  homeClientReinject,
  homeClientsList,
  homeGameKill,
  homeLaunch,
  homeVersionSaveMeta,
  homeVersionsList,
  homeDashboardEntries,
  type DashboardEntry,
  type ClientView,
  type VersionView,
} from "../../api/home";
import {
  onClientInjectResult,
  onClientsChanged,
  onVersionInstalled,
  onVersionRemoved,
  onVersionsChanged,
  onSettingsChanged,
} from "../../events";

type HomeMode = "simple" | "default";

/** 欢迎语条数与轮换周期。 */
const WELCOME_COUNT = 20;
const WELCOME_PERIOD_MS = 6 * 60 * 60 * 1000;
const WELCOME_TICK_MS = 60 * 1000;

const { t } = useI18n();
const router = useRouter();
const compatText = useCompatibilityText();

const settings = useSettings();
const { isWindows, isAndroid, isMobile } = usePlatform();
const isDesktop = computed(() => !isMobile.value && !isAndroid.value);
const expandedWindow = useWindowMaximized(computed(() => !isDesktop.value), true);
const mode = ref<HomeMode>(
  settings.get<string>("home.mode", "default") === "simple" ? "simple" : "default",
);
const androidSimple = computed(() => isAndroid.value && mode.value === "simple");
const simpleViewport = ref<HTMLElement | null>(null);
const screenCenterOffset = ref({ x: 0, y: 0 });
watch([androidSimple, simpleViewport], ([enabled, viewport], _, onCleanup) => {
  if (!enabled || !viewport) return;
  const measure = () => {
    const bounds = viewport.getBoundingClientRect();
    screenCenterOffset.value = {
      x: (window.innerWidth - bounds.width) / 2 - bounds.left,
      y: (window.innerHeight - bounds.height) / 2 - bounds.top,
    };
  };
  const observer = new ResizeObserver(measure);
  observer.observe(viewport);
  window.addEventListener("resize", measure, { passive: true });
  measure();
  onCleanup(() => {
    observer.disconnect();
    window.removeEventListener("resize", measure);
  });
}, { flush: "post" });
const versions = ref<VersionView[]>([]);
const selectedName = ref("");
const loading = ref(true);
// 只取账户名给欢迎语做称呼；未登录横幅已按产品要求彻底移除。
const { account } = useAccount();

const modeOptions = computed(() => [
  { value: "simple", label: t("module.home.mode.simple") },
  { value: "default", label: t("module.home.mode.default") },
]);

// 模式落盘：下次打开保持用户上次的选择。
watch(mode, (value) => {
  if (settings.get<string>("home.mode", "default") !== value) {
    void settings.set("home.mode", value);
  }
});

// ---------------------------------------------------------------- 欢迎语轮换
//
// 槽位按**本地时间**对齐：先补上时区偏移再取整，否则 UTC 对齐会让中国用户的
// 换句时刻落在 02:00 / 08:00 / 14:00 / 20:00，与「每 6 小时」的直觉不符。
const nowTick = ref(Date.now());
let welcomeTimer: number | undefined;

const welcomeIndex = computed(() => {
  const offset = -new Date().getTimezoneOffset() * 60 * 1000;
  return Math.floor((nowTick.value + offset) / WELCOME_PERIOD_MS) % WELCOME_COUNT;
});

/** 未登录时用一个中性称呼，避免文案里出现空名字。 */
const playerName = computed(
  () => account.value?.gamertag?.trim() || t("module.home.welcome.friend"),
);

const welcome = computed(() =>
  t(`module.home.welcome.${welcomeIndex.value}`, { name: playerName.value }),
);

/** 当前版本（多版本时可经选择器切换）。 */
const current = computed(() => {
  if (!selectedName.value) return null;
  return versions.value.find((v) => v.name === selectedName.value) ?? null;
});

useRunningInstances();

/** 实例选项：胶囊下拉里要显示封面，所以把 logo 一起带下去。 */
const versionOptions = computed(() =>
  versions.value.map((v) => ({
    value: v.name,
    label: isWindows.value ? v.display_name ?? v.name : v.name,
    sourceBadge: isWindows.value ? compatSourceLabel(v.source) : undefined,
    icon: v.logo_data_url,
    runningLabel: isInstanceRunning(v.name) ? t("module.home.widget.fixed.running") : undefined,
  })),
);

// ---------------------------------------------------------------- 客户端模式
//
// 客户端是启动器级资源：开启客户端模式后，开始页从「一个实例下拉框」变成
// 「客户端 -> 注入 -> 实例」两个下拉框。客户端与实例是平级选择，互不绑定；
// 启动时把选中的客户端注入选中的实例，游戏起来 5s 后自动加载。
const clients = ref<ClientView[]>([]);
/** 手动重新注入进行中（按钮转圈，结果由事件收尾）。 */
const clientInjecting = ref(false);
let clientInjectingTimer: number | undefined;
/** 本次启动的游戏进程已经创建（spawn 返回），但 game.launched 可能还没到。 */
const launchSpawned = ref(false);

/** 客户端模式是实例属性：当前实例 mode=client 且平台是 Windows。 */
const clientMode = computed(
  () => isWindows.value && !current.value?.source && current.value?.mode === "client",
);

/** 当前实例选中的客户端 id（空串 = 未选择）。 */
const selectedClientId = computed(() => current.value?.client_id ?? "");
const editionBadge = computed(() => {
  if (clientMode.value) {
    const client = clients.value.find(({ id }) => id === selectedClientId.value);
    if (client?.name.trim()) return client.name;
  }
  return current.value?.loader ? "LeviLamina" : "Bedrock";
});

/**
 * 「重新注入」按钮的可见性。
 *
 * 不只是 running：自动注入发生在 spawn 后 5s，而 game.launched 要等游戏窗口
 * 真正上屏，可能比 5s 更晚。启动命令一返回（进程已创建）就允许重新注入，
 * 用户才不会在自动注入失败的那段时间里看不到任何补救入口。
 */
const clientReinjectVisible = computed(
  () => clientMode.value && (running.value || (launching.value && launchSpawned.value)),
);

/** 客户端下拉框选项（客户端没有封面，统一用 PlugZap 占位图标）。 */
const clientOptions = computed(() =>
  clients.value
    .filter((client) => client.available)
    .map((client) => ({ value: client.id, label: client.name, icon: /latite/i.test(client.name) ? "/latite.png" : null })),
);

async function loadClients() {
  if (!isWindows.value) {
    clients.value = [];
    return;
  }
  try {
    clients.value = await homeClientsList();
  } catch {
    // 客户端库读不出来时保持空态：宁可只显示实例，也不要给一个假客户端。
  }
}

/** 把客户端选择写进当前实例元数据（客户端是实例属性）。 */
async function chooseClient(id: string) {
  const version = current.value;
  if (!version || !id || id === selectedClientId.value) return;
  try {
    const updated = await homeVersionSaveMeta(version.name, { client_id: id });
    const index = versions.value.findIndex((item) => item.name === updated.name);
    if (index >= 0) versions.value[index] = updated;
  } catch (e) {
    showToast(String(e), "error");
  }
}

/** 重新注入当前选中实例的客户端（只在客户端模式 + 游戏运行中可用）。 */
async function reinjectClient() {
  const version = current.value;
  if (!version || clientInjecting.value) return;
  clientInjecting.value = true;
  try {
    await homeClientReinject(version.name);
    showToast(t("module.home.client.reinject_started"), "success");
    // 结果正常经事件回来；事件丢了也不能让按钮永远转圈。
    if (clientInjectingTimer !== undefined) window.clearTimeout(clientInjectingTimer);
    clientInjectingTimer = window.setTimeout(() => {
      clientInjecting.value = false;
    }, 70_000);
  } catch (e) {
    clientInjecting.value = false;
    showToast(String(e), "error");
  }
}

/** 会话状态只对当前选中版本生效，避免 A 实例的状态染到 B 的按钮上。 */
const session = computed<GameSessionState>(() =>
  gameSessionName.value === selectedName.value ? gameSessionState.value : "idle",
);

watch(session, (value) => {
  if (value === "idle") {
    clientInjecting.value = false;
    launchSpawned.value = false;
  }
});

/** 启动确认中：按钮内嵌环形进度，不可再次点击。 */
const launching = computed(() => session.value === "launching");
/** 已在运行：按钮转为「退出」。 */
const running = computed(() => !isAndroid.value && session.value === "running");
/** 结束游戏请求进行中（终止进程到进程真正消失之间的短暂窗口）。 */
const stopping = ref(false);

const primaryLabel = computed(() => {
  if (launching.value) return t("module.home.launching");
  if (running.value) return t("module.home.stop");
  return t("module.home.play");
});

let initialDashboard: Promise<{ entries: DashboardEntry[] } | { error: unknown }> | undefined;
function takeInitialDashboard() {
  const snapshot = initialDashboard;
  initialDashboard = undefined;
  return snapshot;
}

onMounted(async () => {
  const initialVersions = refresh();
  if (mode.value === "default") {
    initialDashboard = homeDashboardEntries().then(entries => ({ entries }), error => ({ error }));
  }
  welcomeTimer = window.setInterval(() => {
    nowTick.value = Date.now();
  }, WELCOME_TICK_MS);
  await initialVersions;
  await loadClients();
  void syncSessionState(selectedName.value);
  // 版本安装 / 删除事件直达刷新，无需重启。
  unlisten = [
    await onVersionInstalled(() => void refresh()),
    await onVersionRemoved(() => void refresh()),
    await onVersionsChanged(() => void refresh()),
    await onSettingsChanged(changed => {
      if (isWindows.value && ("game.compat_levi_directory" in changed || "game.compat_bb_directory" in changed)) void refresh();
    }),
    await onClientsChanged(() => void loadClients()),
    await onClientInjectResult((result) => {
      if (result.instance !== selectedName.value) return;
      if (clientInjectingTimer !== undefined) {
        window.clearTimeout(clientInjectingTimer);
        clientInjectingTimer = undefined;
      }
      clientInjecting.value = false;
      if (result.success) {
        showToast(t("module.home.client.inject_success", { name: result.client_name }), "success");
      } else {
        showToast(
          t("module.home.client.inject_failed", { message: result.error ?? "" }),
          "error",
        );
      }
    }),
  ];
});

const scrollingDefault = ref(false);
let scrollIdle: number | undefined;
function onHomeScroll() {
  if (mode.value !== "default") return;
  scrollingDefault.value = true;
  window.clearTimeout(scrollIdle);
  scrollIdle = window.setTimeout(() => { scrollingDefault.value = false; }, 650);
}

let unlisten: Array<() => void> = [];

onUnmounted(() => {
  window.clearTimeout(scrollIdle);
  unlisten.forEach((u) => u());
  unlisten = [];
  if (welcomeTimer !== undefined) {
    window.clearInterval(welcomeTimer);
    welcomeTimer = undefined;
  }
  if (clientInjectingTimer !== undefined) {
    window.clearTimeout(clientInjectingTimer);
    clientInjectingTimer = undefined;
  }
});

async function refresh() {
  try {
    versions.value = await homeVersionsList();
    if (!versions.value.some((v) => v.name === selectedName.value)) {
      // 首选开始页上次的选择（`launch.default_version`）；设置被清空时退回首个版本。
      const stored = settings.get<string>("launch.default_version", "").trim();
      selectedName.value =
        versions.value.find((v) => v.name === stored)?.name ??
        versions.value[0]?.name ??
        "";
    }
  } catch (e) {
    showToast(String(e), "error");
  } finally {
    loading.value = false;
  }
}

// 开始页的版本选择即「当前实例」，必须落盘：
// 内容下载的落点取的就是这个值（后端 `launch.default_version`）。不落盘的话
// 详情页会解析不到目标版本，把内容丢进系统下载目录，而用户明明在开始页选好了。
watch(selectedName, (name) => {
  if (!name) return;
  if (settings.get<string>("launch.default_version", "") === name) return;
  void settings.set("launch.default_version", name);
  // 切换实例后对齐一次真实进程状态（启动器重启后游戏可能仍在运行）。
  void syncSessionState(name);
});

async function onPrimaryClick() {
  if (!current.value || launching.value || stopping.value) return;
  if (running.value) {
    await stop();
  } else {
    await launch();
  }
}

async function launch() {
  const version = current.value;
  if (!version) return;
  if (version.compatibility && !version.compatibility.capabilities.launch) { showToast(compatibilityReason(version.compatibility.disabled_reason, compatText) || compatText('blocked'), 'error'); return; }
  // 先进入「启动中」再发命令：按钮形态由内核事件收尾，中途失败会在
  // 下面的 catch 里复位，不留「点不动」的按钮。
  beginLaunch(version.name);
  try {
    if(!version.source && !await ensureGamePrerequisites(version.name)){endSession();return;}
    await homeLaunch(version.name);
    if (isAndroid.value) endSession();
    else launchSpawned.value = true;
  } catch (e) {
    // 命令本身就失败 ⇒ 后端没有起监控任务，不会再有事件来收尾，必须手动复位。
    endSession();
    showToast(t("module.home.toast.launch_failed", { message: String(e) }), "error");
  }
}

async function stop() {
  const version = current.value;
  if (version) await stopNamed(version.name);
}

/** 默认模式：从磁贴直接启动 / 结束指定实例。 */
async function launchNamed(name: string) {
  if (!name || launching.value || stopping.value) return;
  const version = versions.value.find(v => v.name === name);
  if (version?.compatibility && !version.compatibility.capabilities.launch) { showToast(compatibilityReason(version.compatibility.disabled_reason, compatText) || compatText('blocked'), 'error'); return; }
  if (selectedName.value !== name) selectedName.value = name;
  beginLaunch(name);
  try {
    if(!version?.source && !await ensureGamePrerequisites(name)){endSession();return;}
    await homeLaunch(name);
    if (isAndroid.value) endSession();
    else launchSpawned.value = true;
  } catch (e) {
    endSession();
    showToast(t("module.home.toast.launch_failed", { message: String(e) }), "error");
  }
}

async function stopNamed(name: string) {
  if (!name || stopping.value || isAndroid.value) return;
  stopping.value = true;
  try {
    const stopped = await homeGameKill(name);
    if (stopped > 0) showToast(t("module.home.toast.stopped"), "success");
  } catch (e) {
    showToast(t("module.home.toast.stop_failed", { message: String(e) }), "error");
  } finally {
    // 返回 0 表示目标已经退出；旧会话可能没有收到退出事件。
    try { await Promise.all([
      name === selectedName.value ? syncSessionState(name) : Promise.resolve(),
      refreshRunningInstances(),
    ]); }
    finally { stopping.value = false; }
  }
}

/** 默认模式：按磁贴 / 启动条指定的实例进入设置页。 */
function openVersionSettingsFor(name: string) {
  if (!name) return;
  void router.push({ path: "/version-settings", query: { name } });
}

function openVersionSettings() {
  if (!current.value) return;
  void router.push({
    path: "/version-settings",
    query: { name: current.value.name },
  });
}

function goDownload() {
  void router.push("/game-download");
}
</script>

<template>
  <CoPage :scroll="false" :width="isDesktop ? 'full' : 'default'">
    <Teleport to="body">
      <AndroidStorageNotice v-if="!loading && androidStorageStatus?.mode === 'legacy'" placement="home" />
    </Teleport>
    <div class="home-page" :class="{ 'home-page--desktop': isDesktop }">
      <div
        ref="simpleViewport"
        :class="['home-simple', {
          'home-simple--default': mode === 'default',
          'home-simple--scrolling': scrollingDefault,
          'home-simple--android-compact': androidSimple,
        }]"
        :style="androidSimple ? {
          '--home-screen-dx': `${screenCenterOffset.x}px`,
          '--home-screen-dy': `${screenCenterOffset.y}px`,
        } : undefined"
        @scroll.passive="onHomeScroll"
      >
        <!-- 默认模式：启动区 / 列表区 / 小组件区 -->
        <DefaultHome
          v-if="mode === 'default' && !loading"
          class="home-default home-page__content"
          :class="{ 'home-page__content--expanded': expandedWindow }"
          :versions="versions"
          :take-initial-dashboard="takeInitialDashboard"
          :selected-name="selectedName"
          :session="session"
          :launching="launching"
          :running="running"
          :stopping="stopping"
          :welcome="welcome"
          :edition-badge="editionBadge"
          :client-mode="clientMode"
          :clients="clients"
          :selected-client-id="selectedClientId"
          :reinjecting="clientInjecting"
          :reinject-visible="clientReinjectVisible"
          @select="selectedName = $event"
          @select-client="chooseClient"
          @launch="launchNamed"
          @stop="stopNamed"
          @reinject="reinjectClient"
          @detail="openVersionSettingsFor"
        />

        <div v-else class="home-simple__center" :class="{ 'home-simple__center--expanded': mode === 'simple' && expandedWindow }">
          <template v-if="loading">
            <CoSkeleton variant="home" :rows="3" :label="t('common.loading')" />
            <!-- 版本清单扫描期间展示内核随机提示，避免空白等待 -->
            <TipsRotator compact />
          </template>

          <template v-else-if="!current">
            <HomeHeading class="home-simple__welcome" :badge="editionBadge" :subtitle="welcome" />
            <p class="home-simple__empty">{{ t("module.home.empty") }}</p>
            <p class="home-simple__hint">{{ t("module.home.install_hint") }}</p>
            <CoButton variant="primary" size="md" @click="goDownload">
              <Download :size="16" />
              <span>{{ t("module.home.go_download") }}</span>
            </CoButton>
          </template>

          <div v-else class="home-simple__stage">
            <HomeHeading class="home-simple__welcome" :badge="editionBadge" :subtitle="welcome" />

            <!--
              胶囊面板：桌面以面板为中心，安卓以欢迎语和面板组成的整体为中心。
              左 = 实例选择（图标 + 名字，点开是圆角矩形浮层，最多同屏 5 项），
              右 = 详情（只显示图标，标题用 tooltip 补）+ 开始游戏。
            -->
            <div :class="['home-simple__dock', { 'home-simple__dock--client': clientMode }]">
              <!-- 客户端模式：客户端 -> 注入图标 -> 实例。两个下拉框平级，互不绑定。 -->
              <template v-if="clientMode">
                <div class="home-simple__dock-selects">
                  <CoInstanceSelect
                    :model-value="selectedClientId"
                    :options="clientOptions"
                    :icon="PlugZap"
                    class="home-simple__dock-select"
                    :placeholder="t('module.home.client.client_select')"
                    @update:model-value="chooseClient"
                  />
                  <span class="home-simple__inject" :title="t('module.home.client.inject_arrow')">
                    <Syringe :size="15" :stroke-width="1.9" />
                    <ArrowRight :size="13" :stroke-width="2.2" />
                  </span>
                  <CoInstanceSelect
                    v-model="selectedName"
                    :options="versionOptions"
                    @open="refreshRunningInstances"
                    class="home-simple__dock-select"
                  />
                </div>
              </template>
              <CoInstanceSelect
                v-else
                v-model="selectedName"
                :options="versionOptions"
                @open="refreshRunningInstances"
                class="home-simple__dock-select"
              />

              <div class="home-simple__dock-actions">
                <button
                  v-if="clientReinjectVisible"
                  type="button"
                  class="home-simple__reinject"
                  :title="t('module.home.client.retry_inject')"
                  :aria-label="t('module.home.client.retry_inject')"
                  :disabled="clientInjecting"
                  @click="reinjectClient"
                >
                  <RefreshCw :size="16" :class="{ spin: clientInjecting }" />
                  <span>{{ t("module.home.client.retry_inject") }}</span>
                </button>
                <button
                  type="button"
                  class="home-simple__detail"
                  :title="t('module.home.detail')"
                  :aria-label="t('module.home.detail')"
                  @click="openVersionSettings"
                >
                  <Settings2 :size="19" />
                </button>
                <CoButton
                  class="home-simple__play"
                  :variant="running ? 'danger' : 'primary'"
                  size="md"
                  :disabled="launching || stopping"
                  @click="onPrimaryClick"
                >
                  <CoRingProgress v-if="launching" :size="17" :stroke="2" />
                  <Square v-else-if="running" :size="14" />
                  <Play v-else :size="17" />
                  <span>{{ primaryLabel }}</span>
                </CoButton>
              </div>
            </div>

            <!-- 启动确认期间在面板下方给一条提示：这段时间可达数十秒，不能留白 -->
            <TipsRotator v-if="launching" compact class="home-simple__tips" />
          </div>
        </div>
      </div>
      <p v-if="current?.compatibility" class="home-page__compatibility" role="status">{{ compatText('bound') }} · {{ compatibilityReason(current.compatibility.disabled_reason, compatText) || compatText(current.compatibility.capabilities.shared_save ? 'sharedData' : 'sharedUnavailable') }}</p>
      <footer class="home-page__mode"><CoSegmented v-model="mode" :options="modeOptions" /></footer>
    </div>
  </CoPage>
</template>

<style scoped>
.home-page { position: relative; display: flex; flex-direction: column; height: 100%; min-height: 0; }

@media (forced-colors: none) {
  :global(html[data-theme="dark"][data-wallpaper-material="active"] .home-page) {
    --home-wallpaper-text-shadow: 0 1px 2px rgb(0 0 0 / 85%), 0 1px 6px rgb(0 0 0 / 60%);
    --home-wallpaper-element-shadow: drop-shadow(0 1px 2px rgb(0 0 0 / 85%));
    --home-wallpaper-icon-shadow: 0 2px 5px rgb(0 0 0 / 65%);
  }
}

/* Only text drawn directly over the image; leave badges, cards and controls alone. */
.home-page :is(.home-simple__empty, .home-simple__hint, .home-page__compatibility),
.home-page :deep(.home-heading__title > span:first-child),
.home-page :deep(:is(.home-heading__subtitle, .list__title, .worlds__group-title, .tips-rotator__text)) {
  text-shadow: var(--home-wallpaper-text-shadow, none);
}

.home-page__mode {
  position: absolute;
  right: max(var(--copper-space-4), var(--copper-safe-right));
  bottom: max(var(--copper-space-2), var(--copper-safe-bottom));
  z-index: 2;
  display: flex;
  justify-content: flex-end;
}

.home-simple {
  flex: 1;
  min-height: 0;
  /* 竖屏 / 矮窗口下允许整页滚动：欢迎语与操作条不能被裁掉。 */
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  padding-top: var(--copper-space-4);
}

/* 加载 / 空态：整组在剩余高度里居中。 */
.home-simple__center {
  flex: 1 0 auto;
  min-height: 0;
  width: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  /* safe center：内容高于可视区时从顶部开始排，而不是把标题挤出滚动区。 */
  justify-content: safe center;
  gap: var(--copper-space-5);
  padding-bottom: var(--copper-space-6);
}

.home-simple__center--expanded {
  zoom: 1.3;
}

/*
 * 正常态：网格舞台。
 *
 * 上下两行等分（minmax(min-content, 1fr)），胶囊面板落在中间那一行 ——
 * 于是面板本身严格居中，欢迎语挂在它上方。此前用 flex 居中整个
 * 「欢迎语 + 面板」组，面板会被欢迎语顶得偏下，正是要修的问题。
 * 上下行留 min-content 下限，矮窗口时舞台撑高、由外层滚动，不会裁掉内容。
 */
.home-simple__stage {
  flex: 0 1 auto;
  min-height: 0;
  width: 100%;
  display: grid;
  grid-template-rows: minmax(min-content, 1fr) auto minmax(min-content, 1fr);
  justify-items: center;
  align-items: center;
  row-gap: var(--copper-space-5);
  padding-bottom: var(--copper-space-4);
}

.home-simple__stage .home-simple__welcome {
  grid-row: 1;
  align-self: end;
}

.home-simple__stage .home-simple__dock {
  grid-row: 2;
}

.home-simple__welcome {
  max-width: 720px;
  padding: 0 var(--copper-space-4);
  --home-heading-size: clamp(36px, 3.5vw, 46px);
  box-sizing: border-box;
  text-align: center;
}

/* 胶囊面板：整页视觉中心。无描边，靠底色阶差 + 阴影浮起。 */
.home-simple__dock {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  width: min(720px, 100%);
  padding: 8px;
  border-radius: var(--copper-radius-full);
  background: var(--copper-material-panel);
  -webkit-backdrop-filter: var(--copper-material-panel-filter);
  backdrop-filter: var(--copper-material-panel-filter);
  box-shadow: var(--copper-shadow);
}

.home-simple__dock--client {
  width: min(900px, 100%);
}

/* 客户端 -> 注入 -> 实例：两个下拉框共占剩余宽度，注入图标只是方向提示。 */
.home-simple__dock-selects {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
}

.home-simple__dock-select {
  flex: 1;
  min-width: 0;
}

.home-simple__inject {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  gap: 1px;
  padding: 0 2px;
  color: var(--copper-accent-text);
  opacity: 0.85;
}

.home-simple__reinject {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 44px;
  padding: 0 var(--copper-space-3);
  border: none;
  border-radius: var(--copper-radius-full);
  background: var(--copper-material-control);
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  white-space: nowrap;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .home-simple__reinject:hover:not(:disabled) {
    background-color: var(--copper-material-control-hover);
    color: var(--copper-text);
  }
}
.home-simple__reinject:active:not(:disabled) { background-color: var(--copper-material-control-pressed);
  transform: scale(0.96);
}

.home-simple__reinject:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}

@media (max-width: 760px) {
  .home-simple__dock--client {
    flex-wrap: wrap;
    border-radius: var(--copper-radius-lg);
  }

  .home-simple__dock-selects {
    width: 100%;
  }

  .home-simple__dock-actions {
    width: 100%;
    justify-content: flex-end;
  }
}

.home-simple__tips {
  grid-row: 3;
  align-self: start;
}

.home-simple__dock-actions {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
}

/* 详情：只显示图标，文字靠 tooltip / aria-label 补。 */
.home-simple__detail {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 56px;
  height: 56px;
  border: none;
  border-radius: var(--copper-radius-full);
  background: var(--copper-material-control);
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .home-simple__detail:hover {
    background-color: var(--copper-material-control-hover);
    color: var(--copper-text);
  }
}
.home-simple__detail:active { background-color: var(--copper-material-control-pressed);
  transform: scale(0.96);
}

.home-simple__play {
  height: 56px;
  padding: 0 var(--copper-space-6);
  border-radius: var(--copper-radius-full);
  font-size: 15px;
  font-weight: 600;
}

/* Shift the center by padding the opposite edge, without overlapping the shell. */
.home-simple--android-compact {
  padding-top: calc(var(--copper-space-4) + max(0px, 2 * var(--home-screen-dy, 0px)));
  padding-bottom: calc(var(--copper-space-4) + max(0px, -2 * var(--home-screen-dy, 0px)));
  padding-left: max(0px, 2 * var(--home-screen-dx, 0px));
  padding-right: max(0px, -2 * var(--home-screen-dx, 0px));
}

.home-simple--android-compact .home-simple__center {
  padding-bottom: 0;
}

.home-simple--android-compact .home-simple__stage {
  flex: none;
  grid-template-rows: auto auto;
  row-gap: var(--copper-space-4);
  padding-bottom: 0;
}

.home-simple--android-compact .home-simple__dock {
  width: min(580px, calc(100% - 2 * var(--copper-space-4)));
}

.home-simple--android-compact .home-simple__dock-actions {
  width: auto;
}

@media (max-width: 480px) {
  .home-simple--android-compact .home-simple__play {
    padding-inline: var(--copper-space-3);
  }

  .home-simple--android-compact .home-simple__detail {
    width: 44px;
  }
}

.home-simple__empty {
  color: var(--copper-text-secondary);
  text-align: center;
}

.home-simple__hint {
  color: var(--copper-text-disabled);
  font-size: var(--copper-font-size-sm);
  text-align: center;
}

.home-simple--default {
  align-items: stretch;
  justify-content: flex-start;
  overflow-y: auto;
  padding: var(--copper-space-4) 8px calc(var(--copper-space-6) + 56px + var(--copper-safe-bottom));
  overflow-y: scroll;
  scrollbar-gutter: stable;
  --home-scroll-thumb: transparent;
  transition: --home-scroll-thumb 220ms ease;
}
@property --home-scroll-thumb {
  syntax: "<color>";
  inherits: true;
  initial-value: transparent;
}
.home-simple--default.home-simple--scrolling {
  --home-scroll-thumb: color-mix(in srgb, var(--copper-text) 20%, transparent);
}
.home-simple--default::-webkit-scrollbar { width: 8px; }
.home-simple--default::-webkit-scrollbar-track { background: transparent; }
.home-simple--default::-webkit-scrollbar-thumb {
  background: var(--home-scroll-thumb);
  background-clip: padding-box;
  border: 1px solid transparent;
  border-radius: 8px;
}
@media (prefers-reduced-motion: reduce) {
  .home-simple--default { transition: none; }
}

.home-page__content {
  flex: 0 1 auto;
  width: min(100%, 1440px);
  margin: 0 auto;
}

.home-page__content--expanded {
  /* Limit the canvas, not the window, to the width available on a 16:9 screen. */
  width: min(100%, max(0px, calc(100dvh * 16 / 9 - 192px)));
}

.home-simple__placeholder {
  flex: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--copper-text-secondary);
}

@media (min-width: 1100px) {
  .home-page--desktop {
    container: home-desktop / inline-size;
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
