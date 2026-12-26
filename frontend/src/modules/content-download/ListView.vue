<script setup lang="ts">
// 内容下载列表页：左侧结果列表 + 右侧「搜索 / 分页 / 平铺筛选」。
//
// 右栏结构照设计稿（参考 levimc.org/mods 的信息密度）：
// - 最上面两个组件**各自独立、不套卡片**：搜索框、搜索按钮；
// - 下面是一张卡片，卡片顶部是翻页（全圆形按钮），再往下是**平铺筛选栏**；
// - 筛选不再是下拉框：每个维度是一组胶囊 chip，纵向排列，整体可滚动。
//
// 视觉遵守本轮规则：无描边，靠底色阶差 + 阴影分层。
//
// 分页依据是后端返回的 `totalPages`（各来源都给了真数，见 listStore 注释），
// 不再用“已探索页数”猜末页。

import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import TranslationAction from "../../components/TranslationAction.vue";
import CoSkeleton from "../../components/ui/CoSkeleton.vue";
import CoContentIcon from "../../components/ui/CoContentIcon.vue";
import { contentAuthorAvatar } from "./contentIcon";
import { useTranslationMessages } from "../../services/translation-messages";
import { useTranslation } from "../../composables/useTranslation";
import { onBeforeRouteLeave, RouterLink } from "vue-router";
import FavoriteButton from "./FavoriteButton.vue";
import { homeVersionsList } from "../../api/home";
import { favoritePage, favoriteSearch, favoriteSearchInput, favoriteSort, favoriteSourceSelected, favoriteType, useMarketFavorites } from "./favorites";
import MarketplaceDrawer from "./MarketplaceDrawer.vue";

import {
  Search,
  ImageIcon,
  Layers,
  Sun,
  Puzzle,
  Download,
  User,
  LoaderCircle,
  ArrowUp,
  SlidersHorizontal,
  Map as MapIcon,
} from "@lucide/vue";

import { useI18n } from "../../i18n";
import CoBadge from "../../components/ui/CoBadge.vue";
import CoPagination from "../../components/ui/CoPagination.vue";
import CoPageScrubber from "../../components/ui/CoPageScrubber.vue";
import CoPage from "../../components/layout/CoPage.vue";
import TipsRotator from "../../components/TipsRotator.vue";
import { usePlatform } from "../../composables/usePlatform";
import { useSettings } from "../../composables/useSettings";
import { isKernelApiError } from "../../api/core";
import {
  sourceBadgeLabel,
  sourceBadgeTone,
  typeBadgeLabel,
  typeBadgeTone,
} from "./badges";
import {
  contentDownloadGameVersions,
  contentDownloadList,
  contentDownloadTags,
  type ContentItem,
  type ContentSort,
  type ContentSource,
  type ContentType,
} from "./api";
import {
  contentType,
  error,
  errorKind,
  type ListErrorKind,
  gameVersion,
  PAGE_SIZE,
  hasLoadedVersions,
  hasMore,
  items,
  lastValidated,
  listNeedsValidation,
  loading,
  markVersionsLoaded,
  page,
  scrollTop,
  searchInput,
  sort,
  source,
  tag,
  total,
  totalPages,
  versions,
  versionsError,
  versionsLoading,
} from "./listStore";

const { t } = useI18n();
const { favorites } = useMarketFavorites();
const settings = useSettings();
const { isAndroid } = usePlatform();
/** 当前实例版本：用于「适配版本」标签，只在能取到时才显示该标签。 */
const currentInstanceVersion = ref("");
const selectedInstance = computed(() => settings.get<string>("launch.default_version", "").trim());
watch([isAndroid, selectedInstance], async ([android, selected], _, onCleanup) => {
  let stale = false;
  onCleanup(() => { stale = true; });
  if (!android) { currentInstanceVersion.value = ""; return; }
  const versions = await homeVersionsList().catch(() => []);
  if (stale) return;
  const instances = versions.filter((entry) => entry.is_android);
  currentInstanceVersion.value = (instances.find((entry) => entry.name === selected) ?? instances[0])?.game_version.trim() ?? "";
}, { immediate: true });
/** 是否已按「适配版本」过滤：不写入 gameVersion，避免与具体版本 chip 混淆。 */
const onlyCompatible = ref(false);
watch(currentInstanceVersion, (version) => {
  if (!version) onlyCompatible.value = false;
  else if (contentType.value === "ll_mod" || source.value === "lla") onlyCompatible.value = true;
});
const { isMobile: drawerMode } = usePlatform();
const filtersOpen = ref(false);
watch(drawerMode, () => { filtersOpen.value = false; });
onBeforeRouteLeave(() => { filtersOpen.value = false; });

const MB_KEY = "module.content-download";
const translation = useTranslation();
const translationMessages = useTranslationMessages();
const { busy: translationBusy, translated: showTranslation, error: translationError } = translation;
function toggleTranslation() {
  if (translationBusy.value || showTranslation.value) { translation.reset(); return; }
  void translation.run(visibleItems.value.flatMap(item => [item.name, item.description ?? ""]));
}
function translatedField(index: number, field: 0 | 1, original: string) {
  return showTranslation.value ? translation.results.value[index * 2 + field] ?? original : original;
}

let refreshTimer: ReturnType<typeof setInterval> | undefined;

/** 筛选设置持久化 key（内核设置系统，全局共享）。 */
const SETTING_KEYS = {
  source: "content.filter.source",
  type: "content.filter.type",
  version: "content.filter.version",
  sort: "content.filter.sort",
  tag: "content.filter.tag",
} as const;

/**
 * 来源选项。
 *
 * `lla`（安卓 LL 模组 / LeviModHub 目录）仅在 Android 出现：桌面端 lip
 * 装不了它，安卓端 lipd 又不可用，两个来源在各自平台互斥。
 */
const SOURCES = computed<Array<{ value: ContentSource | ""; label: string }>>(() =>
  isAndroid.value
    ? [
        { value: "", label: MB_KEY + ".sourceAll" },
        { value: "curseforge", label: MB_KEY + ".sourceCurseforge" },
        { value: "lla", label: MB_KEY + ".sourceLla" },
      ]
    : [
        { value: "", label: MB_KEY + ".sourceAll" },
        { value: "curseforge", label: MB_KEY + ".sourceCurseforge" },
        { value: "lip", label: MB_KEY + ".sourceLip" },
        { value: "bedrockmod", label: MB_KEY + ".sourceBedrockmod" },
      ],
);

const ALL_TYPES: Array<{ value: ContentType | ""; label: string }> = [
  { value: "", label: MB_KEY + ".typeAll" },
  { value: "behavior_pack", label: MB_KEY + ".typeBehaviorPack" },
  { value: "texture_pack", label: MB_KEY + ".typeTexturePack" },
  { value: "world", label: MB_KEY + ".typeWorld" },
  { value: "shader", label: MB_KEY + ".typeShader" },
  { value: "ll_mod", label: MB_KEY + ".typeLlMod" },
  { value: "pack", label: MB_KEY + ".typePack" },
];

/**
 * 某来源下可选的类型，必须与后端 `android_query_allowed` 保持一致。
 *
 * 安卓端后端只接受「CurseForge + 行为包 / 材质包 / 地图 / 光影包」与「安卓模组 + LL 模组」，
 * 其它组合直接以 invalid_argument 拒绝。前端若保留上一个来源的类型（例如从
 * CurseForge 的行为包切到安卓模组），列表与标签请求就会必然失败。
 *
 * 光影包在安卓和桌面同源（CurseForge Java 版目录），落点是实例的
 * mods/arke/shaderpacks，因此两处都保留这个类型。
 */
function typesFor(src: ContentSource | ""): Array<ContentType | ""> {
  if (isAndroid.value) {
    if (src === "lla") return ["", "ll_mod"];
    if (src === "curseforge") return ["", "behavior_pack", "texture_pack", "world", "shader"];
    return ["", "behavior_pack", "texture_pack", "world", "shader", "ll_mod"];
  }
  // 整合包是独立来源：只在选中该来源时出现，避免默认混排把整合包塞进普通资源列表。
  if (src === "bedrockmod") return ["", "pack"];
  const types: Array<ContentType | ""> = ["", "behavior_pack", "texture_pack"];
  if (!src || src === "curseforge") types.push("world");
  types.push("shader", "ll_mod");
  return types;
}

const TYPES = computed(() => {
  const allowed = typesFor(source.value);
  return ALL_TYPES.filter((option) => allowed.includes(option.value));
});

const SORTS: ContentSort[] = [
  "downloads_desc",
  "downloads_asc",
  "name_asc",
  "updated_desc",
];

const SORT_LABEL_KEY: Record<ContentSort, string> = {
  downloads_desc: MB_KEY + ".sortDownloadsDesc",
  downloads_asc: MB_KEY + ".sortDownloadsAsc",
  name_asc: MB_KEY + ".sortNameAsc",
  updated_desc: MB_KEY + ".sortUpdatedDesc",
};

let loadSeq = 0;
let hydrated = false;

const pageRef = ref<InstanceType<typeof CoPage> | null>(null);
/** 拖动扫页的待定页码（1 基），只在拖动中存在：松手才真正翻页。 */
const pendingPage = ref<number | null>(null);
/** 左侧列表自己的滚动容器（整页不滚动，右栏才能顶满高度且不跟滚）。 */
const resultsRef = ref<HTMLElement | null>(null);
const tagOptions = ref<string[]>([]);
const showBackToTop = ref(false);

function scrollBody(): HTMLElement | null {
  return resultsRef.value ?? pageRef.value?.bodyEl ?? null;
}

function onResultsScroll(event: Event) {
  showBackToTop.value = (event.currentTarget as HTMLElement).scrollTop > 280;
}

function backToTop() {
  scrollBody()?.scrollTo({ top: 0, behavior: "smooth" });
}

function localizedTag(name: string): string {
  const key = MB_KEY + ".tags." + name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
  const translated = t(key);
  return translated === key ? name : translated;
}

/** 跳页滑轨的文案（与分页共用同一套 key，不新增词条）。 */
const scrubLabels = computed(() => ({
  jump: t(MB_KEY + ".pageJump"),
  goto: (n: number) => t(MB_KEY + ".pageGoto", { page: n }),
}));

const pagerLabels = computed(() => ({
  summary: (current: number, all: number) =>
    t(MB_KEY + ".pageInfo", { current, total: all }),
  prev: t(MB_KEY + ".prev"),
  next: t(MB_KEY + ".next"),
  nav: t(MB_KEY + ".pageNav"),
  goto: (n: number) => t(MB_KEY + ".pageGoto", { page: n }),
}));

const selectedSource = computed(() => favoriteSourceSelected.value ? "favorites" : source.value);
const sourceOptions = computed(() => [
  ...SOURCES.value.map((o) => ({ value: o.value, label: t(o.label) })),
  { value: "favorites" as const, label: t(MB_KEY + ".sourceFavorites") },
]);
const favoriteLoading = ref(false);
const favoriteError = ref(false);
const platformFavorites = computed(() => [...favorites.value.values()].filter((item) =>
  isAndroid.value ? item.source === "lla" || item.source === "curseforge" : item.source !== "lla",
));
const filteredFavorites = computed(() => {
  const term = favoriteSearch.value.toLocaleLowerCase();
  return platformFavorites.value.filter((item) =>
    (!favoriteType.value || item.contentType === favoriteType.value) &&
    (!term || [item.name, item.description, item.author, ...item.categories].some((field) => field?.toLocaleLowerCase().includes(term))),
  ).sort((a, b) => {
    switch (favoriteSort.value) {
      case "downloads_asc": return a.downloadCount - b.downloadCount;
      case "name_asc": return a.name.localeCompare(b.name);
      case "updated_desc": return (b.latestPublishedAt ?? "").localeCompare(a.latestPublishedAt ?? "");
      default: return b.downloadCount - a.downloadCount;
    }
  });
});
const localPages = computed(() => Math.max(1, Math.ceil(filteredFavorites.value.length / PAGE_SIZE)));
watch(localPages, (count) => { favoritePage.value = Math.min(favoritePage.value, count - 1); });
watch([favoriteType, favoriteSort], () => {
  favoritePage.value = 0;
  resetVisibleScroll();
});
const visiblePage = computed(() => favoriteSourceSelected.value ? Math.min(favoritePage.value, localPages.value - 1) : page.value);
const visibleTotalPages = computed(() => favoriteSourceSelected.value ? localPages.value : totalPages.value);
const visibleLoading = computed(() => favoriteSourceSelected.value ? favoriteLoading.value : loading.value);
const visibleError = computed(() => favoriteSourceSelected.value ? favoriteError.value : !!error.value);
const visibleSearchInput = computed({
  get: () => favoriteSourceSelected.value ? favoriteSearchInput.value : searchInput.value,
  set: (value) => { (favoriteSourceSelected.value ? favoriteSearchInput : searchInput).value = value; },
});
const visibleItems = computed(() => favoriteSourceSelected.value
  ? filteredFavorites.value.slice(visiblePage.value * PAGE_SIZE, (visiblePage.value + 1) * PAGE_SIZE)
  : items.value,
);
watch(visibleItems, translation.reset);
const typeOptions = computed(() =>
  (favoriteSourceSelected.value ? ALL_TYPES.filter((o) => !isAndroid.value || o.value !== "pack") : TYPES.value)
    .map((o) => ({ value: o.value, label: t(o.label) })),
);
const sortOptions = computed(() =>
  SORTS.map((s) => ({ value: s, label: t(SORT_LABEL_KEY[s]) })),
);

function selectType(value: ContentType | "") {
  (favoriteSourceSelected.value ? favoriteType : contentType).value = value;
}

function selectSort(value: ContentSort) {
  (favoriteSourceSelected.value ? favoriteSort : sort).value = value;
}

function typeIcon(ct: ContentItem["contentType"]) {
  switch (ct) {
    case "behavior_pack":
      return Puzzle;
    case "texture_pack":
      return Layers;
    case "shader":
      return Sun;
    case "world":
      return MapIcon;
    default:
      return ImageIcon;
  }
}

function versionRange(item: ContentItem): string {
  const lo = item.minGameVersion;
  const hi = item.maxGameVersion;
  if (lo && hi && lo !== hi) return lo + " ~ " + hi;
  return lo || hi || t(MB_KEY + ".unknownVersion");
}

/** 桌面最多 3 项，移动端 1 项，其余折叠成「+n」。 */
const tagLimit = computed(() => drawerMode.value ? 1 : 3);
function visibleTags(item: ContentItem): string[] {
  return (item.categories ?? []).slice(0, tagLimit.value);
}

/** 按内核错误的 kind / context.code 区分失败类别，不解析本地化消息文本。 */
function classifyListError(e: unknown): ListErrorKind {
  if (!isKernelApiError(e)) return "generic";
  if (e.kind === "invalid_argument") return "unsupported";
  const code = String(e.context?.code ?? "");
  if (e.kind === "http" || e.kind === "timeout" || code.startsWith("network_") || code === "ipc_timeout") return "network";
  return "generic";
}

const LIST_ERROR_KEY: Record<ListErrorKind, string> = {
  network: MB_KEY + ".loadErrorNetwork",
  unsupported: MB_KEY + ".loadErrorUnsupported",
  generic: MB_KEY + ".loadError",
};

async function fetchPage() {
  translation.reset();
  const seq = ++loadSeq;
  loading.value = true;
  error.value = null;
  try {
    const result = await contentDownloadList({
      source: source.value || undefined,
      contentType: contentType.value || undefined,
      search: searchInput.value.trim() || undefined,
      gameVersion: isAndroid.value
        ? (onlyCompatible.value ? currentInstanceVersion.value : gameVersion.value) || undefined
        : undefined,
      tag: tag.value || undefined,
      sort: sort.value,
      page: page.value,
    });
    if (seq !== loadSeq) return;
    items.value = result.items;
    lastValidated.value = Date.now();
    hasMore.value = result.hasMore;
    total.value = result.total;
    // 总页数由后端算好：各来源的 total 语义已经统一，不再需要“已探索页数”。
    totalPages.value = Math.max(1, result.totalPages || 1);
  } catch (e) {
    if (seq !== loadSeq) return;
    error.value = String(e);
    errorKind.value = classifyListError(e);
  } finally {
    if (seq === loadSeq) loading.value = false;
  }
}

function resetVisibleScroll() {
  scrollTop.value = 0;
  const scroller = scrollBody();
  if (scroller) scroller.scrollTop = 0;
}

async function loadFavorites() {
  favoriteError.value = false;
  if (settings.snapshotReady.value) return;
  favoriteLoading.value = true;
  try { await settings.reloadSnapshot(); }
  catch { favoriteError.value = true; }
  finally { favoriteLoading.value = false; }
}

function selectSource(value: ContentSource | "" | "favorites") {
  if (value === selectedSource.value) return;
  resetVisibleScroll();
  if (value === "favorites") {
    favoriteSourceSelected.value = true;
    favoritePage.value = 0;
    favoriteType.value = "";
    favoriteSearchInput.value = favoriteSearch.value = "";
    filtersOpen.value = false;
    void loadFavorites();
    return;
  }
  favoriteSourceSelected.value = false;
  if (source.value !== value) source.value = value;
  else if (!loading.value && listNeedsValidation()) void fetchPage();
}

function search() {
  filtersOpen.value = false;
  resetVisibleScroll();
  if (favoriteSourceSelected.value) {
    favoritePage.value = 0;
    favoriteSearch.value = favoriteSearchInput.value.trim();
    if (favoriteError.value) void loadFavorites();
    return;
  }
  page.value = 0;
  void fetchPage();
}

function jumpPage(target: number) {
  if (target < 0 || target >= visibleTotalPages.value || target === visiblePage.value) return;
  filtersOpen.value = false;
  resetVisibleScroll();
  if (favoriteSourceSelected.value) favoritePage.value = target;
  else { page.value = target; void fetchPage(); }
}

/** 扫页落定：清掉待定值，按 1 基页码真正翻页（同页不重复请求）。 */
function onScrubCommit(target: number) {
  pendingPage.value = null;
  jumpPage(target - 1);
}

function rememberScroll() {
  const scroller = scrollBody();
  if (scroller) scrollTop.value = scroller.scrollTop;
}

async function loadVersions(force = false) {
  if (!isAndroid.value || contentType.value === "ll_mod") {
    versions.value = [];
    versionsError.value = null;
    return;
  }
  const ctype = contentType.value;
  if (!force && hasLoadedVersions(ctype) && versions.value.length > 0) return;
  if (versionsLoading.value) return;
  versionsLoading.value = true;
  versionsError.value = null;
  try {
    const list = await contentDownloadGameVersions(ctype || undefined);
    // 用户在请求期间切了类型，这份结果已经过期，丢弃而不是覆盖。
    if (contentType.value !== ctype) return;
    versions.value = list;
    markVersionsLoaded(ctype);
    versionsExpanded.value = false;
    // 版本表换了（MCBE ↔ Java），旧选中值在新表里不存在时清掉，避免筛出空列表。
    if (gameVersion.value && !list.includes(gameVersion.value)) gameVersion.value = "";
  } catch (e) {
    versionsError.value = String(e);
  } finally {
    versionsLoading.value = false;
  }
}

/**
 * 「游戏版本」组的展开状态。
 *
 * CurseForge 的 MCBE 版本表有上百个版本，全铺开会把后面的排序、标签挤出视野，
 * 所以默认只显示最新的若干个；展开按钮留在同一行，不额外占位。
 */
const VERSIONS_COLLAPSED = 12;
const versionsExpanded = ref(false);

/** 实际渲染的版本 chip：折叠时取最新的前若干个，但已选中的版本必须留在可见列表里。 */
const visibleVersions = computed(() => {
  if (versionsExpanded.value || versions.value.length <= VERSIONS_COLLAPSED) {
    return versions.value;
  }
  const head = versions.value.slice(0, VERSIONS_COLLAPSED);
  const selected = gameVersion.value;
  if (selected && !head.includes(selected)) head.push(selected);
  return head;
});

/** 折叠时被隐藏的版本数量（用于「更多版本」胶囊上的计数）。 */
const hiddenVersionCount = computed(() =>
  versionsExpanded.value ? 0 : Math.max(0, versions.value.length - VERSIONS_COLLAPSED),
);

/**
 * 版本号归到「大版本线」：`1.21.90` → `1.21`，`26.60` → `26`。
 *
 * 基岩版有两套编号：老版本是 `1.x.y`，26 起只有两段（`26.60`）。所以首位小于 2 时
 * 取前两段，否则只取首位，这样 `26.0.02` 与 `26.60` 会落在同一条 `26.x` 线上。
 */
function versionLine(version: string): string {
  const parts = version.split(/[.+-]/).filter(Boolean);
  if (parts.length <= 1) return parts[0] ?? version;
  return Number(parts[0]) >= 2 ? parts[0] : parts.slice(0, 2).join(".");
}

/**
 * 可见版本按大版本线分组，渲染时每条线前加一个 `1.21.x` 之类的行标题。
 *
 * 只对**已折叠后的可见列表**分组：展开后自然铺出全部版本线，折叠时通常只剩最新那条线，
 * 不会因为分组把十几条标题全铺进来。
 */
const visibleVersionGroups = computed(() => {
  const groups: { line: string; label: string; versions: string[] }[] = [];
  for (const version of visibleVersions.value) {
    const line = versionLine(version);
    const last = groups[groups.length - 1];
    if (last && last.line === line) last.versions.push(version);
    else groups.push({ line, label: `${line}.x`, versions: [version] });
  }
  return groups;
});

/** 标签表按来源变化：桌面端 lip 的标签与 CurseForge 的类别是两套词表。 */
async function loadTags() {
  // 记录发起时的筛选条件：标签词表同时取决于来源与类型（光影是 Realistic /
  // Fantasy / Vanilla，其它类型是 CurseForge 类别名）。切换类型会连发两次请求，
  // 先发的「全部类型」结果可能后到，直接覆盖会把已经切走的那套词表盖回来。
  const ctype = contentType.value;
  try {
    const options = await contentDownloadTags(
      source.value || undefined,
      ctype || undefined,
    );
    if (contentType.value !== ctype) return;
    tagOptions.value = options;
  } catch {
    if (contentType.value !== ctype) return;
    tagOptions.value = [];
  }
  // 当前标签不在新词表里（例如切换了来源）时清掉，避免“选了但列表为空”。
  if (tag.value && !tagOptions.value.includes(tag.value)) tag.value = "";
}

watch([source, contentType, gameVersion, sort, tag, onlyCompatible, () => onlyCompatible.value ? currentInstanceVersion.value : ""], () => {
  page.value = 0;
  void fetchPage();
  void settings.setMany({
    [SETTING_KEYS.source]: source.value,
    [SETTING_KEYS.type]: contentType.value,
    [SETTING_KEYS.version]: gameVersion.value,
    [SETTING_KEYS.sort]: sort.value,
    [SETTING_KEYS.tag]: tag.value,
  });
});

// 同步纠正：切换来源与类型复位必须落在同一次 watch 触发里，否则会先发出一次
// 「新来源 + 旧类型」的非法请求。
watch(contentType, (value) => {
  // 选「整合包」即自动切到 BedrockMod 来源；反之取消该类型时不强制回退来源。
  if (value === "pack" && source.value !== "bedrockmod") source.value = "bedrockmod";
});

watch(source, (value) => {
  // 来源切到 BedrockMod 时类型收敛为整合包，避免出现"该来源 + 普通类型"的空列表。
  if (value === "bedrockmod" && contentType.value !== "" && contentType.value !== "pack") contentType.value = "pack";
  if (!typesFor(value).includes(contentType.value)) contentType.value = "";
}, { flush: "sync" });

watch(source, () => void loadTags());

watch(isAndroid, (android) => {
  if (!android) return;
  if (!SOURCES.value.some((option) => option.value === source.value)) source.value = "";
  if (!TYPES.value.some((option) => option.value === contentType.value)) contentType.value = "";
});

// 光影的标签是另一套（Realistic / Fantasy / Vanilla），换类型必须重取词表。
watch(contentType, (value) => {
  // 安卓模组优先展示与当前实例版本兼容的条目；其它类型保持用户选择。
  if (isAndroid.value && value === "ll_mod" && currentInstanceVersion.value) {
    onlyCompatible.value = true;
    gameVersion.value = "";
  }
  void loadTags();
});

// 内容类型换了就是换了一套游戏版本表（光影走 Java 版），旧版本号在新表里必然
// 不存在，先清掉选中值再重拉，否则会带着一个筛不出任何内容的版本号发请求。
watch(contentType, () => {
  gameVersion.value = "";
  versionsExpanded.value = false;
  void loadVersions();
});

onMounted(() => {
  // Check age while the page is mounted; new searches and pages keep their normal requests.
  refreshTimer = setInterval(() => {
    if (!favoriteSourceSelected.value && !loading.value && listNeedsValidation()) void fetchPage();
  }, 60 * 1000);
  if (favoriteSourceSelected.value) {
    void loadFavorites();
    requestAnimationFrame(() => {
      const scroller = scrollBody();
      if (scroller) scroller.scrollTop = scrollTop.value;
    });
    return;
  }
  void loadVersions();
  void loadTags();
  if (items.value.length === 0) {
    if (!hydrated) {
      hydrated = true;
      const savedSource = settings.get<ContentSource | "">(SETTING_KEYS.source, "");
      const savedType = settings.get<ContentType | "">(SETTING_KEYS.type, "");
      const savedVersion = settings.get<string>(SETTING_KEYS.version, "");
      const savedSort = settings.get<ContentSort>(SETTING_KEYS.sort, "downloads_desc");
      const savedTag = settings.get<string>(SETTING_KEYS.tag, "");
      const before = [source.value, contentType.value, gameVersion.value, sort.value, tag.value];
      const restoredSource = SOURCES.value.some((option) => option.value === savedSource) ? savedSource : "";
      source.value = restoredSource;
      // 旧版本可能保存过后端不接受的组合（如安卓模组 + 行为包），恢复时按来源校正。
      contentType.value = typesFor(restoredSource).includes(savedType) ? savedType : "";
      gameVersion.value = isAndroid.value ? savedVersion : "";
      sort.value = savedSort;
      tag.value = isAndroid.value ? "" : savedTag;
      if (before.every((value, i) => value === [source.value, contentType.value, gameVersion.value, sort.value, tag.value][i])) {
        void fetchPage();
      }
    } else {
      void fetchPage();
    }
  } else {
    if (listNeedsValidation()) void fetchPage();
    requestAnimationFrame(() => {
      const scroller = scrollBody();
      if (scroller) scroller.scrollTop = scrollTop.value;
    });
  }
});
onUnmounted(() => { ++loadSeq; loading.value = false; if (refreshTimer) clearInterval(refreshTimer); });
</script>
<template>
  <!-- 内容市场是宽屏工作台（列表 + 筛选栏），窗口最大化时左右铺满，不套 1240px 版心。 -->
  <CoPage ref="pageRef" :scroll="false" width="full">
    <Teleport defer to="#copper-titlebar-inline-actions">
      <TranslationAction :busy="translationBusy" :translated="showTranslation" :error="translationError" :disabled="visibleLoading || !visibleItems.length" @toggle="toggleTranslation" />
      <button
        v-if="drawerMode"
        class="list-page__filters-toggle"
        type="button"
        :aria-label="t(MB_KEY + '.filterTitle')"
        :title="t(MB_KEY + '.filterTitle')"
        aria-haspopup="dialog"
        :aria-expanded="filtersOpen"
        aria-controls="content-filter-rail"
        @click="filtersOpen = true"
      ><SlidersHorizontal :size="22" /></button>
    </Teleport>

    <div class="list-page" :class="{ 'list-page--drawer': drawerMode }">
      <div class="list-page__grid" :class="{ 'list-page__grid--drawer': drawerMode }">
      <!-- 左：结果列表 -->
      <div class="list-page__result-pane">
      <section ref="resultsRef" class="list-page__results" :class="{ 'list-page__results--back-to-top': showBackToTop }" @scroll="onResultsScroll">
        <div v-if="visibleLoading && visibleItems.length === 0" class="list-page__state">
          <CoSkeleton variant="list" :rows="6" :label="translationMessages.contentLoading" />
          <TipsRotator compact />
        </div>

        <div v-else-if="visibleError" class="list-page__state">
          <p class="list-page__state-text">{{ t(favoriteSourceSelected ? MB_KEY + ".favoriteLoadFailed" : LIST_ERROR_KEY[errorKind]) }}</p>
          <button class="list-page__retry" @click="search">{{ t(MB_KEY + ".retry") }}</button>
        </div>

        <div v-else-if="visibleItems.length === 0" class="list-page__state">
          <p class="list-page__state-text">{{ t(MB_KEY + (favoriteSourceSelected && !platformFavorites.length ? ".favoriteEmpty" : ".noResult")) }}</p>
        </div>

        <div v-else class="list-page__rows">
          <article v-for="(item, itemIndex) in visibleItems" :key="item.id" class="content-card">
            <div class="content-card__thumb">
              <CoContentIcon v-if="item.contentType === 'll_mod'" :name="item.name" :src="item.iconUrl" :avatar="contentAuthorAvatar(item)" />
              <img v-else-if="item.iconUrl" :src="item.iconUrl" :alt="item.name" loading="lazy" />
              <component
                :is="typeIcon(item.contentType)"
                v-else
                :size="24"
                class="content-card__thumb-fallback"
              />
            </div>

            <div class="content-card__title-row">
              <RouterLink class="content-card__name" :to="{ name: 'content-detail', params: { id: item.id } }" :title="item.name" @click="rememberScroll">
                {{ translatedField(itemIndex, 0, item.name) }}
              </RouterLink>
              <div class="content-card__badges">
                <CoBadge
                  :tone="typeBadgeTone(item.contentType)"
                  :label="typeBadgeLabel(item.contentType, item.source)"
                />
                <CoBadge
                  :tone="sourceBadgeTone(item.source)"
                  :label="sourceBadgeLabel(item.source)"
                />
              </div>
            </div>
            <div class="content-card__desc">{{ translatedField(itemIndex, 1, item.description) }}</div>

            <div class="content-card__aside">
              <!-- 元信息：作者 / 下载量 / 游戏版本。 -->
              <div class="content-card__meta">
                <span class="content-card__meta-item" :title="item.author || ''">
                  <User :size="15" />
                  <span class="content-card__meta-text">
                    {{ item.author || t(MB_KEY + ".unknownVersion") }}
                  </span>
                </span>
                <span class="content-card__meta-item" :title="t(MB_KEY + '.downloads')">
                  <Download :size="15" />
                  <span class="content-card__meta-text">{{ item.downloadCount.toLocaleString() }}</span>
                </span>
                <span class="content-card__meta-item" :title="t(MB_KEY + '.version')">
                  <span class="content-card__meta-text">{{ versionRange(item) }}</span>
                </span>
              </div>
              <FavoriteButton :item="item" compact class="content-card__favorite" />
            </div>

            <!-- 标题、摘要及标签从同一内容列起排。 -->
            <div class="content-card__tags">
              <span v-for="name in visibleTags(item)" :key="name" class="content-card__tag">
                {{ localizedTag(name) }}
              </span>
              <span v-if="(item.categories?.length ?? 0) > tagLimit" class="content-card__tag content-card__tag--more">
                +{{ (item.categories?.length ?? 0) - tagLimit }}
              </span>
            </div>
          </article>

          <footer v-if="drawerMode && visibleTotalPages > 1" class="list-page__footer">
            <CoPagination
              class="market-pager"
              shape="circle"
              :page="visiblePage"
              :total-pages="visibleTotalPages"
              :loading="visibleLoading"
              :labels="pagerLabels"
              @change="jumpPage"
            />
          </footer>
        </div>
      </section>
        <button v-if="showBackToTop" class="list-page__back-to-top" type="button" :aria-label="t(MB_KEY + '.backToTop')" :title="t(MB_KEY + '.backToTop')" @click="backToTop">
          <ArrowUp :size="22" />
        </button>
      </div>

      <!-- 右：搜索（独立）+ 按钮（独立）+ 卡片（翻页 / 平铺筛选） -->
      <MarketplaceDrawer
        id="content-filter-rail"
        v-model="filtersOpen"
        :modal="drawerMode"
        :title="t(MB_KEY + '.filterTitle')"
        :close-label="t(MB_KEY + '.filterClose')"
      >
      <aside class="rail" :class="{ 'rail--drawer': drawerMode }" :aria-label="t(MB_KEY + '.filterTitle')">
        <form class="rail__search-form" role="search" @submit.prevent="search">
          <div class="rail__search">
            <Search :size="15" class="rail__search-icon" />
            <input
              v-model="visibleSearchInput"
              type="search"
              enterkeyhint="search"
              class="rail__search-input"
              :aria-label="t(MB_KEY + '.searchPlaceholder')"
              :placeholder="t(MB_KEY + '.searchPlaceholder')"
            />
          </div>
          <button class="rail__go" type="submit">{{ t(MB_KEY + ".search") }}</button>
        </form>

        <div class="rail__card">
          <div class="rail__pager">
            <CoPagination
              class="market-pager"
              shape="circle"
              :page="visiblePage"
              :total-pages="visibleTotalPages"
              :loading="visibleLoading"
              :preview="pendingPage"
              :labels="pagerLabels"
              @change="jumpPage"
            />

            <!-- 跳页滑轨：625 页时逐个点太慢。横拖扫页，拖出来的数字显示在
                 分页的当前页位上，松手才翻页（不跟着拖动疯狂请求）。 -->
            <CoPageScrubber
              :page="visiblePage"
              :total-pages="visibleTotalPages"
              :loading="visibleLoading"
              :labels="scrubLabels"
              @preview="pendingPage = $event"
              @commit="onScrubCommit"
            />
          </div>

          <div class="rail__filters">
            <div class="filter-group">
              <span class="filter-group__label">{{ t(MB_KEY + ".source") }}</span>
              <div class="filter-group__chips">
                <button
                  v-for="opt in sourceOptions"
                  :key="opt.value"
                  :class="['chip', { 'chip--active': selectedSource === opt.value }]"
                  :aria-pressed="selectedSource === opt.value"
                  @click="selectSource(opt.value)"
                >
                  {{ opt.label }}
                </button>
              </div>
            </div>

            <div class="filter-group">
              <span class="filter-group__label">{{ t(MB_KEY + ".type") }}</span>
              <div class="filter-group__chips">
                <button
                  v-for="opt in typeOptions"
                  :key="opt.value"
                  :class="['chip', { 'chip--active': (favoriteSourceSelected ? favoriteType : contentType) === opt.value }]"
                  @click="selectType(opt.value)"
                >
                  {{ opt.label }}
                </button>
              </div>
            </div>

            <div v-if="isAndroid && !favoriteSourceSelected" class="filter-group">
              <span class="filter-group__label">{{ t(MB_KEY + ".version") }}</span>
              <div v-if="versionsLoading" class="filter-group__hint">
                <LoaderCircle :size="12" class="spin" />
              </div>
              <div v-else-if="versionsError" class="filter-group__hint filter-group__hint--error">
                {{ t(MB_KEY + ".versionLoadFailed") }}
                <button class="filter-group__retry" @click="loadVersions(true)">
                  {{ t(MB_KEY + ".retry") }}
                </button>
              </div>
              <div v-else class="filter-group__chips">
                <button
                  :class="['chip', { 'chip--active': gameVersion === '' && !onlyCompatible }]"
                  @click="gameVersion = ''; onlyCompatible = false"
                >
                  {{ t(MB_KEY + ".versionAll") }}
                </button>
                <!--
                  「适配版本」= 当前实例版本。选中时直接用该版本过滤，
                  与下面具体版本 chip 互斥，避免出现两个同时高亮。
                -->
                <button
                  v-if="currentInstanceVersion"
                  :class="['chip', { 'chip--active': onlyCompatible }]"
                  @click="onlyCompatible = true; gameVersion = ''"
                >
                  {{ t(MB_KEY + ".versionCompatible") }}
                </button>
                <template v-for="group in visibleVersionGroups" :key="group.line">
                  <span class="filter-group__line">{{ group.label }}</span>
                  <button
                    v-for="v in group.versions"
                    :key="v"
                    :class="['chip', { 'chip--active': gameVersion === v && !onlyCompatible }]"
                    @click="gameVersion = v; onlyCompatible = false"
                  >
                    {{ v }}
                  </button>
                </template>
                <button
                  v-if="versions.length > VERSIONS_COLLAPSED"
                  class="chip chip--toggle"
                  @click="versionsExpanded = !versionsExpanded"
                >
                  {{
                    t(
                      MB_KEY +
                        (versionsExpanded ? ".versionCollapse" : ".versionExpand"),
                    )
                  }}
                  <span v-if="!versionsExpanded && hiddenVersionCount > 0" class="chip__count">
                    +{{ hiddenVersionCount }}
                  </span>
                </button>
              </div>
            </div>

            <div class="filter-group">
              <span class="filter-group__label">{{ t(MB_KEY + ".sort") }}</span>
              <div class="filter-group__chips">
                <button
                  v-for="opt in sortOptions"
                  :key="opt.value"
                  :class="['chip', { 'chip--active': (favoriteSourceSelected ? favoriteSort : sort) === opt.value }]"
                  @click="selectSort(opt.value)"
                >
                  {{ opt.label }}
                </button>
              </div>
            </div>

            <div v-if="!favoriteSourceSelected && tagOptions.length" class="filter-group">
              <span class="filter-group__label">{{ t(MB_KEY + ".tag") }}</span>
              <div class="filter-group__chips">
                <button :class="['chip', { 'chip--active': tag === '' }]" @click="tag = ''">
                  {{ t(MB_KEY + ".tagAll") }}
                </button>
                <button
                  v-for="name in tagOptions"
                  :key="name"
                  :class="['chip', 'chip--tag', { 'chip--active': tag === name }]"
                  @click="tag = tag === name ? '' : name"
                >
                  {{ localizedTag(name) }}
                </button>
              </div>
            </div>
          </div>

        </div>
      </aside>
      </MarketplaceDrawer>
      </div>
    </div>
  </CoPage>
</template>
<style scoped>
/* 容器查询的参照物必须是列布局的「祖先」：容器查询无法给容器自身套规则，
 * 所以 grid 单独放在 .list-page__grid 里，窄宽度才真能折成单列。 */
.list-page {
  position: relative;
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
  container-type: inline-size;
}

.list-page__grid {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: minmax(0, 7fr) minmax(240px, 3fr);
  gap: var(--copper-space-4);
  align-items: stretch;
}

/* 按钮定位在结果视口，不跟随列表滚动或导航宽度。 */
.list-page__result-pane {
  --market-back-to-top-size: 52px;
  --market-back-to-top-inset: var(--copper-space-3);
  position: relative;
  display: grid;
  grid-template: minmax(0, 1fr) / minmax(0, 1fr);
  min-width: 0;
  min-height: 0;
}

.list-page__results {
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  padding-right: 2px;
}

.list-page__results--back-to-top {
  padding-block-end: calc(var(--market-back-to-top-size) + 2 * var(--market-back-to-top-inset));
}

.list-page__refresh {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  border: none;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.list-page__refresh:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

/* ---------------------------------------------------------------- 左：列表 */
.list-page__rows {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--copper-space-3);
}

.list-page__state {
  min-height: 40vh;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: var(--copper-space-3);
  padding: var(--copper-space-6);
}

.list-page__state-text {
  color: var(--copper-text-secondary);
}

.list-page__retry {
  height: var(--copper-control-h-sm);
  padding: 0 var(--copper-space-3);
  border: none;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  cursor: pointer;
}

.list-page__skeleton {
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  width: 100%;
  padding: var(--copper-space-3);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
}

.list-page__skeleton-thumb {
  width: 52px;
  height: 52px;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-3);
}

.list-page__skeleton-lines {
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
}

.list-page__skeleton-line {
  height: 12px;
  border-radius: var(--copper-radius-xs);
  background: var(--copper-surface-3);
}

.list-page__skeleton-line--short {
  width: 60%;
}

/* 宽屏的元信息和收藏跨越全部内容行，作为一组垂直居中。
 * 卡片只用 surface 微色阶与页面底色分层，不加独立阴影、不描边。 */
.content-card {
  display: grid;
  position: relative;
  --market-thumb-size: 100px;
  grid-template-columns: var(--market-thumb-size) minmax(0, 1fr) minmax(96px, 22%);
  grid-template-areas:
    "thumb title aside"
    "thumb desc  aside"
    "thumb tags  aside";
  grid-template-rows: 26px minmax(0, 1fr) 20px;
  block-size: 140px;
  align-items: start;
  column-gap: 14px;
  row-gap: 6px;
  width: 100%;
  min-width: 0;
  padding: 20px 16px;
  text-align: left;
  background: var(--copper-material-card);
  border: none;
  border-radius: var(--copper-radius-card);
  box-shadow: none;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .content-card:hover { background-color: var(--copper-material-card-hover); }
}

.content-card:hover .content-card__name {
  text-decoration: underline;
  text-underline-offset: 3px;
}

.content-card__thumb {
  grid-area: thumb;
  display: flex;
  align-items: center;
  justify-content: center;
  width: var(--market-thumb-size);
  height: var(--market-thumb-size);
  border-radius: var(--copper-radius-lg);
  background: var(--copper-surface-2);
  overflow: hidden;
}

.content-card__thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.content-card__thumb-fallback {
  color: var(--copper-text-secondary);
}

.content-card__title-row {
  grid-area: title;
  display: flex;
  align-items: center;
  min-block-size: 26px;
  gap: 6px;
  min-width: 0;
}

.content-card__name {
  flex: 0 1 auto;
  min-width: 0;
  color: var(--copper-text);
  text-decoration: none;
  font-family: var(--copper-font-display);
  font-size: var(--copper-type-section-title);
  font-weight: var(--copper-weight-bold);
  line-height: var(--copper-leading-tight);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.content-card__name::after {
  content: "";
  position: absolute;
  inset: 0;
  border-radius: inherit;
}
.content-card:has(:focus-visible) { background-color: var(--copper-material-card-hover); }
.content-card:active { background-color: var(--copper-material-card-pressed); }
.content-card__badges {
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
  flex-wrap: nowrap;
  min-width: 0;
  max-width: 55%;
  overflow: hidden;
}
.content-card__badges :deep(.co-badge) { white-space: nowrap; }
.content-card__aside {
  grid-area: aside;
  align-self: stretch;
  justify-content: space-between;
  min-width: 0;
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 4px;
}
.content-card__favorite {
  position: relative;
  z-index: 1;
}
.list-page__grid--drawer .list-page__rows { gap: 6px; }
.list-page__grid--drawer .content-card {
  --market-thumb-size: 46px;
  grid-template-columns: var(--market-thumb-size) minmax(0, 1fr) minmax(0, 26%);
  grid-template-areas: "thumb title aside" "thumb desc aside" "thumb tags aside";
  grid-template-rows: 20px 16px 16px;
  block-size: 72px;
  align-content: center;
  gap: 2px 8px;
  padding: 6px 8px;
}
.list-page__grid--drawer .content-card__thumb { align-self: center; }
.list-page__grid--drawer .content-card__title-row { min-block-size: 0; }
.list-page__grid--drawer .content-card__name { font-size: var(--copper-font-size-md); }
.list-page__grid--drawer .content-card__badges { flex: 0 0 auto; max-width: 50%; }
.list-page__grid--drawer .content-card__badges :deep(.co-badge) {
  font-size: var(--copper-font-size-xs);
  padding: 0 5px;
}
.list-page__grid--drawer .content-card__desc {
  font-size: var(--copper-font-size-sm);
  -webkit-line-clamp: 1;
}
.list-page__grid--drawer .content-card__tags,
.list-page__grid--drawer .content-card__tag { height: 16px; line-height: 16px; }
.list-page__grid--drawer .content-card__aside {
  flex-direction: row;
  justify-content: flex-end;
  align-items: center;
}
.list-page__grid--drawer .content-card__meta {
  flex: 1 1 auto;
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  justify-items: end;
  gap: 3px 7px;
  font-size: var(--copper-font-size-xs);
}
.list-page__grid--drawer .content-card__meta-item { min-width: 0; }
.list-page__grid--drawer .content-card__meta-item:last-child { grid-column: 1 / -1; }
.list-page__grid--drawer .content-card__favorite { flex-shrink: 0; }

/* 竖屏优先留出标题宽度，右侧采用两行简要数据。 */
@media (max-width: 580px) {
  .list-page__grid--drawer .content-card { grid-template-columns: 40px minmax(0, 1fr) minmax(66px, 29%); --market-thumb-size: 40px; }
  .list-page__grid--drawer .content-card__meta { grid-template-columns: minmax(0, 1fr); }
  .list-page__grid--drawer .content-card__meta-item:first-child { display: none; }
}

.content-card__desc {
  grid-area: desc;
  min-width: 0;
  min-height: 0;
  max-block-size: 100%;
  overflow-wrap: anywhere;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
  color: var(--copper-text-secondary);
  font-size: var(--copper-type-body);
  line-height: 1.3;
}

/* 标签行保留原来的 20px 高度，只裁切标签。 */
.content-card__tags {
  grid-area: tags;
  height: 20px;
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
  overflow: hidden;
}

.content-card__tag {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  height: 20px;
  padding: 0 8px;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  text-transform: capitalize;
}

.content-card__tag:not(.content-card__tag--more) {
  display: block;
  flex: 0 1 auto;
  min-width: 0;
  line-height: 20px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* 右列：三项元信息纵向排列，和星标一起居中。 */
.content-card__meta {
  max-width: 100%;
  min-width: 0;
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  justify-content: center;
  gap: 5px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-md);
  line-height: var(--copper-leading-tight);
}

.content-card__meta-item {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  max-width: 100%;
}

.content-card__meta-item :deep(svg) {
  flex: 0 0 auto;
}

.content-card__meta-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* ---------------------------------------------------------------- 右栏 */
.rail {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  min-width: 0;
  min-height: 0;
  /* 顶满高度：卡片撑满剩余空间，筛选在自己内部滚动。 */
  height: 100%;
}

.rail__search-form {
  display: flex;
  flex-direction: column;
  flex-shrink: 0;
  gap: var(--copper-space-2);
}

/* 搜索框：独立组件，不套卡片。 */
.rail__search {
  position: relative;
  display: flex;
  align-items: center;
  height: 44px;
  padding: 0 var(--copper-space-3) 0 38px;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface);
  box-shadow: var(--copper-shadow-card);
}

.rail__search:focus-within {
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--copper-accent) 40%, transparent);
}

.rail__search-icon {
  position: absolute;
  left: var(--copper-space-3);
  color: var(--copper-text-secondary);
  pointer-events: none;
}

.rail__search-input {
  width: 100%;
  height: 100%;
  border: none;
  outline: none;
  background: transparent;
  color: var(--copper-text);
  font-family: inherit;
  font-size: var(--copper-font-size-md);
}

/* 搜索按钮：同样是独立组件。 */
.market-pager {
  --co-pager-current-bg: var(--copper-accent-action-bg);
  --co-pager-current-fg: var(--copper-accent-action-fg);
}

.rail__go {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 40px;
  padding: 0 var(--copper-space-4);
  border: none;
  border-radius: var(--copper-radius-full);
  background: var(--copper-accent-action-bg);
  color: var(--copper-accent-action-fg);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.rail__go:active {
  background-image: none;
  transform: translateY(1px);
}

.rail__go:hover {
  box-shadow: var(--copper-shadow-subtle);
}

/* 卡片：顶部翻页，下面平铺筛选。 */
.rail__card {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  /* 抽屉空间紧：组间距与内边距各收一档，胶囊区不再显得空旷。 */
  gap: var(--copper-space-2);
  padding: var(--copper-space-2) var(--copper-space-3);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  box-shadow: var(--copper-shadow-card);
}

.rail__pager :deep(.co-pager) {
  padding-top: 0;
  align-items: flex-start;
  gap: var(--copper-space-1);
}

.rail__pager :deep(.co-pager__summary) {
  display: none;
}

/* 筛选栏：平铺，内容多了在卡片内滚动。 */
.rail__filters {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  overflow-y: auto;
  overscroll-behavior: contain;
  padding-right: 2px;
}

.filter-group {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-1);
  min-width: 0;
}

.filter-group__label {
  color: var(--copper-text-disabled);
  font-size: var(--copper-font-size-xs);
}

.filter-group__chips {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px;
}

/* 版本线的行标题：占满一整行强制换行，后面的 chip 自然落到下一行。 */
.filter-group__line {
  flex: 0 0 100%;
  margin-top: 2px;
  padding-left: 2px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  font-weight: 600;
  letter-spacing: 0.02em;
}

.filter-group__line:first-of-type {
  margin-top: 0;
}

.chip {
  height: 24px;
  padding: 0 9px;
  border: none;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-2);
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-xs);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.chip:hover {
  background: var(--copper-surface-3);
  color: var(--copper-text);
}

.chip--active {
  background: color-mix(in srgb, var(--copper-accent) 20%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 75%, var(--copper-text));
  font-weight: 600;
}

.chip--tag {
  text-transform: capitalize;
}

/* 版本折叠开关：和普通 chip 同高，用强调色淡底区分「动作」与「选项」，
   避免被误认为某个游戏版本。 */
.chip--toggle {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  background: color-mix(in srgb, var(--copper-accent) 10%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 82%, var(--copper-text));
}

.chip--toggle:hover {
  background: color-mix(in srgb, var(--copper-accent) 12%, transparent);
  color: color-mix(in srgb, var(--copper-accent) 92%, var(--copper-text));
}

.chip__count {
  font-size: 10px;
  font-weight: 600;
  opacity: 0.75;
}

.filter-group__hint {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.filter-group__hint--error {
  color: var(--copper-danger);
}

.filter-group__retry {
  border: none;
  background: transparent;
  color: var(--copper-accent-text);
  font-size: var(--copper-font-size-xs);
  cursor: pointer;
  text-decoration: underline;
}

.rail__reset {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  height: 30px;
  border: none;
  border-radius: var(--copper-radius-md);
  background: transparent;
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-xs);
  cursor: pointer;
}

.rail__reset:hover:not(:disabled) {
  color: var(--copper-text);
  background: var(--copper-hover);
}

.rail__reset:disabled {
  opacity: 0.4;
  cursor: default;
}

/* 电脑端结果区左下角；移动端结果区右下角。 */
.list-page__back-to-top {
  position: absolute;
  z-index: 2;
  left: var(--market-back-to-top-inset);
  bottom: var(--market-back-to-top-inset);
  display: grid;
  place-items: center;
  width: var(--market-back-to-top-size);
  height: var(--market-back-to-top-size);
  border: none;
  border-radius: 50%;
  background: var(--copper-accent);
  color: var(--copper-accent-foreground);
  box-shadow: var(--copper-shadow-card);
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    transform var(--copper-duration-fast) var(--copper-easing);
}

.list-page__back-to-top:hover {
  transform: translateY(-2px);
}

.list-page__grid--drawer {
  position: relative;
  grid-template-columns: minmax(0, 1fr);
  grid-template-rows: minmax(0, 1fr);
}

/* 筛选入口属于标题栏，不参与结果列表布局。 */
.list-page__filters-toggle {
  display: grid;
  place-items: center;
  flex: 0 0 36px;
  width: 36px;
  height: 36px;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: var(--copper-accent);
  color: var(--copper-accent-foreground);
  box-shadow: var(--copper-shadow-card);
  cursor: pointer;
}

.list-page__grid--drawer .list-page__result-pane {
  --market-back-to-top-size: 44px;
}

.list-page__grid--drawer .list-page__back-to-top {
  left: auto;
  right: var(--market-back-to-top-inset);
}

.list-page__footer {
  min-width: 0;
  display: flex;
  justify-content: center;
}

.list-page__footer > :deep(.co-pager) {
  width: min(100%, 420px);
  min-width: 0;
  padding-top: 0;
}

.rail--drawer {
  height: auto;
}

.rail--drawer .rail__card {
  padding: 0;
  background: transparent;
  box-shadow: none;
}

.rail--drawer .rail__filters {
  overflow: visible;
}

.rail--drawer .chip,
.rail--drawer .rail__go {
  min-height: 44px;
  height: auto;
}

.rail--drawer .rail__search-input {
  min-width: 0;
  font-size: max(16px, var(--copper-font-size-md));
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
