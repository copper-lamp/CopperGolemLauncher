// 开始页模块 API：版本清单 / 版本设置 / 启动游戏 / 封面 / 内容管理。
//
// 注意：Tauri v2 命令参数默认转 camelCase（`old_name` → `oldName`）；
// 结构体字段按各自 serde 约定（`VersionView` / `ContentItem` 为 snake_case，
// `VersionMetaUpdate` 为 snake_case），与后端声明一致。

import { call } from "./core";

/** 版本类型（与后端 `VersionMeta.version_type` 对应）。 */
export type VersionType = "release" | "preview" | "beta";

/** 版本清单视图（与后端 `VersionView` 同构，snake_case）。 */
export interface VersionView {
  name: string;
  source?: "levilauncher" | "bedrockboot";
  display_name?: string;
  game_version: string;
  version_type: string;
  /** True only for APK/APKS-backed Android game instances. */
  is_android: boolean;
  show_mod_panel: boolean;
  /** 铜自有实例强制开启；兼容实例使用来源设置。 */
  enable_isolation: boolean;
  enable_editor_mode: boolean;
  /** 以控制台子系统启动（后端改写游戏 exe 的 PE Subsystem，下次启动生效）。 */
  enable_console: boolean;
  /** 旧实例缺省启用；仅 copper_account_supported 时可编辑。 */
  use_copper_account: boolean;
  copper_account_supported: boolean;
  /** 该游戏版本是否支持编辑器模式；false 时前端应禁用该开关。 */
  editor_supported: boolean;
  registered: boolean;
  /** 该实例已安装的加载器版本；null = 未装。 */
  loader: string | null;
  /** 实例模式：original / levi / client（旧实例按 loader 推导）。 */
  mode: string;
  /** 实例创建时间（RFC3339；展示时只取日期部分）。 */
  created_at: string;
  /** 客户端模式选中的客户端库记录 id。 */
  client_id: string | null;
  /** 旧版客户端 DLL 路径（已弃用，仅兼容旧数据）。 */
  client_dll: string | null;
  logo_data_url: string | null;
  /** 版本目录绝对路径（打开文件夹用）。 */
  folder: string;
  /** External GDK binding; absent on Copper-owned instances. */
  compatibility?: CompatibilityStatus | null;
}

export interface CompatibilityStatus {
  state: 'bound' | 'disabled';
  disabled_reason: string | null;
  source_dir: string;
  /** Informational only: source PreLoader.dll or mods exists; never executes it. */
  source_loader_present?: boolean;
  content_disabled_reason?: string | null;
  data_mode: 'shared-source';
  data_dir: string | null;
  users_root: string | null;
  shared_content_root: string | null;
  capabilities: { launch: boolean; detach: boolean; rename: boolean; shared_save: boolean; content: boolean; mods: boolean; loader: boolean; client: boolean; source_write: boolean };
}
/** 版本设置部分更新（仅覆盖提供的字段；字段名 snake_case 与后端一致）。 */
export interface VersionMetaUpdate {
  show_mod_panel?: boolean;
  reset_mod_panel?: boolean;
  enable_isolation?: boolean;
  enable_editor_mode?: boolean;
  enable_console?: boolean;
  use_copper_account?: boolean;
  mode?: string;
  client_id?: string;
  client_dll?: string;
  launch_args?: string;
  env_vars?: string;
}

/** 启动结果（与后端 `LaunchOutcome` 对应）。 */
export type LaunchOutcome = "spawned" | "protocol";

/** 内容类型。 */
/** 内容类别（与后端 `home::content::ContentKind` 同构）。
 *
 * `templates` 对应 `development_behavior_packs`：MCBE 不自动加载它，
 * 但内容下载装进去的模板必须看得见，否则用户会以为「装完就消失」。
 */
export type ContentKind =
  | "resources"
  | "behavior"
  | "worlds"
  | "templates"
  | "screenshots";

/** 内容条目（与后端 `ContentItem` 同构，snake_case）。 */
export interface ContentItem {
  id: string;
  kind: ContentKind;
  name: string;
  path: string;
  /** 目录还是单个文件（压缩包、截图）。 */
  is_dir: boolean;
  /** 字节数；读取失败时为 null。 */
  size: number | null;
  /** 修改时间，Unix 毫秒；读取失败时为 null。 */
  modified: number | null;
}

/** 默认模式列表区条目类型。 */
export type DashboardKind = "world" | "server";

/** 默认模式列表区条目（与后端 `DashboardEntry` 同构）。 */
export interface DashboardEntry {
  id: string;
  kind: DashboardKind;
  name: string;
  version: string;
  detail: string;
  /** 服务器主机（世界为 null）。 */
  server_address?: string | null;
  /** 服务器端口（世界为 null）。 */
  server_port?: number | null;
  /** 封面（`images` 的第一张）；服务器为 null。 */
  image_data_url: string | null;
  /** 该条目全部可用预览图；服务器为空数组。 */
  images: string[];
}

/** 跨实例扫描本地世界与外部服务器。 */
export function homeDashboardEntries(): Promise<DashboardEntry[]> {
  return call<DashboardEntry[]>("home_dashboard_entries");
}

/** 版本清单（按创建时间倒序，新版本在前）。 */
export function homeVersionsList(): Promise<VersionView[]> {
  return call<VersionView[]>("home_versions_list");
}

/** 当前解析的游戏（版本）根目录（含自定义 `game.directory`）。 */
export function homeVersionsRoot(): Promise<string> {
  return call<string>("home_versions_root");
}

/** 单个版本信息。 */
export function homeVersionGet(name: string): Promise<VersionView> {
  return call<VersionView>("home_version_get", { name });
}

export interface LoaderOption { version: string; compatible: boolean; }

/** LeviLamina compatibility catalog for the selected game instance. */
export function homeLevilaminaOptions(name: string): Promise<LoaderOption[]> {
  return call<LoaderOption[]>("home_levilamina_options", { name });
}

/** Install or update LeviLamina and return the refreshed instance view. */
export function homeLevilaminaInstall(name: string, version: string): Promise<VersionView> {
  return call<VersionView>("home_levilamina_install", { name, version });
}

/** 部分更新版本设置，返回更新后的视图。 */
export function homeVersionSaveMeta(
  name: string,
  update: VersionMetaUpdate,
): Promise<VersionView> {
  return call<VersionView>("home_version_save_meta", { name, update });
}

/** 重命名版本（目录 + 元数据）。 */
export function homeVersionRename(
  oldName: string,
  newName: string,
): Promise<VersionView> {
  return call<VersionView>("home_version_rename", { oldName, newName });
}

/** 删除版本（游戏运行中后端拒绝；成功后广播 `version.removed`）。 */
export function homeVersionDelete(name: string): Promise<void> {
  return call<void>("home_version_delete", { name });
}

/** 启动游戏（成功后后台确认进程并广播 `game.launched` / `game.exited`）。 */
export type LaunchLogin = { mode: "system" } | { mode: "managed"; account_id: string };

export function homeLaunch(name: string, login?: LaunchLogin): Promise<LaunchOutcome> {
  return call<LaunchOutcome>("home_launch", { name, login });
}

/** Windows Bedrock protocol direct-connect request. Protocol acceptance is not connection confirmation. */
export function homeConnectServer(instance: string, address: string, port: number): Promise<LaunchOutcome> {
  return call<LaunchOutcome>("home_connect_server", { instance, address, port });
}

/** Start an isolated instance and quick-play a local world. */
export function homeLaunchWorld(instance: string, world: string): Promise<LaunchOutcome> {
  return call<LaunchOutcome>("home_launch_world", { instance, world });
}

/** 该版本的游戏进程是否在运行（开始页按钮形态的依据）。 */
export function homeGameRunning(name: string): Promise<boolean> {
  return call<boolean>("home_game_running", { name });
}

/** 结束该版本运行中的游戏进程，返回结束的进程数；未在运行时返回 0。 */
export function homeGameKill(name: string): Promise<number> {
  return call<number>("home_game_kill", { name });
}

/** 启动文件状态（hook 是否落位、导入是否生效、原始备份是否存在）。 */
export interface LaunchFileState {
  hook_dll_present: boolean;
  /** exe 导入表里已有 hook —— true 才代表隔离 / 加载器注入在生效。 */
  injected: boolean;
  backup_exists: boolean;
  backup_bytes: number;
  console: boolean;
}

export function homeLaunchFileState(name: string): Promise<LaunchFileState> {
  return call<LaunchFileState>("home_launch_file_state", { name });
}

/** 还原为未注入的原始启动文件。 */
export function homeLaunchFileRestore(name: string): Promise<void> {
  return call<void>("home_launch_file_restore", { name });
}

/** 删除原始启动文件备份。 */
export function homeLaunchBackupDelete(name: string): Promise<void> {
  return call<void>("home_launch_backup_delete", { name });
}

/** 预加载清单探测摘要。 */
export interface PreloadSummary {
  entry_count: number;
  loader_name: string | null;
  /** 被外部预加载器接管时为 true（此时本启动器不加载任何原生模块）。 */
  external_preloader: boolean;
}

export function homePreloadSummary(name: string): Promise<PreloadSummary> {
  return call<PreloadSummary>("home_preload_summary", { name });
}

/** 保存版本封面（`data:image/png;base64,...`，前端已裁剪 256×256 方形）。 */
export function homeLogoSet(name: string, dataUrl: string): Promise<void> {
  return call<void>("home_logo_set", { name, dataUrl });
}

/** 移除版本封面。 */
export function homeLogoRemove(name: string): Promise<void> {
  return call<void>("home_logo_remove", { name });
}

/** 版本已加入资源清单。 */
export function homeContentList(name: string): Promise<ContentItem[]> {
  return call<ContentItem[]>("home_content_list", { name });
}

/** Save an installed resource to a location selected in the native picker. */
export function homeContentExport(name: string, itemId: string): Promise<boolean> {
  return call<boolean>("home_content_export", { name, itemId });
}

/** 删除内容条目。 */
export function homeContentRemove(name: string, itemId: string): Promise<void> {
  return call<void>("home_content_remove", { name, itemId });
}

/** 内容条目预览图（data URL）；没有图标时返回 null。 */
export function homeContentPreview(
  name: string,
  itemId: string,
): Promise<string | null> {
  return call<string | null>("home_content_preview", { name, itemId });
}

/** 在文件管理器中定位内容条目，返回其绝对路径。 */
export function homeContentOpenFolder(
  name: string,
  itemId: string,
): Promise<string> {
  return call<string>("home_content_open_folder", { name, itemId });
}

// ---------------------------------------------------------------- 模组管理

/** 模组视图（与后端 `ModView` 同构，snake_case）。 */
export interface ModView {
  /** 模组文件夹名（后续操作的句柄）。 */
  folder: string;
  name: string;
  version: string;
  mod_type: string;
  author: string;
  entry: string;
  enabled: boolean;
  /** 模组文件夹绝对路径。 */
  path: string;
  /** 模组介绍（清单可选扩展字段，缺省为空）。 */
  description: string;
  /** 模组图标（data URL；清单未声明且目录里没有图标文件时为 null）。 */
  icon: string | null;
  /** 来源内容 id：从内容目录安装的模组才有，手动导入为 null（详情页跳转用）。 */
  source_id: string | null;
  lip_package?: { key: string; id: string; variant: string; version: string; explicit: boolean } | null;
}

export interface PcModEntry {
  key: string;
  status: 'available' | 'current' | 'incompatible' | 'pending' | 'failed' | 'local' | 'unavailable';
  current_version: string;
  source_id?: string | null;
  target_version?: string | null;
  reason?: string | null;
  icon?: string | null;
  folders?: string[];
}

export interface PcModPlan {
  token: string;
  changes: { key: string; from?: string | null; to?: string | null; kind?: string }[];
  notes: string[];
}

export function pcModsUpdates(name: string, force: boolean, allowPrerelease: boolean) {
  return call<{ checked_at: number; entries: PcModEntry[]; reason?: string | null; status: 'ok' | 'partial' | 'unavailable' | 'blocked' }>(
    'home_pc_mods_updates', { name, force, allowPrerelease }, { timeoutMs: 180_000, silent: true },
  );
}

export function pcModsPlan(name: string, expected: Record<string, string>, allowPrerelease: boolean) {
  return call<PcModPlan>('home_pc_mods_plan', { name, keys: Object.keys(expected), expected, allowPrerelease }, { timeoutMs: 180_000 });
}

export function pcModsApply(name: string, token: string) {
  return call<void>('home_pc_mods_apply', { name, token }, { timeoutMs: 3_600_000 });
}

/** 模组清单结果（`skipped` 为缺少清单被跳过的目录数）。 */
export interface ModListResult {
  mods: ModView[];
  skipped: number;
}

/** 模组清单。 */
export function homeModsList(name: string): Promise<ModListResult> {
  return call<ModListResult>("home_mods_list", { name });
}

/** Android launcher-side native modules; separate from loader-managed mods. */
export function androidNativeModulesList(name: string): Promise<ModView[]> {
  return call<{ mods: ModView[] }>("android_native_modules_list", { name }).then((result) => result.mods);
}

export function androidNativeModuleSetEnabled(name: string, folder: string, enabled: boolean): Promise<void> {
  return call<void>("android_native_modules_set_enabled", { name, folder, enabled });
}

export function androidNativeModuleRemove(name: string, folder: string): Promise<void> {
  return call<void>("android_native_modules_remove", { name, folder });
}

/** 可更新的模组（只有来自内容目录、且目录里有更新版本的模组会返回）。 */
export interface ModUpdate {
  folder: string;
  latest_version: string;
  /** 来源下载记录 id（一键更新时后端据此重新投递，前端只用来判断归属）。 */
  record_id: string;
}

/**
 * 检查可更新的模组。
 *
 * 手动导入的 ZIP / DLL 没有来源信息，不会出现在结果里；调用方按 `folder` 匹配清单即可。
 * 这是**网络请求**，列表应先渲染再补徽标。
 */
export function homeModsUpdates(name: string): Promise<ModUpdate[]> {
  return call<ModUpdate[]>("home_mods_updates", { name });
}

/** 从 ZIP 导入模组；重名且未显式覆盖时抛 `KernelApiError`（`kind === "conflict"`）。 */
export function homeModsImportZip(
  name: string,
  sourcePath: string,
  overwrite = false,
): Promise<ModView> {
  return call<ModView>("home_mods_import_zip", { name, sourcePath, overwrite });
}

/** 从单个 DLL 导入模组（自动生成清单）。 */
export function homeModsImportDll(
  name: string,
  sourcePath: string,
  modName: string,
  modType: string,
  version: string,
  overwrite = false,
): Promise<ModView> {
  return call<ModView>("home_mods_import_dll", {
    name,
    sourcePath,
    modName,
    modType,
    version,
    overwrite,
  });
}

/** 启用 / 停用模组。 */
export function homeModsSetEnabled(
  name: string,
  folder: string,
  enabled: boolean,
): Promise<void> {
  return call<void>("home_mods_set_enabled", { name, folder, enabled });
}

/** 删除模组（移除整个模组文件夹）。 */
export function homeModsRemove(name: string, folder: string): Promise<void> {
  return call<void>("home_mods_remove", { name, folder });
}

/** 批量启用 / 停用，返回实际处理的数量（多选面板用）。 */
export function homeModsSetEnabledMany(
  name: string,
  folders: string[],
  enabled: boolean,
): Promise<number> {
  return call<number>("home_mods_set_enabled_many", { name, folders, enabled });
}

/** 批量删除，返回实际删除的数量（多选面板用）。 */
export function homeModsRemoveMany(name: string, folders: string[]): Promise<number> {
  return call<number>("home_mods_remove_many", { name, folders });
}

/** 应用更新：把选中的模组按目录最新版本重新投递到下载队列，返回投递任务数。 */
export function homeModsApplyUpdates(name: string, folders: string[]): Promise<number> {
  return call<number>("home_mods_apply_updates", { name, folders });
}

/** 编辑模组清单，返回更新后的视图。 */
export function homeModsSaveManifest(
  name: string,
  folder: string,
  modName: string,
  entry: string,
  version: string,
  modType: string,
  author: string,
): Promise<ModView> {
  return call<ModView>("home_mods_save_manifest", {
    name,
    folder,
    modName,
    entry,
    version,
    modType,
    author,
  });
}

/** 在系统文件管理器中打开模组目录，返回目录绝对路径。 */
export function homeModsOpenFolder(name: string): Promise<string> {
  return call<string>("home_mods_open_folder", { name });
}

/** 版本目录快捷方式的目标。 */
export type VersionDirKind = "version" | "mods" | "worlds" | "screenshots";

/** 打开版本 / 模组 / 存档 / 已存在的截图目录，返回绝对路径；截图目录缺失时不创建。 */
export function homeVersionOpenDir(name: string, kind: VersionDirKind): Promise<string> {
  return call<string>("home_version_open_dir", { name, kind });
}

// ---------------------------------------------------------------- 客户端库

/** 启动器管理的第三方客户端（与后端 module.home.client.ClientView 同构）。 */
export interface ClientView {
  id: string;
  name: string;
  file_name: string;
  sha256: string;
  size: number;
  imported_at: number;
  /** 启动后等待多久再注入（毫秒），按客户端保存，默认 10000。 */
  inject_delay_ms: number;
  /** 客户端 DLL 的绝对路径。 */
  path: string;
  /** 文件是否还在客户端目录里。 */
  available: boolean;
}

/** 一次客户端注入的结果（事件 client-inject_result 的负载）。 */
export interface ClientInjectResult {
  instance: string;
  client_id: string;
  client_name: string;
  success: boolean;
  error: string | null;
  source: "auto" | "manual" | string;
  /** Unix 毫秒时间戳。 */
  at: number;
}

/** 本地客户端库列表（开始页模块内部，Windows 专属）。 */
export function homeClientsList(): Promise<ClientView[]> {
  return call<ClientView[]>("home_clients_list");
}

/** 官方发布目录中的客户端资产。 */
export interface ClientCatalogEntry {
  id: string;
  name: string;
  version: string;
  source_url: string;
  asset_name: string;
  compatible: boolean | null;
}

/** 获取官方客户端目录。 */
export function homeClientCatalog(): Promise<ClientCatalogEntry[]> {
  return call<ClientCatalogEntry[]>("home_client_catalog");
}

/** 下载官方资产并通过本地客户端导入校验。 */
export function homeClientInstall(id: string, name?: string): Promise<ClientView> {
  return call<ClientView>("home_client_install", { id, name });
}

/** 导入客户端 DLL（会复制进启动器数据目录并写库）。 */
export function homeClientImport(sourcePath: string, name: string): Promise<ClientView> {
  return call<ClientView>("home_client_import", { sourcePath, name });
}

/** 调整客户端注入延迟（毫秒）；后端会校验 1–120 秒并返回更新后的记录。 */
export function homeClientSetInjectDelay(id: string, delayMs: number): Promise<ClientView> {
  return call<ClientView>("home_client_set_inject_delay", { id, delayMs });
}

/** 删除客户端（数据库记录 + 文件；游戏正在使用该 DLL 时会失败）。 */
export function homeClientDelete(id: string): Promise<void> {
  return call<void>("home_client_delete", { id });
}

/** 游戏运行期间重新注入该实例选中的客户端（结果经事件返回）。 */
export function homeClientReinject(name: string): Promise<void> {
  return call<void>("home_client_reinject", { name });
}

// ---------------------------------------------------------------- 游玩时长

/**
 * 一条已结算的游玩会话（UTC 毫秒）。
 *
 * 内核只存 UTC，**不做本地日期切分**：按自然日聚合由前端按设备时区完成
 * （跨午夜的会话要拆到两天）。见 docs/模块/开始页/小组件数据契约.md。
 */
export interface PlaySession {
  instance: string;
  started_ms: number;
  ended_ms: number;
}

/** 陪伴起点：内核首次成功启动时的 UNIX 毫秒。 */
export interface CompanionInfo {
  first_seen_ms: number;
}

/** 与 `[fromMs, toMs)` 相交的会话，按开始时间升序。 */
export function homePlaytimeSessions(fromMs: number, toMs: number): Promise<PlaySession[]> {
  return call<PlaySession[]>("home_playtime_sessions", { fromMs, toMs });
}

/** 陪伴起点（首次成功启动内核的本地日期时间点）。 */
export function homePlaytimeCompanion(): Promise<CompanionInfo> {
  return call<CompanionInfo>("home_playtime_companion");
}
