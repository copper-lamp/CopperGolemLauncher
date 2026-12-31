// 内容下载模块 API：列表 / 详情 / readme / 下载投递 / lip 安装。
//
// 后端命令均为异步、错误经 `KernelApiError` 抛出；模型字段与后端
// `model.rs` 保持 camelCase 同构。

import { call } from "../../api/core";

export interface ContentDownloadRecord {
  id: string;
  contentId: string;
  source: ContentSource;
  contentType: ContentType;
  name: string;
  version: string;
  state: string;
  dest: string | null;
  taskId: number | null;
  error: string | null;
  /** 记录创建时间（Unix 秒）。历史区按它倒序。 */
  createdAt: number;
  updatedAt: number;
  /** 下载文件实际大小（字节）；未知时为 0。 */
  sizeBytes: number;
  /** 阶段化进度（0~1）。仅安装类条目（lip）存在。 */
  progress?: number | null;
  /** 阶段文案的 i18n 键（`download.stage.*`）。 */
  stage?: string | null;
}

/** lip 安装进度事件负载（后端 `content-download.install-progress`）。 */
export interface ContentInstallProgress {
  id: string;
  progress: number | null;
  stage: string;
  stageDetail: string | null;
}

/** 来源（与后端 `SOURCE_*` 对应）。
 *
 * `lla` 是安卓专属的 LL 模组源（LeviModHub 目录，`.so` / `.levipack` 直装）：
 * lip 包的资产平台固定为 `win-x64`，安卓无法安装，因此需要独立的来源。
 */
export type ContentSource = "curseforge" | "lip" | "lla" | "bedrockmod";

/** 内容类型（与后端 `TYPE_*` 对应）。 */
export type ContentType =
  | "behavior_pack"
  | "texture_pack"
  | "shader"
  | "world"
  | "ll_mod"
  | "pack";

/** 排序方式（与后端 `SORT_*` 对应）。 */
export type ContentSort =
  | "downloads_desc"
  | "downloads_asc"
  | "name_asc"
  | "updated_desc";

/** 列表卡片（与后端 `ContentItem` 同构，camelCase）。 */
export interface ContentItem {
  id: string;
  source: ContentSource;
  /** 市场项目类型。CurseForge 非收录类别或缺失类别返回 unknown。 */
  contentType: ContentType | "unknown";
  name: string;
  description: string;
  author: string | null;
  iconUrl?: string | null;
  categories: string[];
  minGameVersion: string | null;
  maxGameVersion: string | null;
  latestVersion: string;
  downloadCount: number;
  /** 最近发布时间（ISO8601）。仅 `lla` 来源有，用于「最近更新」排序。 */
  latestPublishedAt?: string;
}

/** 列表返回（与后端 `ContentListPage` 同构）。 */
export interface ContentListPage {
  items: ContentItem[];
  hasMore: boolean;
  /** 匹配总数（权威值）。 */
  total: number;
  /** 总页数（1 基），分页 UI 的唯一依据。 */
  totalPages: number;
}

/** 列表查询参数（camelCase，与后端 `ContentListQuery` 序列化名一致）。 */
export interface ContentListQuery {
  source?: ContentSource;
  contentType?: ContentType;
  search?: string;
  /** 按 MCBE 游戏版本过滤（LL 模组无游戏版本元数据，指定后不匹配）。 */
  gameVersion?: string;
  /** 分类 / 标签过滤（按名称精确匹配）。 */
  tag?: string;
  /** 排序方式，缺省后端按下载量降序。 */
  sort?: ContentSort;
  page?: number;
}

/** 详情内一个可下载文件 / 版本（与后端 `ContentFile` 同构）。 */
export interface ContentFile {
  id: string;
  version: string;
  filename: string;
  downloadUrl: string;
  size: number;
  /** 单文件下载量；缺省表示来源未提供。 */
  downloadCount?: number;
  sha256?: string | null;
  gameVersions: string[];
  dependencies: ContentDependency[];
  releaseType: string;
  /** LIP 包的 variant（如 `client` / `server`）。仅 LIP 来源存在。 */
  variant?: string | null;
  /** 该文件或发布的时间（ISO 8601）。 */
  publishedAtHint?: string;
}

/** 依赖（与后端 `ContentDependency` 同构）。 */
export interface ContentDependency {
  refId: string;
  name: string;
  kind: "required" | "optional";
}

/** 内容详情（与后端 `ContentDetail` 同构）。 */
export interface ContentDetail {
  item: ContentItem;
  projectUrl: string | null;
  repoUrl: string | null;
  authors: string[];
  files: ContentFile[];
  gameVersions: string[];
  /** 整合包信息；仅 `bedrockmod` 来源存在。 */
  pack?: PackInfo | null;
}

/** 整合包的一个可安装版本（`bedrockmod` 来源）。 */
export interface PackVersion {
  version: string;
  filename: string;
  size: number;
  sha256: string;
  downloadUrl: string;
  gameVersion: string;
  loader?: string | null;
  target: string;
  publishedAt: string;
  releaseUrl: string;
  state: string;
}

/** 整合包详情块。 */
export interface PackInfo {
  repository?: string | null;
  license?: string | null;
  mode: string;
  gameVersion?: string | null;
  loader?: string | null;
  versions: PackVersion[];
}

/** lip 环境探测结果。 */
export interface LipEnv {
  lipAvailable: boolean;
  message: string | null;
}

/** lip 安装结果。 */
export interface LipInstallOutcome {
  success: boolean;
  package: string;
  stdout: string;
  stderr: string;
  /** 机器可读错误码（成功时缺省），前端据此映射本地化提示。 */
  errorCode?: string | null;
}

/** 列表：按来源 / 类型过滤 + 关键字搜索 + 分页。 */
export function contentDownloadList(
  query?: ContentListQuery,
): Promise<ContentListPage> {
  return call<ContentListPage>("content_download_list", { query });
}

/** 详情：按跨源 id（`cf:` / `lip:`）。 */
export function contentDownloadDetail(id: string): Promise<ContentDetail> {
  return call<ContentDetail>("content_download_detail", { id });
}

export interface ContentFileStats {
  id: string;
  size: number;
  downloadCount: number | null;
  publishedAtHint: string;
}

const fileStatsCache = new Map<string, { expiresAt: number; fileIds: Set<string>; stats: Map<string, ContentFileStats> }>();
const pendingFileStats = new Map<string, Promise<Map<string, ContentFileStats>>>();
const FILE_STATS_CACHE_LIMIT = 32;

export function cachedContentFileStats(id: string, files: ContentFile[]): Map<string, ContentFileStats> | undefined {
  const entry = fileStatsCache.get(id);
  if (!entry || entry.expiresAt <= Date.now() || files.some((file) => !entry.fileIds.has(file.id))) return undefined;
  fileStatsCache.delete(id);
  fileStatsCache.set(id, entry);
  return entry.stats;
}

export function contentDownloadFileStats(id: string, files: ContentFile[]): Promise<Map<string, ContentFileStats>> {
  const pending = pendingFileStats.get(id);
  if (pending) return pending;
  const request = call<ContentFileStats[]>("content_download_file_stats", { id }).then((rows) => {
    const stats = new Map(rows.map((row) => [row.id, row]));
    const complete = files.every((file) => {
      const row = stats.get(file.id);
      return (row?.downloadCount ?? file.downloadCount) != null && (row?.size || file.size) > 0;
    });
    fileStatsCache.delete(id);
    fileStatsCache.set(id, {
      expiresAt: Date.now() + (complete ? 300_000 : 30_000),
      fileIds: new Set(files.map((file) => file.id)),
      stats,
    });
    while (fileStatsCache.size > FILE_STATS_CACHE_LIMIT) {
      const oldest = fileStatsCache.keys().next().value;
      if (oldest !== undefined) fileStatsCache.delete(oldest);
    }
    return stats;
  }).finally(() => pendingFileStats.delete(id));
  pendingFileStats.set(id, request);
  return request;
}

/** 拉取项目 readme 原文（CF 为 HTML、lip 为 Markdown），无则返回 null。
 *
 * `locale` 传入当前界面语言，lip 据此优先匹配 `README.<locale>.md`。
 */
export function contentDownloadReadme(
  id: string,
  locale?: string,
): Promise<string | null> {
  return call<string | null>("content_download_readme", { id, locale });
}

export function contentDownloadRepositoryDocument(id: string, reference: string, path: string): Promise<string> {
  return call<string>("content_download_repository_document", { id, reference, path });
}

/** 可选游戏版本列表（供「版本过滤」下拉；来源为 CurseForge）。
 *
 * 光影包用的是 Java 版本表，其余类型是 MCBE 版本表，所以类型必须一起传。
 */
export function contentDownloadGameVersions(
  contentType?: string,
): Promise<string[]> {
  return call<string[]>("content_download_game_versions", {
    contentType: contentType || null,
  });
}

/** Arke 光影加载器在目标实例里的安装状态。 */
export interface ArkeStatus {
  installed: boolean;
  version: string;
  /** `<版本目录>/mods/arke`。 */
  dir: string;
  /** `<版本目录>/mods/arke/shaderpacks`。 */
  shaderpacks: string;
}

/** 光影前置检查：是否已在目标实例装好 Arke。 */
export function contentDownloadArkeStatus(version?: string): Promise<ArkeStatus> {
  return call<ArkeStatus>("content_download_arke_status", {
    version: version ?? null,
  });
}

/** 平铺筛选栏的标签 / 类别名（可选按来源收窄）。 */
export function contentDownloadTags(
  source?: ContentSource,
  contentType?: string,
): Promise<string[]> {
  return call<string[]>("content_download_tags", {
    source: source ?? null,
    contentType: contentType || null,
  });
}

/** 下载投递：CurseForge 文件直链 → 内核下载队列，返回任务 id。 */
export function contentDownloadRecords(): Promise<ContentDownloadRecord[]> {
  return call<ContentDownloadRecord[]>("content_download_records");
}

export function contentDownloadRecordRemove(id: string): Promise<void> {
  return call<void>("content_download_record_remove", { id });
}

/** 清空内容下载记录（只清终态条目），返回删除的记录数。 */
export function contentDownloadRecordsClear(): Promise<number> {
  return call<number>("content_download_records_clear");
}

/** 落点预演结果（与后端 `install_target::Placement` 同构）。
 *
 * `kind` 用字面量联合而非展开成多个字段，是为了让「三选一」在类型层就是
 * 闭合的：新增一种落点时 TS 会在这里报错，而不是悄悄落到 `undefined` 分支。
 */
export type ContentPlacement = ContentPlacementBase &
  (
    | { kind: "install"; version: string; roots: ContentRootsView; notice?: string | null }
    | { kind: "shaderPack"; version: string; shaderpacks: string }
    | { kind: "downloadOnly"; dir: string }
    | { kind: "llpMod"; version: string }
  );

/** 所有落点共有的字段（后端 `Placement` 上与 `kind` 平级下发）。 */
export interface ContentPlacementBase {
  /** 落点路径：`install` 时为暂存路径，`downloadOnly` 时为下载目录。 */
  dir: string;
  /** 落点类别（`install` / `download_only`），供下载中心区分「已装进游戏」。 */
  installKind: string;
}

/** 落点里冻结的内容根（下载完成钩子据此落位）。 */
export interface ContentRootsView {
  comMojang: string;
  usersRoot: string;
}

/** 落点预演：解析这个文件下载后会落到哪，不投递。 */
export function contentDownloadPlan(
  id: string,
  fileId: string,
  version?: string,
): Promise<ContentPlacement> {
  return call<ContentPlacement>("content_download_plan", { id, fileId, version });
}

/** 下载投递：CurseForge 文件直链 → 内核下载队列，返回任务 id。
 *
 * `version` 为 `contentDownloadPlan` 解析出的目标版本，钉住下发以免两次调用
 * 之间用户改了开始页选择、导致前后端算到不同落点。
 */
export function contentDownloadDownload(
  id: string,
  fileId: string,
  version?: string,
): Promise<number> {
  return call<number>("content_download_download", { id, fileId, version });
}

/** 探测 lip 环境。 */
export function contentDownloadLipEnv(): Promise<LipEnv> {
  return call<LipEnv>("content_download_lip_env");
}

/** 经内置 LIP 引擎安装 / 更新 LL 模组到目标版本目录。
 *
 * `variant` 缺省按 lip 约定回退 `client`（后端拼接为
 * `github.com/owner/repo#<variant>@<version>`）；`dir` 缺省解析设置
 * `launch.default_version` 对应的版本目录。
 */
export function contentDownloadLipInstall(
  id: string,
  version: string,
  variant?: string,
  dir?: string,
  clientRequestId = crypto.randomUUID(),
): Promise<{ operationId: string }> {
  return call<{ operationId: string }>("content_download_lip_install", {
    clientRequestId,
    id,
    version,
    variant,
    dir,
  });
}

/** 取消一次正在执行的 lip 安装。
 *
 * 只请求取消，不等安装结束：后端在可中断点退出、按 journal 回滚未提交的变更，
 * 再由安装任务自己把记录写成 `cancelled`。作业已结束时返回 `false`。
 */
export function contentDownloadLipCancel(operationId: string): Promise<boolean> {
  return call<boolean>("content_download_lip_cancel", { operationId });
}

/** 格式化字节数（与内核下载页一致）。 */
export function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}
/** 整合包安装请求。 */
/** 安装时未成功的资源项。 */
export interface PackFailedItem {
  field: string;
  reason: string;
}

/** 整合包安装结果：`failed` 为空表示完全成功。 */
export interface PackInstallReport {
  instance: string;
  packId: string;
  version: string;
  installed: number;
  failed: PackFailedItem[];
  warnings: PackFailedItem[];
}

/** 安装弹窗的预览请求。 */
export interface PackPrepareRequest {
  packId: string;
  version: string;
}

/** 安装弹窗的预览：只用目录数据，不下载包。 */
export interface PackPreview {
  packId: string;
  /** 作品名（目录条目），实例默认名取自它。 */
  name: string;
  version: string;
  /** 后端推荐的实例名（整合包名 + 重名序号）。 */
  suggestedInstance: string;
}

/** 读目录条目生成安装弹窗内容；不下载包。 */
export function packPreview(request: PackPrepareRequest): Promise<PackPreview> {
  return call<PackPreview>("bepack_pack_preview", { request });
}

/** 补装：游戏已装好、整合包内容没装完时重跑内容阶段。 */
export function packRetryContent(instance: string): Promise<PackInstallReport> {
  return call<PackInstallReport>("bepack_content_retry", { instance });
}

/** 实例内的整合包资源项。 */
export interface BepackResourceState {
  index: number;
  path: string;
  kind: string;
  name: string;
  state: string;
}

/** 安装时未成功的资源。 */
export interface BepackFailure {
  field: string;
  reason: string;
}

/** 升级时被禁用的旧资源。 */
export interface BepackDisabled {
  name: string;
  path: string;
  disabledAt: string;
  reason: string;
}

/** 整合包实例状态（非整合包实例为 null）。 */
export interface InstancePackSummary {
  instance: string;
  packId: string;
  version: string;
  manifestId: string;
  installedAt: string;
  packageSha256: string;
  /** `installing` 表示内容还没装完，实例页据此提供补装。 */
  contentState: string;
  gameVersion: string;
  loader?: string | null;
  resources: BepackResourceState[];
  failed: BepackFailure[];
  warnings: BepackFailure[];
  disabled: BepackDisabled[];
}

/** 更新检查结果。 */
export interface PackUpdateInfo {
  instance: string;
  currentVersion: string;
  latestVersion: string | null;
  available: boolean;
  requiresReinstall: boolean;
  gameVersion: string | null;
  notes: string[];
}

/** 读取实例的整合包状态。 */
export function bepackInstance(instance: string): Promise<InstancePackSummary | null> {
  return call<InstancePackSummary | null>("bepack_instance", { instance });
}

/** 检查整合包是否有更新。 */
export function bepackCheckUpdate(instance: string): Promise<PackUpdateInfo> {
  return call<PackUpdateInfo>("bepack_check_update", { instance });
}
