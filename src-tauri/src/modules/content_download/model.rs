//! 内容下载模块 · 统一内容模型。
//!
//! 内容下载把两类数据源（CurseForge：行为包 / 材质包 / 光影包；
//! LIP：LL 模组）归一为同一份模型供前端消费，字段 `camelCase` 序列化。
//!
//! 约定：
//! - `id` 为跨源唯一键：CurseForge 用 `cf:<modId>`，LIP 用 `lip:<identifier>`。
//! - `content_type` 取值 `behavior_pack` / `texture_pack` / `world` / `shader` / `ll_mod`。
//! - `source` 取值 `curseforge` / `lip`（供"按来源过滤"）。

use serde::{Deserialize, Serialize};

/// 内容类型。
pub const TYPE_BEHAVIOR_PACK: &str = "behavior_pack";
pub const TYPE_TEXTURE_PACK: &str = "texture_pack";
pub const TYPE_WORLD: &str = "world";
pub const TYPE_SHADER: &str = "shader";
pub const TYPE_LL_MOD: &str = "ll_mod";
/// 整合包（BePack V2 标准包，完整可玩实例）。
pub const TYPE_PACK: &str = "pack";

/// 内容来源。
pub const SOURCE_CURSEFORGE: &str = "curseforge";
pub const SOURCE_LIP: &str = "lip";
/// 安卓 LL 模组（LeviMC 官方 v5 目录，`.mcmod` / `.levipack` / `.so` 直装）。
///
/// 与 [`SOURCE_LIP`] 分开的原因见 `ll_android.rs` 模块文档：lip 依赖 lipd +
/// BDS，且 lipr 资产全为 `win-x64`，安卓上既不可执行也无产物；安卓改从与桌面
/// 同源的 v5 目录按 `client + android-arm64` 过滤，并从包清单解析直链。
pub const SOURCE_LL_ANDROID: &str = "lla";
/// BedrockMod 官方整合包目录（BePack V2 registry 的 catalog 分支）。
pub const SOURCE_BEDROCKMOD: &str = "bedrockmod";

/// 排序方式：按下载量降序（默认）。
pub const SORT_DOWNLOADS_DESC: &str = "downloads_desc";
/// 排序方式：按下载量升序。
pub const SORT_DOWNLOADS_ASC: &str = "downloads_asc";
/// 排序方式：按名称升序（字典序）。
pub const SORT_NAME_ASC: &str = "name_asc";
/// 排序方式：按最近更新降序。
pub const SORT_UPDATED_DESC: &str = "updated_desc";

/// 归一化未知 / 空排序串为默认排序。
pub fn normalize_sort(sort: Option<&str>) -> &'static str {
    match sort.map(str::trim) {
        Some(SORT_DOWNLOADS_ASC) => SORT_DOWNLOADS_ASC,
        Some(SORT_NAME_ASC) => SORT_NAME_ASC,
        Some(SORT_UPDATED_DESC) => SORT_UPDATED_DESC,
        _ => SORT_DOWNLOADS_DESC,
    }
}

/// 列表卡片内容项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentItem {
    /// 跨源唯一 id（`cf:<modId>` / `lip:<identifier>`）。
    pub id: String,
    /// 来源：`curseforge` / `lip`。
    pub source: String,
    /// 内容类型。
    pub content_type: String,
    pub name: String,
    pub description: String,
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    /// 分类 / 标签（用于过滤）。
    pub categories: Vec<String>,
    /// 支持的 MCBE 游戏版本范围（最低～最高，粗略聚合）。
    pub min_game_version: Option<String>,
    pub max_game_version: Option<String>,
    /// 最新版本号。
    pub latest_version: String,
    /// 下载量（近似热度，用于排序）。
    pub download_count: u64,
    /// 最近一次发布时间（ISO8601）。仅安卓目录源有此项，用于「最近更新」排序。
    ///
    /// 缺省不序列化，避免桌面来源（lipr 无更新时间）向下游泄漏空字段。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub latest_published_at: String,
}

/// 详情页内的一个可下载文件 / 版本。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentFile {
    pub id: String,
    /// 版本号（如 `1.0.0`；CurseForge 用 `latestFilesIndexes.gameVersion` 相近值）。
    pub version: String,
    pub filename: String,
    pub download_url: String,
    /// 文件大小（字节）。
    pub size: u64,
    /// 单个文件或精确发布资产的下载次数，不使用项目总量。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_count: Option<u64>,
    /// 期望 sha256（可选，命中时投递给下载引擎做完整性校验）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// 适配的 MCBE 游戏版本列表。
    pub game_versions: Vec<String>,
    /// 前置 / 可选依赖。
    pub dependencies: Vec<ContentDependency>,
    /// 发布类型：release / beta / alpha。
    pub release_type: String,
    /// LIP 包的 variant（如 `client` / `server`）。仅 LIP 来源存在。
    ///
    /// LIP 安装必须把 variant 独立下发给 lipd（包引用形如
    /// `github.com/owner/repo#<variant>@<version>`），不能只藏在 `id` 里。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// 该文件或发布的时间（ISO 8601），用于展示该条目的更新时间。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub published_at_hint: String,
}

/// 只用于详情页叠加显示，不参与安装。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentFileStats {
    pub id: String,
    pub size: u64,
    pub download_count: Option<u64>,
    pub published_at_hint: String,
}

impl ContentFileStats {
    pub(super) fn from_file(file: ContentFile) -> Option<Self> {
        if file.size == 0 && file.download_count.is_none() { return None; }
        Some(Self { id: file.id, size: file.size, download_count: file.download_count,
            published_at_hint: file.published_at_hint })
    }
}

/// 依赖项（前置模组跳转 / 可选依赖）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentDependency {
    /// 依赖项的跨源 id（可经详情命令跳转）。
    pub ref_id: String,
    /// 展示名（未知为空）。
    pub name: String,
    /// `required` / `optional`。
    pub kind: String,
}

/// 内容详情。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentDetail {
    /// 供前端立即派生的列表信息。
    pub item: ContentItem,
    /// 项目主页（来源站 / GitHub），用于"快速链接"跳转。
    pub project_url: Option<String>,
    /// GitHub 仓库 URL（存在时可拉取 readme；中文优先 `readme-zh-cn`）。
    pub repo_url: Option<String>,
    /// 全部作者名。
    pub authors: Vec<String>,
    /// 全部可下载文件 / 版本。
    pub files: Vec<ContentFile>,
    /// 涉及的全部 MCBE 游戏版本（已去重、降序），供版本分类。
    pub game_versions: Vec<String>,
    /// 整合包信息。仅 `bedrockmod` 来源填充，其它来源不序列化该字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<PackInfo>,
}

/// 整合包详情（`bedrockmod` 来源专用）。
///
/// 与通用 `files` 并存：`files` 供现有详情页渲染版本列表，`pack` 提供安装
/// 与升级需要的精确字段（游戏版本、加载器、包摘要、发布信息）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInfo {
    /// 作者仓库（`owner/name`），用于「快速链接」与文档来源。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// 包模式（当前只有 `standard`）。
    pub mode: String,
    /// 列表展示用：最新版本声明的游戏版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_version: Option<String>,
    /// 列表展示用：加载器描述（`levilamina 26.51.9`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<String>,
    /// 可选安装的版本（仅 active，稳定版在前）。
    pub versions: Vec<PackVersion>,
}

/// 整合包的一个可安装版本。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackVersion {
    pub version: String,
    pub filename: String,
    pub size: u64,
    pub sha256: String,
    pub download_url: String,
    /// 该版本精确绑定的游戏版本。
    pub game_version: String,
    /// 加载器描述（`levilamina 26.51.9`）；无加载器为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<String>,
    pub target: String,
    pub published_at: String,
    pub release_url: String,
    /// `active` / `yanked` 等目录状态。
    pub state: String,
}

/// 列表查询参数（命令层入参，camelCase）。
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContentListQuery {
    /// 按来源过滤（`curseforge` / `lip`）。
    pub source: Option<String>,
    /// 按内容类型过滤（`behavior_pack` 等）。
    pub content_type: Option<String>,
    /// 搜索关键字。
    pub search: Option<String>,
    /// 按 MCBE 游戏版本过滤（CurseForge 原生支持；LL 模组无游戏版本元数据，不过滤）。
    pub game_version: Option<String>,
    /// 排序方式（`downloads_desc` / `downloads_asc` / `name_asc` / `updated_desc`）。
    pub sort: Option<String>,
    /// 分类 / 标签过滤（按名称精确匹配，大小写不敏感）。
    ///
    /// 三个来源的"标签"语义不同：CurseForge 是**类别名**（反查 categoryId），
    /// lip / lla 是模组清单里的 tags。名字查不到时各来源按"不过滤"处理，
    /// 不伪造空结果。
    pub tag: Option<String>,
    /// 页码（从 0 起），每页默认 40。
    pub page: u32,
}

/// 每页条数（与来源分页对齐，不可用则客户端截断）。
pub const PAGE_SIZE: u32 = 40;

/// 列表返回。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentListPage {
    pub items: Vec<ContentItem>,
    /// 是否还有下一页。
    pub has_more: bool,
    /// 匹配总数（权威值）。各来源都必须给真数，前端据此算总页数。
    pub total: u64,
    /// 总页数（1 基）。分页 UI 直接用它，不再靠"已探索页数"猜末页。
    pub total_pages: u64,
}
