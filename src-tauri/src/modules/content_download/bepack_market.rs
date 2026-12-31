//! `bedrockmod` 来源：BedrockMod 官方整合包目录（BePack V2 registry 的 `catalog` 分支）。
//!
//! 与 CurseForge / LIP 不同，这里的"上游"不是第三方 API，而是官方目录的静态
//! 发布产物：`registry.json` 描述全部整合包，`packs/<sha>.json` 是按内容寻址的
//! 版本详情。两者都由目录仓库的 CI 生成，因此只需读取、不需要再校验签名。
//!
//! 网络访问一律走 [`GithubProxyService`]，与 `docs/GitHub统一代理.md` 一致：
//! 候选线路由代理服务给出，关闭代理时只有直连。

use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{error::KernelError, services::metadata_cache, state::KernelContext};

use super::model::{
    ContentDetail, ContentFile, ContentItem, ContentListPage, ContentListQuery, PackInfo, PackVersion,
    SORT_NAME_ASC, SOURCE_BEDROCKMOD, TYPE_PACK, normalize_sort, PAGE_SIZE,
};

/// 目录仓库与分支（固定，不允许被上游数据改写）。
const REPO: &str = "BedrockMod/bepack-registry";
const BRANCH: &str = "catalog";
const CATALOG_FILE: &str = "registry.json";

/// 单个请求超时。目录是小文件，20s 足够覆盖代理的慢线路。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// 目录与详情的体积上限，防止异常响应把内存吃满。
const MAX_CATALOG: u64 = 8 * 1024 * 1024;
const MAX_DETAIL: u64 = 4 * 1024 * 1024;
/// 目录刷新间隔（秒）。失败时 metadata_cache 会继续用旧值。
const CATALOG_REFRESH: u64 = 15 * 60;

// ---------------------------------------------------------------- 目录数据

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Catalog {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    generated_at: String,
    #[serde(default)]
    revision: String,
    #[serde(default)]
    packs: Vec<Pack>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Pack {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    latest: Option<String>,
    #[serde(default)]
    latest_prerelease: Option<String>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    game_version: Option<String>,
    #[serde(default)]
    loader: Option<Loader>,
    #[serde(default)]
    package: Option<Package>,
    #[serde(default)]
    icon: Option<PackIcon>,
    #[serde(default)]
    detail: Option<DetailRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Author {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Loader {
    #[serde(default)]
    id: String,
    #[serde(default)]
    version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Package {
    #[serde(default)]
    size: u64,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
}

/// 目录里按内容寻址发布的图标。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PackIcon {
    #[serde(default)]
    path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DetailRef {
    #[serde(default)]
    path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PackDetail {
    #[serde(default)]
    repository: Option<Repository>,
    #[serde(default)]
    versions: Vec<Version>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Repository {
    #[serde(default)]
    full_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Version {
    #[serde(default)]
    version: String,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    release: Release,
    #[serde(default)]
    package: Package,
    #[serde(default)]
    target: String,
    #[serde(default)]
    game_version: String,
    #[serde(default)]
    loader: Option<Loader>,
    #[serde(default)]
    state: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Release {
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    url: String,
}

// ---------------------------------------------------------------- 抓取

/// 目录里的相对路径拼成 canonical 地址（代理服务按它生成候选线路）。
fn canonical(path: &str) -> String {
    format!("https://raw.githubusercontent.com/{REPO}/{BRANCH}/{path}")
}

/// 取并解析 JSON：线路故障换下一条，明确的 404 或体积超限立即失败。
async fn fetch_json<T: DeserializeOwned>(
    kernel: &KernelContext,
    path: &str,
    limit: u64,
    label: &str,
) -> Result<T, KernelError> {
    let canonical = canonical(path);
    for url in kernel.github_proxy().candidates_for(&canonical) {
        let Ok(response) = super::http::client()
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
        else {
            continue;
        };
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(KernelError::Module(format!("{label}_missing")));
        }
        if !response.status().is_success() {
            continue;
        }
        if response.content_length().is_some_and(|len| len > limit) {
            return Err(KernelError::Module(format!("{label}_too_large")));
        }
        let Ok(bytes) = response.bytes().await else {
            continue;
        };
        if bytes.len() as u64 > limit {
            return Err(KernelError::Module(format!("{label}_too_large")));
        }
        match serde_json::from_slice(&bytes) {
            Ok(value) => return Ok(value),
            Err(error) => {
                log::warn!("[bepack-market] {label} 解析失败（{url}）：{error}");
                continue;
            }
        }
    }
    Err(KernelError::Module(format!("{label}_unavailable")))
}

/// 读目录（带缓存与失败降级）。
async fn catalog(kernel: &KernelContext) -> Result<Catalog, KernelError> {
    let key = format!("content/bedrockmod/catalog/v1/{BRANCH}");
    metadata_cache::load(kernel.paths().cache_dir(), &key, CATALOG_REFRESH, || async {
        fetch_json::<Catalog>(kernel, CATALOG_FILE, MAX_CATALOG, "catalog").await
    })
    .await
}

/// 读某整合包的版本详情；内容寻址，按 sha256 缓存。
async fn detail_file(kernel: &KernelContext, reference: &DetailRef) -> Result<PackDetail, KernelError> {
    if reference.path.is_empty() || !reference.path.starts_with("packs/") {
        return Err(KernelError::Module("catalog_detail_invalid".into()));
    }
    let key = format!("content/bedrockmod/detail/{}", reference.path);
    metadata_cache::load(kernel.paths().cache_dir(), &key, 7 * 24 * 3600, || async {
        fetch_json::<PackDetail>(kernel, &reference.path, MAX_DETAIL, "detail").await
    })
    .await
}

// ---------------------------------------------------------------- 映射

fn loader_label(loader: &Option<Loader>) -> Option<String> {
    loader
        .as_ref()
        .filter(|loader| !loader.id.is_empty() && !loader.version.is_empty())
        .map(|loader| format!("{} {}", loader.id, loader.version))
}

fn latest_version(pack: &Pack) -> String {
    pack.latest
        .clone()
        .or_else(|| pack.latest_prerelease.clone())
        .unwrap_or_default()
}

fn item(pack: &Pack) -> ContentItem {
    ContentItem {
        id: format!("{SOURCE_BEDROCKMOD}:{}", pack.id),
        source: SOURCE_BEDROCKMOD.into(),
        content_type: TYPE_PACK.into(),
        name: pack.name.clone(),
        description: pack.description.clone(),
        author: pack.author.as_ref().map(|author| author.name.clone()).filter(|name| !name.is_empty()),
        icon_url: pack.icon.as_ref().filter(|icon| !icon.path.is_empty()).map(|icon| canonical(&icon.path)),
        categories: Vec::new(),
        min_game_version: pack.game_version.clone(),
        max_game_version: pack.game_version.clone(),
        latest_version: latest_version(pack),
        // 目录不提供下载量：排序按名称 / 更新时间，不伪造热度。
        download_count: 0,
        latest_published_at: pack.updated_at.clone(),
    }
}

/// 语义化版本降序（够用即可：数字段逐段比较，非数字按字典序兜底）。
fn version_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    let parse = |value: &str| -> Vec<u64> {
        value
            .split(['.', '-', '+'])
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(left), parse(right));
    for index in 0..a.len().max(b.len()) {
        match a.get(index).unwrap_or(&0).cmp(b.get(index).unwrap_or(&0)) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    left.cmp(right)
}

fn pack_version(version: &Version) -> PackVersion {
    PackVersion {
        version: version.version.clone(),
        filename: version.package.name.clone(),
        size: version.package.size,
        sha256: version.package.sha256.clone(),
        download_url: version.package.url.clone(),
        game_version: version.game_version.clone(),
        loader: loader_label(&version.loader),
        target: version.target.clone(),
        published_at: version.release.published_at.clone(),
        release_url: version.release.url.clone(),
        state: if version.state.is_empty() { "active".into() } else { version.state.clone() },
    }
}

// ---------------------------------------------------------------- 对外

/// 列表：目录条目直接映射，按搜索 / 游戏版本过滤后分页。
pub async fn list(kernel: &KernelContext, query: &ContentListQuery) -> Result<ContentListPage, KernelError> {
    let catalog = catalog(kernel).await?;
    let needle = query.search.as_deref().map(str::trim).filter(|value| !value.is_empty()).map(str::to_lowercase);
    let mut matched: Vec<&Pack> = catalog
        .packs
        .iter()
        .filter(|pack| !pack.id.is_empty() && !pack.name.is_empty())
        .filter(|pack| match &query.game_version {
            Some(wanted) if !wanted.is_empty() => pack.game_version.as_deref() == Some(wanted.as_str()),
            _ => true,
        })
        .filter(|pack| match &needle {
            None => true,
            Some(needle) => {
                pack.name.to_lowercase().contains(needle)
                    || pack.description.to_lowercase().contains(needle)
                    || pack
                        .author
                        .as_ref()
                        .is_some_and(|author| author.name.to_lowercase().contains(needle))
            }
        })
        .collect();

    match normalize_sort(query.sort.as_deref()) {
        SORT_NAME_ASC => matched.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase())),
        // 目录没有下载量：默认与「最近更新」都按更新时间倒序，语义仍是"最近活跃在前"。
        _ => matched.sort_by(|left, right| right.updated_at.cmp(&left.updated_at)),
    }

    let total = matched.len() as u64;
    let page = query.page as usize;
    let start = page.saturating_mul(PAGE_SIZE as usize);
    let items: Vec<ContentItem> = matched
        .into_iter()
        .skip(start)
        .take(PAGE_SIZE as usize)
        .map(item)
        .collect();
    let total_pages = if total == 0 { 1 } else { (total + u64::from(PAGE_SIZE) - 1) / u64::from(PAGE_SIZE) };
    Ok(ContentListPage {
        items,
        has_more: (page as u64 + 1) < total_pages,
        total,
        total_pages,
    })
}

/// 详情：目录条目 + 版本详情（仅 active），版本按语义化版本倒序。
pub async fn detail(kernel: &KernelContext, id: &str) -> Result<ContentDetail, KernelError> {
    let pack_id = id
        .strip_prefix(&format!("{SOURCE_BEDROCKMOD}:"))
        .ok_or_else(|| KernelError::InvalidArgument(format!("无法识别的整合包 id `{id}`")))?;
    let catalog = catalog(kernel).await?;
    let pack = catalog
        .packs
        .iter()
        .find(|pack| pack.id == pack_id)
        .ok_or_else(|| KernelError::Module("pack_not_found".into()))?;
    let reference = pack
        .detail
        .clone()
        .ok_or_else(|| KernelError::Module("catalog_detail_invalid".into()))?;
    let detail = detail_file(kernel, &reference).await?;

    let mut versions: Vec<&Version> = detail
        .versions
        .iter()
        .filter(|version| version.state.is_empty() || version.state == "active")
        .filter(|version| !version.version.is_empty())
        .collect();
    versions.sort_by(|left, right| version_cmp(&right.version, &left.version));

    let mut files: Vec<ContentFile> = versions
        .iter()
        .map(|version| ContentFile {
            id: format!("{id}@{}", version.version),
            version: version.version.clone(),
            filename: version.package.name.clone(),
            download_url: version.package.url.clone(),
            size: version.package.size,
            download_count: None,
            sha256: Some(version.package.sha256.clone()).filter(|value| !value.is_empty()),
            game_versions: std::iter::once(version.game_version.clone()).filter(|value| !value.is_empty()).collect(),
            dependencies: Vec::new(),
            release_type: if version.version.contains('-') { "beta".into() } else { "release".into() },
            variant: None,
            published_at_hint: version.release.published_at.clone(),
        })
        .collect();

    let repository = detail.repository.as_ref().map(|repo| repo.full_name.clone()).filter(|name| !name.is_empty());
    let pack_versions: Vec<PackVersion> = versions.iter().map(|version| pack_version(version)).collect();
    let latest = pack_versions
        .iter()
        .find(|version| {
            let wanted = latest_version(pack);
            !wanted.is_empty() && version.version == wanted
        })
        .or_else(|| pack_versions.first())
        .cloned();

    let pack_info = PackInfo {
        repository: repository.clone(),
        license: pack.license.clone().or_else(|| versions.first().and_then(|version| version.license.clone())),
        mode: if pack.mode.is_empty() { "standard".into() } else { pack.mode.clone() },
        game_version: latest.as_ref().map(|version| version.game_version.clone()),
        loader: latest.as_ref().and_then(|version| version.loader.clone()),
        versions: pack_versions,
    };

    let mut game_versions: Vec<String> = files.iter().flat_map(|file| file.game_versions.clone()).collect();
    game_versions.sort_by(|left, right| version_cmp(right, left));
    game_versions.dedup();

    Ok(ContentDetail {
        item: item(pack),
        project_url: repository.as_ref().map(|name| format!("https://github.com/{name}")),
        repo_url: repository.map(|name| format!("https://github.com/{name}")),
        authors: pack.author.as_ref().map(|author| vec![author.name.clone()]).unwrap_or_default(),
        files: std::mem::take(&mut files),
        game_versions,
        pack: Some(pack_info),
    })
}

/// 文档：作者仓库 README（Markdown 原文），复用 LIP 的抓取器。
pub async fn readme(kernel: &KernelContext, id: &str, locale: &str) -> Result<Option<String>, KernelError> {
    let detail = detail(kernel, id).await?;
    let Some(repo_url) = detail.repo_url else {
        return Ok(None);
    };
    Ok(super::lip::fetch_github_readme(&repo_url, locale, kernel.github_proxy()).await)
}

/// 标签：目录没有分类体系，返回空表（前端据此隐藏标签筛选）。
pub async fn tags() -> Vec<String> {
    Vec::new()
}
