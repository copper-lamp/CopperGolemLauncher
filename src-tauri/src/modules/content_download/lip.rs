//! 桌面 LL 模组目录：LeviMC v5 索引与按包详情。
//! 目录只提供元数据；安装仍由内置 LIP 从仓库读取清单和资产。

use std::collections::HashMap;

use serde_json::Value;

use crate::error::KernelError;
use crate::services::{
    lip_engine::{range::VersionRange, Environment}, loader_catalog::LoaderCatalog, metadata_cache,
};
use crate::state::KernelContext;

use super::model::{
    normalize_sort, ContentDependency, ContentDetail, ContentFile, ContentItem, ContentListPage,
    ContentListQuery, PAGE_SIZE, SOURCE_LIP, SORT_DOWNLOADS_ASC, SORT_NAME_ASC, TYPE_LL_MOD,
};

const INDEX_URL: &str = "https://levimc.org/api/v5/mods/index.json";
/// 索引缓存 TTL（秒）。
const INDEX_TTL_SECS: u64 = 3600;
const MINECRAFT: &str = "github.com/LiteLDev/minecraft";
const LEVILAMINA: &str = "github.com/LiteLDev/LeviLamina";

#[path = "lip_logo.rs"]
mod logo;

// ---------------------------------------------------------------- 索引模型

#[derive(Debug, Clone, Default)]
struct IndexData {
    /// identifier → 包。
    packages: HashMap<String, Package>,
}

#[derive(Debug, Clone)]
struct Package {
    identifier: String,
    name: String,
    description: String,
    author: String,
    avatar_url: Option<String>,
    tags: Vec<String>,
    hotness: i64,
    updated: String,
}

const INDEX_CACHE_KEY: &str = "content/lip/desktop-v5-index";
const INDEX_MAX_BYTES: usize = 8 * 1024 * 1024;

fn parse_valid_index(raw: &Value) -> Result<IndexData, KernelError> {
    let index = parse_index(raw, &crate::services::lip_engine::Environment::current().platform)?;
    Ok(index)
}

#[derive(Debug)]
enum CatalogFetch {
    Missing,
    Unavailable(KernelError),
}

/// Only accept a direct response from the official v5 endpoint. Race the configured
/// proxy and direct transport; a valid detail wins over a missing/error reply.
async fn fetch_catalog_json(
    url: reqwest::Url,
    validate: impl Fn(&Value) -> Result<(), KernelError> + Clone + Send + Sync + 'static,
) -> Result<Value, CatalogFetch> {
    use std::{sync::OnceLock, time::Duration};
    static DIRECT: OnceLock<reqwest::Client> = OnceLock::new();
    let client = || reqwest::Client::builder().no_proxy()
        .connect_timeout(Duration::from_secs(3)).redirect(reqwest::redirect::Policy::none());
    let direct = DIRECT.get_or_init(|| client().build().expect("direct LeviMC HTTP client"));
    let proxy = crate::services::http_client::resolved_proxy()
        .and_then(|url| reqwest::Proxy::all(url).ok())
        .and_then(|proxy| client().proxy(proxy).build().ok());
    let mut tasks = tokio::task::JoinSet::new();
    for (index, client) in proxy.into_iter().chain(std::iter::once(direct.clone())).enumerate() {
        let url = url.clone();
        let validate = validate.clone();
        tasks.spawn(async move {
            tokio::time::sleep(Duration::from_millis(index as u64 * 400)).await;
            tokio::time::timeout(Duration::from_secs(8), async {
                let mut response = client.get(url).send().await?;
                if response.status() == reqwest::StatusCode::NOT_FOUND { return Ok(None); }
                if !response.status().is_success() {
                    return Err(KernelError::Module(format!("LeviMC HTTP {}", response.status())));
                }
                let mut body = Vec::new();
                while let Some(chunk) = response.chunk().await? {
                    if body.len() + chunk.len() > INDEX_MAX_BYTES {
                        return Err(KernelError::Module("levimc_v5_too_large".into()));
                    }
                    body.extend_from_slice(&chunk);
                }
                let raw: Value = serde_json::from_slice(&body)?;
                validate(&raw)?;
                Ok::<_, KernelError>(Some(raw))
            }).await.map_err(|_| KernelError::Config("LIP 目录请求超时".into()))?
        });
    }
    let mut missing = false;
    let mut errors = Vec::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(Ok(Some(raw))) => return Ok(raw),
            Ok(Ok(None)) => missing = true,
            Ok(Err(error)) => errors.push(error.to_string()),
            Err(error) => errors.push(error.to_string()),
        }
    }
    if missing { Err(CatalogFetch::Missing) } else {
        Err(CatalogFetch::Unavailable(KernelError::Config(format!("LIP 目录不可达：{}", errors.join("；")))))
    }
}

async fn fetch_json(
    url: reqwest::Url,
    validate: impl Fn(&Value) -> Result<(), KernelError> + Clone + Send + Sync + 'static,
) -> Result<Value, KernelError> {
    fetch_catalog_json(url, validate).await.map_err(|error| match error {
        CatalogFetch::Missing => KernelError::Module("levimc_v5_package_not_found".into()),
        CatalogFetch::Unavailable(error) => error,
    })
}

async fn index(kernel: &KernelContext) -> Result<IndexData, KernelError> {
    let root = kernel.paths().cache_dir();
    let raw = crate::services::metadata_cache::load_background(
        &root, INDEX_CACHE_KEY, INDEX_TTL_SECS, || fetch_json(INDEX_URL.parse().expect("static index URL"), |raw| parse_valid_index(raw).map(|_| ())),
    ).await?;
    parse_valid_index(&raw)
}

// ---------------------------------------------------------------- 解析（可单测）

fn strings(value: Option<&Value>) -> impl Iterator<Item = &str> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or("")
}

fn package_row(row: &Value) -> Option<Package> {
    let id = text(row, "id");
    let name = text(row, "name");
    if detail_url(id).is_none() || crate::services::loader_catalog::is_levilamina_identifier(id) || crate::services::loader_catalog::is_levilamina_name(name) { return None; }
    let author = text(row, "owner");
    Some(Package {
        identifier: id.into(), name: if name.is_empty() { id } else { name }.into(),
        description: text(row, "description").into(),
        author: if author.is_empty() { infer_author(id) } else { author.into() },
        avatar_url: row.get("logo").and_then(Value::as_str).filter(|url| url.starts_with("https://")).map(str::to_owned),
        tags: strings(row.get("tags")).map(str::to_lowercase).collect(),
        hotness: row.get("downloads").and_then(Value::as_i64).unwrap_or_default(),
        updated: text(row, "updated").into(),
    })
}

fn parse_index(json: &Value, platform: &str) -> Result<IndexData, KernelError> {
    let rows = json.get("mods").and_then(Value::as_array).filter(|rows| !rows.is_empty())
        .ok_or_else(|| KernelError::Module("levimc_v5_index_invalid".into()))?;
    if !rows.iter().any(|row| detail_url(text(row, "id")).is_some()) {
        return Err(KernelError::Module("levimc_v5_index_invalid".into()));
    }
    let packages = rows.iter().filter(|row| strings(row.get("side")).any(|side| side == "client")
        && strings(row.get("platform")).any(|target| target == platform))
        .filter_map(package_row).map(|p| (p.identifier.to_ascii_lowercase(), p)).collect();
    Ok(IndexData { packages })
}

fn detail_url(id: &str) -> Option<reqwest::Url> {
    let (host, rest) = id.split_once('/')?;
    let (owner, repo) = rest.split_once('/')?;
    let valid = |s: &str| !s.is_empty() && s != "." && s != ".."
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !host.eq_ignore_ascii_case("github.com") || !valid(owner) || !valid(repo) { return None; }
    format!("https://levimc.org/api/v5/mods/github.com/{owner}/{repo}/index.json").parse().ok()
}

fn validate_detail(json: &Value, key: &str) -> Result<(), KernelError> {
    if !text(json, "id").eq_ignore_ascii_case(key) || json.get("versions").and_then(Value::as_array).is_none() {
        return Err(KernelError::Module("levimc_v5_detail_invalid".into()));
    }
    Ok(())
}

fn detail_cache_key(id: &str) -> String {
    format!("content/lip/desktop-v5-detail/{}", id.to_ascii_lowercase())
}

fn catalog_index_row<'a>(raw: &'a Value, identifier: &str) -> Option<&'a Value> {
    let mut rows = raw.get("mods")?.as_array()?.iter()
        .filter(|row| text(row, "id").eq_ignore_ascii_case(identifier));
    let row = rows.next()?;
    rows.next().is_none().then_some(row)
}

async fn refresh_catalog_index(root: &std::path::Path) -> Result<Value, KernelError> {
    let raw = fetch_json(INDEX_URL.parse().expect("static index URL"), |raw| parse_valid_index(raw).map(|_| ())).await?;
    if let Err(error) = metadata_cache::cache_success(root, INDEX_CACHE_KEY, &raw) {
        log::warn!("[content-download] LIP index cache write failed: {error}");
    }
    Ok(raw)
}

async fn fetch_installed_detail(
    root: &std::path::Path, url: reqwest::Url, identifier: &str,
) -> Result<Value, CatalogFetch> {
    let cached = metadata_cache::read_cached::<Value>(root, INDEX_CACHE_KEY);
    let first_identifier = cached.as_ref().and_then(|raw| catalog_index_row(raw, identifier))
        .map(|row| text(row, "id")).unwrap_or(identifier);
    let expected = identifier.to_owned();
    // The host is GitHub Pages: repo names there use exact spelling, unlike GitHub itself.
    let first = fetch_catalog_json(detail_url(first_identifier).unwrap_or(url), move |raw| validate_detail(raw, &expected)).await;
    if !matches!(first, Err(CatalogFetch::Missing)) { return first; }
    let raw = refresh_catalog_index(root).await.map_err(CatalogFetch::Unavailable)?;
    let Some(canonical) = catalog_index_row(&raw, identifier).map(|row| text(row, "id")) else {
        return Err(CatalogFetch::Missing);
    };
    if first_identifier == canonical { return Err(CatalogFetch::Missing); }
    let url = detail_url(canonical).ok_or(CatalogFetch::Missing)?;
    let expected = identifier.to_owned();
    fetch_catalog_json(url, move |raw| validate_detail(raw, &expected)).await
}

/// 从 identifier 推断作者（github owner 或 host 后段）。
fn infer_author(identifier: &str) -> String {
    let parts: Vec<&str> = identifier.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        parts[parts.len() - 2].to_string()
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------- 对外接口

/// 索引里出现过的全部标签（升序去重），供前端平铺筛选栏。
pub async fn tags(_kernel: &KernelContext) -> Result<Vec<String>, KernelError> {
    let data = index(_kernel).await?;
    let mut out: Vec<String> = data
        .packages
        .values()
        .flat_map(|p| p.tags.iter().cloned())
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

pub async fn list(
    _kernel: &KernelContext,
    query: &ContentListQuery,
) -> Result<ContentListPage, KernelError> {
    // 保持市场既有查询行为；每版本兼容性由详情的游戏版本字段展示。

    let data = index(_kernel).await?;
    let search = query.search.as_deref().unwrap_or("").to_lowercase();

    let mut matched: Vec<ContentItem> = data
        .packages
        .values()
        .filter(|p| {
            (search.is_empty()
                || p.name.to_lowercase().contains(&search)
                || p.identifier.to_lowercase().contains(&search)
                || p.description.to_lowercase().contains(&search))
                && tag_matches(&p.tags, query.tag.as_deref())
        })
        .map(package_to_item)
        .collect();

    // 稳定排序：默认下载量（热度）降序，其次 name；可切升序 / 名称。
    match normalize_sort(query.sort.as_deref()) {
        SORT_DOWNLOADS_ASC => matched.sort_by(|a, b| {
            a.download_count
                .cmp(&b.download_count)
                .then_with(|| a.name.cmp(&b.name))
        }),
        SORT_NAME_ASC => matched.sort_by(|a, b| a.name.cmp(&b.name)),
        super::model::SORT_UPDATED_DESC => matched.sort_by(|a,b| b.latest_published_at.cmp(&a.latest_published_at).then_with(|| a.id.cmp(&b.id))),
        _ => matched.sort_by(|a, b| {
            b.download_count
                .cmp(&a.download_count)
                .then_with(|| a.name.cmp(&b.name))
        }),
    }

    let total = matched.len() as u64;
    let page = query.page as usize;
    let start = page * (PAGE_SIZE as usize);
    let items: Vec<ContentItem> = matched
        .into_iter()
        .skip(start)
        .take(PAGE_SIZE as usize)
        .collect();
    let has_more = start + items.len() < total as usize;

    Ok(ContentListPage {
        items,
        has_more,
        total,
        total_pages: total.div_ceil(PAGE_SIZE as u64),
    })
}

async fn detail_catalog(kernel: &KernelContext, identifier: &str) -> Result<(String, Value), KernelError> {
    let base = identifier.split('#').next().unwrap_or(identifier);
    let key = if base.split('/').count() == 2 { format!("github.com/{base}") } else { base.to_owned() };
    if crate::services::loader_catalog::is_levilamina_identifier(&key) {
        return Err(KernelError::InvalidArgument(super::LEVILAMINA_MANAGED_ERROR.into()));
    }
    let url = detail_url(&key).ok_or_else(|| KernelError::InvalidArgument(format!("无效的 LIP 包：{key}")))?;
    let cache_key = detail_cache_key(&key);
    let expected = key.clone();
    let raw = crate::services::metadata_cache::load_background(
        kernel.paths().cache_dir(), &cache_key, INDEX_TTL_SECS,
        move || fetch_json(url, move |raw| validate_detail(raw, &expected)),
    ).await?;
    validate_detail(&raw, &key)?;
    Ok((key, raw))
}

/// 详情：identifier → 版本文件 + 依赖。
pub(super) async fn detail(kernel: &KernelContext, identifier: &str) -> Result<ContentDetail, KernelError> {
    let (key, raw) = detail_catalog(kernel, identifier).await?;
    let pkg = package_row(&raw).ok_or_else(|| KernelError::InvalidArgument(format!("无效的 LIP 包：{key}")))?;
    let mut item = package_to_item(&pkg);
    let environment = Environment::current();
    let loader_catalog = if environment.platform.starts_with("win-")
        && raw["versions"].as_array().into_iter().flatten().any(|release| {
            release_entries(release).any(|entry| {
                matches_environment(entry, &environment) && dependency(entry, LEVILAMINA).is_some()
            })
        })
    {
        LoaderCatalog::load_for_market(kernel.paths().cache_dir(), kernel.github_proxy().clone()).await
    } else {
        None
    };
    let files = desktop_files(&raw, &key, &environment, loader_catalog.as_ref());
    if let Some(file) = files.first() { item.latest_version = file.version.clone(); }
    let game_versions = game_branches(files.iter().flat_map(|file| {
        file.game_versions.iter().filter_map(|game| game_components(game))
    }));

    Ok(ContentDetail {
        item,
        project_url: infer_project_url(&pkg.identifier),
        repo_url: infer_project_url(&pkg.identifier),
        authors: (!pkg.author.is_empty()).then_some(pkg.author).into_iter().collect(),
        files,
        game_versions,
        pack: None,
    })
}

pub(super) async fn file_stats(kernel: &KernelContext, identifier: &str) -> Result<Vec<super::model::ContentFileStats>, KernelError> {
    let (key, raw) = detail_catalog(kernel, identifier).await?;
    let environment = Environment::current();
    let mut files = desktop_files(&raw, &key, &environment, None);
    enrich_github_files(kernel, &raw, &key, &environment, &mut files).await;
    Ok(files.into_iter().filter_map(super::model::ContentFileStats::from_file).collect())
}

fn desktop_files(
    raw: &Value, key: &str, environment: &Environment, catalog: Option<&LoaderCatalog>,
) -> Vec<ContentFile> {
    let mut files: Vec<ContentFile> = Vec::new();
    for release in raw["versions"].as_array().into_iter().flatten() {
        let vers = text(release, "version");
        if semver::Version::parse(vers).is_err() { continue; }
        let Some(variants) = release.get("variants").and_then(Value::as_object) else { continue; };
        for (variant, entries) in variants {
            let Some(entry) = entries.as_array().into_iter().flatten()
                .find(|entry| matches_environment(entry, environment)) else { continue; };
            let deps = entry.get("deps").and_then(Value::as_object).into_iter().flatten()
                .filter_map(|(id, range)| Some((id.as_str(), range.as_str()?)));
            let dependencies: Vec<ContentDependency> = deps
                .map(|(k, range)| ContentDependency {
                    ref_id: format!("lip:{}", k.split('#').next().unwrap_or(k)),
                    // 索引导不含依赖方名字，详情跳转后再解析。
                    name: format!("{k} {range}"),
                    kind: "required".into(),
                })
                .collect();
            let game_versions = variant_game_versions(release, entry, environment, catalog);
            files.push(ContentFile {
                id: format!("lip-f:{key}:{}:{vers}", variant),
                version: vers.into(),
                filename: format!("{key}@{vers}"),
                // lip 无直链，交由安装流程处理。
                download_url: String::new(),
                size: 0,
                download_count: None,
                sha256: None,
                game_versions,
                dependencies,
                release_type: if release.get("prerelease").and_then(Value::as_bool).unwrap_or_else(|| vers.contains('-')) { "beta" } else { "release" }.into(),
                // 空字符串是显式默认变体，区别于不传变体。
                variant: Some(variant.clone()),
                published_at_hint: text(release, "released").into(),
            });
        }
    }
    // Keep variants distinct: the file id and install reference carry their variant.
    files.sort_by(|a, b| semver::Version::parse(&b.version).ok().cmp(&semver::Version::parse(&a.version).ok()).then_with(|| a.variant.cmp(&b.variant)));
    files
}

fn release_entries(release: &Value) -> impl Iterator<Item = &Value> {
    release.get("variants").and_then(Value::as_object).into_iter()
        .flat_map(|variants| variants.values()).filter_map(Value::as_array).flatten()
}

fn github_manifest_url(release: &Value, repo: &str) -> Option<String> {
    use super::github_file_metadata::{github_url, repository};
    let release_page = github_url(text(release, "releaseUrl"))?;
    let page: Vec<_> = release_page.path_segments()?.collect();
    let [owner, name, "releases", "tag", tag] = page.as_slice() else { return None };
    if repository(owner, name)?.as_str() != repo || tag.is_empty() { return None; }
    let manifest = github_url(text(release, "manifestUrl"))?;
    let parts: Vec<_> = manifest.path_segments()?.collect();
    let [owner, name, "blob", reference, file] = parts.as_slice() else { return None };
    if repository(owner, name)?.as_str() != repo || reference != tag || !matches!(*file, "lip.toml" | "tooth.json") {
        return None;
    }
    Some(format!("https://raw.githubusercontent.com/{repo}/{tag}/{file}"))
}

fn single_variant_asset(
    manifest: &crate::services::lip_engine::manifest::PackageFile,
    variant: &str,
    environment: &Environment,
    directory_entry: &Value,
    legacy: bool,
) -> Option<String> {
    use crate::services::lip_engine::manifest::Asset;
    let deps = directory_entry.get("deps").and_then(Value::as_object);
    let mut entries = manifest.variants.iter().filter(|(name, _)| {
        name.as_str() == variant || (legacy && (name.strip_prefix("client_") == Some(variant)
            || (variant.is_empty() && name.as_str() == "client")))
    }).flat_map(|(_, entries)| entries).filter(|entry| {
        entry.side == environment.side && entry.platform == environment.platform
            && (!legacy || deps.map_or(entry.deps.is_empty(), |deps| deps.len() == entry.deps.len()
                && deps.iter().all(|(id, range)| range.as_str().is_some_and(|range|
                    entry.deps.get(id).is_some_and(|expected| expected == range)))))
    });
    let entry = entries.next()?;
    if entries.next().is_some() { return None; }
    let [Asset::Zip { urls, .. } | Asset::Mcmod { urls }] = entry.assets.as_slice() else { return None };
    // One archive may have mirrors. Only a unique GitHub source is attributable.
    let mut github = urls.iter().filter(|url| super::github_file_metadata::github_url(url).is_some());
    let source = github.next()?;
    github.all(|other| other == source).then(|| source.clone())
}

async fn enrich_github_files(
    kernel: &KernelContext, raw: &Value, key: &str, environment: &Environment, files: &mut [ContentFile],
) {
    use futures_util::{stream, StreamExt};
    use super::{github_file_metadata as github, ll_android};
    let Some((owner, name)) = key.strip_prefix("github.com/").and_then(|path| path.split_once('/')) else { return };
    let Some(repo) = github::repository(owner, name) else { return };
    let urls: HashMap<_, _> = raw["versions"].as_array().into_iter().flatten()
        .filter_map(|release| Some((text(release, "version"), (release, github_manifest_url(release, &repo)?)))).collect();
    if urls.is_empty() { return; }
    // The UI fetches stats separately; resolve each displayed release once.
    let mut versions = Vec::new();
    for file in files.iter() {
        if let Some((_, url)) = urls.get(file.version.as_str()) {
            if !versions.iter().any(|(version, _)| version == &file.version) {
                versions.push((file.version.clone(), url.clone()));
            }
        }
    }
    if versions.is_empty() { return; }
    let cache_root = kernel.paths().cache_dir().to_owned();
    let mut manifests = HashMap::new();
    let manifest_fetch = async {
        let mut requests = stream::iter(versions.into_iter().map(|(version, url)| {
            let cache_root = &cache_root;
            async move {
                let cache_key = format!("content/github/lip-display-manifest/v2/{}/{}/{url}", environment.side, environment.platform);
                let manifest = metadata_cache::load(cache_root, &cache_key, metadata_cache::GAME_REFRESH, || async {
                    let text = ll_android::fetch_manifest_text(kernel, &url).await?;
                    let manifest = ll_android::parse_manifest_text(&text, environment)?;
                    if !manifest.id.eq_ignore_ascii_case(key) || manifest.version != version {
                        return Err(KernelError::Module("lip_display_manifest_identity_mismatch".into()));
                    }
                    Ok(manifest)
                }).await.ok();
                (version, manifest)
            }
        })).buffer_unordered(4);
        while let Some((version, manifest)) = requests.next().await {
            if let Some(manifest) = manifest { manifests.insert(version, manifest); }
        }
    };
    manifest_fetch.await;
    let sources: Vec<_> = files.iter().map(|file| {
        let variant = file.variant.as_deref()?;
        let (release, url) = urls.get(file.version.as_str())?;
        let mut entries = release["variants"][variant].as_array()?.iter()
            .filter(|entry| matches_environment(entry, environment));
        let entry = entries.next()?;
        if entries.next().is_some() { return None; }
        single_variant_asset(manifests.get(&file.version)?, variant, environment, entry, url.ends_with("/tooth.json"))
    }).collect();
    github::enrich_from_urls(kernel, files, &sources).await;
}

fn game_branches(games: impl Iterator<Item = Vec<u64>>) -> Vec<String> {
    let mut branches: Vec<_> = games.map(|game| [game[0], game[1], game[2]]).collect();
    branches.sort_unstable_by(|a, b| b.cmp(a));
    branches.dedup();
    branches.into_iter().map(|[major, minor, patch]| format!("{major}.{minor}.{patch}")).collect()
}

fn variant_game_versions(
    release: &Value, entry: &Value, environment: &Environment, catalog: Option<&LoaderCatalog>,
) -> Vec<String> {
    let by_side = |field: &str| release.get(field).and_then(|value| value.get(&environment.side));
    let games: Vec<_> = strings(by_side("games")).filter_map(game_components).collect();
    let builds: Vec<_> = strings(by_side("builds")).filter_map(game_components)
        .filter(|game| game.len() == 4).collect();
    let minecraft = dependency(entry, MINECRAFT);
    let loader = dependency(entry, LEVILAMINA);

    let candidates = if let Some(loader) = loader {
        let Some((catalog, range)) = catalog.zip(loader.as_str()) else { return Vec::new() };
        let published = games.iter().chain(&builds);
        catalog.games_for_loader_range(range).iter().filter_map(|game| game_components(game))
            // A build in the release union can narrow the product version, but must never
            // be used on its own to attribute a version to this variant.
            .filter(|game| {
                if builds.iter().any(|build| build[..3] == game[..3]) {
                    builds.contains(game)
                } else {
                    published.clone().any(|value| value == game || (value.len() == 3 && value[..] == game[..3]))
                        || (games.is_empty() && builds.is_empty())
                }
            }).collect()
    } else if let Some(minecraft) = minecraft {
        // An exact, variant-level Minecraft dependency is evidence even if absent from the union.
        match minecraft.as_str().and_then(game_components) {
            Some(exact) => vec![exact],
            None => games.into_iter().chain(builds).collect(),
        }
    } else {
        // The release union is attributable only if no other target for this side contributes to it.
        if release_entries(release).any(|other| !std::ptr::eq(other, entry) && text(other, "side") == environment.side) {
            return Vec::new();
        }
        games.into_iter().chain(builds).collect()
    };

    if let Some(minecraft) = minecraft {
        let Some(range) = minecraft.as_str() else { return Vec::new() };
        if let Some(exact) = game_components(range).filter(|game| game.len() == 4) {
            return game_branches(candidates.into_iter().filter(|game| game == &exact));
        }
        let Ok(range) = VersionRange::parse(range) else { return Vec::new() };
        return game_branches(candidates.into_iter().filter(|game| {
            range.matches(&semver::Version::new(game[0], game[1], game[2]))
        }));
    }
    game_branches(candidates.into_iter())
}

// ---------------------------------------------------------------- 已安装桌面包查更

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstalledCatalogStatus {
    UpdateAvailable,
    UpToDate,
    IncompatibleGame,
    UnknownGameCompatibility,
    PrereleaseOnly,
    UnsupportedVariant,
    NotInCatalog,
    CatalogUnavailable,
    InvalidInstalledVersion,
    CachedOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledCatalogCandidate {
    pub version: String,
}

#[derive(Debug, Clone)]
pub struct InstalledCatalogCheck {
    pub status: InstalledCatalogStatus,
    /// An actionable candidate is only produced from a validated network response.
    pub candidate: Option<InstalledCatalogCandidate>,
    /// Strictly higher compatible versions (highest precedence first).
    pub candidates: Vec<InstalledCatalogCandidate>,
    pub icon_url: Option<String>,
}

/// Check a verified installed package identifier, not a local directory/display name.
/// Browsing the installed list reads cache only; an explicit check performs a network
/// refresh, and only its response can authorize a candidate. Cached art is independent.
#[allow(clippy::too_many_arguments)]
pub async fn inspect_installed(
    kernel: &KernelContext,
    identifier: &str,
    variant: &str,
    installed_version: &str,
    game_version: &str,
    environment: &Environment,
    fresh: bool,
    allow_prerelease: bool,
    installed_loader_version: Option<&str>,
) -> InstalledCatalogCheck {
    use InstalledCatalogStatus::*;
    let mut result = InstalledCatalogCheck {
        status: NotInCatalog, candidate: None, candidates: Vec::new(), icon_url: None,
    };
    let Some(url) = detail_url(identifier) else { return result };
    if crate::services::loader_catalog::is_levilamina_identifier(identifier) { return result; }
    let root = kernel.paths().cache_dir();
    let key = detail_cache_key(identifier);
    let cached = || metadata_cache::read_cached::<Value>(root, &key)
        .filter(|value| validate_detail(value, identifier).is_ok());
    let (fresh_detail, detail_for_art) = if fresh {
        match fetch_installed_detail(root, url, identifier).await {
            Ok(value) => {
                if let Err(error) = metadata_cache::cache_success(root, &key, &value) {
                    log::warn!("[content-download] LIP detail cache write failed: {error}");
                }
                (true, Some(value))
            }
            Err(CatalogFetch::Missing) => return result,
            Err(CatalogFetch::Unavailable(error)) => {
                log::warn!("[content-download] LIP catalog detail unavailable for {identifier}: {error}");
                result.status = CatalogUnavailable;
                (false, cached())
            }
        }
    } else {
        result.status = CachedOnly;
        (false, cached())
    };
    if let Some(detail) = detail_for_art.as_ref() {
        if package_row(detail).is_none() {
            result.status = NotInCatalog;
            return result;
        }
        if fresh_detail {
            (result.status, result.candidates) = select_installed_candidates(
                detail, variant, installed_version, game_version, environment, allow_prerelease,
                installed_loader_version,
            );
            result.candidate = result.candidates.first().cloned();
        }
    }
    // The index can supply an installed package logo before its detail is ever opened.
    // Both sources are v5 catalog data matched by exact identifier, never local manifests.
    let detail_logo = detail_for_art.as_ref().map(|detail| text(detail, "logo"));
    let cached_index_logo = || metadata_cache::read_cached::<Value>(root, INDEX_CACHE_KEY)
        .and_then(|raw| parse_index(&raw, &environment.platform).ok())
        .and_then(|mut data| data.packages.remove(&identifier.to_ascii_lowercase()))
        .and_then(|package| package.avatar_url);
    if let Some(url) = detail_logo {
        result.icon_url = logo::thumbnail(root, url, fresh_detail).await;
    }
    if result.icon_url.is_none() {
        if let Some(url) = cached_index_logo().filter(|url| Some(url.as_str()) != detail_logo) {
            // Index fallback is presentation only; never perform a second logo download.
            result.icon_url = logo::thumbnail(root, &url, false).await;
        }
    }
    result
}

/// Advisory only. Exact names of different repos are ambiguous and cannot suggest a source.
/// This is batched to fetch/parse the index at most once even when many local mods are shown.
pub async fn suggest_installed_sources(
    kernel: &KernelContext, names: &[String], fresh: bool,
) -> HashMap<String, String> {
    if names.is_empty() { return HashMap::new(); }
    let root = kernel.paths().cache_dir();
    let raw = if fresh {
        refresh_catalog_index(root).await.ok()
    } else {
        metadata_cache::read_cached::<Value>(root, INDEX_CACHE_KEY)
    };
    raw.as_ref().and_then(|raw| parse_valid_index(raw).ok())
        .map(|data| unique_source_names(&data, names)).unwrap_or_default()
}

fn unique_source_names(data: &IndexData, names: &[String]) -> HashMap<String, String> {
    let name_key = |name: &str| name.trim().to_ascii_lowercase();
    let mut by_name = HashMap::new();
    for package in data.packages.values() {
        let name = name_key(&package.name);
        if !name.is_empty() {
            by_name.entry(name).and_modify(|candidate| *candidate = None)
                .or_insert(Some(package.identifier.as_str()));
        }
    }
    names.iter().filter_map(|name| {
        let id = by_name.get(&name_key(name)).copied().flatten()?;
        Some((name.clone(), id.to_owned()))
    }).collect()
}

fn select_installed_candidates(
    detail: &Value, variant: &str, installed_version: &str, game_version: &str,
    environment: &Environment, allow_prerelease: bool, loader_version: Option<&str>,
) -> (InstalledCatalogStatus, Vec<InstalledCatalogCandidate>) {
    use InstalledCatalogStatus::*;
    use semver::Version;
    let Ok(installed) = Version::parse(installed_version) else { return (InvalidInstalledVersion, Vec::new()) };
    let loader = loader_version.and_then(|version| Version::parse(version).ok());
    let mut has_exact_variant = false;
    let mut has_prerelease = false;
    let mut has_incompatible = false;
    let mut has_unknown = false;
    let mut compatible = Vec::new();
    let releases = detail["versions"].as_array().into_iter().flatten();
    let mut counts = HashMap::new();
    for version in releases.clone().filter_map(|release| Version::parse(text(release, "version")).ok()) {
        *counts.entry(version).or_insert(0_u32) += 1;
    }
    for release in releases {
        let Ok(version) = Version::parse(text(release, "version")) else { continue };
        let Some(variants) = release.get("variants").and_then(Value::as_object) else { continue };
        let mut entries = variants.get(variant).and_then(Value::as_array).into_iter().flatten()
            .filter(|entry| matches_environment(entry, environment));
        let Some(entry) = entries.next() else { continue };
        has_exact_variant = true;
        if version.cmp_precedence(&installed).is_le() { continue; }
        if entries.next().is_some() || counts.get(&version).copied() != Some(1) {
            // Multiple entries for the exact target make it unclear which is resolved.
            has_unknown = true;
            continue;
        }
        match release_compatibility(release, entry, game_version, environment, loader.as_ref()) {
            Compatibility::Incompatible => has_incompatible = true,
            Compatibility::Unknown => has_unknown = true,
            Compatibility::Compatible => {
                let prerelease = !version.pre.is_empty() || release.get("prerelease").and_then(Value::as_bool) == Some(true);
                if prerelease && !allow_prerelease { has_prerelease = true; continue; }
                compatible.push(version);
            }
        }
    }
    if !compatible.is_empty() {
        compatible.sort_unstable_by(|a, b| b.cmp_precedence(a).then_with(|| b.cmp(a)));
        return (UpdateAvailable, compatible.into_iter()
            .map(|version| InstalledCatalogCandidate { version: version.to_string() }).collect());
    }
    let status = if !has_exact_variant { UnsupportedVariant }
        else if has_prerelease { PrereleaseOnly }
        else if has_unknown { UnknownGameCompatibility }
        else if has_incompatible { IncompatibleGame }
        else { UpToDate };
    (status, Vec::new())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compatibility { Compatible, Incompatible, Unknown }

fn matches_environment(entry: &Value, environment: &Environment) -> bool {
    text(entry, "side") == environment.side && text(entry, "platform") == environment.platform
}

fn dependency<'a>(entry: &'a Value, identifier: &str) -> Option<&'a Value> {
    entry.get("deps").and_then(Value::as_object)?.iter().find_map(|(id, range)| {
        id.split('#').next().is_some_and(|id| id.eq_ignore_ascii_case(identifier)).then_some(range)
    })
}

/// A Bedrock product version has three numeric components; Windows packages also
/// carry a fourth build component (zero padding has no semantic meaning).
fn game_components(value: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<_>> = value.split('.').map(|part| {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) { return None; }
        part.parse::<u64>().ok()
    }).collect();
    parts.filter(|value| matches!(value.len(), 3 | 4))
}

fn release_compatibility(
    release: &Value, entry: &Value, game: &str, environment: &Environment, loader: Option<&semver::Version>,
) -> Compatibility {
    use Compatibility::*;
    let Some(game) = game_components(game) else { return Unknown };
    let windows = environment.platform.starts_with("win-");
    let loader_dep = dependency(entry, LEVILAMINA);
    let loader_verified = match (loader_dep, loader) {
        (Some(range), Some(loader)) => {
            let Some(range) = range.as_str().and_then(|range| VersionRange::parse(range).ok()) else { return Unknown };
            if !range.matches(loader) { return Incompatible; }
            true
        }
        _ => false,
    };
    // Exact-entry Minecraft dependencies override release-wide unions, which can include
    // other platforms and differently configured variants. The range uses product semver.
    if let Some(range) = dependency(entry, MINECRAFT) {
        let Some(range) = range.as_str() else { return Unknown };
        if let Some(parts) = game_components(range).filter(|parts| parts.len() == 4) {
            return if game.len() != 4 { Unknown } else if game == parts { Compatible } else { Incompatible };
        }
        let Ok(range) = VersionRange::parse(range) else { return Unknown };
        if !windows && game.len() == 4 { return Unknown; }
        let game = semver::Version::new(game[0], game[1], game[2]);
        return if range.matches(&game) { Compatible } else { Incompatible };
    }
    let by_side = |field: &str| release.get(field).and_then(|values| values.get(&environment.side));
    let games: Vec<_> = strings(by_side("games")).filter_map(game_components).collect();
    let builds: Vec<_> = strings(by_side("builds")).filter_map(game_components)
        .filter(|parts| parts.len() == 4).collect();
    let has_game = games.iter().any(|parts| parts == &game
        || (windows && parts.len() == 3 && game.len() == 4 && game[..3] == parts[..]));
    let has_build = windows && builds.iter().any(|parts| parts == &game);
    let has_exact_game = game.len() == 4 && games.iter().any(|parts| parts == &game);
    if windows && game.len() == 3 && !builds.is_empty() { return Unknown; }
    if windows && !builds.is_empty() && !has_build && !has_exact_game { return Incompatible; }
    if !has_game && !has_build {
        return if games.is_empty() { Unknown } else { Incompatible };
    }
    // A games/builds list belongs to the release, not to an individual variant. A
    // different target may contribute compatibility; do not assume it also covers this
    // entry. Windows builds narrow cross-platform unions but not same-platform variants.
    let ambiguous = release.get("variants").and_then(Value::as_object).into_iter()
        .flat_map(|variants| variants.values()).filter_map(Value::as_array).flatten()
        .filter(|other| !std::ptr::eq(*other, entry) && text(other, "side") == environment.side)
        .any(|other| {
            if text(other, "platform") != environment.platform {
                !has_build && !has_exact_game
            } else {
                dependency(other, LEVILAMINA) != loader_dep || dependency(other, MINECRAFT).is_some()
            }
        });
    if ambiguous && !loader_verified { Unknown } else { Compatible }
}


/// 拉取 LL 模组 readme 原文（GitHub，按用户语言优先）。
///
/// README 仍经内核 GitHub 代理策略按语言抓取。
/// 非 GitHub 项目（或无对应仓库）返回 `None`，不伪造内容。
pub async fn readme(
    _kernel: &KernelContext,
    identifier: &str,
    locale: &str,
) -> Result<Option<String>, KernelError> {
    let key = identifier.split('#').next().unwrap_or(identifier);
    if crate::services::loader_catalog::is_levilamina_identifier(key) {
        return Err(KernelError::InvalidArgument(super::LEVILAMINA_MANAGED_ERROR.into()));
    }
    let Some(url) = infer_project_url(key) else {
        return Ok(None);
    };
    fetch_github_readme(&url, locale, _kernel.github_proxy()).await.map(Some).ok_or_else(||KernelError::Module("readme_unavailable".into()))
}

// ---------------------------------------------------------------- readme 抓取

/// 直连主机；镜像候选由内核的 GitHub 代理服务生成。
const README_DIRECT_HOST: &str = "https://raw.githubusercontent.com";
/// 默认分支尝试顺序。
const README_BRANCHES: &[&str] = &["main", "master"];
/// 单个主机（镜像 / 直连）各自的请求数上限。
///
/// 每个主机独立计量：镜像不可达时不会耗尽全局预算，仍能切到直连继续探测；
/// 同时避免候选组合异常时放大请求。
const README_MAX_REQUESTS_PER_HOST: usize = 48;

/// 语言别名表：`locale` 主语言 → 社区常见的等价标记（含中文习惯用法）。
///
/// 覆盖两类情况：一是同一语言的地区 / 文字变体（`zh-hans` / `zh-hant` / `cn`），
/// 二是本地化简称（`ja` 常用 `jp`、`ko` 常用 `kr`）。
fn language_aliases(lang: &str) -> &'static [&'static str] {
    match lang {
        "zh" => &["zh-cn", "zh-hans", "zh-sg", "cn", "chs", "chinese", "zh-hant", "zh-tw", "cht"],
        "ja" => &["jp", "japanese"],
        "ko" => &["kr", "korean"],
        "fr" => &["french"],
        "de" => &["german"],
        "es" => &["spanish"],
        "pt" => &["portuguese", "pt-br"],
        "ru" => &["russian"],
        "it" => &["italian"],
        "tr" => &["turkish"],
        "vi" => &["vietnamese"],
        "th" => &["thai"],
        "id" => &["indonesian"],
        "ar" => &["arabic"],
        _ => &[],
    }
}

/// readme 文件名形态模板（`{}` 为语言标签占位），按社区常见度从高到低。
const README_FORMS: &[&str] = &[
    "README_{}.md",
    "README.{}.md",
    "README-{}.md",
    "README_{}.markdown",
    "README.{}.markdown",
];

/// 按用户语言生成 readme 文件名候选（优先级从高到低）。
///
/// GitHub raw 路径**大小写敏感**，因此每个语言标签产出 canonical（`zh-CN`）、
/// 小写（`zh-cn`）与全大写（`ZH-CN`）三种写法（社区写法不一，如
/// `README_ZH.md`、`README_zh.md` 与 `README.zh-CN.md` 都常见）。
/// 标签集合包含：完整 locale → 主语言 → 语言别名（见 `language_aliases`），
/// 末位固定回退无语言标识的 `README.md` / `readme.md`。英语无需语言变体。
pub fn readme_filename_candidates(locale: &str) -> Vec<String> {
    let norm = locale.trim().replace('_', "-");
    let lower = norm.to_lowercase();
    let lang = lower.split('-').next().unwrap_or("").to_string();

    // 标签集合（有序，去重）：完整 locale 在前，主语言次之，别名兜底。
    let mut tags: Vec<String> = Vec::new();
    let push_tag = |raw: &str, tags: &mut Vec<String>| {
        let canonical = canonicalize_tag(raw);
        if canonical.is_empty() {
            return;
        }
        // canonical 形式（`zh-CN`）必须保留：仓库里的文档名常用这种大小写，
        // 而 raw 路径大小写敏感，漏掉即命中失败。
        for variant in [
            canonical.clone(),
            canonical.to_lowercase(),
            canonical.to_uppercase(),
        ] {
            if !tags.contains(&variant) {
                tags.push(variant);
            }
        }
    };

    if !lang.is_empty() && lang != "en" {
        push_tag(&norm, &mut tags);
        push_tag(&lang, &mut tags);
        for alias in language_aliases(&lang) {
            push_tag(alias, &mut tags);
        }
    }

    let mut out: Vec<String> = Vec::new();
    for form in README_FORMS {
        for tag in &tags {
            let name = form.replace("{}", tag);
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    for fallback in ["README.md", "readme.md"] {
        if !out.contains(&fallback.to_string()) {
            out.push(fallback.to_string());
        }
    }
    out
}

/// 归一语言标签大小写：`zh-cn` → `zh-CN`（主语言小写、地区大写）。
fn canonicalize_tag(tag: &str) -> String {
    let mut parts = tag.split('-');
    let Some(first) = parts.next() else {
        return String::new();
    };
    let mut out = first.to_lowercase();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        out.push('-');
        out.push_str(&part.to_uppercase());
    }
    out
}

/// 从项目 URL 解析 GitHub `owner/repo`；非 GitHub 站点返回 None。
pub fn parse_github_repo(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = trimmed
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut segs = rest.split('/').filter(|s| !s.is_empty());
    let host = segs.next()?;
    // 去 userinfo 与端口。
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
        return None;
    }
    let owner = segs.next()?.to_string();
    let repo = segs.next()?.trim_end_matches(".git").to_string();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner, repo))
}

/// 单次 readme 请求上限：探测的是小文本文件，长时间无响应即视为该线路不通。
const README_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
/// 一次 readme 探测的总时限。
///
/// 语言变体 × 分支 × 候选线路的组合可达上百次请求；没有总时限时，直连被阻断
/// （TLS 重置、静默丢包）的网络会让详情页 readme 等上几分钟（安卓真机实测 180 秒）。
const README_TOTAL_BUDGET: std::time::Duration = std::time::Duration::from_secs(25);

/// 抓取 GitHub readme 原文：候选链由代理服务给出（关闭代理时只有直连）。
///
/// 任一候选返回非空正文即命中；全部未命中（或无 GitHub 仓库）返回 None。
/// 整体受 [`README_TOTAL_BUDGET`] 约束，超时按未命中处理。
pub async fn fetch_github_readme(
    repo_url: &str,
    locale: &str,
    github_proxy: &crate::services::github_proxy::GithubProxyService,
) -> Option<String> {
    match tokio::time::timeout(README_TOTAL_BUDGET, probe_github_readme(repo_url, locale, github_proxy)).await {
        Ok(found) => found,
        Err(_) => {
            log::warn!("[content-download] readme 探测超过 {}s，放弃：{repo_url}", README_TOTAL_BUDGET.as_secs());
            None
        }
    }
}

/// 逐个文件名探测。某条线路对一个文件给出明确的 404 时，该文件就是不存在，
/// 不再拿同一文件去试其余线路；只有连接失败、超时或 5xx 这类线路故障才换下一条。
async fn probe_github_readme(
    repo_url: &str,
    locale: &str,
    github_proxy: &crate::services::github_proxy::GithubProxyService,
) -> Option<String> {
    let (owner, repo) = parse_github_repo(repo_url)?;
    let files = readme_filename_candidates(locale);
    'probe: for branch in README_BRANCHES {
        let mut requests = 0usize;
        for file in &files {
            if requests >= README_MAX_REQUESTS_PER_HOST {
                break 'probe;
            }
            requests += 1;
            let canonical = format!("{README_DIRECT_HOST}/{owner}/{repo}/{branch}/{file}");
            for url in github_proxy.candidates_for(&canonical) {
                match fetch_text(&url).await {
                    Fetched::Hit(text) => {
                        log::info!("[content-download] readme 命中 {url}");
                        return Some(text);
                    }
                    Fetched::Missing => break,
                    Fetched::Unreachable => continue,
                }
            }
        }
    }
    None
}

/// Fetch a Markdown file from the selected project repository.
pub(super) async fn fetch_github_document(
    repo_url: &str, reference: &str, path: &str,
    proxy: &crate::services::github_proxy::GithubProxyService,
) -> Result<String, KernelError> {
    let url = github_document_url(repo_url, reference, path)
        .ok_or_else(|| KernelError::InvalidArgument("invalid_repository_document".into()))?;
    tokio::time::timeout(README_TOTAL_BUDGET, async {
        for candidate in proxy.candidates_for(url.as_str()) {
            match fetch_text(&candidate).await {
                Fetched::Hit(text) => return Ok(text),
                Fetched::Missing => break,
                Fetched::Unreachable => continue,
            }
        }
        Err(KernelError::Module("readme_unavailable".into()))
    }).await.map_err(|_| KernelError::Module("readme_unavailable".into()))?
}

fn github_document_url(repo_url: &str, reference: &str, path: &str) -> Option<reqwest::Url> {
    let (owner, repo) = parse_github_repo(repo_url)?;
    super::github_file_metadata::repository(&owner, &repo)?;
    let safe_segment = |part: &str| !matches!(part, "" | "." | "..")
        && !part.contains(['\\', '/']) && !part.chars().any(char::is_control);
    let markdown = path.rsplit_once('.').is_some_and(|(_, ext)|
        ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"));
    if !safe_segment(reference) || reference.len() > 255 || path.len() > 2048
        || !markdown || !path.split('/').all(safe_segment) {
        return None;
    }
    let mut url = reqwest::Url::parse(README_DIRECT_HOST).ok()?;
    url.path_segments_mut().ok()?.extend([owner.as_str(), repo.as_str(), reference]).extend(path.split('/'));
    Some(url)
}

/// 单次文本请求的结论。
#[derive(Debug, PartialEq)]
enum Fetched {
    /// 拿到非空正文。
    Hit(String),
    /// 线路给出明确答案：文件不存在（404）或正文为空。
    Missing,
    /// 线路故障：连接失败、超时、读取中断、限流或服务端错误。
    Unreachable,
}

/// 取远程文本并区分「文件不存在」与「线路不可用」。
async fn fetch_text(url: &str) -> Fetched {
    const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;
    let Ok(mut resp) = super::http::client().get(url).timeout(README_REQUEST_TIMEOUT).send().await else {
        return Fetched::Unreachable;
    };
    let status = resp.status();
    if !status.is_success() { return classify_text_response(status, None); }
    let mut body = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= MAX_DOCUMENT_BYTES - body.len() => body.extend_from_slice(&chunk),
            Ok(None) => break,
            _ => return Fetched::Unreachable,
        }
    }
    classify_text_response(status, String::from_utf8(body).ok())
}

fn classify_text_response(status: reqwest::StatusCode, body: Option<String>) -> Fetched {
    if status == reqwest::StatusCode::NOT_FOUND {
        return Fetched::Missing;
    }
    if !status.is_success() {
        return Fetched::Unreachable;
    }
    match body {
        Some(text) if !text.trim().is_empty() => Fetched::Hit(text),
        Some(_) => Fetched::Missing,
        None => Fetched::Unreachable,
    }
}

/// 标签匹配：大小写不敏感，空过滤条件视为不限制。
fn tag_matches(tags: &[String], tag: Option<&str>) -> bool {
    match tag.map(str::trim).filter(|t| !t.is_empty()) {
        Some(want) => {
            let want = want.to_lowercase();
            tags.iter().any(|t| t.to_lowercase() == want)
        }
        None => true,
    }
}

fn package_to_item(p: &Package) -> ContentItem {
    ContentItem {
        id: format!("lip:{}", p.identifier),
        source: SOURCE_LIP.to_string(),
        content_type: TYPE_LL_MOD.to_string(),
        name: p.name.clone(),
        description: p.description.clone(),
        author: Some(p.author.clone()).filter(|a| !a.is_empty()),
        icon_url: p.avatar_url.clone(),
        categories: p.tags.clone(),
        min_game_version: None,
        max_game_version: None,
        latest_version: String::new(),
        download_count: p.hotness.max(0) as u64,
        latest_published_at: p.updated.clone(),
    }
}

pub(super) fn infer_project_url(identifier: &str) -> Option<String> {
    let id = identifier.trim();
    if id.is_empty() {
        return None;
    }
    if id.starts_with("http://") || id.starts_with("https://") {
        return Some(id.to_string());
    }
    let parts: Vec<&str> = id.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() == 2 && !parts[0].contains('.') && !parts[0].contains(':') {
        Some(format!("https://github.com/{}/{}", parts[0], parts[1]))
    } else {
        id.contains('.').then_some(format!("https://{id}"))
    }
}

// ---------------------------------------------------------------- 单测

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_document_urls_stay_in_the_selected_github_repo() {
        let repo = "https://github.com/wo55555/Playback";
        let url = github_document_url(repo, "HEAD", "docs/getting-started.zh-CN.md").unwrap();
        assert_eq!(url.as_str(), "https://raw.githubusercontent.com/wo55555/Playback/HEAD/docs/getting-started.zh-CN.md");
        let encoded = github_document_url(repo, "v1.0", "docs/Release #1.md").unwrap();
        assert_eq!(encoded.path(), "/wo55555/Playback/v1.0/docs/Release%20%231.md");
        for path in ["../README.md", "/README.md", "docs//README.md", "docs/guide.html", "docs\\guide.md"] {
            assert!(github_document_url(repo, "HEAD", path).is_none(), "{path}");
        }
        assert!(github_document_url(repo, "../main", "README.md").is_none());
        assert!(github_document_url("https://example.org/wo55555/Playback", "HEAD", "README.md").is_none());
    }

    #[test]
    fn legacy_playback_display_labels_resolve_only_the_matching_asset() {
        let env = Environment::new("client", "win-x64");
        let make_entry = |label: &str, range: &str, asset: &str| serde_json::json!({
            "label": label, "platform": "win-x64",
            "dependencies": {"github.com/LiteLDev/LeviLamina#client": range},
            "assets": [{"type": "zip", "urls": [asset]}]
        });
        let old_url = "https://github.com/wo55555/Playback/releases/download/v0.5.0/Playback-mc26.50-windows-x64.zip";
        let directory_entry = serde_json::json!({"deps": {"github.com/LiteLDev/LeviLamina#client": "26.51.*"}});
        let parse = |variants| {
            let raw = serde_json::json!({
                "format_version": 3, "tooth": "github.com/wo55555/Playback",
                "version": "0.5.0", "variants": variants
            });
            super::super::ll_android::parse_manifest_text(&raw.to_string(), &env).unwrap()
        };
        let manifest = parse(vec![make_entry("client_mc26_50", "26.51.*", old_url),
            make_entry("client_mc26_60", "26.60.*", "https://github.com/wo55555/Playback/releases/download/v0.5.0/other.zip")]);
        assert_eq!(single_variant_asset(&manifest, "mc26_50", &env, &directory_entry, true).as_deref(), Some(old_url));
        assert!(single_variant_asset(&manifest, "mc26_60", &env, &directory_entry, true).is_none());
        assert!(single_variant_asset(&manifest, "mc26_50", &env, &directory_entry, false).is_none());
        let single = parse(vec![make_entry("client", "26.51.*", old_url)]);
        assert_eq!(single_variant_asset(&single, "", &env, &directory_entry, true).as_deref(), Some(old_url));
        let ambiguous = parse(vec![make_entry("mc26_50", "26.51.*", old_url), make_entry("client_mc26_50", "26.51.*", old_url)]);
        assert!(single_variant_asset(&ambiguous, "mc26_50", &env, &directory_entry, true).is_none());
    }

    #[test]
    fn desktop_playback_variants_do_not_inherit_the_release_union() {
        let detail = serde_json::json!({"versions":[{
            "version":"0.5.1",
            "games":{"client":["1.26.60","1.26.51","1.26.40","1.26.20","1.26.10"]},
            "builds":{"client":["1.26.60.05","1.26.51.01","1.26.40.05","1.26.20.04","1.26.10.04"]},
            "variants":{
                "client_mc26_10":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina#client":"26.10.*"}}],
                "client_mc26_20":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina#client":"26.20.*"}}],
                "client_mc26_40":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina#client":">=26.40.5 <26.41.0"}}],
                "client_mc26_50":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina#client":"26.51.*"}}],
                "client_mc26_60":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina":">=26.60.12 <26.61.0"}}],
                "":[{"side":"client","platform":"android-arm64","deps":{"github.com/LiteLDev/minecraft":"1.26.60"}}]
            }
        }]});
        let catalog = LoaderCatalog::from_map_for_test(&[
            ("1.26.10.04", &["26.10.14"]), ("1.26.20.04", &["26.20.7"]),
            ("1.26.40.05", &["26.40.5"]), ("1.26.51.01", &["26.51.9"]),
            ("1.26.60.05", &["26.60.11", "26.60.12"]),
        ]);
        let env = Environment::new("client", "win-x64");
        let files = desktop_files(&detail, "github.com/wo55555/Playback", &env, Some(&catalog));
        assert_eq!(files.len(), 5);
        for (file, (variant, game)) in files.iter().zip([
            ("client_mc26_10", "1.26.10"), ("client_mc26_20", "1.26.20"),
            ("client_mc26_40", "1.26.40"), ("client_mc26_50", "1.26.51"),
            ("client_mc26_60", "1.26.60"),
        ]) {
            assert_eq!(file.variant.as_deref(), Some(variant));
            assert_eq!(file.game_versions, [game]);
        }
        assert!(desktop_files(&detail, "github.com/wo55555/Playback", &env, None)
            .iter().all(|file| file.game_versions.is_empty()));
    }

    #[test]
    fn desktop_grouping_requires_variant_evidence_and_respects_builds() {
        let env = Environment::new("client", "win-x64");
        let catalog = LoaderCatalog::from_map_for_test(&[
            ("1.26.60.05", &["26.60.11"]), ("1.26.60.06", &["26.60.12"]),
        ]);
        let mut release = serde_json::json!({
            "games": {"client":["1.26.60"]}, "builds":{"client":["1.26.60.05"]},
            "variants":{
                "loader":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina":">=26.60.12"}}],
                "exact":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/minecraft":"1.26.51.01"}}],
                "":[{"side":"client","platform":"win-x64"}]
            }
        });
        let groups = |release: &Value, variant: &str| {
            variant_game_versions(release, &release["variants"][variant][0], &env, Some(&catalog))
        };
        assert!(groups(&release, "loader").is_empty());
        assert_eq!(groups(&release, "exact"), ["1.26.51"]);
        assert!(groups(&release, "").is_empty());
        release["builds"]["client"][0] = serde_json::json!("1.26.60.06");
        assert_eq!(groups(&release, "loader"), ["1.26.60"]);
        release["variants"] = serde_json::json!({"":[{"side":"client","platform":"win-x64"}]});
        assert_eq!(groups(&release, ""), ["1.26.60"]);
    }

   #[test]
    fn installed_candidates_check_exact_variant_environment_channel_and_version() {
        let entry = serde_json::json!({"side":"client","platform":"win-x64"});
        let release = |version: &str, variant: &str, game: &str| serde_json::json!({
            "version":version,"variants":{(variant):[entry]}, "games":{"client":[game]}
        });
        let detail = serde_json::json!({"versions":[
            release("2.0.0", "", "1.26.51"), release("10.0.0", "", "1.26.51"),
            release("1.0.0+build", "", "1.26.51"), release("20.0.0-alpha.1", "", "1.26.51"),
            release("30.0.0", "client", "1.26.51"), release("40.0.0", "", "1.26.5")
        ]});
        let env = Environment::new("client", "win-x64");
        let check = |allow| select_installed_candidates(&detail, "", "1.0.0", "1.26.51.01", &env, allow, None);
        let (status, stable) = check(false);
        assert_eq!(status, InstalledCatalogStatus::UpdateAvailable);
        assert_eq!(stable.iter().map(|v| v.version.as_str()).collect::<Vec<_>>(), ["10.0.0", "2.0.0"]);
        assert_eq!(check(true).1[0].version, "20.0.0-alpha.1");
        let other_env = Environment::new("client", "win-arm64");
        assert_eq!(select_installed_candidates(&detail, "", "1.0.0", "1.26.51.01", &other_env, false, None).0,
            InstalledCatalogStatus::UnsupportedVariant);
    }

    #[test]
    fn explicit_windows_build_and_variant_loader_narrow_release_wide_games() {
        let detail = serde_json::json!({"versions":[{
            "version":"3.0.0",
            "variants": {
                "a":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina#client":"26.51.*"}}],
                "b":[{"side":"client","platform":"win-x64","deps":{"github.com/LiteLDev/LeviLamina":"26.60.*"}}],
                "": [{"side":"client","platform":"android-arm64","deps":{"github.com/LiteLDev/minecraft":"1.26.50"}}]
            },
            "games":{"client":["1.26.50","1.26.51","1.26.60"]},
            "builds":{"client":["1.26.51.01","1.26.60.05"]}
        }]});
        let env = Environment::new("client", "win-x64");
        let check = |game, loader| select_installed_candidates(&detail, "a", "2.0.0", game, &env, false, loader).0;
        use InstalledCatalogStatus::*;
        assert_eq!(check("1.26.51.1", Some("26.51.9")), UpdateAvailable);
        assert_eq!(check("1.26.51.02", Some("26.51.9")), IncompatibleGame);
        assert_eq!(check("1.26.50.01", None), IncompatibleGame);
        assert_eq!(check("1.26.60.05", Some("26.60.9")), IncompatibleGame);
        assert_eq!(check("1.26.51.01", None), UnknownGameCompatibility);
    }

    #[test]
    fn game_compatibility_reasons_keep_preview_and_unknown_separate() {
        use InstalledCatalogStatus::*;
        let env = Environment::new("client", "win-x64");
        let check = |version, games, installed| {
            let detail = serde_json::json!({"versions":[{
                "version":version, "variants":{"": [{"side":"client","platform":"win-x64"}]},
                "games":{"client":games}
            }]});
            select_installed_candidates(&detail, "", installed, "1.26.51.01", &env, false, None)
        };
        assert_eq!(check("2.0.0-rc.1", serde_json::json!(["1.26.51"]), "1.0.0"), (PrereleaseOnly, vec![]));
        assert_eq!(check("2.0.0", serde_json::json!([]), "1.0.0"), (UnknownGameCompatibility, vec![]));
        assert_eq!(check("2.0.0", serde_json::json!(["1.26.5"]), "1.0.0"), (IncompatibleGame, vec![]));
        assert_eq!(check("1.0.0", serde_json::json!(["1.26.51"]), "1.0.0"), (UpToDate, vec![]));
        assert_eq!(check("1.0.0", serde_json::json!(["1.26.51"]), "broken"), (InvalidInstalledVersion, vec![]));
    }

    #[test]
    fn suggestions_require_exact_and_unique_desktop_name() {
        let raw = serde_json::json!({"mods":[
            {"id":"github.com/example/A","name":"Shared","side":["client"],"platform":["win-x64"]},
            {"id":"github.com/example/B","name":"shared","side":["client"],"platform":["win-x64"]},
            {"id":"github.com/example/C","name":"Other","side":["client"],"platform":["win-x64"]},
            {"id":"github.com/example/D","name":"Other","side":["client"],"platform":["android-arm64"]}
        ]});
        let parsed = parse_index(&raw, "win-x64").unwrap();
        let found = unique_source_names(&parsed, &["Shared".into(), " other ".into(), "Othe".into()]);
        assert_eq!(found, HashMap::from([(" other ".into(), "github.com/example/C".into())]));
        assert_eq!(
            catalog_index_row(&raw, "github.com/EXAMPLE/c").map(|row| text(row, "id")),
            Some("github.com/example/C"),
        );
    }


    #[test]
    fn readme_response_separates_missing_from_unreachable() {
        use reqwest::StatusCode;
        assert_eq!(classify_text_response(StatusCode::OK, Some("# Mod".into())), Fetched::Hit("# Mod".into()));
        assert_eq!(classify_text_response(StatusCode::OK, Some("  \n".into())), Fetched::Missing);
        assert_eq!(classify_text_response(StatusCode::NOT_FOUND, Some("404".into())), Fetched::Missing);
        assert_eq!(classify_text_response(StatusCode::FORBIDDEN, None), Fetched::Unreachable);
        assert_eq!(classify_text_response(StatusCode::BAD_GATEWAY, Some("err".into())), Fetched::Unreachable);
        assert_eq!(classify_text_response(StatusCode::OK, None), Fetched::Unreachable);
    }

    #[test]
    fn v5_index_filters_platform_and_rejects_legacy_shape() {
        let raw = serde_json::json!({"mods":[
            {"id":"github.com/LiteLDev/Arke","side":["client"],"platform":["win-x64"]},
            {"id":"github.com/LiteLDev/LeviLamina","side":["client"],"platform":["win-x64"]},
            {"id":"github.com/example/server","side":["server"],"platform":["win-x64"]}
        ]});
        let parsed = parse_index(&raw, "win-x64").unwrap();
        assert_eq!(parsed.packages.len(), 1);
        assert!(parsed.packages.contains_key("github.com/liteldev/arke"));
        assert!(parse_index(&serde_json::json!({"packages":{}}), "win-x64").is_err());
        assert!(detail_url("github.com/../Arke").is_none());
    }

    #[test]
    fn package_to_item_maps_fields() {
        let pkg = package_row(&serde_json::json!({"id":"github.com/LiteLDev/TSTAMP", "name":"TSTAMP", "downloads":42, "tags":["utility"]})).unwrap();
        let item = package_to_item(&pkg);
        assert_eq!(item.id, "lip:github.com/LiteLDev/TSTAMP");
        assert_eq!(item.source, SOURCE_LIP);
        assert_eq!(item.content_type, TYPE_LL_MOD);
        assert_eq!(item.download_count, 42);
        assert!(item.categories.contains(&"utility".to_string()));
    }


    #[test]
    fn infer_project_url_github() {
        assert_eq!(
            infer_project_url("liteldev/tstamp"),
            Some("https://github.com/liteldev/tstamp".to_string())
        );
    }

    #[test]
    fn readme_candidates_cover_uppercase_language_tag() {
        let files = readme_filename_candidates("zh-CN");
        // 实测仓库 wo55555/Playback 的中文文档名为全大写 `README_ZH.md`，
        // raw 路径大小写敏感，必须命中且排在较前位置。
        assert!(files.contains(&"README_ZH.md".to_string()));
        assert!(files.contains(&"README_zh.md".to_string()));
        assert!(files.contains(&"README.zh-CN.md".to_string()));
        assert!(files.contains(&"README_ZH-CN.md".to_string()));
        assert!(files.contains(&"README_CN.md".to_string()));
        let pos_upper = files.iter().position(|f| f == "README_ZH.md").unwrap();
        assert!(pos_upper < 8, "全大写中文 readme 候选应靠前，实际下标 {pos_upper}");
        // 无语言标识的兜底固定末位。
        assert_eq!(files.last().unwrap(), "readme.md");
        assert!(files.iter().any(|f| f == "README.md"));
    }

    #[test]
    fn readme_candidates_english_only_fallback() {
        let files = readme_filename_candidates("en-US");
        assert!(!files.iter().any(|f| f.contains("EN")));
        assert!(files.contains(&"README.md".to_string()));
    }

    #[test]
    fn readme_candidates_no_duplicates() {
        let files = readme_filename_candidates("zh-CN");
        let mut sorted = files.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), files.len());
    }
}
