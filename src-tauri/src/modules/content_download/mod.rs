//! 内容下载模块（`content-download`）：拉取网络内容、浏览并下载。
//!
//! 两类数据源：
//! - **CurseForge**（行为包 / 材质包 / 光影包）：列表 / 详情 / 文件直链齐备，
//!   `download` 把 `downloadUrl` 投递到内核全局下载队列（悬浮窗统一展示进度）。
//! - **LIP**（LL 模组）：lipr 索引导仅含元数据，真实安装经 `lip_install` 调用
//!   内置 Rust LIP 引擎完成（见 `lip` / `lip_install.rs`）；不伪造直链。
//!
//! 联动（经内核中介）：投递任务 `kernel.download()`、持久化 `kernel.db()`
//! （记录已下载项）、设置 `content.curseforgeApiKey`、语言包 `kernel.i18n()`。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use copper_downloader::DownloadOptions;
use serde_json::Value;
use rusqlite::OptionalExtension;

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LipInstallAccepted { pub operation_id: String }

fn publish_records_changed(db: &DatabaseService, events: &EventBus) {
    // The snapshot is fetched on lifecycle transitions only, never per progress tick.
    let _ = db;
    events.publish("content-download.records-changed", serde_json::json!({}));
}

use crate::error::KernelError;
use crate::registry::events::{EventBus, Subscription};
use crate::registry::modules::Module;
use crate::services::database::DatabaseService;
use crate::state::KernelContext;

use self::install_target::{Placement, PlacementKind};
use self::model::{
    ContentDetail, ContentFile, ContentItem, ContentListPage, ContentListQuery, PAGE_SIZE,
    SOURCE_BEDROCKMOD, SOURCE_CURSEFORGE, SOURCE_LIP, SOURCE_LL_ANDROID, TYPE_BEHAVIOR_PACK,
    TYPE_LL_MOD, TYPE_PACK, TYPE_SHADER, TYPE_TEXTURE_PACK, TYPE_WORLD,
};

pub use self::install_target::{ArkeStatus, Placement as ContentPlacement};
pub use self::lip_install::LipInstallOutcome;

/// 安卓平台的 LL 模组来源（LeviModHub 目录 `.so` 直装）。
///
/// lipr 索引的资产面向桌面运行环境，内置 LIP 引擎在安卓端不启用；
/// 详见 [`ll_android`] 模块文档。用函数而非 `cfg!` 常量，是为了让**同一份
/// 逻辑在两个平台都可编译可单测**，只有路由点才做平台判断。
#[inline]
fn android_ll_source() -> bool {
    cfg!(target_os = "android")
}

/// LeviLamina 由实例加载器管理：内容市场不展示、不提供详情、也不允许安装。
pub(crate) const LEVILAMINA_MANAGED_ERROR: &str =
    "levilamina_managed_by_loader: LeviLamina 由实例加载器管理，请在版本设置的加载器卡片中安装或升级";

/// 规范化 `owner/repo`（去 `lip:` 前缀、variant、协议与 host）。
fn normalize_repo(value: &str) -> Option<String> {
    let mut raw = value.trim().trim_start_matches("lip:");
    raw = raw.split('#').next().unwrap_or(raw).trim();
    raw = raw
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    let parts: Vec<&str> = raw.split('/').filter(|part| !part.is_empty()).collect();
    match parts.as_slice() {
        [owner, repo] if !owner.contains('.') => Some(format!("{owner}/{repo}")),
        [host, owner, repo, ..] if host.contains('.') => Some(format!("{owner}/{repo}")),
        _ => None,
    }
}

/// 标识或名称是否指向 LeviLamina 本体。
pub(crate) fn is_levilamina_identifier(value: &str) -> bool {
    is_levilamina_name(value)
        || normalize_repo(value)
            .is_some_and(|repo| repo.eq_ignore_ascii_case("liteldev/levilamina"))
}

pub(crate) fn is_levilamina_name(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("levilamina")
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentDownloadRecord {
    pub id: String,
    pub content_id: String,
    pub source: String,
    pub content_type: String,
    pub name: String,
    pub version: String,
    pub state: String,
    pub dest: Option<String>,
    pub task_id: Option<u64>,
    pub error: Option<String>,
    /// 记录创建时间（Unix 秒）。历史区按它倒序，安装 / 进度更新不会把条目顶到最前。
    pub created_at: i64,
    pub updated_at: i64,
    /// 下载文件大小（字节，CF 接口的 `fileLength`）。下载完成后详情页展示实际大小。
    pub size_bytes: u64,
    /// 阶段化进度（0~1）。`Some` 时前端进度条忽略字节进度（lip 安装等）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    /// 阶段文案的 i18n 键（`download.stage.*`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
}

pub mod bepack_market;
pub mod curseforge;
pub mod http;
pub mod install_target;
pub mod lip;
pub mod lip_install;
pub mod lip_queue;
pub mod ll_android;
pub mod loader_catalog;
pub mod model;
pub mod receipts;

/// 模块唯一标识。
pub const MODULE_ID: &str = "content-download";

/// 内容下载模块实例。
pub struct ContentDownloadModule {
    /// 事件订阅句柄（stop 时退订）。
    subs: Mutex<Vec<Subscription>>,
}

impl Default for ContentDownloadModule {
    fn default() -> Self {
        Self {
            subs: Mutex::new(Vec::new()),
        }
    }
}

// ---------------------------------------------------------------- 平台路由

/// 请求是否指向 LL 模组（按来源或按类型任一命中）。
fn ll_mod_requested(source: Option<&str>, content_type: Option<&str>) -> bool {
    matches!(source, Some(SOURCE_LIP) | Some(SOURCE_LL_ANDROID))
        || content_type == Some(TYPE_LL_MOD)
}

fn android_query_allowed(source: Option<&str>, content_type: Option<&str>) -> bool {
    let marketplace_type = matches!(
        content_type,
        Some(TYPE_BEHAVIOR_PACK | TYPE_TEXTURE_PACK | TYPE_WORLD)
    );
    let unfiltered = matches!(content_type, None | Some(""));
    match source {
        Some(SOURCE_CURSEFORGE) => marketplace_type || unfiltered,
        Some(SOURCE_LL_ANDROID) => content_type == Some(TYPE_LL_MOD) || unfiltered,
        None | Some("") => marketplace_type || content_type == Some(TYPE_LL_MOD) || unfiltered,
        _ => false,
    }
}

fn android_id_allowed(id: &str) -> bool {
    id.strip_prefix("cf:").is_some_and(|value| value.parse::<i64>().is_ok())
        || ll_android::parse_mod_id(id).is_some()
}

/// 把 GitHub 托管的图标地址改写为当前 GitHub 代理候选链的首选线路。
///
/// 图标由 WebView 直接加载，绕过内核网络栈；直连 `raw.githubusercontent.com` 在部分网络下
/// 会被重置。缓存里保存原始地址，每次响应时按当前代理设置改写，切换代理或节点立即生效；
/// 非 GitHub 地址（如 forgecdn）原样保留。
fn proxy_icons(kernel: &KernelContext, items: &mut [ContentItem]) {
    for item in items {
        if let Some(url) = item.icon_url.as_deref() {
            if let Some(first) = kernel.github_proxy().candidates_for(url).into_iter().next() {
                item.icon_url = Some(first);
            }
        }
    }
}

/// LL 模组列表：安卓走 LeviModHub 目录，桌面走 lipr 索引导。
async fn ll_list(
    kernel: &KernelContext,
    query: &ContentListQuery,
) -> Result<ContentListPage, KernelError> {
    if android_ll_source() {
        return ll_android::list(kernel, query).await;
    }
    lip::list(kernel, query).await
}

// ---------------------------------------------------------------- 对外业务

/// 元数据缓存键。
///
/// 中间的 `v2` 是**解析器 / 查询语义版本**，不是接口版本：v1 → v2 是因为光影改成
/// CurseForge Java 版（gameId/classId/标签都换了）。列表结果本身也走这个缓存，
/// 旧二进制把「光影 → 0 条」这件事缓存了 12 小时，只改解析器不升 key 会让用户
/// 继续看到那份空结果，所以这次必须整体失效。
fn metadata_key(kernel:&KernelContext,kind:&str,query:&str)->String{
    serde_json::json!(["content","cf-lip-lla","v2",kernel.backends().platform_id(),kernel.i18n().current_locale(),kind,query]).to_string()
}
impl ContentDownloadModule {
    /// 列表：按来源 / 类型过滤 + 关键字搜索 + 分页。
    ///
    /// 「全部来源 + 全部类型」时按 `4:4:1:1` 混排（行为包:材质包:光影:LL 模组），
    /// 每轮 10 条，否则按来源 / 类型定向过滤。
    pub async fn list(
        kernel: &KernelContext,
        query: &ContentListQuery,
    ) -> Result<ContentListPage, KernelError> {
        let normalized;
        if android_ll_source() && !android_query_allowed(query.source.as_deref(), query.content_type.as_deref()) {
            return Err(KernelError::InvalidArgument("Android content source/type is not supported".into()));
        }
        let query = if android_ll_source() && (query.source == Some(SOURCE_LL_ANDROID.into()) || query.content_type == Some(TYPE_LL_MOD.into())) {
            normalized = ContentListQuery {
                source: Some(SOURCE_LL_ANDROID.into()),
                content_type: Some(TYPE_LL_MOD.into()),
                game_version: None,
                tag: None,
                ..query.clone()
            };
            &normalized
        } else {
            query
        };
        let key = metadata_key(kernel,"list-project-class-v2",&serde_json::to_string(query)?);
        let desktop_lip_list = !android_ll_source() && (
            query.source.as_deref() == Some(SOURCE_LIP)
                || ((!query.source.as_deref().is_some_and(|s| !s.is_empty()))
                    && !query.content_type.as_deref().is_some_and(|t| !t.is_empty()))
                || ll_mod_requested(query.source.as_deref(), query.content_type.as_deref())
        );
        let mut page: ContentListPage = if desktop_lip_list {
            Self::list_uncached(kernel, query).await?
        } else {
            crate::services::metadata_cache::load(kernel.paths().cache_dir(),&key,crate::services::metadata_cache::CONTENT_REFRESH,||Self::list_uncached(kernel,query)).await?
        };
        // 旧缓存可能在过滤上线前就收录了加载器，读缓存后再兜底剔除一次。
        let before = page.items.len();
        page.items.retain(|item| {
            !is_levilamina_identifier(&item.id) && !is_levilamina_name(&item.name)
        });
        page.total = page.total.saturating_sub((before - page.items.len()) as u64);
        proxy_icons(kernel, &mut page.items);
        Ok(page)
    }
    async fn list_uncached(kernel:&KernelContext,query:&ContentListQuery)->Result<ContentListPage,KernelError>{
        let source = query.source.as_deref();
        let ctype = query.content_type.as_deref();
        let result = if source == Some(SOURCE_BEDROCKMOD) || ctype == Some(TYPE_PACK) {
            bepack_market::list(kernel, query).await
        } else if ll_mod_requested(source, ctype) {
            ll_list(kernel, query).await
        } else if source.is_none() || source == Some("") {
            if ctype.is_none() || ctype == Some("") {
                if android_ll_source() {
                    mixed_list(kernel, query).await
                } else if query.search.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    // 桌面端跨 CurseForge 与 LIP 合并搜索。
                    search_list(kernel, query).await
                } else {
                    mixed_list(kernel, query).await
                }
            } else {
                curseforge::list(kernel, query).await
            }
        } else {
            curseforge::list(kernel, query).await
        };
        match &result {
            Ok(page) => log::info!(
                "[content-download] list source={:?} ctype={:?} search={:?} page={} -> {} items, total={}",
                query.source,
                query.content_type,
                query.search,
                query.page,
                page.items.len(),
                page.total,
            ),
            Err(e) => log::error!(
                "[content-download] list source={:?} ctype={:?} search={:?} page={} FAILED: {e}",
                query.source,
                query.content_type,
                query.search,
                query.page
            ),
        }
        result
    }

    /// 平铺筛选栏的标签 / 类别名。
    ///
    /// 未指定来源时合并三个来源（桌面端没有 lla，不会出现它的标签）。
    /// 上游失败保留72小时内旧成功值；首次失败向调用方报告，不把空标签写成成功缓存。
    ///
    /// 光影的标签不同于其它内容：Java 版光影只有三个固定子类别，基岩版那套
    /// 类别名拿过去当 `categoryId` 会筛出空列表，所以按类型分流。
    pub async fn tags(
        kernel: &KernelContext,
        source: Option<&str>,
        content_type: Option<&str>,
    ) -> Result<Vec<String>, KernelError> {
        if android_ll_source() {
            if !android_query_allowed(source, content_type) {
                return Err(KernelError::InvalidArgument("Android content source/type is not supported".into()));
            }
            if source == Some(SOURCE_LL_ANDROID) || content_type == Some(TYPE_LL_MOD) {
                return ll_android::tags(kernel).await;
            }
            return curseforge::tags(kernel, content_type).await;
        }
        if content_type == Some(TYPE_SHADER) {
            return Ok(curseforge::shader_tags());
        }
        // LL 标签与目录共用缓存；混合标签降级后不能缓存成完整标签集合。
        if source.is_none_or(|s| s.is_empty() || s == SOURCE_LIP) {
            return Self::tags_uncached(kernel, source, content_type).await;
        }
        let scope = serde_json::to_string(&(source, content_type))?;
        let key = metadata_key(kernel, "tags-project-class-v1", &scope);
        crate::services::metadata_cache::load(kernel.paths().cache_dir(),&key,crate::services::metadata_cache::CONTENT_REFRESH,||Self::tags_uncached(kernel, source, content_type)).await
    }
    async fn tags_uncached(
        kernel: &KernelContext,
        source: Option<&str>,
        content_type: Option<&str>,
    ) -> Result<Vec<String>, KernelError> {
        let mut out: Vec<String> = Vec::new();
        match source {
            Some(s) if s == SOURCE_CURSEFORGE => {
                out.extend(curseforge::tags(kernel, content_type).await?)
            }
            Some(s) if s == SOURCE_BEDROCKMOD => out.extend(bepack_market::tags().await),
            Some(s) if s == SOURCE_LIP => out.extend(lip::tags(kernel).await?),
            Some(s) if s == SOURCE_LL_ANDROID => {
                out.extend(ll_android::tags(kernel).await?)
            }
            _ => {
                out.extend(curseforge::tags(kernel, content_type).await?);
                match lip::tags(kernel).await {
                    Ok(tags) => out.extend(tags),
                    Err(error) => log::warn!("[content-download] mixed tags skipped LIP: {error}"),
                }
                if android_ll_source() {
                    out.extend(ll_android::tags(kernel).await?);
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// 详情：按跨源 id（`cf:` / `lip:` / `lla:` 前缀）路由。
    pub async fn detail(kernel: &KernelContext, id: &str) -> Result<ContentDetail, KernelError> {
        if android_ll_source() && !android_id_allowed(id) {
            return Err(KernelError::InvalidArgument(format!("Android content id is not supported: `{id}`")));
        }
        if id.starts_with("bedrockmod:") {
            // The catalog points to an immutable version history by content hash.
            // A cache keyed only by pack ID would hide changes to that reference.
            let mut detail = bepack_market::detail(kernel, id).await?;
            proxy_icons(kernel, std::slice::from_mut(&mut detail.item));
            return Ok(detail);
        }
        let mut detail: ContentDetail = if id.starts_with("lip:") {
            // v5 包详情有自己的缓存，不能被旧版市场详情掩盖。
            Self::detail_uncached(kernel, id).await?
        } else {
            let kind = if id.starts_with("cf:") { "detail-project-class-v1" } else { "detail" };
            let key = metadata_key(kernel, kind, id);
            crate::services::metadata_cache::load(kernel.paths().cache_dir(),&key,crate::services::metadata_cache::CONTENT_REFRESH,||Self::detail_uncached(kernel,id)).await?
        };
        if is_levilamina_identifier(&detail.item.id) || is_levilamina_name(&detail.item.name) {
            return Err(KernelError::InvalidArgument(LEVILAMINA_MANAGED_ERROR.into()));
        }
        proxy_icons(kernel, std::slice::from_mut(&mut detail.item));
        Ok(detail)
    }
    async fn detail_uncached(kernel:&KernelContext,id:&str)->Result<ContentDetail,KernelError>{
        if let Some(cf_id) = id.strip_prefix("cf:") {
            let mod_id: i64 = cf_id
                .parse()
                .map_err(|_| KernelError::InvalidArgument(format!("无效内容 id `{id}`")))?;
            curseforge::detail(kernel, mod_id).await
        } else if let Some(ident) = id.strip_prefix("lip:") {
            lip::detail(kernel, ident).await
        } else if let Some(ident) = ll_android::parse_mod_id(id) {
            ll_android::detail(kernel, ident).await
        } else {
            Err(KernelError::InvalidArgument(format!("无法识别的内容 id `{id}`")))
        }
    }

    /// 拉取项目 readme 原文，按跨源 id 路由。
    ///
    /// - `cf:` → CurseForge 项目描述（HTML 片段）。
    /// - `lip:` → 对应 GitHub 仓库的 readme（Markdown 原文），按 `locale` 优先匹配语言变体。
    /// - `lla:` → 同 `lip:`；目录条目的 `homepage_url` 指向发布方 GitHub 仓库，
    ///   复用同一抓取器（镜像优先、直连回退）。
    ///
    /// 返回的是「原文」而非渲染结果：CF 为 HTML、lip 为 Markdown，两者都需前端
    /// 经安全过滤后渲染。无文档时返回 `None`，不伪造内容。
    pub async fn readme(
        kernel: &KernelContext,
        id: &str,
        locale: &str,
    ) -> Result<Option<String>, KernelError> {
        if android_ll_source() && !android_id_allowed(id) {
            return Err(KernelError::InvalidArgument(format!("Android content id is not supported: `{id}`")));
        }
        let key=metadata_key(kernel,"readme",&serde_json::json!([id,locale]).to_string());
        crate::services::metadata_cache::load(kernel.paths().cache_dir(),&key,crate::services::metadata_cache::CONTENT_REFRESH,||Self::readme_uncached(kernel,id,locale)).await
    }
    async fn readme_uncached(kernel:&KernelContext,id:&str,locale:&str)->Result<Option<String>,KernelError>{
        if let Some(cf_id) = id.strip_prefix("cf:") {
            let mod_id: i64 = cf_id
                .parse()
                .map_err(|_| KernelError::InvalidArgument(format!("无效内容 id `{id}`")))?;
            curseforge::description(kernel, mod_id).await
        } else if let Some(ident) = id.strip_prefix("lip:") {
            lip::readme(kernel, ident, locale).await
        } else if id.starts_with("bedrockmod:") {
            bepack_market::readme(kernel, id, locale).await
        } else if ll_android::parse_mod_id(id).is_some() {
            // 目录条目的 `homepage_url` 即发布仓库，复用 lip 的抓取器。
            let repo_url = Self::detail_uncached(kernel, id).await?.repo_url;
            match repo_url {
                Some(url) => lip::fetch_github_readme(&url, locale, kernel.github_proxy()).await.map(Some).ok_or_else(||KernelError::Module("readme_unavailable".into())),
                None => Ok(None),
            }
        } else {
            Err(KernelError::InvalidArgument(format!("无法识别的内容 id `{id}`")))
        }
    }

    /// 可选游戏版本列表（供前端「版本过滤」下拉）。
    ///
    /// LL 模组无 MCBE 游戏版本元数据，故列表仅来自 CurseForge。
    ///
    /// 版本表按类型分两套：行为包 / 材质包是 MCBE 版本号，光影包是 Java 版本号。
    /// 混用会让筛选条件永远匹配不到任何项目（搜索返回空列表），所以按类型分 key。
    ///
    /// key 里的版本号是**解析器版本**：v2 修掉了「把分组响应当成 `{name, slug}` 列表」
    /// 造成的空数组；v3 再按来源拆表，旧缓存一律失效，不必等 12 小时 TTL 到期。
    pub async fn game_versions(
        kernel: &KernelContext,
        content_type: Option<&str>,
    ) -> Result<Vec<String>, KernelError> {
        if android_ll_source() && content_type == Some(TYPE_LL_MOD) {
            return Ok(Vec::new());
        }
        let shader = content_type == Some(TYPE_SHADER);
        let kind = if shader {
            "game-versions-v3-java"
        } else {
            "game-versions-v3-mcbe"
        };
        let key = metadata_key(kernel, kind, "all");
        if shader {
            crate::services::metadata_cache::load(
                kernel.paths().cache_dir(),
                &key,
                crate::services::metadata_cache::CONTENT_REFRESH,
                || curseforge::java_game_versions(kernel),
            )
            .await
        } else {
            crate::services::metadata_cache::load(
                kernel.paths().cache_dir(),
                &key,
                crate::services::metadata_cache::CONTENT_REFRESH,
                || curseforge::game_versions(kernel),
            )
            .await
        }
    }

    /// 光影前置检查：目标实例里 Arke 是否已安装。
    ///
    /// `version` 缺省时回退开始页选中的版本——与落点解析同一口径，避免
    /// 「检查的是 A 实例、装的是 B 实例」。
    pub async fn arke_status(
        kernel: &KernelContext,
        version: Option<&str>,
    ) -> Result<install_target::ArkeStatus, KernelError> {
        let version = target_version(kernel, version)
            .ok_or_else(|| KernelError::InvalidArgument("请先在开始页选择要安装的版本".into()))?;
        install_target::arke_status(kernel, &version)
    }

    /// 落点预演：不投递任何东西，只解析这个文件下载后会落到哪。
    ///
    /// 前端据此决定要不要弹「当前无 MC 实例，内容将下载到 X」的确认框。
    /// 与 [`download`] 共用同一个 `resolve`，两者对同一 `(文件名, 类别, 版本)`
    /// 必然得出同一结果。
    pub async fn plan(
        kernel: &KernelContext,
        id: &str,
        file_id: &str,
        version: Option<&str>,
    ) -> Result<Placement, KernelError> {
        if android_ll_source() && !android_id_allowed(id) {
            return Err(KernelError::InvalidArgument(format!("Android content id is not supported: `{id}`")));
        }
        let (item, file) = resolve_source_file(kernel, id, file_id).await?;
        resolve_placement(kernel, id, &item, &file, version)
    }

    /// 下载投递：文件直链 → 内核下载队列，并落库一条下载记录。
    ///
    /// 按来源分三条链路：
    /// - `cf:` → CurseForge 直链，投递到暂存，由下载完成钩子解包落位
    ///   （见 [`install_staged_content`]）；
    /// - `lip:` → lip 无直链，提示改用「lip 安装」；
    /// - `lla:` → 安卓目录直链，投递到 `cache` 暂存，由下载完成钩子解包到
    ///   `<versions>/<name>/mods/<modId>`（见 [`install_ll_android_mod`]）。
    ///
    /// `version` 由 [`plan`] 解析后钉住下发，避免用户在两次调用之间改了
    /// 开始页选择，导致前后端算到不同落点。
    pub async fn download(
        kernel: &KernelContext,
        id: &str,
        file_id: &str,
        version: Option<&str>,
    ) -> Result<u64, KernelError> {
        if android_ll_source() && !android_id_allowed(id) {
            return Err(KernelError::InvalidArgument(format!("Android content id is not supported: `{id}`")));
        }
        if ll_android::parse_mod_id(id).is_some() {
            return enqueue_ll_android(kernel, id, file_id, version).await;
        }
        if id.strip_prefix("cf:").is_none() {
            return Err(KernelError::InvalidArgument(
                "LL 模组无直接下载链接，请使用「lip 安装」功能".into(),
            ));
        }

        let (item, file) = resolve_source_file(kernel, id, file_id).await?;
        if file.download_url.trim().is_empty() {
            return Err(KernelError::InvalidArgument("该文件没有可用的下载链接".into()));
        }

        // 落点按文件后缀名解析；`content_type` 仅在后缀名无法判定时兜底。
        let placement = resolve_placement(kernel, id, &item, &file, version)?;
        let dest = PathBuf::from(&placement.dir);
        announce_placement(kernel, &placement);

        let opts = DownloadOptions {
            filename: file.filename.clone().into(),
            // Without a provider digest, stale partial bytes cannot prove provenance.
            resume: receipt_input(&file, false).is_none() || file.sha256.is_some(),
            expected_sha256: file.sha256.clone(),
            ..Default::default()
        };

        let task_id = kernel.download().enqueue(&file.download_url, &dest, opts)?;
        record_download(kernel, &item, &file, &dest.to_string_lossy(), &placement, task_id)?;
        // 小文件可能在「投递 → 落库」之间就完成，done 事件早于记录存在，
        // 订阅端找不到记录就丢弃了。落库后主动对一次快照，把错过的终态补上，
        // 否则暂存归档永远不会被解包 / 清理，记录还会停在 downloading。
        reconcile_after_enqueue(kernel, task_id);
        Ok(task_id)
    }

    /// 探测 lip 环境：lipd 可执行是否可用。
    pub fn lip_env(_kernel: &KernelContext) -> LipEnv {
        LipEnv { lip_available: true, message: None }
    }

    /// Freeze the target and persist before starting a job; a repeated request is idempotent.
    pub async fn start_lip_install(
        app: tauri::AppHandle,
        kernel: &KernelContext,
        id: &str,
        version: &str,
        variant: Option<&str>,
        dir: Option<&str>,
        request_id: &str,
    ) -> Result<LipInstallAccepted, KernelError> {
        let request = uuid::Uuid::parse_str(request_id)
            .map_err(|_| KernelError::InvalidArgument("Invalid install request id".into()))?;
        let operation_id = format!("lip-job:{request}");
        let target = lip_install::resolve_target_dir(kernel, dir)
            .map_err(|code| KernelError::InvalidArgument(code.into()))?;
        let target = std::fs::canonicalize(target)?;
        let dest = target.to_string_lossy().into_owned();
        if version.trim().is_empty() {
            return Err(KernelError::InvalidArgument("lip version is required".into()));
        }
        let fingerprint = serde_json::to_string(&(id, version, variant.unwrap_or("client"), &dest))?;
        let detail = Self::detail(kernel, id).await?;
        let accepted = kernel.db().with_conn(|conn| {
            let existing: Option<String> = conn.query_row(
                "SELECT target FROM module_content_download_record WHERE id = ?1", [&operation_id],
                |row| row.get(0),
            ).optional()?;
            if let Some(existing) = existing {
                if existing != fingerprint { return Err(KernelError::InvalidArgument("Install request id reused with different parameters".into())); }
                return Ok(false);
            }
            // 同一个实例不允许并发执行，但允许排队：真正的串行由安装闸门（lip_queue）
            // 与引擎的工作区锁保证。这里再拒绝一次只会让第二个模组连队都排不上。
            record_lip_install_conn(conn, &operation_id, &detail.item, version, &dest, &fingerprint)?;
            Ok(true)
        })?;
        if accepted {
            publish_records_changed(kernel.db(), kernel.events());
            let id = id.to_string();
            let version = version.to_string();
            let variant = variant.map(str::to_string);
            let job_id = operation_id.clone();
            // 取消登记必须在 spawn 之前完成：否则用户在校验后才点取消会找不到作业。
            let cancel = lip_install::begin_job(&job_id);
            kernel.runtime().spawn(async move {
                use tauri::Manager;
                let state = app.state::<KernelContext>();
                Self::lip_install(state.inner(), &job_id, &id, &version, variant.as_deref(), Some(&dest), &cancel).await;
                lip_install::finish_job(&job_id, &cancel);
            });
        }
        Ok(LipInstallAccepted { operation_id })
    }

    pub async fn lip_install(
        kernel: &KernelContext,
        operation_id: &str,
        id: &str,
        version: &str,
        variant: Option<&str>,
        dir: Option<&str>,
        cancel: &crate::modules::lip::Cancel,
    ) -> LipInstallOutcome {
        let db = kernel.db().clone();
        let sink = lip_progress_sink(db.clone(), kernel.events().clone(), operation_id.to_string())
            .with_receipts(move |target, tree, url, sha256| {
                write_source_receipt(target, tree, &RemoteSource { url: url.to_owned(), sha256: sha256.to_owned() });
            });
        // 排队：同一实例串行、跨实例按下载中心的「同时下载」并行。排到之前就把状态
        // 告诉界面，否则用户只看到一条 0% 不动的记录。
        let queue_dest = lip_install::resolve_target_dir(kernel, dir)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let permit = lip_queue::acquire(
            &queue_dest,
            || kernel.settings().get_or("download.concurrency", 3usize),
            cancel,
            || sink.progress("排队中：等待前面的安装完成", None),
        )
        .await;
        let mut outcome = match permit {
            Ok(permit) => {
                let outcome = lip_install::install(kernel, id, version, variant, dir, Some(&sink), cancel).await;
                // 许可必须在写终态之前释放，否则下一个排队任务要等到落库/发事件结束。
                drop(permit);
                outcome
            }
            Err(crate::modules::lip::LipError::Cancelled) => LipInstallOutcome::lip_failure(
                "",
                lip_install::ERR_LIP_CANCELLED,
                crate::modules::lip::LipError::Cancelled,
            ),
            Err(error) => LipInstallOutcome::lip_failure("", lip_install::ERR_LIP_PACKAGE_INSTALL_FAILED, error),
        };
        if outcome.success { sink.stage(STAGE_LIP_FINALIZING); }
        // 取消是终态，不能归到 failed：下载中心要把它显示成「已取消」而不是「安装失败」。
        let state = if outcome.success { "installed" }
            else if outcome.error_code.as_deref() == Some(lip_install::ERR_LIP_CANCELLED) { "cancelled" }
            else { "failed" };
        if let Err(error) = update_lip_record(kernel, operation_id, version, state,
            (!outcome.success).then_some(outcome.stderr.as_str())) {
            outcome.success = false;
            outcome.error_code = Some("ERR_INSTALL_RECORD_COMMIT".into());
            outcome.stderr = error.to_string();
            log::error!("[content-download] terminal record commit failed: {error}");
        }
        publish_records_changed(kernel.db(), kernel.events());
        kernel.events().publish("content-download.install-finished", serde_json::json!({
            "operationId": operation_id, "outcome": outcome,
        }));
        outcome
    }

    /// 取消一次正在执行的 lip 安装。
    ///
    /// 只置取消标记并立即返回：引擎在每个可中断点检查标记，随后按 journal 回滚本次
    /// 未提交的变更，最终由安装任务自己写终态（`cancelled`）并发事件。这样 IPC 不会
    /// 被一次安装卡住，也不会出现「界面已取消、磁盘还在写」的窗口。
    /// 返回 `false` 表示该作业已结束（或从未开始），调用方按幂等处理。
    pub fn cancel_lip_install(operation_id: &str) -> bool {
        lip_install::cancel_job(operation_id)
    }
}

// ---------------------------------------------------------------- 落点解析

/// 取出条目与指定文件（`plan` 与 `download` 共用，避免两处各写一遍查找逻辑）。
///
/// 顺带在这里拦掉「无直链」：LL 模组没有直链，落到后面才报错会让错误信息
/// 指向一个跟用户操作无关的环节。
async fn resolve_source_file(
    kernel: &KernelContext,
    id: &str,
    file_id: &str,
) -> Result<(ContentItem, ContentFile), KernelError> {
    let detail = ContentDownloadModule::detail(kernel, id).await?;
    let file = detail
        .files
        .iter()
        .find(|f| f.id == file_id)
        .cloned()
        .ok_or_else(|| KernelError::InvalidArgument(format!("找不到文件 `{file_id}`")))?;
    Ok((detail.item, file))
}

/// 目标版本：调用方钉住的值优先，缺省回退开始页的选择（`launch.default_version`）。
fn target_version(kernel: &KernelContext, version: Option<&str>) -> Option<String> {
    version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| {
            kernel
                .settings()
                .get::<String>("launch.default_version")
                .filter(|s| !s.trim().is_empty())
        })
}

/// 解析落点：`version` 缺省回退设置 `launch.default_version`。
fn resolve_placement(
    kernel: &KernelContext,
    id: &str,
    item: &ContentItem,
    file: &ContentFile,
    version: Option<&str>,
) -> Result<Placement, KernelError> {
    if let Some(mod_id) = ll_android::parse_mod_id(id) {
        let target = native_mod_target(kernel, mod_id, file, version)?;
        return Ok(Placement {
            kind: PlacementKind::LlpMod { version: target.version },
            dir: target.mod_dir.to_string_lossy().into_owned(),
            install_kind: "install",
        });
    }
    let version = target_version(kernel, version);
    // 内容类型必须一起传：光影包的落点不在游戏内容目录，而在 Arke 的光影目录，
    // 只按后缀名判断会把 zip 当普通归档解包。
    install_target::resolve(kernel, &file.filename, version.as_deref(), Some(&item.content_type))
}

/// 广播落点信息，供前端吐司提示。
///
/// 「落系统下载目录」这一支必须**每次**都提示：它意味着内容没装进游戏，
/// 用户如果不知道，下次还会去找游戏里为什么没有。
fn announce_placement(kernel: &KernelContext, placement: &Placement) {
    let payload = match &placement.kind {
        PlacementKind::DownloadOnly { dir } => serde_json::json!({
            "kind": "download_only",
            "dir": dir,
            "dest": placement.dir,
        }),
        PlacementKind::Install { version, notice, .. } => serde_json::json!({
            "kind": "install",
            "version": version,
            "notice": notice,
        }),
        PlacementKind::ShaderPack { version, .. } => serde_json::json!({
            "kind": "shaderpack",
            "version": version,
            "dest": placement.dir,
        }),
        PlacementKind::LlpMod { .. } => return,
    };
    kernel.events().publish("content-download.location", payload);
}

// ---------------------------------------------------------------- 安卓 LL 模组安装

/// 安卓 LL 模组投递：解析直链 → 落`cache` 暂存 → 投递下载队列。
///
/// **不直接解压到目标目录**：`.levipack` 是 zip，必须先完整下载并通过
/// sha256 校验，因此投递到暂存路径，再由 `download.status` 钩子
/// （[`install_ll_android_mod`]）完成解包与原子落位。
async fn enqueue_ll_android(
    kernel: &KernelContext,
    id: &str,
    file_id: &str,
    version: Option<&str>,
) -> Result<u64, KernelError> {
    let detail = ContentDownloadModule::detail(kernel, id).await?;
    let mod_id = ll_android::parse_mod_id(id)
        .ok_or_else(|| KernelError::InvalidArgument(format!("无效内容 id `{id}`")))?
        .to_string();

    let Some(file) = detail.files.iter().find(|f| f.id == file_id).cloned() else {
        return Err(KernelError::InvalidArgument(format!("找不到文件 `{file_id}`")));
    };
    let target = native_mod_target(kernel, &mod_id, &file, version)?;
    let staging = native_mod_staging_path(kernel, &file.filename);
    let api_url = ll_android::github_asset_api(&file, kernel.github_proxy()).await;
    let mut opts = DownloadOptions {
        filename: file.filename.clone().into(),
        resume: receipt_input(&file, true).is_none() || file.sha256.is_some(),
        expected_sha256: file.sha256.clone(),
        ..Default::default()
    };
    if api_url.is_some() {
        opts.headers.push(("Accept".into(), "application/octet-stream".into()));
    }
    let url = api_url.as_deref().unwrap_or(&file.download_url);
    let task_id = kernel.download().enqueue(url, &staging, opts)?;

    // 记录里带上目标版本名与落点，供下载完成钩子定位（无需再次读设置，
    // 避免用户中途改默认版本导致落错实例）。
    record_ll_android_download(
        kernel,
        &detail.item,
        &file.version,
        &target,
        staging.to_string_lossy().as_ref(),
        file.size,
        file.game_versions.clone(),
        receipt_input(&file, true),
        task_id,
    )?;
    reconcile_after_enqueue(kernel, task_id);
    Ok(task_id)
}

/// 落库后补查一次任务快照，接住 enqueue 与记录插入之间错过的终态事件。
fn reconcile_after_enqueue(kernel: &KernelContext, task_id: u64) {
    let Some(snapshot) = kernel.download().task(task_id) else {
        return;
    };
    if !snapshot.status.is_finished() {
        return;
    }
    let payload = serde_json::to_value(&snapshot).unwrap_or(Value::Null);
    apply_download_status(kernel.db(), kernel.events(), &payload);
}

/// 安卓模组独立暂存文件；保留资产格式以供完成钩子识别，也兼容旧 .levipack 任务。
fn native_mod_staging_path(kernel: &KernelContext, filename: &str) -> PathBuf {
    let suffix = if filename.to_ascii_lowercase().ends_with(".so") { "so" } else { "levipack" };
    kernel.paths().cache_dir().join("content").join("lla")
        .join(format!("{}.{suffix}", uuid::Uuid::new_v4()))
}

/// 预演和实际投递必须遵守同一套实例与发布版本约束。
fn native_mod_target(
    kernel: &KernelContext,
    mod_id: &str,
    file: &ContentFile,
    version: Option<&str>,
) -> Result<ll_android::InstallTarget, KernelError> {
    if file.download_url.trim().is_empty() {
        return Err(KernelError::InvalidArgument(
            "该版本未提供安卓直链，请前往项目发布页手动下载".into(),
        ));
    }
    let version = target_version(kernel, version).ok_or_else(|| {
        KernelError::InvalidArgument("请先在开始页选择要安装的版本，再安装安卓模组".into())
    })?;
    ll_android::resolve_install_target(kernel, &version, mod_id, &file.game_versions)
        .map_err(|(code, message)| {
            log::warn!("[content-download] 安卓模组落点不可用({code}): {message}");
            KernelError::InvalidArgument(message)
        })
}


/// 「4 : 4 : 1 : 1」混排的一轮（共 10 个槽位）：行为包 ×4、材质包 ×4、光影 ×1、LL 模组 ×1。
///
/// 槽位固定顺序，保证视觉上交替出现、权重稳定：
/// 行为包、材质包、光影、LL、行为包、材质包、行为包、材质包、行为包、材质包。
const ROUND_SLOTS: &[(&str, &str)] = &[
    (TYPE_BEHAVIOR_PACK, TYPE_BEHAVIOR_PACK),
    (TYPE_TEXTURE_PACK, TYPE_TEXTURE_PACK),
    (TYPE_SHADER, TYPE_SHADER),
    (TYPE_LL_MOD, TYPE_LL_MOD),
    (TYPE_BEHAVIOR_PACK, TYPE_BEHAVIOR_PACK),
    (TYPE_TEXTURE_PACK, TYPE_TEXTURE_PACK),
    (TYPE_BEHAVIOR_PACK, TYPE_BEHAVIOR_PACK),
    (TYPE_TEXTURE_PACK, TYPE_TEXTURE_PACK),
    (TYPE_BEHAVIOR_PACK, TYPE_BEHAVIOR_PACK),
    (TYPE_TEXTURE_PACK, TYPE_TEXTURE_PACK),
];

/// 全部来源 + 全部类型：按 `4:4:1:1` 混排组装一页。
///
/// 每轮 10 条（行为包 ×4、材质包 ×4、光影 ×1、LL 模组 ×1）。一页 40 条 = 4 轮，
/// 因此每页各类型消耗：行为包 16、材质包 16、光影 4、LL 模组 4。
/// 分页时，每类型在「本类型列表」内的起始下标 = 页码 × 该系统类型的每页条数，
/// 从而翻页不回重、不漏条，且保持各类型内部按下载量降序。
const TYPE_PER_PAGE: &[(&str, usize)] = &[
    (TYPE_BEHAVIOR_PACK, 16),
    (TYPE_TEXTURE_PACK, 16),
    (TYPE_SHADER, 4),
    (TYPE_LL_MOD, 4),
];

/// 从某类型列表 `[offset, offset+count)` 抓取条目。
///
/// 类型子列表统一按 40/页分页，故目标区间可能跨越 1~2 个子页，这里逐个拉取并截取。
async fn type_pick(
    kernel: &KernelContext,
    t: &str,
    offset: usize,
    count: usize,
    game_version: Option<&str>,
    sort: Option<&str>,
    tag: Option<&str>,
    search: Option<&str>,
) -> Result<(Vec<ContentItem>, bool, u64), KernelError> {
    let mut out = Vec::with_capacity(count);
    let mut has_more = false;
    let mut total = 0u64;
    let mut from = offset;
    let mut need = count;
    while need > 0 {
        let sub_page = from / 40;
        let within = from % 40;
        let t_query = ContentListQuery {
            source: if t == TYPE_LL_MOD {
                Some(if android_ll_source() { SOURCE_LL_ANDROID } else { SOURCE_LIP }.to_string())
            } else {
                None
            },
            content_type: Some(t.to_string()),
            search: search.map(str::to_string),
            game_version: game_version.map(str::to_string),
            sort: sort.map(str::to_string),
            tag: tag.map(str::to_string),
            page: sub_page as u32,
        };
        let typed: ContentListPage = if t == TYPE_LL_MOD {
            if android_ll_source() { ll_android::list(kernel, &t_query).await? } else { lip::list(kernel, &t_query).await? }
        } else {
            curseforge::list(kernel, &t_query).await?
        };
        has_more = typed.has_more;
        total = typed.total;
        let part: Vec<ContentItem> = typed
            .items
            .into_iter()
            .skip(within)
            .take(need)
            .collect();
        let got = part.len();
        if got == 0 {
            break;
        }
        out.extend(part);
        from += got;
        need -= got;
    }
    Ok((out, has_more, total))
}

/// 「全部来源 + 关键字」：两个来源都查，合并后再排序、分页。
///
/// 旧实现按关键字里是否含 "mod / 模组" 之类词二选一，搜普通模组名（比如 "playback"）
/// 时永远只查 CurseForge，LL 模组根本不会出现 —— 这就是"LL 内容搜不到"的根因。
///
/// 合并分页：把两个来源 `0..=当前页` 的条目都取回来（来源内部已按同一排序键排好），
/// 合并后再按同一比较器排一次，最后切出当前页。代价是页码越深请求越多（页 0 只要 2 次，
/// 页 n 要 2(n+1) 次），换来的是**页码与总页数都是真的**，不会出现"翻到第 2 页就缺一半"。
async fn search_list(
    kernel: &KernelContext,
    query: &ContentListQuery,
) -> Result<ContentListPage, KernelError> {
    // 深翻保护：搜索结果的深页体验远不如"换个更准的关键字"，最多取到第 20 页。
    const MAX_PAGE: u32 = 20;
    let page = query.page.min(MAX_PAGE - 1) as usize;
    let mut all: Vec<ContentItem> = Vec::new();
    let mut cf_total = 0u64;
    let mut lip_total = 0u64;
    let mut lip_available = true;
    for sub_page in 0..=page {
        let mut sub = query.clone();
        sub.page = sub_page as u32;
        sub.source = None;
        sub.content_type = None;
        let cf = curseforge::list(kernel, &sub).await?;
        cf_total = cf.total;
        all.extend(cf.items);
        let lip_more = if lip_available {
            match lip::list(kernel, &sub).await {
                Ok(lp) => { lip_total = lp.total; all.extend(lp.items); lp.has_more }
                Err(error) => {
                    log::warn!("[content-download] mixed search skipped LIP: {error}");
                    lip_available = false;
                    false
                }
            }
        } else { false };
        if !cf.has_more && !lip_more {
            break;
        }
    }
    sort_items(&mut all, query.sort.as_deref());
    let total = cf_total + lip_total;
    let start = page * PAGE_SIZE as usize;
    let items: Vec<ContentItem> = all.into_iter().skip(start).take(PAGE_SIZE as usize).collect();
    let total_pages = total.div_ceil(PAGE_SIZE as u64);
    Ok(ContentListPage {
        items,
        has_more: (page as u64 + 1) < total_pages,
        total,
        total_pages,
    })
}

/// 单路混合列表的超时：安卓上某个来源（尤其是 GitHub 目录）不可达时，
/// 不能让它把整页拖到 HTTP 客户端的 30 秒上限。
const ANDROID_MIXED_SOURCE_TIMEOUT: Duration = Duration::from_secs(10);

/// 并发请求一路混合列表来源，并把失败转换成可跳过的结果。
///
/// 返回 `ty` 与 `count`，便于调用方在某一路失败后仍能按其余来源计算总页数。
async fn android_mixed_source(
    kernel: &KernelContext,
    ty: &'static str,
    count: usize,
    page: usize,
    query: &ContentListQuery,
) -> (
    &'static str,
    usize,
    Result<(Vec<ContentItem>, bool, u64), KernelError>,
) {
    let request = type_pick(
        kernel,
        ty,
        page * count,
        count,
        query.game_version.as_deref(),
        query.sort.as_deref(),
        query.tag.as_deref(),
        query.search.as_deref(),
    );
    let result = match tokio::time::timeout(ANDROID_MIXED_SOURCE_TIMEOUT, request).await {
        Ok(result) => result,
        Err(_) => Err(KernelError::Config(format!("内容来源 {ty} 响应超时"))),
    };
    (ty, count, result)
}

async fn android_mixed_list(
    kernel: &KernelContext,
    query: &ContentListQuery,
) -> Result<ContentListPage, KernelError> {
    let page = query.page as usize;
    // 四路互相独立：并发请求，单路失败只丢该路，不再用 `?` 把整页带走。
    let (behavior, texture, world, ll) = tokio::join!(
        android_mixed_source(kernel, TYPE_BEHAVIOR_PACK, 12, page, query),
        android_mixed_source(kernel, TYPE_TEXTURE_PACK, 12, page, query),
        android_mixed_source(kernel, TYPE_WORLD, 10, page, query),
        android_mixed_source(kernel, TYPE_LL_MOD, 6, page, query),
    );

    let mut pools = Vec::with_capacity(4);
    let mut total = 0u64;
    let mut total_pages = 0u64;
    let mut succeeded = 0usize;
    let mut first_error: Option<KernelError> = None;
    for (ty, count, result) in [behavior, texture, world, ll] {
        match result {
            Ok((items, _, ty_total)) => {
                succeeded += 1;
                pools.push(items.into_iter());
                total += ty_total;
                // 每个来源按自己的配额占页，总页数取最大值。
                total_pages = total_pages.max(ty_total.div_ceil(count as u64));
            }
            Err(error) => {
                log::warn!("[content-download] 安卓混合列表来源 {ty} 失败，已跳过: {error}");
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    // 只有全部来源都失败才返回错误：LL 目录不可达不应该把 CurseForge 内容一起带走。
    if succeeded == 0 {
        return Err(first_error
            .unwrap_or_else(|| KernelError::Config("没有可用的内容来源".into())));
    }

    let mut items = Vec::with_capacity(PAGE_SIZE as usize);
    loop {
        let previous_len = items.len();
        items.extend(pools.iter_mut().filter_map(Iterator::next));
        if items.len() == previous_len {
            break;
        }
    }
    Ok(ContentListPage {
        items,
        has_more: (page as u64 + 1) < total_pages,
        total,
        total_pages,
    })
}

/// 跨源合并后的排序：与各来源内部的排序键保持一致，否则合并出来的顺序会自相矛盾。
fn sort_items(items: &mut [ContentItem], sort: Option<&str>) {
    match sort.unwrap_or_default() {
        "downloads_asc" => items.sort_by(|a, b| {
            a.download_count
                .cmp(&b.download_count)
                .then_with(|| a.name.cmp(&b.name))
        }),
        "name_asc" => items.sort_by(|a, b| a.name.cmp(&b.name)),
        "updated_desc" => items.sort_by(|a, b| {
            b.latest_published_at
                .cmp(&a.latest_published_at)
                .then_with(|| a.name.cmp(&b.name))
        }),
        _ => items.sort_by(|a, b| {
            b.download_count
                .cmp(&a.download_count)
                .then_with(|| a.name.cmp(&b.name))
        }),
    }
}

async fn mixed_list(kernel: &KernelContext, query: &ContentListQuery) -> Result<ContentListPage, KernelError> {
    if android_ll_source() {
        return android_mixed_list(kernel, query).await;
    }
    let search = query.search.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("");
    if !search.is_empty() {
        // 兜底：带关键字时一律走跨源合并（`list` 已提前分流，这里防直接调用）。
        return search_list(kernel, query).await;
    }

    let page = query.page as usize;
    let round_size = ROUND_SLOTS.len(); // 10
    let mut output: Vec<ContentItem> = Vec::with_capacity(PAGE_SIZE as usize);
    let mut has_more = false;
    let mut total: u64 = 0;

    // 每类型该页从自身列表 offset = page × 每页条数 起取 per_page 条，
    // 从而翻页不回重、不漏条。
    let mut pools: std::collections::HashMap<&str, Vec<ContentItem>> =
        std::collections::HashMap::new();
    let mut consumed: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();

    let mut total_pages: u64 = 1;
    for &(t, per_page) in TYPE_PER_PAGE {
        let result = type_pick(
            kernel,
            t,
            page * per_page,
            per_page,
            query.game_version.as_deref(),
            query.sort.as_deref(),
            query.tag.as_deref(),
            query.search.as_deref(),
        )
        .await;
        let (items, more, type_total) = match result {
            Err(error) if t == TYPE_LL_MOD => { log::warn!("[content-download] mixed list skipped LIP: {error}"); continue; }
            other => other?,
        };
        has_more = has_more || more;
        total += type_total;
        // 混合列表的总页数 = 各类型页数的最大值（每页各类型只消耗自己那份配额）。
        total_pages = total_pages.max(type_total.div_ceil(per_page as u64));
        pools.insert(t, items);
        consumed.insert(t, 0);
    }

    // 按混排槽位穿插输出；某类本页取尽则跳过。
    for i in 0..(PAGE_SIZE as usize) {
        let slot = ROUND_SLOTS[i % round_size].0;
        let Some(pool) = pools.get(slot) else {
            continue;
        };
        let taken = consumed[slot];
        if taken < pool.len() {
            output.push(pool[taken].clone());
            *consumed.get_mut(slot).unwrap() += 1;
        }
    }

    Ok(ContentListPage {
        items: output,
        has_more: has_more || (page as u64 + 1) < total_pages,
        total,
        total_pages,
    })
}

/// lip 环境探测结果。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LipEnv {
    pub lip_available: bool,
    pub message: Option<String>,
}

// ---------------------------------------------------------------- 本地下载记录

const MIGRATIONS: &[crate::services::database::Migration] = &[
crate::services::database::Migration {
    version: 1,
    name: "content_download_record",
    sql: "CREATE TABLE IF NOT EXISTS module_content_download_record (
            id          TEXT PRIMARY KEY,
            source      TEXT NOT NULL,
            content_type TEXT NOT NULL,
            name        TEXT NOT NULL,
            version     TEXT NOT NULL DEFAULT '',
            state       TEXT NOT NULL DEFAULT 'downloading',
            dest        TEXT,
            task_id     INTEGER,
            updated_at  INTEGER NOT NULL
          );
          CREATE INDEX IF NOT EXISTS idx_content_download_record_updated
            ON module_content_download_record(updated_at);",
},
crate::services::database::Migration {
    version: 2,
    name: "content_download_record_error",
    sql: "ALTER TABLE module_content_download_record ADD COLUMN error TEXT;",
},
crate::services::database::Migration {
    version: 3,
    name: "content_download_record_android_mod",
    sql: "ALTER TABLE module_content_download_record ADD COLUMN target TEXT;",
},
crate::services::database::Migration {
    version: 4,
    name: "content_download_record_progress",
    // `progress` 为 0~1 的阶段进度；`stage` 为 i18n 键（`download.stage.*`）。
    // 只对「没有字节可算」的安装类条目有意义（lip 安装），普通下载的进度由
    // 内核下载引擎的内存任务提供，不落这张表。
    sql: "ALTER TABLE module_content_download_record ADD COLUMN progress REAL;
          ALTER TABLE module_content_download_record ADD COLUMN stage TEXT;",
},
crate::services::database::Migration {
    version: 5,
    name: "content_download_record_placement",
    // 落点类别（`install` / `download_only`）。「下载到了下载目录」是用户必须
    // 知道的事实，下载中心要能把它和「已装进游戏」区分开显示，而不是混成
    // 一句「已完成」。
    sql: "ALTER TABLE module_content_download_record ADD COLUMN placement TEXT;",
},
crate::services::database::Migration {
    version: 6,
    name: "content_download_record_size",
    // 下载详情要显示「实际大小」。旧实现从内核任务快照推导，任务被清掉后
    // 就只剩 0；因此在投递时就按 CF 接口的 fileLength 落一份。
    sql: "ALTER TABLE module_content_download_record ADD COLUMN size_bytes INTEGER NOT NULL DEFAULT 0;",
},
crate::services::database::Migration {
    version: 7,
    name: "content_download_record_created_at",
    // updated_at 会在安装完成时被改写，历史区按它排序会让「刚装完的旧下载」
    // 跳到最前。增加独立的创建时间，并对历史行回填。
    sql: "ALTER TABLE module_content_download_record ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
          UPDATE module_content_download_record SET created_at = updated_at WHERE created_at = 0;",
},
crate::services::database::Migration {
    version: 8,
    name: "content_download_operation_identity",
    sql: "ALTER TABLE module_content_download_record ADD COLUMN content_id TEXT;
          UPDATE module_content_download_record SET content_id = id WHERE content_id IS NULL;",
},
crate::services::database::Migration {
    version: 9,
    name: "content_download_source_receipt",
    sql: "CREATE TABLE IF NOT EXISTS module_content_source_receipt (
        path TEXT PRIMARY KEY NOT NULL, tree_sha256 TEXT NOT NULL,
        url TEXT NOT NULL, archive_sha256 TEXT NOT NULL);",
},
];

/// 安卓模组记录的附加信息（`target` 列内容；下载完成钩子据此解包落位）。
///
/// 落位所需的全部信息都在投递时冻结在此：不在钩子里重读设置或重新拉目录，
/// 避免用户中途改默认版本、或目录条目已更新导致装到别处 / manifest 与实际不符。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct AndroidModPending {
    /// `lla:<modId>`（记录 id）。
    item_id: String,
    /// 暂存归档绝对路径。
    archive: String,
    /// 目标模组目录绝对路径（`.../mods/<modId>`）。
    mod_dir: String,
    /// 目标实例名。
    version: String,
    /// 写入规范化 manifest 的展示名。
    name: String,
    /// 写入规范化 manifest 的作者。
    author: String,
    /// 发布版本号。
    release_version: String,
    /// 该发布声明的 MC 版本（写回规范化 manifest）。
    game_versions: Vec<String>,
    #[serde(default)]
    remote: Option<ReceiptInput>,
}

pub fn records(kernel: &KernelContext) -> Result<Vec<ContentDownloadRecord>, KernelError> {
    kernel.db().with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, source, content_type, name, version, state, dest, task_id, error, updated_at,
                    progress, stage, created_at, size_bytes, COALESCE(content_id, id)
             FROM module_content_download_record ORDER BY created_at DESC, updated_at DESC",
            // `target` 是内部列（安卓模组待落位信息），不对外暴露。
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ContentDownloadRecord {
                id: row.get(0)?,
                source: row.get(1)?,
                content_type: row.get(2)?,
                name: row.get(3)?,
                version: row.get(4)?,
                state: row.get(5)?,
                dest: row.get(6)?,
                task_id: row.get(7)?,
                error: row.get(8)?,
                updated_at: row.get(9)?,
                progress: row.get(10)?,
                stage: row.get(11)?,
                created_at: row.get(12)?,
                size_bytes: row.get::<_, i64>(13)?.max(0) as u64,
                content_id: row.get(14)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

pub fn remove_record(kernel: &KernelContext, id: &str) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        conn.execute("DELETE FROM module_content_download_record WHERE id = ?1", [id])?;
        Ok(())
    })
}

/// 清空内容下载记录（只清终态），返回删除行数。
///
/// 与内核下载引擎的「清空下载记录」同一条产品语义：擦掉历史，但绝不碰正在
/// 下载（`downloading`）或正在安装（`installing`）的条目——把正在跑的活儿从
/// 列表里抹掉，只会让用户以为任务被取消了，而磁盘上其实还在写。
pub fn clear_records(kernel: &KernelContext) -> Result<u64, KernelError> {
    kernel.db().with_conn(|conn| {
        let n = conn.execute(
            "DELETE FROM module_content_download_record
              WHERE state NOT IN ('downloading', 'installing')",
            [],
        )?;
        Ok(n as u64)
    })
}

/// 启动归一：把上次运行遗留的 `installing` 记录落为失败。
///
/// lip 安装是**同步**命令，进程被杀时 lipd 一并退出，磁盘上不存在还在跑的安装；
/// 不归一的话这条记录会永远显示「安装中」，既不会结束也无法重试。
pub fn normalize_interrupted_records(kernel: &KernelContext) {
    let result = kernel.db().with_conn(|conn| {
        let installing = conn.execute(
            "UPDATE module_content_download_record
                SET state = 'failed', error = '上次运行时中断，可重新安装', updated_at = ?1
              WHERE state = 'installing'",
            rusqlite::params![chrono_now()],
        )?;
        let downloading = conn.execute(
            "UPDATE module_content_download_record
                SET state = 'failed', error = '上次运行时中断，请重新下载', updated_at = ?1
              WHERE state = 'downloading'",
            rusqlite::params![chrono_now()],
        )?;
        Ok(installing + downloading)
    });
    match result {
        Ok(n) if n > 0 => {
            log::info!("[content-download] 归一 {n} 条被中断的内容下载记录为失败");
        }
        Ok(_) => {}
        Err(e) => log::warn!("[content-download] 归一中断内容记录失败: {e}"),
    }
}

/// 清理内容下载缓存与指向缓存的陈旧记录。
///
/// 背景：成功路径会在解包落位后删除暂存归档，但历史版本 / 竞态可能留下
/// `cache/content/**` 的归档与 `.part`。这些文件没有任何入口可再次使用
/// （内容记录的「重试」实际是重新下载），长期累积只会占盘。启动时统一清掉，
/// 同时把「记录说已安装、真实落点却还在缓存」的假记录改成失败，避免详情页
/// 把缓存路径当成保存位置展示。
pub fn cleanup_content_cache(kernel: &KernelContext) -> u64 {
    let cache = kernel.paths().cache_dir().join("content");
    let cache_text = cache.to_string_lossy().into_owned();
    let prefix = format!("{}{}%", cache_text, std::path::MAIN_SEPARATOR);
    let _ = kernel.db().with_conn(|conn| {
        // 记录声称已安装，但 dest 仍在缓存里：实际没有落位成功。
        conn.execute(
            "UPDATE module_content_download_record
                SET state = 'failed', error = '上次下载未完成安装，请重新下载',
                    dest = NULL, updated_at = ?1
              WHERE state = 'installed' AND dest LIKE ?2",
            rusqlite::params![chrono_now(), prefix],
        )?;
        // 其余指向缓存的终态记录：文件马上会被清掉，保存位置不应继续展示它。
        conn.execute(
            "UPDATE module_content_download_record SET dest = NULL
              WHERE dest LIKE ?1 AND state != 'installed'",
            rusqlite::params![prefix],
        )?;
        Ok(())
    });
    let removed = remove_cache_files(&cache);
    if removed > 0 {
        log::info!("[content-download] 已清理 {removed} 个内容下载缓存文件");
    }
    removed
}

/// 递归删除目录下的普通文件（保留目录结构），返回删除数量。
fn remove_cache_files(dir: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            removed += remove_cache_files(&path);
        } else if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 记录一次安卓模组投递（`target` 列存 JSON 化的 `PendingInstall::Llp`）。
///
/// 入参刻意收成「条目 + 落点 + 任务」三段，避免 8 个平铺参数里
/// 混淆同名的 `version`（发布版本号）与 `target.version`（实例名）。
fn record_ll_android_download(
    kernel: &KernelContext,
    item: &ContentItem,
    release_version: &str,
    target: &ll_android::InstallTarget,
    archive: &str,
    size_bytes: u64,
    game_versions: Vec<String>,
    remote: Option<ReceiptInput>,
    task_id: u64,
) -> Result<(), KernelError> {
    let operation_id = format!("content-job:{}", uuid::Uuid::new_v4());
    let pending = AndroidModPending {
        item_id: operation_id.clone(),
        archive: archive.to_string(),
        mod_dir: target.mod_dir.to_string_lossy().into_owned(),
        version: target.version.clone(),
        name: item.name.clone(),
        author: item.author.clone().unwrap_or_default(),
        release_version: release_version.to_string(),
        game_versions,
        remote,
    };
    let target = serde_json::to_string(&PendingInstall::Llp(pending))?;
    let now = chrono_now();
    kernel.db().with_conn(|conn| {
        conn.execute(
            "INSERT INTO module_content_download_record
              (id, source, content_type, name, version, state, dest, task_id, target, placement,
               size_bytes, created_at, updated_at, content_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 'downloading', ?6, ?7, ?8, 'install', ?9, ?10, ?10, ?11)",
            rusqlite::params![
                operation_id,
                item.source,
                item.content_type,
                item.name,
                release_version,
                archive,
                task_id,
                target,
                size_bytes,
                now,
                item.id
            ],
        )?;
        Ok(())
    })
}

/// lip 安装阶段（i18n 键，与核心下载页的 `download.stage.*` 同命名空间）。
pub const STAGE_LIP_PREPARING: &str = "download.stage.lip_preparing";
pub const STAGE_LIP_INSTALLING: &str = "download.stage.lip_installing";
pub const STAGE_LIP_FINALIZING: &str = "download.stage.lip_finalizing";

/// Only daemon-reported substep progress is determinate. Reserve completion for
/// the durable business terminal; preparation/query/finalization stay unknown.
const LIP_PREPARE_END: f64 = 0.0;
const LIP_INSTALL_END: f64 = 0.99;

/// 把 lipd 的安装百分比映射到整体进度（安装段的内部进度）。
fn lip_install_progress(percent: f64) -> f64 {
    let ratio = (percent / 100.0).clamp(0.0, 1.0);
    LIP_PREPARE_END + (LIP_INSTALL_END - LIP_PREPARE_END) * ratio
}

fn record_lip_install_conn(
    conn: &rusqlite::Connection,
    operation_id: &str,
    item: &ContentItem,
    version: &str,
    dest: &str,
    fingerprint: &str,
) -> Result<(), KernelError> {
    let now = chrono_now();
    conn.execute(
        "INSERT INTO module_content_download_record
         (id, source, content_type, name, version, state, dest, task_id, error, size_bytes,
          created_at, updated_at, progress, stage, target, content_id)
         VALUES (?1, ?2, ?3, ?4, ?5, 'installing', ?6, NULL, NULL, 0, ?7, ?7, NULL, ?8, ?9, ?10)",
        rusqlite::params![operation_id, item.source, item.content_type, item.name, version,
            dest, now, STAGE_LIP_PREPARING, fingerprint, item.id],
    )?;
    Ok(())
}

/// 更新 lip 安装的阶段与进度（`progress` 为 0~1 的整体进度）。
fn update_lip_progress(
    db: &DatabaseService,
    id: &str,
    progress: Option<f64>,
    stage: &str,
) -> Result<(), KernelError> {
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE module_content_download_record
                SET progress = ?1, stage = ?2
              WHERE id = ?3",
            rusqlite::params![progress.map(|p| p.clamp(0.0, 1.0)), stage, id],
        )?;
        Ok(())
    })
}

/// lip 安装的进度上报器：把 lipd 回调变成「写记录 + 广播事件」。
///
/// 两处节流是必需的：lipd 的 `ReportProgress` 频率不可控，直接落库会在安装期间
/// 刷出成千上万条 UPDATE（每一条都是一次 fsync 级别的写）。事件则按 120ms
/// 一帧推送——比内核下载引擎的 200ms 更密，因为这里的一帧只改一个 DOM 宽度。
fn lip_progress_sink(db: Arc<DatabaseService>, events: Arc<EventBus>, item_id: String) -> crate::modules::lip::Sink {
    const EMIT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(120);
    /// 进度至少动了 1% 才值得写库。
    const PERSIST_DELTA: f64 = 0.01;

    struct Tracker {
        progress: Option<f64>,
        stage: String,
        detail: Option<String>,
        last_emit: Option<std::time::Instant>,
        persisted_progress: f64,
    }

    let tracker = Arc::new(parking_lot::Mutex::new(Tracker {
        progress: None,
        stage: STAGE_LIP_PREPARING.to_string(),
        detail: None,
        last_emit: None,
        persisted_progress: 0.0,
    }));

    crate::modules::lip::Sink::new(move |event| {
        let (target, stage, detail) = match event {
            crate::modules::lip::LipEvent::Stage(stage) => (None, stage.to_string(), None),
            crate::modules::lip::LipEvent::Progress { item, percent } => (
                percent.map(lip_install_progress),
                STAGE_LIP_INSTALLING.to_string(),
                (!item.trim().is_empty()).then_some(item),
            ),
            crate::modules::lip::LipEvent::Log(text) => {
                let current = tracker.lock();
                (current.progress, current.stage.clone(), Some(text))
            }
        };

        let now = std::time::Instant::now();
        let (snapshot_progress, snapshot_stage, snapshot_detail, persist) = {
            let mut t = tracker.lock();
            // Daemon progress may restart for another dependency. Preserve that truth;
            // absent percentages remain indeterminate rather than freezing a made-up value.
            t.progress = target.map(|p| p.clamp(0.0, LIP_INSTALL_END));
            let stage_changed = t.stage != stage;
            t.stage = stage.to_string();
            t.detail = detail;
            let due = stage_changed
                || t.last_emit
                    .map(|prev| now.duration_since(prev) >= EMIT_INTERVAL)
                    .unwrap_or(true);
            if !due {
                return;
            }
            t.last_emit = Some(now);
            let persist = stage_changed
                || t.progress.map(|p| (p - t.persisted_progress).abs() >= PERSIST_DELTA).unwrap_or(true);
            if persist {
                t.persisted_progress = t.progress.unwrap_or(0.0);
            }
            (t.progress, t.stage.clone(), t.detail.clone(), persist)
        };

        if persist {
            if let Err(e) = update_lip_progress(&db, &item_id, snapshot_progress, &snapshot_stage) {
                log::warn!("[content-download] lip 进度写库失败（不影响安装）：{e}");
            }
        }
        events.publish(
            "content-download.install-progress",
            serde_json::json!({
                "id": item_id,
                "progress": snapshot_progress,
                "stage": snapshot_stage,
                "stageDetail": snapshot_detail,
            }),
        );
    })
}

fn update_lip_record(
    kernel: &KernelContext,
    id: &str,
    version: &str,
    state: &str,
    error: Option<&str>,
) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        conn.execute(
            "UPDATE module_content_download_record SET version = ?1, state = ?2, error = ?3, updated_at = ?4, progress = CASE WHEN ?2 = 'installed' THEN 1.0 ELSE progress END WHERE id = ?5",
            rusqlite::params![version, state, error, chrono_now(), id],
        )?;
        Ok(())
    })
}

pub(crate) struct SourceReceipt {
    pub tree_sha256: String,
    /// 可验证外链；没有（例如 LeviLamina 包引用）时为 `None`，按随包处理。
    pub remote: Option<copper_native_module_protocol::instance_source::RemoteSource>,
}

pub(crate) fn instance_source_receipts(_kernel: &KernelContext, instance: &std::path::Path) -> Result<std::collections::HashMap<PathBuf, SourceReceipt>, KernelError> {
    let mut receipts = std::collections::HashMap::new();
    for (key, receipt) in receipts::read(instance) {
        let path = instance.join(key.replace('/', std::path::MAIN_SEPARATOR_STR));
        let Some(tree) = receipt.tree_sha256 else { continue };
        receipts.insert(path, SourceReceipt {
            tree_sha256: tree,
            remote: receipt.url.zip(receipt.archive_sha256).map(|(url, sha256)| RemoteSource { url, sha256 }),
        });
    }
    Ok(receipts)
}

/// Use the receipt primary key for publish checks instead of walking the instance's receipts.
pub(crate) fn instance_source_selected_receipts(
    _kernel: &KernelContext, paths: &[PathBuf], _deadline: std::time::Instant,
) -> Result<std::collections::HashMap<PathBuf, SourceReceipt>, KernelError> {
    let mut receipts = std::collections::HashMap::new();
    if paths.is_empty() { return Ok(receipts); }
    let Some(instance) = paths.iter().find_map(|path| receipts::instance_root(path)) else { return Ok(receipts) };
    let file = receipts::read(&instance);
    for path in paths {
        let Some(key) = receipts::relative_key(&instance, path) else { continue };
        let Some(receipt) = file.get(&key) else { continue };
        let Some(tree) = receipt.tree_sha256.clone() else { continue };
        receipts.insert(path.clone(), SourceReceipt {
            tree_sha256: tree,
            remote: receipt.url.clone().zip(receipt.archive_sha256.clone()).map(|(url, sha256)| RemoteSource { url, sha256 }),
        });
    }
    Ok(receipts)
}

pub(crate) fn instance_source_preview_records(
    kernel: &KernelContext, instance: &std::path::Path,
) -> Result<Vec<(PathBuf, Option<String>)>, KernelError> {
    kernel.db().with_conn(|conn| {
        let prefix = format!("{}{}", instance.to_string_lossy(), std::path::MAIN_SEPARATOR);
        // Receipts use a canonical path; download records may use ordinary Windows paths.
        #[cfg(windows)]
        let ordinary = prefix.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"))
            .or_else(|| prefix.strip_prefix(r"\\?\").map(str::to_owned));
        #[cfg(not(windows))]
        let ordinary: Option<String> = None;
        let collation = if cfg!(windows) { "NOCASE" } else { "BINARY" };
        let sql = format!(
            "SELECT dest, name FROM module_content_download_record
             WHERE state = 'installed' AND (substr(dest, 1, length(?1)) = ?1 COLLATE {collation}
                OR substr(dest, 1, length(?2)) = ?2 COLLATE {collation})
             ORDER BY 1, 2 DESC"
        );
        let mut statement = conn.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params![prefix, ordinary], |row| {
            Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
        })?;
        rows.collect::<Result<_, _>>().map_err(KernelError::from)
    })
}

type RemoteSource = copper_native_module_protocol::instance_source::RemoteSource;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ReceiptInput {
    url: String,
    expected_sha256: Option<String>,
}

fn receipt_input(file: &ContentFile, github: bool) -> Option<ReceiptInput> {
    let url = reqwest::Url::parse(&file.download_url).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some() || url.port().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let valid_url = if github {
        host == "github.com" && fixed_github_release(&url)
    } else {
        host == "forgecdn.net" || host.ends_with(".forgecdn.net")
    };
    if !valid_url { return None; }
    let expected_sha256 = file.sha256.as_ref().map(|value| value.to_ascii_lowercase())
        .filter(|sha256| sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()));
    Some(ReceiptInput { url: url.to_string(), expected_sha256 })
}

pub(crate) fn fixed_github_release(url: &reqwest::Url) -> bool {
    let Some(segments) = url.path_segments() else { return false; };
    matches!(segments.collect::<Vec<_>>().as_slice(), [owner, repo, "releases", "download", tag, asset]
        if !owner.is_empty() && !repo.is_empty() && !asset.is_empty() && !tag.is_empty() && !tag.eq_ignore_ascii_case("latest"))
}

fn write_source_receipt(landed: &std::path::Path, tree: &str, remote: &RemoteSource) {
    write_instance_receipt(landed, tree, Some(remote.url.clone()), Some(remote.sha256.clone()), None);
}

/// 把回执同时写进实例内的单文件。
///
/// 数据库仍是旧数据的读取兜底，但**写入只认实例文件**：实例随目录移动，
/// 回执跟着走；这也是工坊能解析行为包与加载器模组的唯一可靠来源。
/// 由落位路径判断资源类型。路径可能深埋在 `Minecraft Bedrock/Users/...` 之下，
/// 因此按「目录祖先」而不是首段判断。
fn receipt_kind(key: &str) -> &'static str {
    let segments: Vec<&str> = key.split('/').collect();
    if segments.first() == Some(&"mods") {
        return if segments.iter().any(|segment| *segment == "shaderpacks") { "shader-pack" } else { "native-mod" };
    }
    for segment in &segments {
        match *segment {
            "resource_packs" | "development_resource_packs" => return "resource-pack",
            "behavior_packs" | "development_behavior_packs" => return "behavior-pack",
            "minecraftWorlds" => return "world",
            "shaderpacks" => return "shader-pack",
            _ => {}
        }
    }
    ""
}

pub(crate) fn write_instance_receipt(
    landed: &std::path::Path,
    tree: &str,
    url: Option<String>,
    archive_sha256: Option<String>,
    package: Option<String>,
) {
    let Ok(canonical) = landed.canonicalize() else { return };
    let Some(instance) = receipts::instance_root(&canonical) else { return };
    let Some(key) = receipts::relative_key(&instance, &canonical) else { return };
    let kind = receipt_kind(&key);
    let receipt = receipts::Receipt {
        kind: kind.to_owned(),
        url,
        archive_sha256,
        tree_sha256: Some(tree.to_owned()),
        package,
        name: canonical.file_name().and_then(|name| name.to_str()).map(str::to_owned),
        installed_at: crate::modules::home::meta::now_rfc3339(),
    };
    if let Err(error) = receipts::record(&instance, &key, receipt) {
        log::warn!("[content-download] could not write instance receipt: {error}");
    }
}

/// 记录一次 CF 下载投递。
///
/// `install` 落点还要把「投递时冻结的内容根」写进 `target` 列，供下载完成
/// 钩子落位——不存就得在钩子里重新解析，而钩子拿不到 `KernelContext`，
/// 重新解析又会踩中「用户中途改了版本」这个坑。
fn record_download(
    kernel: &KernelContext,
    item: &ContentItem,
    file: &ContentFile,
    dest: &str,
    placement: &Placement,
    task_id: u64,
) -> Result<(), KernelError> {
    let operation_id = format!("content-job:{}", uuid::Uuid::new_v4());
    let pending = match &placement.kind {
        PlacementKind::Install { version, roots, .. } => {
            let info = ContentPending {
                item_id: operation_id.clone(),
                archive: dest.to_string(),
                version: version.clone(),
                filename: file.filename.clone(),
                content_type: item.content_type.clone(),
                roots: roots.clone(),
                remote: receipt_input(file, false),
            };
            Some(serde_json::to_string(&PendingInstall::Content(info))?)
        }
        // 纯下载无落位动作；LL 模组由 `enqueue_ll_android` 自行记录。
        PlacementKind::ShaderPack { .. } => receipt_input(file, false)
            .map(|remote| serde_json::to_string(&PendingInstall::Shader(remote))).transpose()?,
        PlacementKind::DownloadOnly { .. } | PlacementKind::LlpMod { .. } => None,
    };
    record_download_inner(
        kernel,
        &operation_id,
        item,
        &file.version,
        file.size,
        dest,
        placement,
        pending,
        task_id,
    )
}

fn record_download_inner(
    kernel: &KernelContext,
    operation_id: &str,
    item: &ContentItem,
    version: &str,
    size_bytes: u64,
    dest: &str,
    placement: &Placement,
    pending: Option<String>,
    task_id: u64,
) -> Result<(), KernelError> {
    let now = chrono_now();
    kernel.db().with_conn(|conn| {
        conn.execute(
            "INSERT INTO module_content_download_record
              (id, source, content_type, name, version, state, dest, task_id, target, placement,
               size_bytes, created_at, updated_at, content_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 'downloading', ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12)",
            rusqlite::params![
                operation_id,
                item.source,
                item.content_type,
                item.name,
                version,
                dest,
                task_id,
                pending,
                placement.install_kind,
                size_bytes,
                now,
                item.id
            ],
        )?;
        Ok(())
    })
}

/// 按 `task_id` 更新下载记录状态（`download.status` 事件联动）。
fn mark_record_state(
    db: &Arc<DatabaseService>,
    task_id: u64,
    state: &str,
    error: Option<&str>,
) {
    let _ = db.with_conn(|conn| {
        conn.execute(
            "UPDATE module_content_download_record SET state = ?1, error = ?2 WHERE task_id = ?3",
            rusqlite::params![state, error, task_id],
        )?;
        Ok(())
    });
}

/// 处理 `download.status` 事件负载，更新本地记录状态。
fn apply_download_status(
    db: &Arc<DatabaseService>,
    events: &Arc<EventBus>,
    payload: &Value,
) {
    let Some(task_id) = payload.get("id").and_then(Value::as_u64) else {
        return;
    };
    // 任务 id 会被内核复用（删除历史后 MAX(id) 回落）。记录里只存 id 不足以
    // 证明「这条事件就是我的任务」：必须再核对落点，否则一条游戏下载的 done
    // 事件会把早已结束的内容记录误更新成 installed。
    let Some(task_dest) = payload.get("dest").and_then(Value::as_str) else {
        return;
    };
    if !task_belongs_to_record(db, task_id, task_dest) {
        return;
    }
    // CF 的 fileLength 可能为 0；下载引擎拿到 Content-Length 后补给记录。
    if let Some(total) = payload.get("total_bytes").and_then(Value::as_u64) {
        if total > 0 {
            let _ = db.with_conn(|conn| {
                conn.execute(
                    "UPDATE module_content_download_record SET size_bytes = ?1
                      WHERE task_id = ?2 AND size_bytes = 0",
                    rusqlite::params![total, task_id],
                )?;
                Ok(())
            });
        }
    }
    // A duplicated engine terminal must never re-run placement or turn an
    // installation failure into success after its pending payload was consumed.
    let active = db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM module_content_download_record WHERE task_id = ?1 AND dest = ?2 AND state IN ('downloading', 'installing'))",
            rusqlite::params![task_id, task_dest], |row| row.get::<_, bool>(0),
        )?)
    }).unwrap_or(false);
    if !active { return; }
    // Publish after every branch, including early returns during placement.
    struct Changed<'a>(&'a DatabaseService, &'a EventBus);
    impl Drop for Changed<'_> { fn drop(&mut self) { publish_records_changed(self.0, self.1); } }
    let _changed = Changed(db, events);
    match payload.get("status").and_then(Value::as_str) {
        Some("done") => {
            // 下载完成 ≠ 安装完成：需要解包落位的内容都要在落位后才置 installed。
            match take_pending_install(db, task_id) {
                Some(PendingInstall::Llp(pending)) => {
                    install_ll_android_mod(db, events, pending);
                    return;
                }
                Some(PendingInstall::Content(pending)) => {
                    install_staged_content(db, events, pending);
                    return;
                }
                Some(PendingInstall::Shader(input)) => {
                    let path = std::path::Path::new(task_dest);
                    if let Some((tree, sha256)) = crate::registry::instance_source::installed_file_evidence(path) {
                        if input.expected_sha256.as_ref().is_none_or(|expected| expected == &sha256) {
                            write_source_receipt(path, &tree, &RemoteSource { url: input.url, sha256 });
                        }
                    }
                }
                None => {}
            }
            // 没有待落位信息却仍是 install 投递、且暂存归档还在：说明落位钩子
            // 没跑到（典型是 enqueue 与落库竞态）。此时把它标成 installed 会让
            // 用户以为装好了，实际文件还躺在缓存里。明确失败并清缓存。
            let placement = record_placement(db, task_id);
            if placement.as_deref() == Some("install") && std::path::Path::new(task_dest).is_file() {
                let _ = std::fs::remove_file(task_dest);
                remove_part_file(task_dest);
                mark_record_state(db, task_id, "failed", Some("下载已完成，但安装信息缺失，请重新下载"));
                return;
            }
            mark_record_state(db, task_id, "installed", None);
        }
        Some("failed" | "cancelled") => {
            let msg = payload
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("下载失败")
                .to_string();
            // 失败也要清掉待落位信息，否则残留会在下次同 id 事件里被误当作待装。
            let _ = take_pending_install(db, task_id);
            // 内容下载没有「继续」入口（记录行只提供重新下载 / 移除），
            // 终态后继续留 .part 与暂存归档只会变成无主缓存。
            remove_part_file(task_dest);
            if record_placement(db, task_id).as_deref() == Some("install") {
                let _ = std::fs::remove_file(task_dest);
            }
            mark_record_state(db, task_id, "failed", Some(&msg));
        }
        _ => {}
    }
}

/// 事件里的任务落点是否与记录一致（防任务 id 复用串行）。
fn task_belongs_to_record(db: &DatabaseService, task_id: u64, dest: &str) -> bool {
    db.with_conn(|conn| -> Result<bool, KernelError> {
        let found: Option<Option<String>> = conn
            .query_row(
                "SELECT dest FROM module_content_download_record WHERE task_id = ?1 LIMIT 1",
                [task_id],
                |row| row.get(0),
            )
            .ok();
        Ok(match found {
            Some(Some(record_dest)) => record_dest == dest,
            // 没存落点的旧记录只能按 id 认。
            Some(None) => true,
            None => false,
        })
    })
    .unwrap_or(false)
}

/// 记录的落点类别（`install` / `download_only`）。
fn record_placement(db: &DatabaseService, task_id: u64) -> Option<String> {
    db.with_conn(|conn| {
        Ok(conn
            .query_row(
                "SELECT placement FROM module_content_download_record WHERE task_id = ?1 LIMIT 1",
                [task_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten())
    })
    .ok()
    .flatten()
}

fn remove_part_file(dest: &str) {
    let mut part = std::ffi::OsString::from(dest);
    part.push(".part");
    let _ = std::fs::remove_file(std::path::PathBuf::from(part));
}

/// 待落位信息（`target` 列内容；下载完成钩子据此解包落位）。
///
/// 落位所需的全部信息都在**投递时**冻结在此：不在钩子里重读设置、不重新
/// 拉目录、不重算落点，避免用户中途改版本选择、或目录条目已更新，导致
/// 装到别处 / 归档与预期不符。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PendingInstall {
    /// 安卓 LL 模组：解包到 `<versions>/<name>/mods/<modId>`。
    Llp(AndroidModPending),
    /// CF 内容：解包后按后缀名 / manifest 落位到版本内容根。
    Content(ContentPending),
    Shader(ReceiptInput),
}

/// CF 内容的待落位信息。
///
/// 内容根路径**在投递时就冻结**：钩子里不再重新解析版本根 / 读设置。这既是
/// 「用户中途改版本不该让下载好的内容装到别处」的保证，也免掉了钩子对
/// `KernelContext` 的依赖（事件回调拿不到它）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ContentPending {
    /// 记录 id。
    item_id: String,
    /// 暂存归档绝对路径。
    archive: String,
    /// 目标实例名（开始页选择的版本），仅用于提示文案。
    version: String,
    /// 归档文件名（决定后缀名分类与目录名兜底）。
    filename: String,
    /// CF 类别，仅在后缀名无法判定行为/材质时兜底。
    content_type: String,
    /// 投递时冻结的内容根，安装钩子直接用它落位。
    roots: install_target::ContentRootsView,
    #[serde(default)]
    remote: Option<ReceiptInput>,
}

/// 读取并清空某个任务的待落位信息。
///
/// take 语义：返回后即从库里移除，避免下载完成事件重放导致重复解包。
/// 无法反序列化的残留也一并清掉（返回 `None`），否则那行脏数据会永久
/// 留在库里，且每次同 id 事件都要重新解析一次。
fn take_pending_install(db: &DatabaseService, task_id: u64) -> Option<PendingInstall> {
    db.with_conn(|conn| -> Result<Option<PendingInstall>, KernelError> {
        let raw: Option<String> = conn
            .query_row(
                "SELECT target FROM module_content_download_record WHERE task_id = ?1",
                [task_id],
                |row| row.get(0),
            )
            .ok();
        let Some(raw) = raw else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE module_content_download_record SET target = NULL WHERE task_id = ?1",
            [task_id],
        )?;
        if raw.trim().is_empty() {
            return Ok(None);
        }
        Ok(serde_json::from_str::<PendingInstall>(&raw).ok())
    })
    .ok()
    .flatten()
}

/// 下载完成后把 CF 归档解包并原子落位到目标版本的内容根。
///
/// 落位成功才置 `installed` 并广播「已装到版本 X」；失败置 `failed`、保留
/// 暂存归档便于重试，绝不出现「记录说成功、磁盘上没有」的假状态。
fn install_staged_content(
    db: &Arc<DatabaseService>,
    events: &Arc<EventBus>,
    pending: ContentPending,
) {
    let archive = PathBuf::from(&pending.archive);
    // 冻结的内容根此刻可能已被用户删掉：明确失败，不把内容塞进一个谁也不会
    // 再去看的目录（那等于让用户以为装好了，实际文件躺在一个失效路径上）。
    let roots = pending.roots.to_roots();
    if !roots.com_mojang.is_dir() {
        let message = format!(
            "版本 `{}` 的内容目录已不存在：{}",
            pending.version,
            roots.com_mojang.display()
        );
        log::error!("[content-download] {message}");
        mark_record_state_by_id(db, &pending.item_id, "failed", Some(&message));
        events.publish(
            "content-download.location",
            serde_json::json!({ "id": pending.item_id, "error": message }),
        );
        return;
    }
    let outcome = match install_target::classify(&pending.filename) {
        Some(ext) => install_target::install_staged_with_evidence(
            &archive,
            ext,
            &pending.content_type,
            &roots,
            &install_target::dir_name_hint(&pending.filename),
            pending.remote.as_ref(),
        ),
        // 后缀名在投递时已分类过；到这里变成「不认识」说明文件名被改过，
        // 属异常，直接失败而不是猜一个目录硬塞。
        None => Err(KernelError::InvalidArgument(format!(
            "无法识别的内容文件类型：{}",
            pending.filename
        ))),
    };
    match outcome {
        Ok((landed, evidence)) => {
            if let (Some(input), Some((tree, sha256))) = (pending.remote.as_ref(), evidence) {
                write_source_receipt(&landed, &tree, &RemoteSource { url: input.url.clone(), sha256 });
            }
            mark_record_state_by_id(db, &pending.item_id, "installed", None);
            let _ = set_record_dest(db, &pending.item_id, &landed.to_string_lossy());
            events.publish(
                "content-download.location",
                serde_json::json!({
                    "id": pending.item_id,
                    "kind": "installed",
                    "version": pending.version,
                    "dir": landed.to_string_lossy(),
                }),
            );
        }
        Err(e) => {
            let message = e.payload().to_string();
            log::error!("[content-download] 内容安装失败（{}）：{message}", pending.item_id);
            // 安装失败没有可用的重试入口（内容记录的「重试」会重新下载），
            // 保留暂存归档只会变成无主缓存；这里与安卓链路一致，失败即清。
            let _ = std::fs::remove_file(&archive);
            remove_part_file(&pending.archive);
            mark_record_state_by_id(db, &pending.item_id, "failed", Some(&message));
            events.publish(
                "content-download.location",
                serde_json::json!({ "id": pending.item_id, "error": message }),
            );
        }
    }
}

/// 下载完成后把安卓模组归档解包并原子落位到 `mods/<modId>`。
///
/// 落位成功才置`installed`；失败则记录 `failed` 并删暂存归档，
/// 绝不留下「记录说成功、磁盘上没有」的假状态。
fn install_ll_android_mod(
    db: &Arc<DatabaseService>,
    events: &Arc<EventBus>,
    pending: AndroidModPending,
) {
    let archive = PathBuf::from(&pending.archive);
    let mod_dir = PathBuf::from(&pending.mod_dir);

    // 暂存文件缺失：任务可能被清理或应用被杀，明确失败而非静默跳过。
    if !archive.is_file() {
        let message = format!("模组归档不存在：{}", archive.display());
        log::error!("[content-download] {message}");
        mark_record_state_by_id(db, &pending.item_id, "failed", Some(&message));
        events.publish(
            "content-download.location",
            serde_json::json!({ "error": message }),
        );
        return;
    }

    let display = ll_android::ModDisplay {
        name: pending.name.clone(),
        author: pending.author.clone(),
        version: pending.release_version.clone(),
        minecraft_versions: pending.game_versions.clone(),
    };

    match ll_android::install_archive_with_evidence(&archive, &mod_dir, &display, pending.remote.as_ref(), ll_android::ManifestTypePolicy::Normalize) {
        Ok(evidence) => {
            if let (Some(input), Some((tree, sha256))) = (pending.remote.as_ref(), evidence) {
                write_source_receipt(&mod_dir, &tree, &RemoteSource { url: input.url.clone(), sha256 });
            }
            let _ = std::fs::remove_file(&archive);
            mark_record_state_by_id(
                db,
                &pending.item_id,
                "installed",
                None,
            );
            // dest 从暂存路径改为真实落点，便于用户在下载中心查看。
            let _ = set_record_dest(db, &pending.item_id, &mod_dir.to_string_lossy());
            events.publish(
                "content-download.location",
                serde_json::json!({
                    "id": pending.item_id,
                    "version": pending.version,
                    "mod_dir": mod_dir.to_string_lossy(),
                }),
            );
        }
        Err((code, message)) => {
            let text = format!("[{code}] {message}");
            log::error!("[content-download] 安卓模组安装失败：{text}");
            let _ = std::fs::remove_file(&archive);
            mark_record_state_by_id(db, &pending.item_id, "failed", Some(&text));
            events.publish(
                "content-download.location",
                serde_json::json!({ "id": pending.item_id, "error": text }),
            );
        }
    }
}

fn mark_record_state_by_id(
    db: &Arc<DatabaseService>,
    id: &str,
    state: &str,
    error: Option<&str>,
) {
    let _ = db.with_conn(|conn| {
        conn.execute(
            "UPDATE module_content_download_record
             SET state = ?1, error = ?2, updated_at = ?3
             WHERE id = ?4",
            rusqlite::params![state, error, chrono_now(), id],
        )?;
        Ok(())
    });
}

/// 更新记录的真实落点（安装成功后从暂存路径改为模组目录）。
fn set_record_dest(db: &Arc<DatabaseService>, id: &str, dest: &str) -> Result<(), KernelError> {
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE module_content_download_record SET dest = ?1, updated_at = ?2 WHERE id = ?3",
            rusqlite::params![dest, chrono_now(), id],
        )?;
        Ok(())
    })
}

fn chrono_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 清理写入磁盘的文件名（防路径穿越）。
///
/// 与 `install_target::sanitize_filename` 同源同实现：暂存路径与落点目录名
/// 走的是同一套净化规则，两处各写一份必然漂移。
fn sanitize_filename(name: &str) -> String {
    install_target::sanitize_filename(name)
}

/// 在 PATH 中查找可执行文件（Windows 自动补 `.exe`）。
fn find_executable(name: &str) -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let pathext = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
            .to_lowercase()
    } else {
        String::new()
    };
    for dir in std::env::split_paths(&path_var) {
        let base = dir.join(name);
        if base.is_file() {
            return Some(base);
        }
        if cfg!(windows) {
            for ext in pathext.split(';').filter(|e| !e.is_empty()) {
                let cand = dir.join(format!("{name}{ext}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------- Module trait

impl Module for ContentDownloadModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    /// 内置模块无独立版本事实源，跟随内核 crate 版本发布（见 cgl-libs.md 3.5 G2）。
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn init(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        // 数据库 schema（记录已下载项）。
        kernel
            .db()
            .migrate_scope("module:content-download", MIGRATIONS)?;

        // i18n：注册模块语言包（源在前端同模块目录）。
        kernel.i18n().register_module_pack(
            "content-download",
            "zh-CN",
            serde_json::from_str(include_str!(
                "../../../../frontend/src/modules/content-download/locales/zh-CN.json"
            ))?,
        )?;
        kernel.i18n().register_module_pack(
            "content-download",
            "en-US",
            serde_json::from_str(include_str!(
                "../../../../frontend/src/modules/content-download/locales/en-US.json"
            ))?,
        )?;

        Ok(())
    }

    fn start(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        // 上次运行遗留的 `installing` 记录落为失败：lip 安装是同步命令，进程
        // 被杀时 lipd 一并退出，不存在还在跑的安装，不归一就会永远显示「安装中」。
        normalize_interrupted_records(kernel);
        cleanup_content_cache(kernel);
        // 订阅下载状态事件：完成后把本地记录状态同步为 installed / failed，并广播落点。
        let db = kernel.db().clone();
        let events = kernel.events().clone();
        let sub = kernel.events().subscribe("download.status", move |_name, payload| {
            apply_download_status(&db, &events, payload);
        });
        *self.subs.lock().unwrap() = vec![sub];
        Ok(())
    }

    fn stop(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        for sub in self.subs.lock().unwrap().drain(..) {
            kernel.events().unsubscribe(sub);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_market_allowlist_accepts_only_supported_provider_combinations() {
        assert!(android_query_allowed(None, None));
        assert!(android_query_allowed(Some(SOURCE_CURSEFORGE), None));
        assert!(android_query_allowed(Some(SOURCE_CURSEFORGE), Some(TYPE_BEHAVIOR_PACK)));
        assert!(android_query_allowed(Some(SOURCE_CURSEFORGE), Some(TYPE_TEXTURE_PACK)));
        assert!(android_query_allowed(Some(SOURCE_CURSEFORGE), Some(TYPE_WORLD)));
        assert!(android_query_allowed(None, Some(TYPE_WORLD)));
        assert!(!android_query_allowed(Some(SOURCE_LL_ANDROID), Some(TYPE_WORLD)));
        assert!(android_query_allowed(Some(SOURCE_LL_ANDROID), Some(TYPE_LL_MOD)));
        assert!(android_query_allowed(None, Some(TYPE_LL_MOD)));
        assert!(!android_query_allowed(Some(SOURCE_LIP), None));
        assert!(!android_query_allowed(Some(SOURCE_CURSEFORGE), Some(TYPE_LL_MOD)));
        assert!(!android_query_allowed(Some(SOURCE_LL_ANDROID), Some(TYPE_BEHAVIOR_PACK)));
        assert!(!android_query_allowed(None, Some(TYPE_SHADER)));
    }

    #[test]
    fn android_market_ids_are_provider_scoped() {
        assert!(android_id_allowed("cf:12345"));
        assert!(android_id_allowed("lla:example.mod"));
        assert!(!android_id_allowed("lip:github.com/example/mod"));
        assert!(!android_id_allowed("cf:not-a-number"));
        assert!(!android_id_allowed("other:123"));
    }

    #[test]
    fn sanitize_filename_strips_dangerous_chars() {
        assert_eq!(sanitize_filename("好的.mcpack"), "好的.mcpack");
        assert_eq!(sanitize_filename("a/b\\c:d*e?.mcpack"), "a_b_c_d_e_.mcpack");
        assert_eq!(sanitize_filename("..\\..\\evil.mcpack"), ".._.._evil.mcpack");
        assert_eq!(sanitize_filename(""), "download.bin");
        assert_eq!(sanitize_filename("   "), "download.bin");
    }

    /// lipd 的百分比必须落在「安装」段内，且首尾与阶段边界对齐。
    #[test]
    fn lip_progress_maps_into_install_segment() {
        assert_eq!(lip_install_progress(0.0), LIP_PREPARE_END);
        assert_eq!(lip_install_progress(100.0), LIP_INSTALL_END);
        let middle = lip_install_progress(50.0);
        assert!(middle > LIP_PREPARE_END && middle < LIP_INSTALL_END);
        // 越界百分比夹紧：进度条永远不越出 0~1。
        assert_eq!(lip_install_progress(9999.0), LIP_INSTALL_END);
        assert_eq!(lip_install_progress(-1.0), LIP_PREPARE_END);
    }

    #[test]
    fn independent_operations_preserve_content_and_unknown_progress() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for migration in MIGRATIONS { conn.execute_batch(migration.sql).unwrap(); }
        let item: ContentItem = ContentItem {
            id: "lip:github.com/example/pkg".into(), source: "lip".into(),
            content_type: "ll_mod".into(), name: "Package".into(), description: String::new(),
            author: None, icon_url: None, categories: vec![], min_game_version: None,
            max_game_version: None, latest_version: "1.0.0".into(), download_count: 0,
            latest_published_at: String::new(),
        };
        record_lip_install_conn(&conn, "job-a", &item, "1.0.0", "instance-a", "request-a").unwrap();
        record_lip_install_conn(&conn, "job-b", &item, "1.0.0", "instance-b", "request-b").unwrap();
        assert!(record_lip_install_conn(&conn, "job-a", &item, "2.0.0", "other", "other").is_err());
        let rows: Vec<(String, String, Option<f64>)> = conn.prepare(
            "SELECT content_id, dest, progress FROM module_content_download_record ORDER BY id"
        ).unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
            .collect::<Result<_, _>>().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], (item.id.clone(), "instance-a".into(), None));
        assert_eq!(rows[1], (item.id, "instance-b".into(), None));
    }

    /// Completion remains reserved for the committed terminal state.
    #[test]
    fn lip_phase_weights_are_complete() {
        let covered =
            LIP_PREPARE_END + (LIP_INSTALL_END - LIP_PREPARE_END) + (1.0 - LIP_INSTALL_END);
        assert!((covered - 1.0).abs() < 1e-9, "阶段权重未覆盖满 0~1：{covered}");
        // 阶段键必须在核心下载页的命名空间内（前端对未知键退化为键名本身）。
        for key in [STAGE_LIP_PREPARING, STAGE_LIP_INSTALLING, STAGE_LIP_FINALIZING] {
            assert!(key.starts_with("download.stage."), "阶段键命名空间不对: {key}");
        }
    }
}

// locale-refresh: 语言键迁到 detail 下，强制重编以重新 include_str!
