<script setup lang="ts">
// 内容详情页。
//
// 布局（V3 骨架）：主栏 + 右侧「本页」导航。
// - 主栏：一张信息卡（缩略图 / 名称 / 描述 / 作者 / 徽标 / 适配版本 / 说明文档）+ 版本区；
// - 副栏：版本分组锚点，点击展开对应分组并滚动到它；吸顶，长文档滚动时仍可跳转；
// - 版本区：每个游戏版本（大版本）一张可折叠卡片，默认折叠，展开后列出该版本下的文件。
//
// 文件卡片整卡可点击：CF 直接投递下载、lip 走安装确认弹窗；点击后由点击坐标发出圆点，
// 沿抛物线飞向左侧「下载中心」图标，到达时触发水波纹提示。

import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import { onBeforeRouteLeave, useRoute, useRouter } from "vue-router";
import { openUrl as openExternal } from "@tauri-apps/plugin-opener";
import CoContentIcon from "../../components/ui/CoContentIcon.vue";
import CoVersionCube from "../../components/ui/CoVersionCube.vue";
import { contentAuthorAvatar } from "./contentIcon";
import {
  ExternalLink,
  ImageIcon,
  Layers,
  Sun,
  Puzzle,
  CalendarClock,
  Download,
  HardDrive,
  LoaderCircle,
  AlertTriangle,
  Link2,
  ChevronRight,
  ListTree,
  Map as MapIcon,
} from "@lucide/vue";

import { useI18n } from "../../i18n";
import { showToast, showActionToast } from "../../composables/useToast";
import { useSettings } from "../../composables/useSettings";
import { flyToDownloads } from "../../composables/useDownloadFeedback";
import { packSubmit } from "../../api/download";
import { useDownloads } from "../../composables/useDownloads";
import { homeVersionsList, type VersionView } from "../../api/home";
import TipsRotator from "../../components/TipsRotator.vue";
import CoPage from "../../components/layout/CoPage.vue";
import CoSplitLayout from "../../components/layout/CoSplitLayout.vue";
import CoBadge from "../../components/ui/CoBadge.vue";
import CoSegmented from "../../components/ui/CoSegmented.vue";
import {
  sourceBadgeLabel,
  sourceBadgeTone,
  typeBadgeLabel,
  typeBadgeTone,
  releaseBadgeLabel,
} from "./badges";
import { detailCrumbTitle } from "./detailCrumb";
import RailToc from "./RailToc.vue";
// 安装整合包复用游戏安装的命名弹窗：实例名交互与判定只有一套。
import InstanceNameDialog from "../game-download/InstanceNameDialog.vue";
import type { PackDialogContext } from "../game-download/pack-dialog";
import MarketplaceDrawer from "./MarketplaceDrawer.vue";
import FavoriteButton from "./FavoriteButton.vue";
import { currentPlatform, usePlatform } from "../../composables/usePlatform";
import { renderReadme, repositoryDocumentLink, type ReadmeFormat } from "./readme";
import TranslationAction from "../../components/TranslationAction.vue";
import CoSkeleton from "../../components/ui/CoSkeleton.vue";
import { useTranslation } from "../../composables/useTranslation";
import { translationDocument } from "../../services/translation";
import {
  cachedContentFileStats,
  contentDownloadFileStats,
  contentDownloadDetail,
  type ContentFileStats,
  contentDownloadReadme,
  contentDownloadRepositoryDocument,
  contentDownloadDownload,
  contentDownloadPlan,
  contentDownloadArkeStatus,
  contentDownloadLipEnv,
  contentDownloadLipInstall,
  packPreview,
  formatBytes,
  type ContentDetail,
  type ContentFile,
  type LipEnv,
} from "./api";

const MB_KEY = "module.content-download";
const KB = `${MB_KEY}.detail`;

/** 下载中心的稳定 id（见 components/SideNav.vue）。 */


const route = useRoute();
const router = useRouter();
const { t, locale } = useI18n();
const downloads = useDownloads();
const settings = useSettings();

const detail = ref<ContentDetail | null>(null);
const readmeHtml = ref<string | null>(null);
const linkedHtml = ref<string | null>(null);
const linkedLoading = ref(false);
const linkedError = ref(false);
const documentPath = computed(() => typeof route.query.doc === "string" ? route.query.doc : "");
const documentReference = computed(() => typeof route.query.ref === "string" ? route.query.ref : "HEAD");
const documentTitle = computed(() => documentPath.value.split("/").pop() ?? "");
const activeReadmeHtml = computed(() => documentPath.value ? linkedHtml.value : readmeHtml.value);
/** 只表示文档（readme 等）是否还在加载，不参与详情与版本列表的显示。 */
const readmeLoading = ref(false);
interface DetailDocument { key: string; label: string; html: string }
const documents = ref<DetailDocument[]>([]);
/** 文档拉取失败：面板里给出重试入口，不拖垮版本列表。 */
const docsError = ref(false);
/** 默认落在版本页：版本列表是下载/安装入口，等文档毫无意义。 */
const activeDetailTab = ref("versions");
const documentPanelRef = ref<HTMLElement | null>(null);
const detailRoot = ref<HTMLElement | null>(null);

/** 整合包安装弹窗：默认装目录里的最新稳定版本。 */
const packDialogOpen = ref(false);
/** 预览准备中（下载并解析 .bepack），按钮据此给出反馈。 */
const packPreparing = ref(false);
const packContext = ref<PackDialogContext | null>(null);
const packInstallVersion = computed(() => {
  const versions = detail.value?.pack?.versions ?? [];
  if (!versions.length) return null;
  return versions.find((version) => !version.version.includes("-")) ?? versions[0];
});

/** 目录 id 从跨源 id 里取：`bedrockmod:<pack_id>`。 */
function packId(): string {
  const id = detail.value?.item.id ?? "";
  return id.startsWith("bedrockmod:") ? id.slice("bedrockmod:".length) : id;
}

/**
 * 打开安装弹窗：先让后端解析包（游戏版本、加载器、资源数、推荐实例名），
 * 再交给游戏安装的命名弹窗；确认后走内核安装队列。
 */
async function openPackInstall(version?: string) {
  const target = version ?? packInstallVersion.value?.version;
  if (!target || packPreparing.value) return;
  packPreparing.value = true;
  try {
    // 只读目录：命名弹窗立刻出现，包在确认后才下载与解析。
    const preview = await packPreview({ packId: packId(), version: target });
    packContext.value = {
      packId: preview.packId,
      version: preview.version,
      suggestedInstance: preview.suggestedInstance,
    };
    packDialogOpen.value = true;
  } catch (error) {
    showToast(String(error).replace(/^Error:\s*/, ""), "error");
  } finally {
    packPreparing.value = false;
  }
}

/** 确认后直接投递：关窗即进下载中心，与常规安装一致。 */
function installPack(instance: string) {
  const context = packContext.value;
  if (!context) return;
  const title = detail.value?.item.name ?? instance;
  void packSubmit({ kind: "pack_install", packId: context.packId, version: context.version, instance, title })
    .then((job) => downloads.upsertJob(job))
    .catch((error) => showToast(String(error).replace(/^Error:\s*/, ""), "error"));
}
const { isMobile: drawerMode } = usePlatform();
/** 安卓端 Arke 以预加载原生模块安装，LIP 页面在那里不可用。 */
const isAndroid = computed(() => currentPlatform() === "android-arm64");
const tocOpen = ref(false);
watch(drawerMode, () => { tocOpen.value = false; });
onBeforeRouteLeave(() => { tocOpen.value = false; });
const translation = useTranslation();
const { busy: translationBusy, translated: showTranslation, error: translationError } = translation;
const translatedReadme = ref<string | null>(null);
const displayedReadme = computed(() => showTranslation.value ? translatedReadme.value ?? activeReadmeHtml.value : activeReadmeHtml.value);
// Commit the header and document from the same operation snapshot, never global slots.
const translatedHeader = ref<{ name: string; description: string } | null>(null);
const displayedName = computed(() => showTranslation.value ? translatedHeader.value?.name ?? detail.value?.item.name ?? "" : detail.value?.item.name ?? "");
const displayedDescription = computed(() => showTranslation.value ? translatedHeader.value?.description ?? detail.value?.item.description ?? "" : detail.value?.item.description ?? "");
watch(displayedName, name => { detailCrumbTitle.value = name; }, { flush: "sync" });
let translationSeq = 0;
function resetTranslation() {
  ++translationSeq;
  translation.reset();
  translatedReadme.value = null;
  translatedHeader.value = null;
}
async function toggleTranslation() {
  if (translationBusy.value || showTranslation.value) { resetTranslation(); return; }
  const currentDetail = detail.value;
  if (!currentDetail) return;
  const seq = ++translationSeq;
  const sourceHtml = activeReadmeHtml.value;
  const document = translationDocument(sourceHtml ?? "");
  const fields = { name: 0, description: 1, document: 2 } as const;
  const source = [currentDetail.item.name, currentDetail.item.description ?? "", ...document.texts];
  const isCurrent = () => seq === translationSeq && detail.value === currentDetail && activeReadmeHtml.value === sourceHtml;
  const publish = (values: string[]) => {
    if (!isCurrent()) return;
    if (values.length !== source.length) throw new Error("translation.invalid_response");
    // Render before publishing either field so a failed document cannot commit a header.
    const html = sourceHtml ? document.render(values.slice(fields.document)) : null;
    translatedHeader.value = {
      name: values[fields.name].trim() ? values[fields.name] : currentDetail.item.name,
      description: values[fields.description].trim() ? values[fields.description] : currentDetail.item.description ?? "",
    };
    translatedReadme.value = html;
  };
  await translation.run(source, publish);
}
const loading = ref(true);
const error = ref<string | null>(null);
const lipEnv = ref<LipEnv | null>(null);

/** 页面骨架实例：正文的滚动容器在 CoPage 上（目录高亮以它为参照）。 */
const pageRef = ref<InstanceType<typeof CoPage> | null>(null);
/** 扁平化后的目录（带层级用于缩进）。 */
const tocFlat = ref<Array<{ id: string; text: string; level: number }>>([]);


/** 传给轨道目录的条目（正文标题 → { id, label, depth }）。 */
const tocItems = computed(() =>
  tocFlat.value.map((item) => ({ id: item.id, label: item.text, depth: item.level })),
);
/** 正文的滚动容器：CoPage 挂载后才能拿到。 */
const scrollEl = computed(() => pageRef.value?.bodyEl ?? null);
/** 导航条目 = 固定概览 + 当前标签面板的标题与正文目录。 */
const railItems = computed(() => [
  { id: "cd-sec-info", label: t(KB + ".sectionInfo"), depth: 0 },
  ...(activeDetailTab.value === "versions" ? [
    { id: "cd-sec-versions", label: t(KB + ".sectionVersions"), depth: 0 },
    ...versionTree.value.map((group, index) => ({ id: "cd-version-" + index, label: group.branch, depth: 1 })),
  ] : !documentLoading.value && activeDocument.value ? [
    { id: "cd-sec-doc-" + activeDocument.value.key, label: activeTabLabel.value, depth: 0 },
    ...tocItems.value.map((item) => ({ ...item, depth: item.depth + 1 })),
  ] : []),
]);


/**
 * 从渲染后的正文里解析标题层级，顺便给每个标题写 id。
 *
 * 事后读 DOM 而不是提前扫 HTML 字符串：v-html 渲染的就是这份 HTML，
 * 直接读 DOM 拿到的是「实际显示出来」的标题，不会和被过滤掉的内容对不上。
 */
async function buildToc() {
  await nextTick();
  tocFlat.value = [];
  const root = documentPanelRef.value?.querySelector<HTMLElement>(".cd-doc");
  if (activeDetailTab.value === "versions") return;
  if (!root) return;
  // GitHub-style fragment slugs stay separate from the IDs used by RailToc.
  const used = new Set<string>();
  root.querySelectorAll<HTMLElement>("h1,h2,h3,h4,h5,h6").forEach((heading) => {
    const base = (heading.textContent ?? "").trim().toLowerCase()
      .replace(/[^\p{L}\p{N}\p{M} _-]/gu, "").replace(/ /g, "-");
    let slug = base;
    for (let suffix = 1; used.has(slug); suffix++) slug = `${base}-${suffix}`;
    used.add(slug);
    heading.dataset.docAnchor = slug;
  });
  // CurseForge 的描述里大量用标题标签排版整段文字，原样收进目录就是一堆段落。
  // 这里只认「像标题的标题」：长度受控、不以句末标点结尾；层级收敛到 h1~h3。
  const headings = Array.from(root.querySelectorAll<HTMLElement>("h1,h2,h3")).filter((el) => {
    const text = (el.textContent ?? "").trim();
    if (!text) return false;
    if (text.length > 48) return false;
    if (/[。！？；.?!;]$/.test(text)) return false;
    return true;
  });
  if (headings.length === 0) return;
  const items: Array<{ id: string; text: string; level: number }> = [];
  headings.forEach((el, index) => {
    const id = `cd-doc-${encodeURIComponent(activeDetailTab.value)}-${index}`;
    el.id = id;
    el.classList.add("cd-doc__heading");
    items.push({
      id,
      text: (el.textContent ?? "").trim(),
      level: Number(el.tagName.substring(1)) - 1,
    });
  });
  tocFlat.value = items;
}

/** 已展开的版本分组（键为分组名）。默认全部折叠。 */
const expanded = ref<Set<string>>(new Set());

// 安装确认弹窗状态。
const installing = ref(false);
const installFile = ref<ContentFile | null>(null);
const installRunning = ref(false);

/**
 * 桌面 LL 模组（lip）：走 lipd 安装确认弹窗。
 *
 * 安卓 LL 模组（`lla`）**不是** lip：lipd 在安卓不可用，它走目录直链下载
 * + 后端解包落位，因此不进 lip 环境探测分支（见 docs/模块/内容下载/设计.md
 * 安卓章节）。两者都要确认目标版本，所以共用同一个弹窗。
 */
const isLip = computed(() => detail.value?.item.source === "lip");
/** 光影包：落点与前置依赖都和其它内容不同（由 Arke 加载）。 */
const isShader = computed(() => detail.value?.item.contentType === "shader");
const isLla = computed(() => detail.value?.item.source === "lla");
/** 需要确认目标版本的来源（lip 安装 / 安卓模组安装）。 */
const needsTargetConfirm = computed(() => isLip.value || isLla.value);

/** lip 安装目标版本（`launch.default_version`，与后端解析口径一致）。 */
const targetVersion = ref("");
const targetFolder = ref("");
const targetCandidates = ref<VersionView[]>([]);

async function resolveTargetVersion() {
  const selected = settings.get<string>("launch.default_version", "").trim();
  const versions = await homeVersionsList();
  const candidates = isLla.value ? versions.filter((version: VersionView) => version.is_android) : versions;
  targetCandidates.value = candidates;
  const current = candidates.find((version: VersionView) => version.name === selected) ?? candidates[0];
  targetVersion.value = current?.name ?? "";
  targetFolder.value = current?.folder ?? "";
}
/** 弹窗展示的目标描述：无默认版本时明确提示，避免「默认版本目录」这种含糊说法。 */
const targetLabel = computed(
  () => targetVersion.value || t(`${KB}.noVersionTarget`),
);

/** lip 安装错误码 → 本地化提示键（未知码回退后端原文）。 */


function typeIcon(ct: string) {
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

/** 保留整行点击动作的提示，不占用元数据列。 */
const pickHint = computed(() =>
  needsTargetConfirm.value ? t(`${KB}.install`) : t(`${KB}.download`),
);
const fileDateFormat = computed(() => new Intl.DateTimeFormat(locale.value, {
  year: "numeric", month: "2-digit", day: "2-digit",
}));
const fileCountFormat = computed(() => new Intl.NumberFormat(locale.value));
const fileStatsLoading = ref(false);
const fileStats = shallowRef(new Map<string, ContentFileStats>());
const missingFileStat = computed(() => t(`${KB}.fileStatUnavailable`));

function fileDate(value?: string): string {
  if (!value) return "";
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "" : fileDateFormat.value.format(date);
}
const versionStats = computed(() => new Map(detail.value?.files.map((file) => {
  const stats = fileStats.value.get(file.id);
  const timestamp = stats?.publishedAtHint || file.publishedAtHint;
  const count = stats?.downloadCount ?? file.downloadCount;
  const bytes = stats?.size || file.size;
  return [file.id, {
    timestamp,
    date: fileDate(timestamp),
    downloads: count == null ? null : fileCountFormat.value.format(count),
    size: bytes > 0 ? formatBytes(bytes) : null,
  }] as const;
})));

/** 版本号 → 分层键：取前两段（1.21.0.3 → 1.21）；没有数字段时归入「其他」。 */
function versionBranch(version: string): string {
  const parts = version.split(/[^0-9]+/).filter(Boolean);
  if (parts.length >= 2) return parts[0] + "." + parts[1];
  if (parts.length === 1) return parts[0];
  return t(KB + ".otherVersions");
}

/** 大版本在前：1.21 排在 1.9 前面（逐段数值比较，不做字符串比较）。 */
function compareBranch(a: string, b: string): number {
  const pa = a.split(".").map((n) => Number.parseInt(n, 10));
  const pb = b.split(".").map((n) => Number.parseInt(n, 10));
  const len = Math.max(pa.length, pb.length);
  for (let i = 0; i < len; i += 1) {
    const x = Number.isFinite(pa[i]) ? pa[i] : 0;
    const y = Number.isFinite(pb[i]) ? pb[i] : 0;
    if (x !== y) return y - x;
  }
  return 0;
}

/** 版本树：顶层是版本号前两段，叶子是该分支下的全部文件。 */
/** 安卓原生模组（安卓目录来源）：详情只显示适配当前实例的版本。 */
const isAndroidLl = computed(() => isAndroid.value && isLla.value);
const detailGameVersion = ref("");

/** 先匹配完整版本，再按数字段优先比较主版本、次版本和补丁的距离。 */
function versionDistance(version: string, target: string): number[] {
  const parse = (value: string) => /^v?(\d+(?:\.\d+)*)(?:[-+].*)?$/i.exec(value.trim())?.[1]
    .split(".").map(Number);
  const a = parse(version);
  const b = parse(target);
  if (!a || !b) return [2];
  return [version === target ? 0 : 1, ...Array.from({ length: Math.max(a.length, b.length) },
    (_, i) => Math.abs((a[i] ?? 0) - (b[i] ?? 0)))];
}

function compareVersionDistance(a: string, b: string, target: string): number {
  const left = versionDistance(a, target);
  const right = versionDistance(b, target);
  for (let i = 0; i < Math.max(left.length, right.length); i += 1) {
    const difference = (left[i] ?? 0) - (right[i] ?? 0);
    if (difference) return difference;
  }
  return 0;
}

const versionTree = computed<{ branch: string; files: ContentFile[] }[]>(() => {
  const d = detail.value;
  if (!d) return [];
  const map = new Map<string, ContentFile[]>();
  // 安卓原生模组：只列与当前实例版本兼容的版本，做到「能看见就一定能用」。
  // 未声明版本的文件按兼容处理，与后端判断一致。
  const target = detailGameVersion.value;
  const files = isAndroidLl.value && target
    ? d.files.filter((file) => !file.gameVersions.length || file.gameVersions.includes(target))
    : d.files;
  for (const file of files) {
    // LIP package versions describe the mod, not Minecraft. One file may support
    // several game versions; expose it under each authoritative target.
    const keys = isLip.value
      ? [...new Set(file.gameVersions.length ? file.gameVersions : [t(KB + ".unknownGameCompatibility")])]
      : [versionBranch(file.version)];
    for (const key of keys) {
      const list = map.get(key);
      if (list) list.push(file);
      else map.set(key, [file]);
    }
  }
  const groups = [...map.entries()]
    .sort((a, b) => compareBranch(a[0], b[0]))
    .map(([branch, files]) => ({ branch, files }));
  // 只移动最匹配项；其余分组保持原先版本顺序。
  if (isLip.value && !isAndroid.value && detailGameVersion.value && groups.length) {
    let best = 0;
    for (let i = 1; i < groups.length; i += 1) {
      if (compareVersionDistance(groups[i].branch, groups[best].branch, detailGameVersion.value) < 0) best = i;
    }
    if (best > 0) groups.unshift(...groups.splice(best, 1));
  }
  return groups;
});

function isExpanded(key: string): boolean {
  return expanded.value.has(key);
}

function toggleGroup(key: string) {
  const next = new Set(expanded.value);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  expanded.value = next;
}

/** readme 原文格式：CF 为 HTML 片段，lip / 安卓目录（`lla`）为 GitHub Markdown。 */
interface DetailDocument { key: string; label: string; html: string }
function normalizeDocuments(value: unknown): DetailDocument[] {
  if (typeof value === "string") return value.trim() ? [{ key: "readme", label: t(`${KB}.readme`), html: renderReadme(value, readmeFormat(detail.value?.item.source ?? "curseforge"), detail.value ? readmeBaseUrl(detail.value) : null) }] : [];
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  return value.flatMap((entry, index) => {
    if (!entry || typeof entry !== "object") return [];
    const document = entry as { key?: unknown; id?: unknown; label?: unknown; title?: unknown; content?: unknown; html?: unknown; format?: unknown };
    const raw = typeof document.content === "string" ? document.content : typeof document.html === "string" ? document.html : "";
    const key = typeof document.key === "string" ? document.key : typeof document.id === "string" ? document.id : `document-${index}`;
    const label = typeof document.label === "string" ? document.label : typeof document.title === "string" ? document.title : key;
    if (!raw.trim() || !key.trim() || !label.trim() || seen.has(key)) return [];
    seen.add(key);
    const format = document.format === "html" || document.format === "markdown"
      ? document.format
      : key === "readme" ? readmeFormat(detail.value?.item.source ?? "curseforge") : "markdown";
    const html = renderReadme(raw, format, detail.value ? readmeBaseUrl(detail.value) : null);
    return [{ key, label, html }];
  });
}

const documentItems = computed<DetailDocument[]>(() => {
  const items = documents.value.filter((item) => item.key !== "readme");
  if (displayedReadme.value) items.unshift({ key: "readme", label: t(`${KB}.readme`), html: displayedReadme.value });
  return items;
});
const showingLinkedDocument = computed(() => activeDetailTab.value === "readme" && Boolean(documentPath.value));
const documentLoading = computed(() => showingLinkedDocument.value ? linkedLoading.value : readmeLoading.value);
const documentError = computed(() => showingLinkedDocument.value ? linkedError.value : docsError.value);
const activeDocument = computed(() => documentItems.value.find((item) => item.key === activeDetailTab.value) ?? null);
/**
 * 分段选项：版本永远排第一，其后才是文档。
 *
 * 不用消息计数或文档数量做徽标，避免加载时推挤选项。
 */
const documentOptions = computed(() => [
  { value: "versions", label: t(`${KB}.versions`) },
  { value: "readme", label: t(`${KB}.readme`) },
  ...documentItems.value.filter(({ key }) => key !== "readme" && key !== "versions").map(({ key, label }) => ({
    value: key,
    label,
  })),
]);
/** 当前标签的显示名（面板 aria-label 与标题共用）。 */
const activeTabLabel = computed(() =>
  documentOptions.value.find((item) => item.value === activeDetailTab.value)?.label ?? "",
);
// 主文档标签始终可用，只有动态扩展标签消失时才回到版本页。
watch(documentOptions, (items) => {
  if (!items.some((item) => item.value === activeDetailTab.value)) activeDetailTab.value = "versions";
});

function onDocumentSwitchKeydown(event: KeyboardEvent) {
  if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
  if (!(event.currentTarget instanceof HTMLElement)) return;
  const buttons = Array.from(event.currentTarget.querySelectorAll("button:not(:disabled)"));
  const current = buttons.findIndex((button) => button === event.target);
  if (current < 0) return;
  const step = event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 1;
  const index = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 : (current + step + buttons.length) % buttons.length;
  const next = buttons[index] as HTMLButtonElement;
  event.preventDefault();
  next.focus();
  next.click();
}

function readmeFormat(src: string): ReadmeFormat {
  return src === "lip" || src === "lla" || src === "bedrockmod" ? "markdown" : "html";
}

/** readme 相对资源基准地址（GitHub 仓库优先）。 */
function readmeBaseUrl(d: ContentDetail): string | null {
  return d.repoUrl || d.projectUrl || null;
}

/** 详情请求序号：同一组件实例内切 id 时，丢弃过期响应。 */
let loadSeq = 0;

/** 写入文档列表：详情就绪后才可调用，渲染依赖来源格式与仓库基准地址。 */
function applyDocuments(raw: unknown) {
  documents.value = normalizeDocuments(raw);
  const readme = documents.value.find((item) => item.key === "readme");
  readmeHtml.value = readme?.html ?? null;
}

/** 版本默认展开首分支；分支下的文件总量很少时全展开，避免整页折叠。 */
function openInitialVersions() {
  const groups = versionTree.value;
  if (!groups.length) return;
  const totalFiles = groups.reduce((sum, group) => sum + group.files.length, 0);
  expanded.value = new Set(!isLip.value && totalFiles <= 8 ? groups.map((group) => group.branch) : [groups[0].branch]);
}

async function load() {
  tocOpen.value = false;
  const seq = ++loadSeq;
  positionedDocument = null;
  resetTranslation();
  readmeHtml.value = null;
  documents.value = [];
  docsError.value = false;
  activeDetailTab.value = route.query.tab === "versions" ? "versions" : route.query.tab === "readme" || documentPath.value ? "readme" : "versions";
  readmeLoading.value = true;
  loading.value = true;
  error.value = null;
  expanded.value = new Set();
  detailGameVersion.value = "";
  detail.value = null;
  fileStats.value = new Map();
  fileStatsLoading.value = false;
  tocFlat.value = [];
  // 先清空面包屑末级：上一个内容的名字绝不能留在新页面上。
  detailCrumbTitle.value = "";
  const id = String(route.params.id ?? "");
  // 加载器本体不属于内容市场：即使通过旧链接 / 手输路由进入，也不发起详情与安装。
  const normalizedId = id
    .replace(/^lip:/i, "")
    .split("#")[0]
    .replace(/^https?:\/\//i, "")
    .replace(/^github\.com\//i, "")
    .trim()
    .toLowerCase();
  if (normalizedId === "levilamina" || normalizedId === "liteldev/levilamina") {
    readmeLoading.value = false;
    loading.value = false;
    error.value = t(`${KB}.levilaminaManaged`);
    return;
  }
  // 文档与详情同时发起：文档再慢也只影响文档页，版本列表在详情到达后立刻渲染。
  const documentsPromise = contentDownloadReadme(id, locale.value);
  const needsLocalVersions = isAndroid.value ? id.startsWith("lla:") : id.startsWith("lip:");
  const localVersions = needsLocalVersions ? homeVersionsList().catch(() => []) : undefined;
  try {
    const data = await contentDownloadDetail(id);
    if (seq !== loadSeq) return;
    if ((data.item.source === "lip" && !isAndroid.value) || (data.item.source === "lla" && isAndroid.value)) {
      const selected = settings.get<string>("launch.default_version", "").trim();
      const versions = await (localVersions ?? homeVersionsList().catch(() => []));
      if (seq !== loadSeq) return;
      const candidates = isAndroid.value ? versions.filter((version) => version.is_android) : versions;
      detailGameVersion.value = (candidates.find((version) => version.name === selected) ?? candidates[0])?.game_version.trim() ?? "";
    }
    detail.value = data;
    // 面包屑末级取当前内容名（响应式引用，见 detailCrumb.ts）。
    detailCrumbTitle.value = data.item.name;
    if (data.item.source === "lip") {
      contentDownloadLipEnv().then((env) => (lipEnv.value = env)).catch(() => null);
    }
    openInitialVersions();
    if (["lip", "lla", "bedrockmod"].includes(data.item.source) && data.files.length) {
      const cached = cachedContentFileStats(id, data.files);
      if (cached) {
        fileStats.value = cached;
      } else {
        fileStatsLoading.value = true;
        void contentDownloadFileStats(id, data.files).then((stats) => {
          if (seq === loadSeq) fileStats.value = stats;
        }).catch(() => { /* Stats are optional and may be unavailable. */ }).finally(() => {
          if (seq === loadSeq) fileStatsLoading.value = false;
        });
      }
    }
  } catch (e) {
    if (seq === loadSeq) error.value = String(e);
  } finally {
    if (seq === loadSeq) loading.value = false;
  }
  // 详情失败时不渲染文档面板，但请求仍要收掉，避免悬挂的连接。
  if (seq !== loadSeq) {
    void documentsPromise.catch(() => null);
    return;
  }
  try {
    const raw = await documentsPromise;
    if (seq !== loadSeq) return;
    applyDocuments(raw);
  } catch {
    if (seq === loadSeq) {
      readmeHtml.value = null;
      documents.value = [];
      docsError.value = true;
    }
  } finally {
    if (seq === loadSeq) readmeLoading.value = false;
  }
  // 加载态退出后才能从实际正文读取标题。
  await buildToc();
}

/** 文档单独重试：失败面板上的按钮用，不动已经渲染好的详情与版本列表。 */
async function reloadDocuments() {
  if (showingLinkedDocument.value) { await loadLinkedDocument(); return; }
  if (!detail.value) return;
  const seq = loadSeq;
  readmeLoading.value = true;
  docsError.value = false;
  try {
    const raw = await contentDownloadReadme(String(route.params.id ?? ""), locale.value);
    if (seq !== loadSeq) return;
    applyDocuments(raw);
  } catch {
    if (seq === loadSeq) {
      readmeHtml.value = null;
      documents.value = [];
      docsError.value = true;
    }
  } finally {
    if (seq === loadSeq) readmeLoading.value = false;
  }
  await buildToc();
}


let linkedLoadSeq = 0;
async function loadLinkedDocument() {
  const seq = ++linkedLoadSeq;
  const project = detail.value;
  const path = documentPath.value;
  const reference = documentReference.value;
  linkedHtml.value = null;
  linkedError.value = false;
  linkedLoading.value = Boolean(path && project);
  if (!path || !project) return;
  const id = String(route.params.id ?? "");
  const isCurrent = () => seq === linkedLoadSeq && detail.value === project
    && documentPath.value === path && documentReference.value === reference;
  try {
    const raw = await contentDownloadRepositoryDocument(id, reference, path);
    if (!isCurrent()) return;
    const html = renderReadme(raw, "markdown", readmeBaseUrl(project), { path, reference });
    if (!html.trim()) { linkedError.value = true; return; }
    linkedHtml.value = html;
  } catch {
    if (isCurrent()) linkedError.value = true;
  } finally {
    if (isCurrent()) linkedLoading.value = false;
  }
}

function selectDetailTab(tab: string) {
  activeDetailTab.value = tab;
  if (tab === "readme" || route.query.tab || documentPath.value) {
    void router.replace({ query: { ...route.query, tab: tab === "versions" ? "versions" : tab }, hash: tab === "readme" ? route.hash : "" });
  }
}

function showMainReadme() {
  void router.push({ query: { ...route.query, tab: "readme", doc: undefined, ref: undefined }, hash: "" });
}

async function onDocumentLink(event: MouseEvent) {
  const link = event.target instanceof Element ? event.target.closest<HTMLAnchorElement>("a[href]") : null;
  if (!link || event.defaultPrevented) return;
  event.preventDefault();
  const href = link.getAttribute("href") ?? "";
  if (href.startsWith("#")) {
    let anchor: string;
    try { anchor = decodeURIComponent(href.slice(1)); } catch { return; }
    if (activeDetailTab.value !== "readme") { scrollToDocument(anchor); return; }
    const hash = anchor ? `#${anchor}` : "";
    if (route.hash === hash) scrollToDocument(anchor);
    else await router.push({ query: { ...route.query, tab: "readme" }, hash });
    return;
  }
  const base = detail.value ? readmeBaseUrl(detail.value) : null;
  const target = base && detail.value?.item.source !== "curseforge" ? repositoryDocumentLink(href, base) : null;
  if (target) {
    if (route.query.tab !== "readme" && activeDetailTab.value === "readme") {
      await router.replace({ query: { ...route.query, tab: "readme" }, hash: route.hash });
    }
    const hash = target.anchor ? `#${target.anchor}` : "";
    if (documentPath.value === target.path && documentReference.value === target.reference && route.hash === hash) {
      scrollToDocument(target.anchor);
    } else {
      await router.push({ query: { ...route.query, tab: "readme", doc: target.path, ref: target.reference === "HEAD" ? undefined : target.reference }, hash });
    }
    return;
  }
  try {
    const url = new URL(href, base ?? undefined);
    if (!["https:", "http:", "mailto:", "tel:"].includes(url.protocol)) return;
    await openExternal(url.href);
  } catch {
    showToast(t(`${KB}.documentLinkFailed`), "error");
  }
}

function scrollToDocument(anchor: string) {
  const panel = documentPanelRef.value;
  if (!panel) return;
  const target = anchor ? Array.from(panel.querySelectorAll<HTMLElement>("[data-doc-anchor]"))
    .find((el) => el.dataset.docAnchor === anchor) : panel;
  target?.scrollIntoView({ block: "start" });
}

watch([detail, documentPath, documentReference], () => {
  resetTranslation();
  void loadLinkedDocument();
});
watch([() => route.query.tab, documentPath], ([tab, path]) => {
  if (typeof tab === "string" && documentOptions.value.some((item) => item.value === tab)) {
    activeDetailTab.value = tab;
  } else if (path) {
    activeDetailTab.value = "readme";
  } else if (tab == null) {
    activeDetailTab.value = "versions";
  }
});
let positionedDocument: string | null = null;
watch([activeDocument, documentLoading, () => route.hash, activeDetailTab, documentPath, documentReference], async ([doc, pending, hash, tab, path, reference]) => {
  await buildToc();
  if (pending || !doc || tab !== "readme" || activeDocument.value !== doc || route.hash !== hash
    || documentPath.value !== path || documentReference.value !== reference) return;
  const key = JSON.stringify([route.params.id, path, reference, hash]);
  if (key === positionedDocument) return;
  if (hash || path || positionedDocument !== null) scrollToDocument(hash.slice(1));
  positionedDocument = key;
});

function rectCenter(el: Element): { x: number; y: number } {
  const r = el.getBoundingClientRect();
  return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
}

/** 点击文件卡片：CF 直链直接下载；lip / 安卓模组走目标版本确认。 */
async function onPickFile(file: ContentFile, event: MouseEvent) {
  // 整合包：点版本行等同于安装——先命名，确认后才下载与解析，绝不落到通用下载。
  if (detail.value?.pack) {
    await openPackInstall(file.version);
    return;
  }
  if (needsTargetConfirm.value) {
    pendingOrigin.value = event.detail === 0 && event.currentTarget instanceof Element
      ? rectCenter(event.currentTarget) : { x: event.clientX, y: event.clientY };
    await openInstall(file);
    return;
  }
  const origin = event.detail === 0 && event.currentTarget instanceof Element
    ? rectCenter(event.currentTarget) : { x: event.clientX, y: event.clientY };
  await downloadFile(file, origin);
}

/** 无 MC 实例时的下载确认弹窗状态。 */
const downloadOnlyConfirm = ref<ContentFile | null>(null);
/** 落点预演结果（确认框要显示落点目录）。 */
const downloadOnlyDir = ref("");
const downloadOnlyWarningMuted = computed({
  get: () => settings.get<boolean>("download.download_only_warning_muted", false),
  set: (value: boolean) => void settings.set("download.download_only_warning_muted", value),
});

/** 未装 Arke 的提示弹窗：保存用户点过的文件，装完 Arke 回来再点一次即可。 */
const arkeMissing = ref<ContentFile | null>(null);
/** 检查到的 Arke 目录（提示里告诉用户它会落到哪）。 */
const arkeDir = ref("");

/** 光影包的前置检查：目标实例必须有 Arke，否则下载下来也加载不出来。 */
async function arkeReady(): Promise<boolean> {
  try {
    const status = await contentDownloadArkeStatus();
    if (status.installed) return true;
    arkeDir.value = status.dir;
    return false;
  } catch (e) {
    showToast(String(e).replace(/^Error:\s*/, ""), "error");
    return false;
  }
}

/** 跳启动器内的 Arke 详情页，不再外链 GitHub。
 *
 * 桌面走 LIP（lip 安装入口）；安卓端 Arke 同样在内容市场，但来源是安卓模组
 * （LeviMC 目录声明了 android-arm64），经 LIP 安装入口在那边不可用。
 */
function goInstallArke() {
  arkeMissing.value = null;
  pendingOrigin.value = undefined;
  const id = isAndroid.value ? "lla:github.com/LiteLDev/Arke" : "lip:github.com/LiteLDev/Arke";
  void router.push("/content/" + encodeURIComponent(id));
}

async function downloadWithoutArke() {
  const file = arkeMissing.value;
  const origin = pendingOrigin.value;
  arkeMissing.value = null;
  pendingOrigin.value = undefined;
  if (file) await downloadFile(file, origin, true);
}

/** CurseForge 文件直链下载。
 *
 * 先调 `plan` 预演落点：无 MC 实例时后端会把落点改到系统下载目录，这种情况下
 * **必须每次都问一次**——内容没进游戏，用户不知道就会一直以为装好了。
 * 确认后把 `plan` 解析出的版本钉住下发，避免两次调用之间用户改了开始页选择。
 */
function showInstallError(error: unknown) {
  const reason = error instanceof Error ? error.message : String(error);
  showActionToast(t(`${KB}.installRequestFailed`) + "\n" + reason.replace(/^无效参数:\s*/, ""), { kind: "error" });
}

async function downloadFile(
  file: ContentFile,
  origin?: { x: number; y: number },
  bypassArke = false,
  pinnedVersion?: string,
) {
  if (!detail.value) return;
  const itemId = detail.value.item.id;
  // 光影先过 Arke 前置检查：没有加载器，下再多的包也进不了游戏。
  if (isShader.value && !bypassArke && !await arkeReady()) {
    pendingOrigin.value = origin;
    arkeMissing.value = file;
    return;
  }
  try {
    const plan = await contentDownloadPlan(itemId, file.id, pinnedVersion);
    if (plan.kind === "downloadOnly") {
      downloadOnlyDir.value = plan.dir;
      pendingOrigin.value = origin;
      if (!downloadOnlyWarningMuted.value) {
        downloadOnlyConfirm.value = file;
        return;
      }
      await contentDownloadDownload(itemId, file.id);
      flyToDownloads(origin);
      showToast(t(`${KB}.downloadedTo`, { dir: plan.dir }), "info");
      return;
    }
    // `llpMod` 的目标版本已在弹窗里确认过，钉住它。
    await contentDownloadDownload(itemId, file.id, plan.version);
    flyToDownloads(origin);
    showToast(t(`${KB}.downloadStarted`), "success");
  } catch (e) {
    showInstallError(e);
  }
}

/** 确认框发起时的点击坐标，供确认后播放抛物线动画。 */
const pendingOrigin = ref<{ x: number; y: number } | undefined>();

/** 用户确认「只下载，不安装」。 */
async function confirmDownloadOnly() {
  const file = downloadOnlyConfirm.value;
  const origin = pendingOrigin.value;
  if (!file || !detail.value) return;
  downloadOnlyConfirm.value = null;
  pendingOrigin.value = undefined;
  try {
    await contentDownloadDownload(detail.value.item.id, file.id);
    flyToDownloads(origin);
    showToast(t(`${KB}.downloadedTo`, { dir: downloadOnlyDir.value }), "info");
  } catch (e) {
    showInstallError(e);
  }
}

function cancelDownloadOnly() {
  downloadOnlyConfirm.value = null;
  pendingOrigin.value = undefined;
}

/** 落点事件 → 吐司。
 *
 * 订阅放在页面级而非全局：无 MC 实例的提示由确认框承担，这里只负责
 * 「落位成功 / 失败」两类结果提示——那些在用户已经离开详情页时也要看到，
 * 故由下载中心那条链路的调用方订阅更合适；本页订阅则覆盖「装完立刻看到」。
 */


/** 打开安装确认弹窗（lip 装 BDS 包 / 安卓装 .so 包）。 */
async function openInstall(file: ContentFile) {
  try {
    await resolveTargetVersion();
  } catch {
    showToast(t(isLla.value ? `${KB}.llaErrTargetNotFound` : `${KB}.lipErrTargetNotFound`), "error");
    return;
  }
  if (!targetVersion.value || !targetFolder.value || (isLla.value && !targetCandidates.value.some((version) => version.is_android))) {
    showToast(t(isLla.value ? `${KB}.llaErrTargetNotFound` : `${KB}.lipErrTargetNotFound`), "error");
    return;
  }
  installFile.value = file;
  if (isLip.value) await confirmInstall();
  else installing.value = true;
}



async function confirmInstall() {
  if (!detail.value || !installFile.value) return;
  const file = installFile.value;
  installing.value = false;
  installRunning.value = false;

  if (isLla.value) {
    // 安卓模组：与 CF 同一条投递路径（后端按 `lla:` 路由到解包落位），
    // 只是多了目标版本确认，因此不发布 installing 记录——下载队列事件
    // 会自行写入 downloading → installed / failed。
    await downloadFile(file, pendingOrigin.value, false, targetVersion.value);
    return;
  }

  installRunning.value = true;
  try {
    // variant 必须独立下发：后端据此拼 `github.com/owner/repo#<variant>@<version>`。
    await contentDownloadLipInstall(
      detail.value.item.id,
      file.version,
      file.variant ?? undefined,
      targetFolder.value,
    );
    showToast(t(`${KB}.installStarted`), "success");
    flyToDownloads(pendingOrigin.value);
    pendingOrigin.value = undefined;
  } catch (e) {
    showInstallError(e);
  } finally {
    installRunning.value = false;
  }
}

/** 离开页面时清掉面包屑中的动态标题，避免影响其它路由复用。 */
function resetCrumbTitle() {
  detailCrumbTitle.value = "";
}

function goList() {
  void router.push("/content");
}

// 同一路由记录内切换 id（详情 → 详情）时组件会被复用，必须自己监听参数变化。
watch(
  () => route.params.id,
  (next, prev) => {
    if (next && next !== prev) void load();
  },
);

onMounted(async () => {
  await Promise.all([load(), resolveTargetVersion().catch(() => {})]);
});
onUnmounted(() => {
  ++loadSeq;
  ++linkedLoadSeq;
  resetCrumbTitle();
});


</script>

<template>
  <CoPage ref="pageRef" class="cd-detail-page">
    <Teleport defer to="#copper-titlebar-inline-actions">
      <TranslationAction :busy="translationBusy" :translated="showTranslation" :error="translationError" :disabled="loading || !detail" @toggle="toggleTranslation" />
    </Teleport>
    <div v-if="drawerMode && !loading && detail" class="cd-detail__actions">
      <button
        class="cd-detail__toc-toggle"
        type="button"
        :aria-label="t(KB + '.onThisPage')"
        :title="t(KB + '.onThisPage')"
        aria-haspopup="dialog"
        :aria-expanded="tocOpen"
        aria-controls="content-detail-toc"
        @click="tocOpen = true"
      ><ListTree :size="22" /></button>
    </div>
    <div ref="detailRoot" class="cd-detail" :class="{ 'cd-detail--no-toc': drawerMode || loading || !detail, 'cd-detail--drawer': drawerMode }">
      <CoSplitLayout aside-position="end">
      <template v-if="loading">
        <CoSkeleton variant="detail-page" :label="t(`${MB_KEY}.loadingDetail`)" />
        <!-- 详情拉取期间展示内核随机提示 -->
        <TipsRotator compact />
      </template>

      <template v-else-if="error">
        <p class="cd-detail__error">{{ t(`${MB_KEY}.loadError`) }}</p>
        <div class="cd-detail__error-actions">
          <button class="cd-btn" @click="goList">{{ t(`${KB}.back`) }}</button>
          <button class="cd-btn cd-btn--primary" @click="load">{{ t(`${MB_KEY}.retry`) }}</button>
        </div>
      </template>

      <template v-else-if="detail">
        <!-- ================= 上部：信息 + 文档（单卡片） ================= -->
        <section id="cd-sec-info" class="cd-info">
          <header class="cd-info__head">
            <div class="cd-info__thumb">
              <CoContentIcon v-if="detail.item.contentType === 'll_mod'" :name="detail.item.name" :src="detail.item.iconUrl" :avatar="contentAuthorAvatar(detail.item)" />
              <img v-else-if="detail.item.iconUrl" :src="detail.item.iconUrl" :alt="detail.item.name" />
              <component
                :is="typeIcon(detail.item.contentType)"
                v-else
                :size="34"
                class="cd-info__thumb-fallback"
              />
            </div>

            <div class="cd-info__main">
              <div class="cd-info__badge-row">
                <div class="cd-info__badges">
                  <CoBadge
                    :tone="typeBadgeTone(detail.item.contentType)"
                    :label="typeBadgeLabel(detail.item.contentType, detail.item.source)"
                  />
                  <CoBadge
                    :tone="sourceBadgeTone(detail.item.source)"
                    :label="sourceBadgeLabel(detail.item.source)"
                  />
                </div>
                <FavoriteButton :item="detail.item" class="cd-info__favorite" />
              </div>
              <h1 class="cd-info__name">{{ displayedName }}</h1>
              <p class="cd-info__desc">{{ displayedDescription }}</p>
              <div class="cd-info__links">
                <span v-if="detail.authors.length" class="cd-info__author">
                  {{ t(`${KB}.author`) }}：{{ detail.authors[0] }}
                </span>
                <a
                  v-if="detail.projectUrl"
                  class="cd-info__link"
                  :href="detail.projectUrl"
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  <ExternalLink :size="13" />
                  {{ t(`${KB}.projectUrl`) }}
                </a>
              </div>
            </div>
          </header>

          <!-- 适配游戏版本 -->
          <div v-if="detail.gameVersions.length" class="cd-info__block">
            <h2 class="cd-block__title">{{ t(`${KB}.compatibleVersions`) }}</h2>
            <div class="cd-chips">
              <span v-for="gv in detail.gameVersions" :key="gv" class="cd-chip">{{ gv }}</span>
            </div>
          </div>

          <!-- 整合包信息（仅 bedrockmod 来源） -->
          <div v-if="detail.pack" class="cd-info__block">
            <h2 class="cd-block__title">{{ t(`${KB}.packSummary`) }}</h2>
            <dl class="cd-pack__grid">
              <div class="cd-pack__cell">
                <dt>{{ t(`${KB}.packGameVersion`) }}</dt>
                <dd>{{ detail.pack.gameVersion || "—" }}</dd>
              </div>
              <div class="cd-pack__cell">
                <dt>{{ t(`${KB}.packLoader`) }}</dt>
                <dd>{{ detail.pack.loader || t(`${KB}.packNoLoader`) }}</dd>
              </div>
              <div class="cd-pack__cell">
                <dt>{{ t(`${KB}.packMode`) }}</dt>
                <dd>{{ detail.pack.mode }}</dd>
              </div>
              <div v-if="detail.pack.license" class="cd-pack__cell">
                <dt>{{ t(`${KB}.packLicense`) }}</dt>
                <dd>{{ detail.pack.license }}</dd>
              </div>
            </dl>
            <div class="cd-pack__actions">
              <CoButton variant="primary" :disabled="!detail.pack.versions.length" @click="openPackInstall()">
                {{ t(`${KB}.packInstall`) }}
              </CoButton>
              <span class="cd-pack__hint">{{ t(`${KB}.packInstallHint`) }}</span>
            </div>
          </div>

          <!-- 说明文档 -->
        </section>

        <section id="cd-sec-intro" class="cd-doc-section">
          <!-- 切换器随正文滚动；文档加载状态只影响文档面板。 -->
          <div class="cd-doc-switch" @keydown="onDocumentSwitchKeydown">
            <CoSegmented
              :model-value="activeDetailTab"
              :options="documentOptions"
              @update:model-value="selectDetailTab"
              class="cd-doc-switch__control"
              role="group"
              :aria-label="[t(`${KB}.versions`), t(`${KB}.readme`)].join(' / ')"
            />
          </div>
          <section
            v-if="activeDetailTab === 'versions'"
            id="cd-sec-versions"
            class="cd-versions cd-detail-tab-panel"
            :aria-label="activeTabLabel"
          >
              <p v-if="isLip" class="cd-doc__state">{{ t(`${KB}.installTarget`, { target: targetLabel }) }}</p>
              <p v-if="!versionTree.length" class="cd-doc__state">{{ t(`${MB_KEY}.empty`) }}</p>
              <div
                v-for="(g, index) in versionTree"
                :id="'cd-version-' + index"
                :key="g.branch"
                class="cd-version-card"
                :class="{ 'is-open': isExpanded(g.branch) }"
              >
                <button class="cd-version-card__head" :aria-expanded="isExpanded(g.branch)" @click="toggleGroup(g.branch)">
                  <ChevronRight :size="16" class="cd-version-card__caret" :class="{ 'is-open': isExpanded(g.branch) }" />
                  <CoVersionCube :channel="g.files.every(file => file.releaseType === 'release') ? 'release' : 'preview'" :label="g.files.every(file => file.releaseType === 'release') ? releaseBadgeLabel('release') : t(MB_KEY + '.previewChannel')" />
                  <span class="cd-version-card__label">{{ g.branch }}</span>
                  <span class="cd-version-card__count">{{ t(`${KB}.versionCount`, { count: g.files.length }) }}</span>
                </button>
                <div v-show="isExpanded(g.branch)" class="cd-version-card__body">
                  <div
                    v-for="file in g.files"
                    :key="file.id"
                    class="cd-file"
                    role="button"
                    tabindex="0"
                    :title="pickHint"
                    @click="onPickFile(file, $event)"
                    @keydown.enter="onPickFile(file, $event as unknown as MouseEvent)"
                  >
                    <CoVersionCube :channel="file.releaseType" :label="file.releaseType === 'release' ? releaseBadgeLabel('release') : t(MB_KEY + '.previewChannel')" />
                    <div class="cd-file__main">
                      <div class="cd-file__row">
                        <span class="cd-file__version">{{ file.version }}</span>
                      </div>
                      <div v-if="file.dependencies.length" class="cd-file__deps">
                        <Link2 :size="12" class="cd-file__deps-icon" />
                        <span v-for="dep in file.dependencies" :key="dep.refId" class="cd-file__dep" :class="`is-${dep.kind}`">{{ dep.name || dep.refId }}</span>
                      </div>
                    </div>
                    <div class="cd-file__stats" :aria-busy="fileStatsLoading">
                      <span v-if="fileStatsLoading && !versionStats.get(file.id)?.downloads" class="cd-file__stat-skeleton cd-file__stat-skeleton--downloads" aria-hidden="true" />
                      <span v-else :title="t(`${KB}.fileDownloads`)" :aria-label="`${t(`${KB}.fileDownloads`)}: ${versionStats.get(file.id)?.downloads ?? missingFileStat}`">
                        <Download :size="14" aria-hidden="true" />{{ versionStats.get(file.id)?.downloads ?? missingFileStat }}
                      </span>
                      <span v-if="fileStatsLoading && !versionStats.get(file.id)?.size" class="cd-file__stat-skeleton cd-file__stat-skeleton--size" aria-hidden="true" />
                      <span v-else :title="t(`${KB}.fileSize`)" :aria-label="`${t(`${KB}.fileSize`)}: ${versionStats.get(file.id)?.size ?? missingFileStat}`">
                        <HardDrive :size="14" aria-hidden="true" />{{ versionStats.get(file.id)?.size ?? missingFileStat }}
                      </span>
                      <span v-if="fileStatsLoading && !versionStats.get(file.id)?.date" class="cd-file__stat-skeleton cd-file__stat-skeleton--date" aria-hidden="true" />
                      <time v-else-if="versionStats.get(file.id)?.date" :datetime="versionStats.get(file.id)?.timestamp" :title="t(`${KB}.fileUpdatedAt`)" :aria-label="`${t(`${KB}.fileUpdatedAt`)}: ${versionStats.get(file.id)?.date}`">
                        <CalendarClock :size="14" aria-hidden="true" />{{ versionStats.get(file.id)?.date }}
                      </time>
                    </div>
                  </div>
                </div>
              </div>
          </section>
          <section
            v-else
            :id="'cd-panel-' + activeDetailTab"
            class="cd-doc-panel-wrap cd-detail-tab-panel"
            :aria-label="activeTabLabel"
          >
            <div v-if="showingLinkedDocument" class="cd-doc-switch">
              <button class="cd-btn" type="button" @click="showMainReadme">{{ t(`${KB}.backToReadme`) }}</button>
              <span class="cd-doc__state">{{ documentTitle }}</span>
            </div>
            <CoSkeleton v-if="documentLoading" variant="document" :viewport="scrollEl" :label="t(`${KB}.docLoading`)" />
            <template v-else-if="activeDocument">
              <h2 :id="'cd-sec-doc-' + activeDocument.key" class="cd-block__title">{{ activeTabLabel }}</h2>
              <div ref="documentPanelRef" class="cd-doc-panel">
                <div class="cd-doc" :class="{ 'cd-doc--selectable': activeDocument.key === 'readme' }" @click="onDocumentLink" @auxclick="onDocumentLink" v-html="activeDocument.html" />
              </div>
            </template>
            <template v-else-if="documentError">
              <p class="cd-doc__state">{{ t(`${KB}.docsFailed`) }}</p>
              <button class="cd-btn" @click="reloadDocuments">{{ t(`${MB_KEY}.retry`) }}</button>
            </template>
            <p v-else-if="activeDetailTab === 'readme'" class="cd-doc__state">{{ t(`${KB}.noReadme`) }}</p>
            <p v-else class="cd-doc__state">{{ t(`${KB}.docUnavailable`) }}</p>
          </section>
        </section>
      </template>
      <template #aside>
        <MarketplaceDrawer
          v-if="!loading && detail"
          id="content-detail-toc"
          v-model="tocOpen"
          :modal="drawerMode"
          :title="t(KB + '.onThisPage')"
          :close-label="t(KB + '.closeContents')"
        >
          <RailToc
            :items="railItems"
            :scroller="scrollEl"
            :content-root="detailRoot"
            :title="t(KB + '.onThisPage')"
            :drawer="drawerMode"
            @select="tocOpen = false"
          />
        </MarketplaceDrawer>
      </template>
      </CoSplitLayout>
    </div>

    <!-- 无 MC 实例确认弹窗：内容只会落系统下载目录，不会装进游戏 -->
    <div v-if="downloadOnlyConfirm" class="cd-modal">
      <div class="cd-modal__mask" @click="cancelDownloadOnly" />
      <div class="cd-modal__card" role="dialog" aria-modal="true">
        <h3 class="cd-modal__title">{{ t(`${KB}.noInstanceTitle`) }}</h3>
        <p class="cd-modal__text">
          {{ t(`${KB}.noInstanceText`, { dir: downloadOnlyDir }) }}
        </p>
        <p class="cd-modal__hint">
          <AlertTriangle :size="13" />
          {{ t(`${KB}.noInstanceHint`) }}
        </p>
        <label class="cd-modal__check"><input v-model="downloadOnlyWarningMuted" type="checkbox" /> {{ t(`${KB}.muteDownloadOnlyWarning`) }}</label>
        <div class="cd-modal__actions">
          <button class="cd-modal__btn" @click="cancelDownloadOnly">
            {{ t("common.cancel") }}
          </button>
          <button class="cd-modal__btn cd-modal__btn--primary" @click="confirmDownloadOnly">
            {{ t(`${KB}.continueDownload`) }}
          </button>
        </div>
      </div>
    </div>

    <!-- 光影前置弹窗：未装 Arke 时阻断下载，引导去安装 -->
    <div v-if="arkeMissing" class="cd-modal">
      <div class="cd-modal__mask" @click="arkeMissing = null" />
      <div class="cd-modal__card" role="dialog" aria-modal="true">
        <h3 class="cd-modal__title">{{ t(`${KB}.arkeTitle`) }}</h3>
        <p class="cd-modal__text">{{ t(`${KB}.arkeText`, { dir: arkeDir }) }}</p>
        <p class="cd-modal__hint">
          <AlertTriangle :size="13" />
          {{ t(`${KB}.arkeHint`) }}
        </p>
        <div class="cd-modal__actions">
          <button class="cd-modal__btn" @click="arkeMissing = null">
            {{ t("common.cancel") }}
          </button>
          <button class="cd-modal__btn" @click="downloadWithoutArke">
            {{ t(`${KB}.arkeDownloadAnyway`) }}
          </button>
          <button class="cd-modal__btn cd-modal__btn--primary" @click="goInstallArke">
            {{ t(`${KB}.arkeGoInstall`) }}
          </button>
        </div>
      </div>
    </div>

    <!-- 安装目标版本确认弹窗（lip 安装 / 安卓模组安装共用） -->
    <div v-if="installing && installFile" class="cd-modal">
      <div class="cd-modal__mask" @click="installing = false" />
      <div class="cd-modal__card" role="dialog" aria-modal="true">
        <h3 class="cd-modal__title">{{ t(`${KB}.confirmInstallTitle`) }}</h3>
        <p class="cd-modal__text">
          {{
            t(`${KB}.confirmInstall`, {
              name: detail?.item.name ?? "",
              dir: targetLabel,
            })
          }}
        </p>
        <p class="cd-modal__hint">
          <AlertTriangle :size="13" />
          {{ isLla ? t(`${KB}.llaInstallHint`) : t(`${KB}.lipInstallHint`) }}
        </p>
        <div class="cd-modal__actions">
          <button class="cd-modal__btn" :disabled="installRunning" @click="installing = false">
            {{ t("common.cancel") }}
          </button>
          <button
            class="cd-modal__btn cd-modal__btn--primary"
            :disabled="installRunning"
            @click="confirmInstall"
          >
            <LoaderCircle v-if="installRunning" :size="15" class="spin" />
            {{ installRunning ? t(`${KB}.installing`) : t(`${KB}.startInstall`) }}
          </button>
        </div>
      </div>
    </div>
    <InstanceNameDialog
      v-model:open="packDialogOpen"
      :version="null"
      :loader="null"
      :pack="packContext"
      :install="installPack"
    />
  </CoPage>
</template>

<style>
/* 飞行圆点为全局 fixed 元素，样式放非 scoped。 */
.copper-fly-dot {
  position: fixed;
  left: 0;
  top: 0;
  width: 18px;
  height: 18px;
  margin: -9px 0 0 -9px;
  z-index: 9999;
  pointer-events: none;
  border-radius: var(--copper-radius-full);
  background: var(--copper-accent);
  box-shadow:
    0 0 0 4px color-mix(in srgb, var(--copper-accent) 22%, transparent),
    0 4px 12px rgba(0, 0, 0, 0.28);
  will-change: transform;
}
</style>

<style scoped>
/* 副栏：本页版本锚点。卡片语言与主栏一致，吸顶由 CoSplitLayout 负责。 */
.cd-rail {
  padding: var(--copper-space-3);
  border: 0;
  box-shadow: var(--copper-shadow-card);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-panel);
  -webkit-backdrop-filter: var(--copper-material-panel-filter);
  backdrop-filter: var(--copper-material-panel-filter);
}

.cd-rail__title {
  margin-bottom: var(--copper-space-2);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
}

.cd-rail__nav {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.cd-rail__item {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  width: 100%;
  padding: 6px var(--copper-space-2);
  border: none;
  border-radius: var(--copper-radius-sm);
  background: transparent;
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  text-align: left;
  cursor: pointer;
  transition:
    background-color var(--copper-duration-fast) var(--copper-easing),
    color var(--copper-duration-fast) var(--copper-easing);
}

.cd-rail__item:hover {
  background: var(--copper-hover);
  color: var(--copper-text);
}

.cd-rail__label {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}

.cd-rail__count {
  flex-shrink: 0;
  color: var(--copper-text-disabled);
  font-size: var(--copper-font-size-xs);
}

/* 折叠成单列后锚点排在正文末尾，已失去导航意义，直接隐藏。 */
@container (max-width: 760px) {
  .cd-rail {
    display: none;
  }
}

.cd-card {
  border: 0;
  box-shadow: var(--copper-shadow-card);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  padding: var(--copper-space-4);
}

/* 文档区随窗口自适应内边距，窄窗口收紧、宽窗口放松。 */
.cd-card--info {
  padding: clamp(var(--copper-space-3), 2.4vw, var(--copper-space-5));
}

.cd-info__head {
  display: flex;
  gap: var(--copper-space-4);
}

.cd-info__thumb {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 96px;
  height: 96px;
  flex-shrink: 0;
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface-2);
  overflow: hidden;
}

.cd-info__thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.cd-info__thumb-fallback {
  color: var(--copper-text-secondary);
}

.cd-info__main {
  flex: 1;
  min-width: 0;
}

.cd-info__badges {
  display: flex;
  flex-wrap: wrap;
  gap: var(--copper-space-1);
  margin-bottom: var(--copper-space-1);
}

.cd-info__name {
  font-family: var(--copper-font-display);
  font-size: var(--copper-type-page-title);
  font-weight: var(--copper-weight-bold);
  line-height: var(--copper-leading-tight);
  overflow-wrap: anywhere;
}

.cd-info__desc {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-md);
  margin-top: var(--copper-space-1);
}

.cd-info__links {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--copper-space-3);
  margin-top: var(--copper-space-2);
}

.cd-info__author {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.cd-info__link {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  color: var(--copper-accent-text);
  font-size: var(--copper-font-size-xs);
  text-decoration: none;
}

.cd-info__link:hover {
  text-decoration: underline;
}

.cd-info__block {
  margin-top: var(--copper-space-4);
}

.cd-doc-section {
  margin-top: var(--copper-space-5);
}

.cd-info__block--doc {
  border-top: 1px solid var(--copper-border);
  padding-top: var(--copper-space-4);
}

.cd-block__title {
  font-size: var(--copper-font-size-lg);
  font-weight: 600;
  margin-bottom: var(--copper-space-2);
}

.cd-chips {
  display: flex;
  flex-wrap: wrap;
  gap: var(--copper-space-1);
}

.cd-chip {
  padding: 3px 10px;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  font-size: var(--copper-font-size-xs);
}

/* ---- 整合包信息 ---- */
.cd-pack__actions {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  margin-top: var(--copper-space-2);
}

.cd-pack__hint {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}
.cd-pack__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(140px, 1fr));
  gap: var(--copper-space-2);
  margin: var(--copper-space-2) 0 0;
}

.cd-pack__cell {
  padding: 8px 10px;
  border-radius: var(--copper-radius-md);
  background: var(--copper-surface-2);
}

.cd-pack__cell dt {
  margin: 0 0 2px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.cd-pack__cell dd {
  margin: 0;
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  font-weight: 600;
}

/* ---- 文档 ---- */
.cd-doc__state {
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
}

.cd-doc-panel {
  inline-size: 100%;
  max-inline-size: 58rem;
  min-inline-size: 0;
  margin-inline: auto;
  padding: clamp(var(--copper-space-4), 4vw, var(--copper-space-6));
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  box-shadow: var(--copper-shadow-card);
}

.cd-doc {
  color: var(--copper-text);
  font-family: var(--copper-font-reading);
  font-size: var(--copper-type-body);
  line-height: 1.55;
  overflow-wrap: anywhere;
}

.cd-doc :deep(:is(.cd-readme-align-center, .cd-readme-align-left, .cd-readme-align-right, .cd-readme-align-justify)) {
  text-align: var(--cd-readme-align);
}

.cd-doc :deep(.cd-readme-align-center) { --cd-readme-align: center; }
.cd-doc :deep(.cd-readme-align-left) { --cd-readme-align: left; }
.cd-doc :deep(.cd-readme-align-right) { --cd-readme-align: right; }
.cd-doc :deep(.cd-readme-align-justify) { --cd-readme-align: justify; }

.cd-doc :deep(.cd-readme-align-center table) {
  margin-inline: auto;
  text-align: start;
}

.cd-doc :deep(:is(h1, h2, h3, h4, h5, h6)) {
  margin: 1.5rem 0 1rem;
  line-height: 1.25;
  font-weight: 600;
  scroll-margin-top: 96px;
}

.cd-doc :deep(:is(h1, h2)) {
  padding-block-end: 0.3em;
  box-shadow: inset 0 -1px var(--copper-border);
}

.cd-doc :deep(h1) { font-size: 2em; }
.cd-doc :deep(h2) { font-size: 1.5em; }
.cd-doc :deep(h3) { font-size: 1.25em; }
.cd-doc :deep(h4) { font-size: 1em; }
.cd-doc :deep(h5) { font-size: 0.875em; }
.cd-doc :deep(h6) { font-size: 0.85em; color: var(--copper-text-secondary); }

.cd-doc :deep(:is(p, ul, ol, dl, blockquote, table, pre, details)) {
  margin: 0 0 1rem;
}

.cd-doc :deep(> :first-child) { margin-block-start: 0; }
.cd-doc :deep(> :last-child) { margin-block-end: 0; }

.cd-doc :deep(a) {
  color: var(--copper-info);
  text-decoration: underline;
  text-underline-offset: 0.12em;
}

.cd-doc :deep(:is(ul, ol)) { padding-inline-start: 2em; }
.cd-doc :deep(li + li) { margin-block-start: 0.25em; }
.cd-doc :deep(li > :is(ul, ol)) { margin-block-end: 0; }

.cd-doc :deep(img) {
  max-inline-size: 100%;
  block-size: auto;
  vertical-align: middle;
}

.cd-doc :deep(code) {
  padding: 0.15em 0.35em;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-2);
  font-size: 0.875em;
}

.cd-doc :deep(pre) {
  overflow-x: auto;
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-2);
  font-size: 0.875em;
}

.cd-doc :deep(pre code) {
  padding: 0;
  background: transparent;
  font-size: inherit;
}

.cd-doc :deep(blockquote) {
  padding-inline: 1rem;
  border-inline-start: 0.25rem solid var(--copper-border);
  color: var(--copper-text-secondary);
}

.cd-doc :deep(.cd-alert) {
  padding-block: 0.5rem;
  border-inline-start-color: var(--alert-color);
  color: var(--copper-text);
}

.cd-doc :deep(.cd-alert__title) {
  margin-block-end: 0.5rem;
  font-weight: 600;
  color: var(--alert-color);
}

.cd-doc :deep(.cd-alert--note) { --alert-color: var(--copper-info); }
.cd-doc :deep(.cd-alert--tip) { --alert-color: var(--copper-success); }
.cd-doc :deep(.cd-alert--important) { --alert-color: var(--copper-accent-text); }
.cd-doc :deep(.cd-alert--warning) { --alert-color: var(--copper-warning); }
.cd-doc :deep(.cd-alert--caution) { --alert-color: var(--copper-danger); }
.cd-doc :deep(blockquote > :last-child) { margin-block-end: 0; }

.cd-doc :deep(table) {
  display: block;
  inline-size: max-content;
  max-inline-size: 100%;
  overflow-x: auto;
  border-collapse: collapse;
}

.cd-doc :deep(:is(th, td)) {
  padding: 0.375em 0.8125em;
  border-bottom: 1px solid var(--copper-border);
}

.cd-doc :deep(tr:nth-child(even)) { background: var(--copper-surface-2); }

.cd-doc :deep(hr) {
  block-size: 1px;
  margin-block: 1.5rem;
  border: 0;
  background: var(--copper-border);
}

.cd-doc :deep(details) {
  padding: var(--copper-space-2) var(--copper-space-3);
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-2);
}

.cd-doc :deep(summary) {
  cursor: pointer;
  font-weight: 600;
}

/* ---- 版本区 ---- */
/* 标签条已经写着「版本」，面板里不再重复标题。 */
.cd-versions {
  display: grid;
  gap: var(--copper-space-3);
}

.cd-version-card {
  border: 0;
  box-shadow: var(--copper-shadow-card);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-card);
  overflow: hidden;
  /* 锚点跳转落点让开吸顶的标签条。 */
  scroll-margin-top: 72px;
}

.cd-version-card__head {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  width: 100%;
  padding: var(--copper-space-3) var(--copper-space-4);
  background: transparent;
  border: none;
  color: var(--copper-text);
  text-align: left;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .cd-version-card__head:hover { background-color: var(--copper-material-item-hover); }
}
.cd-version-card__head:focus-visible { background-color: var(--copper-material-item-hover); }
.cd-version-card__head:active { background-color: var(--copper-material-item-pressed); }

.cd-version-card__caret {
  flex-shrink: 0;
  color: var(--copper-text-secondary);
  transition: transform var(--copper-duration-fast) var(--copper-easing);
}

.cd-version-card__caret.is-open {
  transform: rotate(90deg);
}

.cd-version-card__label {
  flex: 1;
  min-width: 0;
  font-weight: 600;
}

.cd-version-card__count {
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
}

.cd-version-card__body {
  padding: 0 var(--copper-space-2) var(--copper-space-2);
}

/* 单个版本：前景透明，悬停变灰且无描边。 */
.cd-file {
  display: flex;
  align-items: center;
  gap: var(--copper-space-3);
  padding: var(--copper-space-2) var(--copper-space-3);
  border: none;
  border-radius: var(--copper-radius-md);
  background: transparent;
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

@media (hover: hover) {
  .cd-file:hover { background-color: var(--copper-material-item-hover); }
}
.cd-file:focus-visible { background-color: var(--copper-material-item-hover); }
.cd-file:active { background-color: var(--copper-material-item-pressed); }

.cd-file__icon {
  flex-shrink: 0;
  color: var(--copper-text-secondary);
}

.cd-file__main {
  flex: 1;
  min-width: 0;
}

.cd-file__row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--copper-space-2);
}

.cd-file__version {
  font-weight: 600;
  color: var(--copper-text);
}

.cd-file__deps {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--copper-space-1);
  margin-top: 4px;
}

.cd-file__dep.is-required,
.cd-file__deps:not(:has(.is-optional)) > .cd-file__deps-icon {
  visibility: hidden;
}

@media (hover: hover) {
  .cd-file:hover .cd-file__dep.is-required,
  .cd-file:hover .cd-file__deps-icon {
    visibility: visible;
  }
}

.cd-file__deps-icon {
  color: var(--copper-text-secondary);
}

.cd-file__dep {
  padding: 1px 8px;
  border-radius: var(--copper-radius-full);
  font-size: var(--copper-font-size-xs);
}

.cd-file__dep.is-required {
  background: color-mix(in srgb, var(--copper-warning) 16%, transparent);
  color: var(--copper-warning);
}

.cd-file__dep.is-optional {
  background: var(--copper-surface-3);
  color: var(--copper-text-secondary);
}

.cd-file__stats {
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: var(--copper-space-1) var(--copper-space-3);
  max-inline-size: 55%;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  font-variant-numeric: tabular-nums;
}

.cd-file__stats > * {
  display: inline-flex;
  align-items: center;
  gap: var(--copper-space-1);
  white-space: nowrap;
}

.cd-file__stat-skeleton {
  block-size: 0.875rem;
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-3);
  animation: cd-file-stat-pulse 1.5s ease-in-out infinite;
}

.cd-file__stat-skeleton--downloads { inline-size: 2.5rem; }
.cd-file__stat-skeleton--size { inline-size: 3.75rem; }
.cd-file__stat-skeleton--date { inline-size: 5rem; }

@keyframes cd-file-stat-pulse {
  0%, 100% { opacity: 0.45; }
  50% { opacity: 0.8; }
}

@media (prefers-reduced-motion: reduce) {
  .cd-file__stat-skeleton { animation: none; }
}

/* ---- 状态 ---- */
.cd-btn {
  display: inline-flex;
  align-items: center;
  gap: var(--copper-space-1);
  height: var(--copper-control-h-sm);
  padding: 0 var(--copper-space-4);
  border: 0;
  border-radius: var(--copper-radius-control);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.cd-btn:hover {
  background: var(--copper-surface-2);
}

.cd-btn--primary {
  border-color: var(--copper-accent);
  background: var(--copper-accent);
  color: var(--copper-accent-foreground);
}

.cd-btn--primary:hover {
  opacity: 0.92;
}

.cd-detail__skeleton-hero {
  width: 96px;
  height: 96px;
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface-3);
}

.cd-detail__skeleton-line {
  height: 14px;
  margin-top: var(--copper-space-3);
  border-radius: var(--copper-radius-sm);
  background: var(--copper-surface-3);
}

.cd-detail__skeleton-line--short {
  width: 60%;
}

.cd-detail__error {
  color: var(--copper-danger);
  text-align: center;
  padding: var(--copper-space-6) var(--copper-space-6) var(--copper-space-2);
}

.cd-detail__error-actions {
  display: flex;
  justify-content: center;
  gap: var(--copper-space-2);
}

/* 弹窗 */
.cd-modal {
  position: fixed;
  inset: 0;
  z-index: 1000;
  display: flex;
  align-items: center;
  justify-content: center;
}

.cd-modal__mask {
  position: absolute;
  inset: 0;
  background: var(--copper-overlay, rgba(0, 0, 0, 0.4));
}

.cd-modal__card {
  position: relative;
  width: min(420px, calc(100vw - var(--copper-space-6)));
  padding: var(--copper-space-4);
  border-radius: var(--copper-radius-card);
  background: var(--copper-material-popover);
  -webkit-backdrop-filter: var(--copper-material-popover-filter);
  backdrop-filter: var(--copper-material-popover-filter);
  border: 0;
  box-shadow: var(--copper-shadow-card);
}

.cd-modal__title {
  font-size: var(--copper-font-size-lg);
  font-weight: 600;
  margin-bottom: var(--copper-space-2);
}

.cd-modal__text {
  color: var(--copper-text);
  font-size: var(--copper-font-size-md);
}

.cd-modal__check { display: flex; align-items: center; gap: var(--copper-space-2); color: var(--copper-text-secondary); font-size: var(--copper-font-size-sm); margin: var(--copper-space-3) 0; }

.cd-modal__hint {
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-xs);
  margin-top: var(--copper-space-2);
}

.cd-modal__hint svg {
  color: var(--copper-warning);
  flex-shrink: 0;
}

.cd-modal__actions {
  display: flex;
  justify-content: flex-end;
  gap: var(--copper-space-2);
  margin-top: var(--copper-space-4);
}

.cd-modal__btn {
  display: inline-flex;
  align-items: center;
  gap: var(--copper-space-1);
  height: var(--copper-control-h-sm);
  padding: 0 var(--copper-space-4);
  border: 0;
  border-radius: var(--copper-radius-control);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  font-size: var(--copper-font-size-sm);
  cursor: pointer;
  transition: background-color var(--copper-duration-fast) var(--copper-easing);
}

.cd-modal__btn:hover:not(:disabled) {
  background: var(--copper-surface-2);
}

.cd-modal__btn--primary {
  border-color: var(--copper-accent);
  background: var(--copper-accent);
  color: var(--copper-accent-foreground);
}

.cd-modal__btn--primary:hover:not(:disabled) {
  opacity: 0.92;
}

.cd-modal__btn:disabled {
  opacity: 0.5;
  cursor: default;
}

.spin {
  animation: spin 1.2s linear infinite;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}

/* ---------------------------------------------------------------- 钩子导航（右栏目录） */
.cd-toc {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-2);
  padding-top: var(--copper-space-2);
}

.cd-toc__title {
  margin: 0;
  padding-right: 12px;
  color: var(--copper-text);
  font-size: var(--copper-font-size-md);
  font-weight: 600;
  text-align: right;
}

/* 钩子线：虚线沿右缘走，选中的小节从线上伸出一小段实线勾住文字。 */
.cd-toc__nav {
  display: flex;
  flex-direction: column;
  gap: 1px;
  border-right: 1px dashed var(--copper-border);
}

.cd-toc__item {
  position: relative;
  overflow-wrap: anywhere;
  border: none;
  background: transparent;
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  line-height: 1.45;
  text-align: right;
  padding: 4px 12px;
  cursor: pointer;
  transition:
    color var(--copper-duration-fast) var(--copper-easing),
    background-color var(--copper-duration-fast) var(--copper-easing);
}

.cd-toc__item:hover {
  color: var(--copper-text);
}

.cd-toc__item.is-active {
  color: var(--copper-text);
  font-weight: 600;
}

/* 钩子：选中项在右侧虚线上「勾」一下。 */
.cd-toc__item.is-active::after {
  content: "";
  position: absolute;
  right: -1px;
  top: 50%;
  width: 9px;
  height: 2px;
  transform: translateY(-50%);
  border-radius: 1px;
  background: var(--copper-accent);
}

/* 没有小节标题时收起右栏：目录是可选导航，空着不如让正文占满。 */
.cd-detail--no-toc :deep(.co-split__inner) {
  grid-template-columns: minmax(0, 1fr);
}

.cd-detail--no-toc :deep(.co-split__aside) {
  display: none;
}

/* ---------------------------------------------------------------- 轨道式目录 */
/*
 * 参照 Rare UI 的 rail-toc：左侧一条轨道，章节节点挂在轨道上，层级越深节点越向内缩、
 * 用一段横向短虚线接回轨道；当前章节由一枚纸飞机标记，读过的轨道从虚线变实线。
 */
.rail-toc {
  display: flex;
  flex-direction: column;
  gap: var(--copper-space-3);
  padding-top: var(--copper-space-2);
}

.rail-toc__head {
  display: flex;
  align-items: center;
  gap: var(--copper-space-2);
  color: var(--copper-text);
  font-size: var(--copper-font-size-md);
  font-weight: 600;
}

.rail-toc__nav {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.rail-toc__item {
  position: relative;
  display: flex;
  align-items: center;
  border: none;
  background: transparent;
  color: var(--copper-text-secondary);
  font-family: inherit;
  font-size: var(--copper-font-size-sm);
  line-height: 1.45;
  text-align: left;
  padding: 6px 8px 6px calc(26px + var(--depth, 0) * 16px);
  cursor: pointer;
  transition: color var(--copper-duration-fast) var(--copper-easing);
}

.rail-toc__item:hover {
  color: var(--copper-text);
}

.rail-toc__item.is-active {
  color: var(--copper-text);
  font-weight: 600;
}

/* 轨道：每行一段竖线，横坐标随层级内缩。 */
.rail-toc__rail {
  position: absolute;
  top: 0;
  bottom: 0;
  left: calc(10px + var(--depth, 0) * 16px);
  border-left: 1px dashed var(--copper-border);
}

/* 读过的部分点亮成实线（纸飞机飞过的地方）。 */
.rail-toc__item.is-passed .rail-toc__rail {
  border-left-style: solid;
  border-left-color: color-mix(in srgb, var(--copper-text) 45%, transparent);
}

/* 层级折角：内缩那一层用一段横虚线接回轨道。 */
.rail-toc__item::before {
  content: "";
  position: absolute;
  top: 50%;
  left: 10px;
  width: calc(var(--depth, 0) * 16px);
  border-top: 1px dashed var(--copper-border);
}

.rail-toc__item.is-passed::before {
  border-top-style: solid;
  border-top-color: color-mix(in srgb, var(--copper-text) 45%, transparent);
}

/* 节点：骑在轨道上的小圆点。 */
.rail-toc__node {
  position: absolute;
  top: 50%;
  left: calc(6.5px + var(--depth, 0) * 16px);
  width: 7px;
  height: 7px;
  margin-top: -3.5px;
  border: 1px solid var(--copper-border);
  border-radius: 50%;
  background: var(--copper-bg);
}

.rail-toc__item.is-passed .rail-toc__node {
  border-color: color-mix(in srgb, var(--copper-text) 45%, transparent);
}

/* 纸飞机：当前章节的游标，停在这一行的轨道上。 */
.rail-toc__plane {
  position: absolute;
  left: calc(2px + var(--depth, 0) * 16px);
  top: 50%;
  transform: translateY(-50%) rotate(-45deg);
  color: var(--copper-accent-text);
  animation: rail-plane-in 240ms var(--copper-easing);
}

@keyframes rail-plane-in {
  from {
    opacity: 0;
    transform: translateY(-50%) rotate(-45deg) scale(0.7);
  }
}

.rail-toc__text {
  overflow-wrap: anywhere;
}


/* ---------------------------------------------------------------- 介绍区（阅读栏，无卡片） */
.cd-doc-section {
  margin-top: var(--copper-space-6);
}

/* 只给分段控件铺材质；选项放不下时仅切换区横向滚动。 */
.cd-doc-switch {
  inline-size: fit-content;
  max-inline-size: 100%;
  overflow-x: auto;
}

.cd-doc-switch__control {
  /* 壁纸材质允许无底色；切换入口仍需有一层可读的轨道。 */
  --copper-segment-track: var(--copper-material-card-solid);
  display: flex;
  inline-size: max-content;
  max-inline-size: none;
  min-block-size: var(--copper-control-h);
}

@supports (background-color: color-mix(in srgb, black, white)) {
  .cd-doc-switch__control {
    --copper-segment-track: color-mix(in srgb, var(--copper-material-panel) 10%, var(--copper-material-card-solid));
  }
}

.cd-detail-page {
  --cd-page-pad-top: var(--copper-page-pad-y);
  --cd-toc-size: 44px;
  --cd-toc-clearance: calc(var(--cd-toc-size) + var(--copper-space-2));
}

@media (max-width: 900px) {
  .cd-detail-page { --cd-page-pad-top: var(--copper-space-5); }
}

@media (max-width: 620px) {
  .cd-detail-page { --cd-page-pad-top: var(--copper-space-4); }
  .cd-file { display: grid; grid-template-columns: auto minmax(0, 1fr); }
  .cd-file__stats { grid-column: 2; max-inline-size: none; justify-content: flex-start; }
}

html[data-form-factor="mobile"] .cd-detail-page {
  --cd-page-pad-top: var(--copper-space-4);
}

/* 顶部留白放到正文中随内容滚走，吸顶时滚动区上沿没有留白。 */
.co-page.cd-detail-page :deep(.co-page__body) { padding-top: 0; }
.cd-detail { padding-top: var(--cd-page-pad-top); }

/* 零高吸顶层沿用正文右边线，滚动条出现时也不会错位。 */
.cd-detail__actions {
  position: sticky;
  top: 0;
  z-index: 4;
  height: 0;
  pointer-events: none;
}

/* 为抽屉目录按钮留出独立点击区。 */
.cd-detail--drawer .cd-info__head {
  padding-inline-end: var(--cd-toc-clearance);
}

.cd-detail__toc-toggle {
  position: absolute;
  inset-block-start: var(--cd-page-pad-top);
  inset-inline-end: 0;
  display: grid;
  place-items: center;
  width: var(--cd-toc-size);
  height: var(--cd-toc-size);
  pointer-events: auto;
  border: 0;
  border-radius: var(--copper-radius-full);
  background: var(--copper-surface-2);
  color: var(--copper-text);
  cursor: pointer;
}

.cd-detail__toc-toggle:hover {
  background: var(--copper-surface-3);
}

.cd-detail-tab-panel {
  margin-top: var(--copper-space-4);
}

/* ---------------------------------------------------------------- 信息区（平摊 + 大黑体） */
.cd-info {
  margin-top: var(--copper-space-2);
}

.cd-info__head {
  display: flex;
  align-items: center;
  gap: var(--copper-space-5);
}

.cd-info__thumb {
  width: 132px;
  height: 132px;
  flex-shrink: 0;
  border-radius: var(--copper-radius-card);
  background: var(--copper-surface-2);
  overflow: hidden;
}

.cd-info__thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.cd-info__badges {
  display: flex;
  gap: 6px;
}

.cd-info__badge-row {
  display: flex;
  align-items: center;
  gap: var(--copper-space-1);
}
.cd-info__favorite { margin-inline-start: auto; }
.cd-detail--drawer .cd-info__head {
  /* TOC lives in the separate sticky rail; reserve its entire hit target on this row. */
  gap: var(--copper-space-2);
}
.cd-detail--drawer { --co-skeleton-detail-thumb: clamp(48px, 16vw, 96px); }
.cd-detail--drawer .cd-info__thumb {
  width: clamp(48px, 16vw, 96px);
  height: clamp(48px, 16vw, 96px);
}

/* 大黑体：模组名是整页的主标题。 */
.cd-info__name {
  margin: 8px 0 0;
  font-size: 42px;
  font-weight: 800;
  line-height: 1.14;
  letter-spacing: -0.01em;
  overflow-wrap: anywhere;
}

.cd-info__desc {
  margin-top: 10px;
  max-width: 78ch;
  color: var(--copper-text-secondary);
  font-size: 15px;
  line-height: 1.6;
}

.cd-info__links {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--copper-space-3);
  margin-top: 10px;
  color: var(--copper-text-secondary);
  font-size: var(--copper-font-size-sm);
}

.cd-info__block {
  margin-top: var(--copper-space-5);
}
</style>
