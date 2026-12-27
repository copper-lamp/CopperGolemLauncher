<script setup lang="ts">
// 游戏下载清单页：顶部「搜索 + 最新版本」卡片，下方正式版 / 测试版两个大卡片。
//
// 版式由需求钉死：
// - 顶部一张卡片：搜索框顶满左右 → 其下一行左对齐的「最新版本」文本 → 正式版、
//   测试版两张版本卡片上下排列；
// - 下方两张「全部版本」大卡片（正式版默认展开、测试版默认折叠），卡内**不再分小
//   卡片**，直接把该类型的全部版本从新到旧平铺；
// - 点任意版本卡片进入二级页面（安装在那里发起）。

import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  ChevronDown,
  CircleCheck,
  Layers,
  LoaderCircle,
  Search,
  SlidersHorizontal,
  Upload,
  X,
  ArrowUp,
} from "@lucide/vue";
import { kernelInfo } from "../../api/theme";
import { openUrl as openExternal } from "@tauri-apps/plugin-opener";
import { useI18n } from "../../i18n";
import { usePlatform } from "../../composables/usePlatform";
import TipsRotator from "../../components/TipsRotator.vue";
import CoSkeleton from "../../components/ui/CoSkeleton.vue";
import CoButton from "../../components/ui/CoButton.vue";
import CoBadge from "../../components/ui/CoBadge.vue";
import CoTextField from "../../components/ui/CoTextField.vue";
import {
  apkImportBusy,
  apkImportTask,
  cancelApkImport,
  registerApkImportRefresher,
  startApkImport,
  submitInstanceName,
} from "./apkImportStore";
import { initGameDownload, useGameDownload } from "./useGameDownload";
import type { GameVersionView } from "./api";
import VersionCard from "./VersionCard.vue";
import ApkImportCard from "./ApkImportCard.vue";
import { playCancelDownload } from "./playApi";
import {
  catalogView,
  initPlayEvents,
  loadPlayCatalog,
  parsePlayVersionId,
  playCatalogErrorText,
  refreshPlayLocalState,
  usePlayCatalog,
} from "./playCatalog";

const { t } = useI18n();
const gd = useGameDownload();
const sourceLabel = computed(() => gd.sourceLabel.value);
const sourceFallback = computed(() => gd.sourceFallbackError.value);
watch(gd.extensionRevision, () => { if (!isAndroid.value) void gd.loadManifest(false); });
const { platform, isAndroid, isWindows } = usePlatform();
const play = usePlayCatalog();
const diagnosticVersion = ref("unknown");
const diagnosticCopied = ref(false);

void kernelInfo().then((info) => { diagnosticVersion.value = info.version; }).catch(() => {});
const storeDeviceGroupFull = computed(() => gd.storeDeviceGroupFull.value);
const deviceManagementUrl = "https://account.microsoft.com/devices/content";
const deviceLinkFailed = ref(false);
const xuidSuffix = computed(() => {
  const value = storeDeviceGroupFull.value?.xuid_suffix ?? null;
  return value && /^\d{4}$/.test(value) ? value : null;
});

function dismissDeviceGroupFull() { gd.dismissStoreDeviceGroupFull(); }
async function openDeviceManagement() {
  try { await openExternal(deviceManagementUrl); deviceLinkFailed.value = false; }
  catch { deviceLinkFailed.value = true; }
}
async function retryStoreInstall(instance: string) {
  if (await gd.retry(instance)) dismissDeviceGroupFull();
}
async function copyStoreDiagnostic() {
  const details = [
    `version=${diagnosticVersion.value}`,
    `time=${new Date().toISOString()}`,
    "error_code=501",
    `xuid_suffix=${xuidSuffix.value ?? "unavailable"}`,
    `repro=game download install; package ${storeDeviceGroupFull.value?.id ?? "unknown"}`,
  ].join("\n");
  try {
    await navigator.clipboard.writeText(details);
    diagnosticCopied.value = true;
    window.setTimeout(() => { diagnosticCopied.value = false; }, 2000);
  } catch {
    diagnosticCopied.value = false;
  }
}

const MB_KEY = "module.game-download";

const localLoading = ref(false);

/** Android 用公共构建目录；桌面继续用内核的 GDK/UWP 清单。 */
const playVersions = computed<GameVersionView[]>(() =>
  play.catalog.value.map((row) => catalogView({ ...row })),
);
const displayReleases = computed<GameVersionView[]>(() =>
  isAndroid.value
    ? playVersions.value.filter((version) => version.kind === "release")
    : (gd.manifest.value?.releases ?? []).map((version) => ({ ...version })),
);
const displayPreviews = computed<GameVersionView[]>(() =>
  isAndroid.value
    ? playVersions.value.filter((version) => version.kind === "preview")
    : (gd.manifest.value?.previews ?? []).map((version) => ({ ...version })),
);
const releaseTotal = computed(() => displayReleases.value.length);
const previewTotal = computed(() => displayPreviews.value.length);
const pageLoading = computed(() => (isAndroid.value ? play.loading.value : gd.loading.value));
const hasVersions = computed(() =>
  isAndroid.value ? play.catalog.value.length > 0 : Boolean(gd.manifest.value),
);
/** 清单错误由各自事实源持有（只读）。 */
const loadError = computed(() =>
  isAndroid.value
    ? (play.error.value ? playCatalogErrorText() : null)
    : gd.manifestError.value,
);
let refreshTimer: ReturnType<typeof setInterval> | undefined;
/** 搜索关键字：只过滤两个「全部版本」列表，不改动顶部最新区块。 */
const keyword = ref("");
/** 正式版大卡片是否展开（默认展开）。 */
const releaseOpen = ref(true);
/** 测试版大卡片是否展开（默认折叠；搜索命中时自动展开，否则结果会被藏起来）。 */
const previewOpen = ref(false);
/** 导入任务在跑时两个入口按钮换成「正在导入」，进度卡片只在下载页展示。 */
/**
 * 是否提供「导入 APK」入口：仅安卓。
 *
 * 桌面端从外部导入安装包尚未实现（要处理 `.apk` / `.apks` / 权限 / 签名等一整套
 * 校验），与其摆一个点了没用的按钮，不如先不显示。
 */
const canImport = computed(() => platform.value === "android-arm64");

const searching = computed(() => keyword.value.trim().length > 0);
const showBackToTop = ref(false);
function onPageScroll(event: Event) { showBackToTop.value = (event.currentTarget as HTMLElement).scrollTop > 280; }
function backToTop() { document.querySelector<HTMLElement>(".gd-page")?.scrollTo({ top: 0, behavior: "smooth" }); }

/** 加载器筛选档位：全部 / 仅带加载器 / 仅无加载器。 */
type LoaderFilter = "all" | "with" | "without";

const loaderFilter = ref<LoaderFilter>("all");
const filterOpen = ref(false);
const filterRoot = ref<HTMLElement | null>(null);

/** 筛选档位选项：文案走 i18n，顺序即展示顺序。 */
const loaderFilterChoices = computed<{ value: LoaderFilter; label: string }[]>(() => [
  { value: "all", label: t(`${MB_KEY}.filter.all`) },
  { value: "with", label: t(`${MB_KEY}.filter.with_loader`) },
  { value: "without", label: t(`${MB_KEY}.filter.without_loader`) },
]);

const filtering = computed(() => loaderFilter.value !== "all");
const loaderFilterLabel = computed(
  () => loaderFilterChoices.value.find((o) => o.value === loaderFilter.value)?.label ?? "",
);

function chooseLoaderFilter(value: LoaderFilter) {
  loaderFilter.value = value;
  filterOpen.value = false;
}

/** 点击筛选按钮之外收起：面板是绝对定位浮层，不收起会一直挡住下面的版本卡片。 */
function onDocumentPointerDown(event: MouseEvent) {
  if (!filterOpen.value) return;
  if (filterRoot.value && !filterRoot.value.contains(event.target as Node)) filterOpen.value = false;
}

function onDocumentKeydown(event: KeyboardEvent) {
  if (event.key === "Escape") filterOpen.value = false;
}

onMounted(() => {
  document.addEventListener("mousedown", onDocumentPointerDown);
  document.addEventListener("keydown", onDocumentKeydown);
});

onBeforeUnmount(() => {
  if (refreshTimer) clearInterval(refreshTimer);
  registerApkImportRefresher(null);
  document.removeEventListener("mousedown", onDocumentPointerDown);
  document.removeEventListener("keydown", onDocumentKeydown);
});

/**
 * 按关键字 + 加载器档位过滤（版本号子串大小写不敏感，加载器看 `has_loader`）。
 * 只读入参：清单是只读状态。
 */
function filter(list: readonly GameVersionView[]): GameVersionView[] {
  const needle = keyword.value.trim().toLowerCase();
  const wantLoader = loaderFilter.value;
  return list.filter((v) => {
    if (needle && !v.game_version.toLowerCase().includes(needle)) return false;
    if (wantLoader === "with" && !v.has_loader) return false;
    if (wantLoader === "without" && v.has_loader) return false;
    return true;
  });
}

const releases = computed(() => filter(displayReleases.value));
const previews = computed(() => filter(displayPreviews.value));
const matchCount = computed(() => releases.value.length + previews.value.length);

/**
 * 「最新版本」区块的两个卡片。
 *
 * 默认取内核给的 `latest_release` / `latest_preview`（各自最新）；一旦加载器筛选
 * 生效，就改从**筛选后的列表**里取首个——否则会出现「下面的正式版列表全是带加载器
 * 的，顶部却挂着一个不支持加载器的最新正式版」，用户点进去才发现没有加载器可选，
 * 筛选条件形同虚设。搜索关键字同理（否则搜到的版本和顶部推荐对不上）。
 */
const latestRelease = computed<GameVersionView | null>(
  () => releases.value[0] ?? (isAndroid.value ? null : gd.manifest.value?.latest_release ?? null),
);
const latestPreview = computed<GameVersionView | null>(
  () => previews.value[0] ?? (isAndroid.value ? null : gd.manifest.value?.latest_preview ?? null),
);

/** 是否处于「收窄列表」状态：有关键字或加载器筛选。用于空态文案与自动展开。 */
const narrowed = computed(() => searching.value || filtering.value);

/** 测试版是否展开：用户手动展开，或正在收窄且确有命中。 */
const previewExpanded = computed(
  () => previewOpen.value || (narrowed.value && previews.value.length > 0),
);

async function refresh() {
  if (localLoading.value || pageLoading.value) return;
  localLoading.value = true;
  try {
    if (isAndroid.value) await loadPlayCatalog();
    else await gd.loadManifest(false);
  } finally {
    localLoading.value = false;
  }
}

onMounted(() => {
  // Register synchronously so unmount always clears the mounted-page timer.
  refreshTimer = setInterval(() => {
    if (isAndroid.value) return;
    if (!gd.loading.value && gd.manifestNeedsValidation()) void refresh();
  }, 60 * 1000);
  // 导入完成后刷新：桌面重拉清单，安卓刷新本地下载/安装状态。
  registerApkImportRefresher(async () => {
    if (isAndroid.value) await refreshPlayLocalState();
    else await gd.loadManifest(false);
  });
  void initGameDownload();
  if (isAndroid.value) {
    void initPlayEvents();
    void refresh();
  } else if (!gd.manifest.value || gd.manifestNeedsValidation()) {
    void refresh();
  }
});

/** Play 下载任务的顶部进度（与 APK 导入共用搜索框下方的位置）。 */
const playTask = play.task;
const playTaskActive = play.taskActive;

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

/**
 * Android 版本卡片的副标题：已下载时只显示安装包大小。
 *
 * Play 的 `versionCode`（如 972607026）只是商店内部编号，版本名已经在上方展示，
 * 再挂一行长数字既没有信息量，也会把卡片撑成两行、挤压排版，因此不展示。
 */
function playSubtitle(version: GameVersionView): string | undefined {
  if (!isAndroid.value) return undefined;
  const code = parsePlayVersionId(version.id);
  if (code === null) return undefined;
  const local = play.downloaded.value.find((item) => item.versionCode === code);
  if (!local || local.size <= 0) return undefined;
  return t(`${MB_KEY}.play.download_size`, { size: formatBytes(local.size) });
}
const playTaskPercent = computed(() => {
  const value = playTask.value;
  if (!value || value.bytesTotal <= 0) return 0;
  return Math.min(100, Math.round((value.bytesDone * 100) / value.bytesTotal));
});
const playTaskLabel = computed(() => {
  const value = playTask.value;
  if (!value) return "";
  if (value.state === "resolving") return t(`${MB_KEY}.play.resolving`);
  if (value.state === "verifying") return t(`${MB_KEY}.play.verifying`);
  return `${playTaskPercent.value}%`;
});

async function cancelPlayTask() {
  if (playTask.value) await playCancelDownload(playTask.value.versionCode);
}

// 命名弹窗：用户要求改回模态确认（不再内联在卡片里）。
//
// 只在真正需要用户决策时打开：`pendingName` 由 store 置位（选择器复制完成 → true，
// 失败重试沿用旧名 → false）。取消弹窗 = 终止这次导入：store 在命名阶段会丢弃整个
// 导入事务目录，不会留下半份安装包。
const nameDialogOpen = computed(
  () => apkImportTask.value?.phase === "naming" && apkImportTask.value.pendingName,
);
const nameInput = ref("");
const nameSubmitting = ref(false);

watch(
  () => apkImportTask.value?.pendingName,
  (pending) => {
    if (!pending) return;
    nameInput.value = apkImportTask.value?.instanceName ?? "";
    nameSubmitting.value = false;
  },
  { immediate: true },
);

async function confirmInstanceName() {
  if (nameSubmitting.value || !nameInput.value.trim()) return;
  nameSubmitting.value = true;
  try {
    await submitInstanceName(nameInput.value);
  } finally {
    nameSubmitting.value = false;
  }
}

/** 弹窗取消：终止安装实例（丢弃已写入的事务目录，卡片一并收起）。 */
function cancelInstanceName() {
  cancelApkImport();
}

</script>

<template>
  <div class="gd-page" @scroll="onPageScroll">
    <div v-if="storeDeviceGroupFull" class="gd-page__store-dialog" role="dialog" aria-modal="true" aria-labelledby="store-device-full-title">
      <section class="gd-page__store-panel">
        <button class="gd-page__store-close" type="button" :aria-label="t(`${MB_KEY}.storeFull.close`)" @click="dismissDeviceGroupFull"><X :size="18" /></button>
        <h2 id="store-device-full-title">{{ t(`${MB_KEY}.storeFull.title`) }}</h2>
        <p>{{ t(`${MB_KEY}.storeFull.explanation`) }}</p>
        <p class="gd-page__store-account">{{ storeDeviceGroupFull.gamertag || t(`${MB_KEY}.storeFull.unknownAccount`) }}<span v-if="xuidSuffix"> · {{ t(`${MB_KEY}.storeFull.xuidSuffix`, { suffix: xuidSuffix }) }}</span></p>
        <ol>
          <li>{{ t(`${MB_KEY}.storeFull.step1`) }}</li>
          <li>{{ t(`${MB_KEY}.storeFull.step2`) }}</li>
          <li>{{ t(`${MB_KEY}.storeFull.step3`) }}</li>
        </ol>
        <p class="gd-page__store-note">{{ t(`${MB_KEY}.storeFull.note`) }}</p>
        <p v-if="deviceLinkFailed" role="alert">{{ t("account.windows.open_failed") }} {{ deviceManagementUrl }}</p>
        <div class="gd-page__store-actions">
          <button class="gd-page__retry" type="button" @click="openDeviceManagement">{{ t(`${MB_KEY}.storeFull.openDevices`) }}</button>
          <button v-for="instance in storeDeviceGroupFull.instances" :key="instance" class="gd-page__retry" type="button" @click="retryStoreInstall(instance)">{{ t(`${MB_KEY}.storeFull.retry`, { instance }) }}</button>
          <button class="gd-page__retry" type="button" @click="copyStoreDiagnostic">{{ diagnosticCopied ? t(`${MB_KEY}.storeFull.copied`) : t(`${MB_KEY}.storeFull.copyDiagnostic`) }}</button>
        </div>
      </section>
    </div>
    <!-- 实例命名：模态确认。取消即终止导入，不留下半份事务目录。 -->
    <div v-if="nameDialogOpen" class="gd-page__name-dialog" role="dialog" aria-modal="true" aria-labelledby="apk-import-title">
      <div class="gd-page__name-card">
        <h2 id="apk-import-title">{{ t(`${MB_KEY}.dialog.title`) }}</h2>
        <p>
          {{ apkImportTask?.fileName }}
          <span v-if="apkImportTask?.versionName"> · {{ apkImportTask.versionName }}</span>
        </p>
        <CoTextField
          v-model="nameInput"
          :placeholder="t(`${MB_KEY}.dialog.name_placeholder`)"
          :disabled="nameSubmitting"
          @enter="confirmInstanceName"
        />
        <p v-if="apkImportTask?.error" class="gd-page__import-error" role="alert">{{ apkImportTask.error }}</p>
        <footer>
          <CoButton variant="ghost" :disabled="nameSubmitting" @click="cancelInstanceName">
            {{ t(`${MB_KEY}.actions.cancel`) }}
          </CoButton>
          <CoButton
            variant="primary"
            :disabled="nameSubmitting || !nameInput.trim()"
            @click="confirmInstanceName"
          >
            {{ t(`${MB_KEY}.${isWindows ? "actions.install" : "dialog.confirm"}`) }}
          </CoButton>
        </footer>
      </div>
    </div>
    <p v-if="loadError" class="gd-page__import-error" role="alert">
      {{ loadError }}
      <button v-if="gd.manifest.value" class="gd-page__retry" :disabled="localLoading || gd.loading.value" @click="refresh">{{ t(`${MB_KEY}.actions.retry`) }}</button>
    </p>

    <!-- 骨架 -->
    <div v-if="pageLoading && !hasVersions" class="gd-page__scope">
      <CoSkeleton variant="game-download" :rows="4" :label="t(`${MB_KEY}.loading_versions`)" />
      <!-- 清单拉取期间展示内核随机提示，骨架之外再给一点可读内容 -->
      <TipsRotator compact />
    </div>

    <!-- 错误态（仅首载失败时） -->
    <div v-else-if="loadError && !hasVersions" class="gd-page__state">
      <p class="gd-page__state-text">{{ t(`${MB_KEY}.error.no_manifest`) }}</p>
      <button class="gd-page__retry" @click="refresh">
        <LoaderCircle :size="14" v-if="localLoading" class="spin" />
        {{ t(`${MB_KEY}.actions.retry`) }}
      </button>
    </div>

    <!-- 空态 -->
    <div v-else-if="!hasVersions" class="gd-page__state">
      <p class="gd-page__state-text">{{ t(`${MB_KEY}.empty`) }}</p>
    </div>

    <!-- 内容 -->
    <div v-else class="gd-page__scope">
      <!-- 顶部卡片：搜索框 + 最新版本（正式版 / 测试版上下排列） -->
      <section class="gd-top">
        <div class="gd-search-row">
          <div class="gd-search">
            <Search :size="15" class="gd-search__icon" />
            <input
              v-model="keyword"
              class="gd-search__input"
              type="search"
              :placeholder="t(`${MB_KEY}.search_placeholder`)"
            />
            <button
              v-if="searching"
              class="gd-search__clear"
              :title="t(`${MB_KEY}.actions.clear_search`)"
              @click="keyword = ''"
            >
              <X :size="14" />
            </button>
          </div>

          <CoBadge v-if="!isAndroid && sourceLabel" tone="accent" size="sm" :label="sourceLabel" />

          <button
            v-if="canImport"
            class="gd-import-button"
            type="button"
            :disabled="apkImportBusy"
            @click="startApkImport()"
          >
            <LoaderCircle v-if="apkImportBusy" :size="15" class="spin" />
            <Upload v-else :size="15" />
            <span>{{ apkImportBusy ? t(`${MB_KEY}.import.card_busy`) : t(`${MB_KEY}.actions.import`) }}</span>
          </button>

          <!-- 加载器筛选：与搜索框同一行的次级控件，展开在按钮自身下方 -->
          <div ref="filterRoot" class="gd-filter" :class="{ 'gd-filter--open': filterOpen }">
            <button
              class="gd-filter__trigger"
              :class="{ 'gd-filter__trigger--on': filtering }"
              :aria-expanded="filterOpen"
              :title="t(`${MB_KEY}.filter.label`)"
              @click="filterOpen = !filterOpen"
            >
              <SlidersHorizontal :size="15" />
              <span class="gd-filter__value">{{ loaderFilterLabel }}</span>
              <ChevronDown :size="14" class="gd-filter__chevron" />
            </button>
            <div class="gd-filter__panel" role="listbox">
              <div class="gd-filter__panel-inner">
                <div class="gd-filter__list">
                  <button
                    v-for="option in loaderFilterChoices"
                    :key="option.value"
                    class="gd-filter__option"
                    role="option"
                    :aria-selected="option.value === loaderFilter"
                    :class="{ 'gd-filter__option--selected': option.value === loaderFilter }"
                    @click="chooseLoaderFilter(option.value)"
                  >
                    <CircleCheck
                      :size="14"
                      class="gd-filter__option-mark"
                      :class="{ 'gd-filter__option-mark--on': option.value === loaderFilter }"
                    />
                    <span>{{ option.label }}</span>
                  </button>
                </div>
              </div>
            </div>
          </div>
        </div>

        <p v-if="!isAndroid && sourceFallback" class="gd-page__import-error" role="status">
          {{ t(`${MB_KEY}.sourceFallback`) }}
        </p>

        <!-- 任务进度：只在有任务时出现，位于搜索框与最新版本之间。 -->
        <ApkImportCard />

        <section v-if="isAndroid && playTaskActive" class="gd-play-task" aria-live="polite">
          <div class="gd-play-task__head">
            <span>{{ t(`${MB_KEY}.play.downloading`) }}</span>
            <span class="gd-play-task__name">{{ playTask?.versionName }}</span>
            <span class="gd-play-task__percent">{{ playTaskLabel }}</span>
            <button class="gd-play-task__cancel" type="button" @click="cancelPlayTask">
              {{ t(`${MB_KEY}.actions.cancel`) }}
            </button>
          </div>
          <div class="gd-play-task__track">
            <div class="gd-play-task__fill" :style="{ width: `${playTaskPercent}%` }" />
          </div>
        </section>

        <p class="gd-top__label">{{ t(`${MB_KEY}.latest_section`) }}</p>

        <div class="gd-top__latest">
          <VersionCard v-if="latestRelease" :version="latestRelease" :subtitle="playSubtitle(latestRelease)" />
          <p v-else class="gd-top__empty">{{ t(`${MB_KEY}.empty`) }}</p>
          <VersionCard v-if="latestPreview" :version="latestPreview" :subtitle="playSubtitle(latestPreview)" />
        </div>
      </section>

      <!-- 全部版本：正式版（默认展开） -->
      <section class="gd-group">
        <button class="gd-group__head" @click="releaseOpen = !releaseOpen">
          <ChevronDown
            :size="15"
            class="gd-group__chevron"
            :class="{ 'gd-group__chevron--open': releaseOpen }"
          />
          <Layers :size="15" />
          <span class="gd-group__title">{{ t(`${MB_KEY}.kind.release`) }}</span>
          <span class="gd-group__count">
            {{ t(`${MB_KEY}.versionsCount`, { n: releaseTotal }) }}
          </span>
        </button>
        <div class="gd-group__body" :class="{ 'gd-group__body--open': releaseOpen }">
          <div class="gd-group__body-inner">
            <div class="gd-group__body-pad">
              <div v-if="releases.length === 0" class="gd-group__none">
                {{ narrowed ? t(`${MB_KEY}.no_match`) : t(`${MB_KEY}.empty`) }}
              </div>
              <div v-else class="gd-list">
                <VersionCard v-for="version in releases" :key="version.id" :version="version" :subtitle="playSubtitle(version)" />
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- 全部版本：测试版（默认折叠，可展开） -->
      <section class="gd-group">
        <button class="gd-group__head" @click="previewOpen = !previewOpen">
          <ChevronDown
            :size="15"
            class="gd-group__chevron"
            :class="{ 'gd-group__chevron--open': previewExpanded }"
          />
          <Layers :size="15" />
          <span class="gd-group__title">{{ t(`${MB_KEY}.kind.preview`) }}</span>
          <span class="gd-group__count">
            {{ t(`${MB_KEY}.versionsCount`, { n: previewTotal }) }}
          </span>
        </button>
        <div class="gd-group__body" :class="{ 'gd-group__body--open': previewExpanded }">
          <div class="gd-group__body-inner">
            <div class="gd-group__body-pad">
              <div v-if="previews.length === 0" class="gd-group__none">
                {{ narrowed ? t(`${MB_KEY}.no_match`) : t(`${MB_KEY}.empty`) }}
              </div>
              <div v-else class="gd-list">
                <VersionCard v-for="version in previews" :key="version.id" :version="version" :subtitle="playSubtitle(version)" />
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- 命中数：给「搜到了但没有可见结果」一个明确交代 -->
      <p v-if="narrowed" class="gd-page__match">
        {{ t(`${MB_KEY}.match_count`, { n: matchCount }) }}
      </p>
    </div>
    <button v-if="showBackToTop" class="gd-page__back-to-top" type="button" :aria-label="t(`${MB_KEY}.back_to_top`)" :title="t(`${MB_KEY}.back_to_top`)" @click="backToTop"><ArrowUp :size="22" /></button>
  </div>
</template>

<style scoped>
.gd-page {
  position: relative;
  height: 100%;
  padding: var(--copper-space-5);
  overflow-y: auto;
  display: flex;
  flex-direction: column;
}

.gd-page__back-to-top {
  position: fixed;
  z-index: 20;
  left: calc(var(--copper-nav-w) + var(--copper-space-4));
  bottom: max(var(--copper-space-4), env(safe-area-inset-bottom));
  display: grid;
  place-items: center;
  width: 52px;
  height: 52px;
  border: 0;
  border-radius: 50%;
  background: var(--copper-accent);
  color: var(--copper-accent-foreground);
  box-shadow: var(--copper-shadow-card);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing), transform var(--copper-duration-fast) var(--copper-easing);
}
.gd-page__back-to-top:hover { background: color-mix(in srgb, var(--copper-accent) 88%, #000); transform: translateY(-2px); }
@media (max-width: 860px) { .gd-page__back-to-top { left: var(--copper-space-4); } }

.gd-import-button {
  display: inline-flex;
  flex-shrink: 0;
  align-items: center;
  gap: 6px;
  height: var(--copper-control-h);
  padding: 0 var(--copper-space-3);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-md);
  font-family: inherit;
  white-space: nowrap;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.gd-import-button:hover:not(:disabled) {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.gd-import-button:disabled {
  opacity: 0.6;
  cursor: default;
}

.gd-play-task {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-top: var(--copper-space-2);
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  box-shadow: var(--copper-shadow-card);
}

.gd-play-task__head {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  font-size: var(--copper-font-size-sm);
}

.gd-play-task__name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--copper-text-secondary);
}

.gd-play-task__percent {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.gd-play-task__cancel {
  border: 0;
  background: transparent;
  color: var(--copper-accent-text);
  font-size: var(--copper-font-size-xs);
  cursor: pointer;
}

.gd-play-task__track {
  height: 6px;
  border-radius: 999px;
  background: var(--copper-surface-1);
  overflow: hidden;
}

.gd-play-task__fill {
  height: 100%;
  border-radius: 999px;
  background: var(--copper-accent);
  transition: width 0.3s ease;
}

.gd-page__import-error {
  margin: 0 0 var(--copper-space-2);
  font-size: var(--copper-font-size-sm);
  color: var(--copper-danger);
}

.gd-page__scope {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-4);
}

.gd-page__state {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-3);
  padding: var(--copper-space-6);
}

.gd-page__state-text {
  color: var(--copper-text-secondary);
}

.gd-page__retry {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: var(--copper-control-h-sm);
  padding: 0 var(--copper-space-3);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface);
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.gd-page__retry:hover {
  background: var(--copper-surface-2);
}

.gd-page__match {
  margin: 0;
  font-size: var(--copper-font-size-xs);
  color: var(--copper-text-disabled);
}

/* ---------------------------------------------------------------- 顶部卡片 */

/*
 * 顶部卡片：**无描边的白底卡片**，质感只靠极轻微的阴影。描边在这里是多余的——卡片
 * 内部本来就有描边控件（搜索框 / 筛选按钮），外壳再加一圈线会变成三层框。
 */
.gd-top {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  padding: var(--copper-space-4);
  border: none;
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-panel);
  -webkit-backdrop-filter: var(--copper-material-panel-filter);
  backdrop-filter: var(--copper-material-panel-filter);
  box-shadow: var(--copper-shadow-card);
}

.gd-top__label {
  margin: 0;
  /* 需求：搜索框下方的**左侧**一行「最新版本」文本。 */
  align-self: flex-start;
  font-size: var(--copper-font-size-sm);
  color: var(--copper-text-secondary);
}

.gd-top__latest {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.gd-top__empty {
  margin: 0;
  padding: var(--copper-space-2) var(--copper-space-4);
  font-size: var(--copper-font-size-sm);
  color: var(--copper-text-secondary);
}

/* 搜索框 + 筛选按钮同一行：搜索框吃掉剩余宽度，筛选按钮按内容自适应。 */
.gd-search-row {
  position: relative;
  display: flex;
  align-items: flex-start;
  gap: var(--copper-space-2);
}

.gd-search {
  position: relative;
  display: flex;
  align-items: center;
  flex: 1;
  min-width: 0;
}

.gd-search__icon {
  position: absolute;
  left: var(--copper-space-3);
  color: var(--copper-text-disabled);
  pointer-events: none;
}

/* 顶满左右：搜索框宽度即容器宽度。 */
.gd-search__input {
  width: 100%;
  height: var(--copper-control-h);
  padding: 0 var(--copper-space-6) 0 calc(var(--copper-space-3) + 22px);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface);
  color: var(--copper-text);
  font-size: var(--copper-font-size-md);
  font-family: inherit;
  transition:
    border-color var(--copper-duration-fast) var(--copper-easing),
    box-shadow var(--copper-duration-fast) var(--copper-easing);
}

.gd-search__input::-webkit-search-cancel-button {
  display: none;
}

.gd-search__input:hover {
  border-color: color-mix(in srgb, var(--copper-accent) 50%, var(--copper-border));
}

.gd-search__input:focus-visible {
  outline: none;
  border-color: var(--copper-accent);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--copper-accent) 22%, transparent);
}

.gd-search__clear {
  position: absolute;
  right: var(--copper-space-2);
  display: flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  border: none;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.gd-search__clear:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

/* ---------------------------------------------------------------- 筛选按钮 */

.gd-filter {
  position: relative;
  flex-shrink: 0;
}

.gd-filter__trigger {
  display: flex;
  align-items: center;
  gap: 6px;
  height: var(--copper-control-h);
  padding: 0 var(--copper-space-3);
  border: 0;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-md);
  font-family: inherit;
  white-space: nowrap;
  cursor: pointer;
  transition:
    border-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing),
    background-color var(--copper-duration-fast) var(--copper-easing);
}

.gd-filter__trigger:hover {
  border-color: color-mix(in srgb, var(--copper-accent) 50%, var(--copper-border));
  color: var(--copper-text);
}

/* 已生效的非默认档位：立刻可读地告诉用户「列表被筛过了」。 */
.gd-filter__trigger--on {
  border-color: var(--copper-accent);
  color: var(--copper-accent-text);
  background: color-mix(in srgb, var(--copper-accent) 8%, var(--copper-surface));
}

.gd-filter__chevron {
  transition: transform var(--copper-duration) var(--copper-easing);
}

.gd-filter--open .gd-filter__chevron {
  transform: rotate(180deg);
}

.gd-filter__panel {
  position: absolute;
  z-index: 40;
  top: calc(100% + var(--copper-space-1));
  right: 0;
  min-width: 100%;
  /* 收起态必须真的收起：这一层若一直占着高度，面板就是「永远折叠不了」的下拉模式。
   * 用 grid0fr → 1fr 过渡，和 CoDropdown 同一套手法。 */
  display: grid;
  grid-template-rows: 0fr;
  transition: grid-template-rows var(--copper-duration) var(--copper-easing);
}

.gd-filter--open .gd-filter__panel {
  grid-template-rows: 1fr;
}

.gd-filter__panel-inner {
  min-height: 0;
  overflow: hidden;
  visibility: hidden;
  transition: visibility 0s linear var(--copper-duration);
}

.gd-filter--open .gd-filter__panel-inner {
  visibility: visible;
  transition-delay: 0s;
}

/* 内边距与内容都在这一层：折叠层必须零内边距，否则收起后仍会露出「一条内边距
 * 高」的残影（`0fr` 轨道的自动最小尺寸是 min-content，含内边距）。 */
.gd-filter__list {
  padding: var(--copper-space-1);
  display: flex;
  flex-direction: column;
  gap: 2px;
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  border: none;
  border-radius: var(--copper-radius-card);
  box-shadow: var(--copper-shadow-card);
}

.gd-filter__option {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  padding: var(--copper-space-2) var(--copper-space-3);
  border: none;
  border-radius: var(--copper-radius-md);
  background: transparent;
  color: var(--copper-text);
  font-size: var(--copper-font-size-md);
  font-family: inherit;
  white-space: nowrap;
  text-align: left;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .gd-filter__option:hover { background-color: var(--copper-material-item-hover); }
}
.gd-filter__option:focus-visible { background-color: var(--copper-material-item-hover); }
.gd-filter__option:active { background-color: var(--copper-material-item-pressed); }

.gd-filter__option-mark {
  flex-shrink: 0;
  /* 未选中时留空位但不画勾：图标槽位宽度固定，三行文字才能对齐。 */
  color: transparent;
}

.gd-filter__option-mark--on,
.gd-filter__option--selected {
  color: var(--copper-accent-text);
}

/* ---------------------------------------------------------------- 全部版本 */

/*
 * 分组卡片本身是白底圆角卡片，展开时**卡片自己变长**（高度增加），而不是弹出
 * 浮层——折叠体就在卡片内部，所以底色、圆角、阴影全程连续，视觉上是同一张
 * 卡片在长大。
 */
.gd-group {
  overflow: hidden;
  border: none;
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  box-shadow: var(--copper-shadow-card);
}

.gd-group__head {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  width: 100%;
  padding: var(--copper-space-3) var(--copper-space-4);
  border: none;
  background: transparent;
  color: var(--copper-text);
  font-size: var(--copper-font-size-lg);
  font-family: inherit;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .gd-group__head:hover { background-color: var(--copper-material-item-hover); }
}
.gd-group__head:focus-visible { background-color: var(--copper-material-item-hover); }
.gd-group__head:active { background-color: var(--copper-material-item-pressed); }

.gd-group__title {
  font-weight: 700;
}

.gd-group__count {
  margin-left: auto;
  font-size: var(--copper-font-size-xs);
  color: var(--copper-text-secondary);
}

.gd-group__chevron {
  color: var(--copper-text-secondary);
  transition: transform var(--copper-duration) var(--copper-easing);
}

.gd-group__chevron--open {
  transform: rotate(180deg);
}

/* 0fr → 1fr 的行高过渡：不需要测量内容高度，卡片多长都能正确动画。 */
.gd-group__body {
  display: grid;
  grid-template-rows: 0fr;
  transition: grid-template-rows var(--copper-duration) var(--copper-easing);
}

.gd-group__body--open {
  grid-template-rows: 1fr;
}

/*
 * 收缩层**必须零内边距**：这一层直接挂在 0fr 轨道上，内边距属于它的 min-content，
 * 折叠时轨道压到 0 也会留下「一条内边距高」的残影（卡片看起来永远收不拢）。
 * 因此本层只负责 min-height:0 + overflow:hidden，内边距全部下放到 __body-pad。
 * 与 .gd-filter__panel 是同一套手法。
 */
.gd-group__body-inner {
  min-height: 0;
  overflow: hidden;
}

/*
 * 保险：折叠态再显式抹掉下层的内边距并隐藏可见性。
 * 即便以后有人把 __body-pad 改成带 min-height 的元素，也不会再露出残影。
 */
.gd-group__body:not(.gd-group__body--open) .gd-group__body-pad {
  padding: 0;
  visibility: hidden;
}

.gd-group__body-pad {
  padding: 0 var(--copper-space-3) var(--copper-space-3);
}

.gd-group__none {
  padding: var(--copper-space-3) var(--copper-space-1);
  font-size: var(--copper-font-size-sm);
  color: var(--copper-text-secondary);
}

/* 顶满 + 上下排列：每张版本卡片独占一行。 */
.gd-list {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-1);
}

.spin {
  animation: spin 1.2s linear infinite;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}
.gd-page__store-dialog { position: fixed; inset: 0; z-index: 110; display: grid; place-items: center; padding: var(--copper-space-4); background: var(--copper-overlay); }
.gd-page__store-panel { position: relative; width: min(540px, 100%); max-height: min(84vh, 760px); overflow: auto; display: flex; flex-direction: column; gap: var(--copper-space-3); padding: var(--copper-space-5); background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter); border-radius: var(--copper-radius-card); box-shadow: var(--copper-shadow-card); }
.gd-page__store-panel h2, .gd-page__store-panel p { margin: 0; }
.gd-page__store-panel h2 { padding-right: 32px; font-size: var(--copper-font-size-lg); }
.gd-page__store-panel p, .gd-page__store-panel li { color: var(--copper-text-secondary); font-size: var(--copper-font-size-sm); line-height: 1.55; overflow-wrap: anywhere; }
.gd-page__store-panel ol { margin: 0; padding-left: 22px; display: grid; gap: var(--copper-space-2); }
.gd-page__store-account { color: var(--copper-text) !important; font-weight: 600; }
.gd-page__store-note { padding: var(--copper-space-2) var(--copper-space-3); background: var(--copper-surface-2); border-radius: var(--copper-radius-sm); }
.gd-page__store-close { position: absolute; top: var(--copper-space-3); right: var(--copper-space-3); width: 32px; height: 32px; display: grid; place-items: center; border: 0; border-radius: var(--copper-radius-sm); background: var(--copper-surface-2); color: var(--copper-text); cursor: pointer; }
.gd-page__store-actions { display: flex; flex-wrap: wrap; gap: var(--copper-space-2); }
.gd-page__store-actions .gd-page__retry { min-height: var(--copper-control-h-sm); padding: 0 var(--copper-space-3); border: 0; border-radius: var(--copper-radius-sm); background: var(--copper-surface-2); color: var(--copper-text); cursor: pointer; }
.gd-page__store-actions .gd-page__retry:hover { background: var(--copper-hover); }
/* 实例命名弹窗：与卡片同一套材质（表面色 + 阴影），不描边。 */
.gd-page__name-dialog {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: grid;
  place-items: center;
  background: var(--copper-overlay);
}

.gd-page__name-card {
  width: min(420px, calc(100vw - 32px));
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  padding: 20px;
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  border-radius: var(--copper-radius-card);
  box-shadow: var(--copper-shadow-card);
}

.gd-page__name-card h2 {
  margin: 0;
  font-size: var(--copper-font-size-lg);
}

.gd-page__name-card p {
  margin: 0;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
  overflow-wrap: anywhere;
}

.gd-page__name-card p.gd-page__import-error {
  color: var(--copper-danger);
}

.gd-page__name-card footer {
  display: flex;
  justify-content: flex-end;
  gap: var(--copper-space-2);
  margin-top: var(--copper-space-2);
}
</style>
