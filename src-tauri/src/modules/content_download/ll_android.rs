//! 内容下载模块 · 安卓 LL 模组提供器（LeviMC 官方 v5 目录）。
//!
//! # 为什么安卓不能走 lip
//!
//! lip（lipd）依赖 .NET 10 运行时与 BDS 环境，且 lipr 索引里的资产全部是
//! win-x64 的 zip（placements.dest = 「plugins/<Mod>」）。逐包抽样解 tooth.json
//! 确认无 android / arm64 资产，因此安卓既跑不了 lipd、也下不到能用的包。
//!
//! # 安卓的真实来源
//!
//! 旧目录 https://qycottage.github.io/LeviModHub/catalog.json 已 404、仓库亦不存在；
//! 上游 LeviLaunchroid 已移除外部目录（changelog: "Removed the External Mods download
//! catalog. Native mods will now be published on LeviMC"）。现在安卓与桌面同源：
//! https://levimc.org/api/v5/mods/index.json 。
//!
//! v5 是 lip 包目录，本身不含下载直链：
//! - 索引 mods[] 提供 id / name / description / owner / logo / tags /
//!   side / platform / gameVersions / downloads / updated 等；
//! - 详情 mods/<id>/index.json 提供逐版本 variants（side + platform）、
//!   games.client、manifestUrl、releaseUrl、prerelease 等；
//! - 真正的资产地址在版本的 lip.toml（format 4）或 tooth.json（format 3）里，
//!   manifestUrl 指向该文件。安卓只取该清单中 side=client +
//!   platform=android-arm64 条目的 mcmod 资产（无 place 展开的 zip 次之），
//!   由此得到 GitHub Release 直链。
//!
//! 安卓可用性过滤（对齐 LeviLaunchroid Catalog.Client.clientPackages 与
//! Catalog.Index.variantsOf）：
//! 1. 索引：side 含 client 且 platform 含 android-arm64；
//! 2. 详情：只保留「某变体存在 side=client + platform=android-arm64 条目」的版本。
//!    只有 win-x64 条目的版本在安卓端不得出现；
//! 3. format 3（tooth.json）版本的 client / client_<x> 变体先按
//!    LegacyVariants.fold 折叠（v5 通常已折叠，再折叠无副作用），再参与第 2 步。
//!
//! # 落点
//!
//! 对齐 CopperGameLayout.kt 与 LeviLaunchroid LauncherStorage：
//! <versions>/<name>/mods/<modDir>/，一 mod 一目录。mods 与游戏内容根
//! <versions>/<name>/game/files/games/com.mojang/ 是平行兄弟目录——
//! com.mojang 是游戏 addon 机制的地盘，模组 .so 不会被它扫描。
//!
//! v5 的 id 是模块路径（github.com/owner/repo），不能直接当目录名；
//! mod_dir_name 把它稳定映射为合法目录名（owner-repo，超长时追加哈希后缀）。
//!
//! # 缓存与失败回退
//!
//! 索引、每个模组详情、每个版本的资产解析都走 metadata_cache：成功才写入；
//! 刷新失败时沿用 72 小时内的上次成功值；从未成功过才向调用方报错。
//! 不伪造空目录，也不把「解析失败」缓存成「没有安卓版本」。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::KernelError;
use crate::services::lip_engine::{manifest, Environment};
use crate::state::KernelContext;

use super::model::{
    normalize_sort, ContentDependency, ContentDetail, ContentFile, ContentItem, ContentListPage,
    ContentListQuery, PAGE_SIZE, SORT_DOWNLOADS_ASC, SORT_NAME_ASC, SORT_UPDATED_DESC,
    SOURCE_LL_ANDROID, TYPE_LL_MOD,
};

/// LeviMC 官方 mod 目录索引（与桌面 lip.rs 同一份 v5 文档）。
const INDEX_URL: &str = "https://levimc.org/api/v5/mods/index.json";
/// 包详情地址前缀（追加 <id>/index.json）。
const DETAIL_BASE: &str = "https://levimc.org/api/v5/mods/";
/// 安卓 64 位 RID（lip 的 .NET RID 命名，lip::Environment::default_platform 同值）。
const ANDROID_PLATFORM: &str = "android-arm64";
const CLIENT_SIDE: &str = "client";
const MINECRAFT_DEP: &str = "github.com/LiteLDev/minecraft";
/// 目录 / 详情 / 资产解析的缓存刷新间隔（秒）。失败时由 metadata_cache 回退旧值。
const CATALOG_TTL_SECS: u64 = 1800;
/// 单个候选地址的请求上限。
const CATALOG_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// 包清单文本上限：lip.toml / tooth.json 都只有几 KB。
const MANIFEST_MAX_BYTES: usize = 512 * 1024;

/// 未设置默认版本 / 默认版本目录不存在。
pub const ERR_LLA_TARGET_NOT_FOUND: &str = "ERR_LLA_TARGET_NOT_FOUND";
/// 选中版本不是安卓实例（缺 version.json 的 android 元数据）。
pub const ERR_LLA_TARGET_NOT_ANDROID: &str = "ERR_LLA_TARGET_NOT_ANDROID";
/// 该发布没有可直连下载的资产。
pub const ERR_LLA_NO_DIRECT_ASSET: &str = "ERR_LLA_NO_DIRECT_ASSET";
/// 资产与目标 MC 版本不兼容。
pub const ERR_LLA_INCOMPATIBLE: &str = "ERR_LLA_INCOMPATIBLE";
/// 归档结构非法（缺 manifest / 无唯一 .so / 路径逃逸）。
pub const ERR_LLA_BAD_ARCHIVE: &str = "ERR_LLA_BAD_ARCHIVE";
/// 落盘失败（IO）。
pub const ERR_LLA_INSTALL_FAILED: &str = "ERR_LLA_INSTALL_FAILED";

/// mod 目录名（与 LeviLaunchroid ModCatalogRepository.ID_PATTERN 一致）。
const MOD_ID_MAX_LEN: usize = 64;

// ---------------------------------------------------------------- 目录模型

/// 目录顶层（只保留安卓可用项）。
#[derive(Debug, Clone, Default)]
struct Catalog {
    mods: Vec<CatalogMod>,
}

/// 索引里的一个模组，已通过「client + android-arm64」过滤。
#[derive(Debug, Clone)]
struct CatalogMod {
    id: String,
    name: String,
    author: String,
    description: String,
    icon_url: Option<String>,
    homepage_url: Option<String>,
    tags: Vec<String>,
    download_count: u64,
    /// 最近更新时间（ISO8601），用于「最近更新」排序。
    updated: String,
    /// 索引聚合的 MCBE 版本（可能为空：表示未声明，不表示不兼容）。
    game_versions: Vec<String>,
}

/// 详情文档（v5 mods/<id>/index.json）的安卓视角。
#[derive(Debug, Clone, Default)]
struct CatalogDetail {
    id: String,
    name: String,
    description: String,
    author: String,
    icon_url: Option<String>,
    project_url: Option<String>,
    repo_url: Option<String>,
    tags: Vec<String>,
    download_count: u64,
    updated: String,
    /// 索引聚合的 MCBE 版本。
    game_versions: Vec<String>,
    /// 只包含「client + android-arm64」可安装的版本，按版本号倒序。
    versions: Vec<DetailVersion>,
}

/// 一个可安装到安卓的版本。
#[derive(Debug, Clone)]
struct DetailVersion {
    version: String,
    released: String,
    prerelease: bool,
    /// https://github.com/<owner>/<repo>/blob/<ref>/lip.toml（或 tooth.json）。
    manifest_url: Option<String>,
    release_url: Option<String>,
    /// 4 = lip.toml，缺省 / 更早 = tooth.json。
    format: Option<u64>,
    /// 目录中选定安卓变体明确声明的 Minecraft 依赖。
    minecraft_range: Option<String>,
    /// 选中的变体名（折叠后，供清单内查找）。
    variant: String,
    dependencies: Vec<ContentDependency>,
}

/// 详情版本在折叠前的变体条目（只用于平台判定与依赖收集）。
#[derive(Debug, Clone, Default)]
struct RawEntry {
    is_client: bool,
    platform: String,
    deps: BTreeMap<String, String>,
}

/// 折叠后真正可用的「client + android-arm64」条目。
#[derive(Debug, Clone, Default)]
struct ClientEntry {
    deps: BTreeMap<String, String>,
}

/// 解析后的单个版本（资产尚未解析）。
#[derive(Debug, Clone)]
struct VersionDoc {
    version: String,
    released: String,
    prerelease: bool,
    manifest_url: Option<String>,
    release_url: Option<String>,
    format: Option<u64>,
    /// 变体名 → 该变体中 client + android-arm64 的条目。
    variants: BTreeMap<String, Vec<ClientEntry>>,
}

/// 一个版本的直连资产（可缓存；None 表示清单里没有安卓可安装资产）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResolvedAsset {
    filename: String,
    url: String,
    variant: String,
    minecraft_range: Option<String>,
    /// mcmod / zip，仅用于日志与诊断。
    kind: String,
}

// ---------------------------------------------------------------- 缓存

/// 索引落盘缓存键（与平台、语言无关；v1 是缓存载荷语义版本）。
const INDEX_CACHE_KEY: &str = "content/levimc/android-v5-index-v1";

/// 模组详情缓存键：一个模组一份，互不覆盖。
fn detail_cache_key(id: &str) -> String {
    format!("content/levimc/android-v5-detail-v1/{}", id.to_ascii_lowercase())
}

/// 版本资产缓存键：变体也进 key，避免解析口径变化后读到旧结果。
fn asset_cache_key(id: &str, version: &str, variant: &str) -> String {
    format!(
        "content/levimc/android-v5-asset-v2/{}/{}/{}",
        id.to_ascii_lowercase(),
        version,
        variant
    )
}

/// 拉取索引。
///
/// 成功结果写入内核元数据缓存（metadata.sqlite）：TTL 内直接复用；刷新失败时沿用
/// 缓存里最近一次成功的目录（硬上限 72 小时，由 metadata_cache 统一约束）。
/// 从未成功过且网络失败时如实返回错误，不伪造空目录。
async fn catalog(kernel: &KernelContext) -> Result<Catalog, KernelError> {
    let json: Value = crate::services::metadata_cache::load(
        kernel.paths().cache_dir(),
        INDEX_CACHE_KEY,
        CATALOG_TTL_SECS,
        || fetch_index_json(kernel),
    )
    .await?;
    Ok(parse_index(&json))
}

async fn fetch_index_json(kernel: &KernelContext) -> Result<Value, KernelError> {
    fetch_json_through_proxy(kernel, INDEX_URL, index_json_valid).await
}

/// 按内核 GitHub 代理服务给出的候选链依次拉取，首个通过结构校验的响应获胜。
///
/// levimc.org 不是 GitHub 地址，代理服务对它只返回原始地址；raw.githubusercontent.com
/// 与 Release 资产才会展开成镜像候选。
async fn fetch_json_through_proxy<F>(
    kernel: &KernelContext,
    url: &str,
    valid: F,
) -> Result<Value, KernelError>
where
    F: Fn(&Value) -> bool,
{
    let mut last: Option<KernelError> = None;
    for candidate in kernel.github_proxy().candidates_for(url) {
        match fetch_checked_json(&candidate, &valid).await {
            Ok(json) => return Ok(json),
            Err(error) => {
                log::warn!("[content-download] LeviMC 目录拉取失败 {candidate}: {error}");
                last = Some(error);
            }
        }
    }
    Err(last.unwrap_or_else(|| KernelError::Module("levimc_catalog_unavailable".into())))
}

/// 拉取并做结构校验；校验不过的响应不会进入缓存。
async fn fetch_checked_json<F>(url: &str, valid: &F) -> Result<Value, KernelError>
where
    F: Fn(&Value) -> bool,
{
    let json: Value = super::http::client()
        .get(url)
        .timeout(CATALOG_REQUEST_TIMEOUT)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if !valid(&json) {
        return Err(KernelError::Module("levimc_catalog_invalid".into()));
    }
    Ok(json)
}

/// 索引顶层必须是 mods 非空数组，且至少有一行带合法模块路径 id。
///
/// 只校验「文档像目录」，不要求「一定有安卓项」：合法目录可能当前没有安卓模组，
/// 那是真实结果；而 HTML 错误页 / 空文档不能写进缓存冒充目录。
fn index_json_valid(json: &Value) -> bool {
    json.get("mods").and_then(Value::as_array).is_some_and(|rows| {
        !rows.is_empty()
            && rows.iter().any(|row| {
                row.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| catalog_parts(id).is_some())
            })
    })
}

/// 详情顶层 id 必须与请求一致，且带 versions 数组。
fn detail_json_valid(json: &Value, expected: &str) -> bool {
    json.get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| id.trim().eq_ignore_ascii_case(expected))
        && json.get("versions").and_then(Value::as_array).is_some()
}

// ---------------------------------------------------------------- 索引解析（可单测）

/// 解析索引并只保留安卓可用项。逐字段容错，非法条目丢弃。
fn parse_index(json: &Value) -> Catalog {
    let mut out = Catalog::default();
    let Some(rows) = json.get("mods").and_then(Value::as_array) else {
        return out;
    };
    for row in rows {
        let Some(parsed) = parse_mod(row) else { continue };
        // 索引可能重复列同一 id：保留第一条（对齐 Catalog.Index.build 的去重语义）。
        if out.mods.iter().any(|m| m.id.eq_ignore_ascii_case(&parsed.id)) {
            continue;
        }
        out.mods.push(parsed);
    }
    out
}

fn parse_mod(raw: &Value) -> Option<CatalogMod> {
    let id = str_field(raw, "id")?;
    let (host, owner, repo) = catalog_parts(&id)?;
    let name = str_field(raw, "name").unwrap_or_else(|| repo.to_string());
    // 加载器本体不属于内容市场。
    if crate::services::loader_catalog::is_levilamina_identifier(&id) || crate::services::loader_catalog::is_levilamina_name(&name) {
        return None;
    }
    // 与 LeviLaunchroid clientPackages 一致：side 含 client 且 platform 含 android-arm64。
    if !array_has_ci(raw.get("side"), CLIENT_SIDE)
        || !array_has_ci(raw.get("platform"), ANDROID_PLATFORM)
    {
        return None;
    }
    let author = str_field(raw, "owner").unwrap_or_else(|| owner.to_string());
    let homepage_url = project_homepage(host, owner, repo);
    Some(CatalogMod {
        author,
        homepage_url: Some(homepage_url),
        icon_url: https_field(raw, "logo"),
        tags: string_array(raw.get("tags")),
        download_count: u64_field(raw, "downloads"),
        updated: str_field(raw, "updated").unwrap_or_default(),
        game_versions: string_array(raw.get("gameVersions")),
        description: str_field(raw, "description").unwrap_or_default(),
        id,
        name,
    })
}

// ---------------------------------------------------------------- 详情解析（可单测）

/// 解析 v5 详情。只有存在 client + android-arm64 条目的版本会被保留。
fn parse_detail(json: &Value, expected: &str) -> Result<CatalogDetail, KernelError> {
    if !detail_json_valid(json, expected) {
        return Err(KernelError::Module("levimc_catalog_invalid".into()));
    }
    let id = str_field(json, "id").unwrap_or_else(|| expected.to_string());
    let (host, owner, repo) = catalog_parts(&id)
        .ok_or_else(|| KernelError::Module("levimc_catalog_invalid".into()))?;
    let name = str_field(json, "name").unwrap_or_else(|| repo.to_string());
    if crate::services::loader_catalog::is_levilamina_name(&name) {
        return Err(KernelError::InvalidArgument(
            super::LEVILAMINA_MANAGED_ERROR.into(),
        ));
    }
    let docs: Vec<VersionDoc> = json
        .get("versions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(parse_version_doc)
        .collect();
    if docs.is_empty() {
        return Err(KernelError::InvalidArgument(format!(
            "模组 {id} 没有安卓可用版本"
        )));
    }
    // 站点口径：最新版本里可用的「首选变体」优先，其余版本沿用同名变体，缺失时按
    // client → 默认变体 → 名称排序取本版本最优（对齐 Catalog.Index.compareVariantNames）。
    let preferred = preferred_variant(&docs);
    let versions = docs
        .into_iter()
        .map(|doc| {
            let variant = choose_variant(preferred.as_deref(), &doc.variants);
            let entries = doc.variants.get(&variant);
            let dependencies = merged_dependencies(entries);
            // Only use catalog fallback when the selected Android variant is unambiguous.
            let minecraft_range = entries.filter(|entries| entries.len() == 1)
                .and_then(|entries| minecraft_dependency(&entries[0].deps));
            DetailVersion {
                version: doc.version,
                released: doc.released,
                prerelease: doc.prerelease,
                manifest_url: doc.manifest_url,
                release_url: doc.release_url,
                format: doc.format,
                minecraft_range,
                variant,
                dependencies,
            }
        })
        .collect();
    let author = str_field(json, "owner").unwrap_or_else(|| owner.to_string());
    let repo_url = https_field(json, "repository").or_else(|| {
        host.eq_ignore_ascii_case("github.com")
            .then(|| format!("https://github.com/{owner}/{repo}"))
    });
    Ok(CatalogDetail {
        id,
        name,
        description: str_field(json, "description").unwrap_or_default(),
        author,
        icon_url: https_field(json, "logo"),
        project_url: https_field(json, "url"),
        repo_url,
        tags: string_array(json.get("tags")),
        download_count: u64_field(json, "downloads"),
        updated: str_field(json, "updated").unwrap_or_default(),
        game_versions: string_array(json.get("gameVersions")),
        versions,
    })
}

fn parse_version_doc(raw: &Value) -> Option<VersionDoc> {
    let version = str_field(raw, "version")?;
    let format = raw.get("format").and_then(Value::as_u64);
    let variants = fold_client_entries(format, raw.get("variants")?);
    // 没有任何 client + android-arm64 条目的版本（例如只有 win-x64 构包）不进入安卓目录。
    if variants.is_empty() {
        return None;
    }
    Some(VersionDoc {
        version,
        released: str_field(raw, "released").unwrap_or_default(),
        prerelease: raw.get("prerelease").and_then(Value::as_bool).unwrap_or(false),
        manifest_url: https_field(raw, "manifestUrl"),
        release_url: https_field(raw, "releaseUrl"),
        format,
        variants,
    })
}

/// 折叠版本变体，并只保留 client + android-arm64 的条目。
///
/// 移植 LegacyVariants.fold：format 3 及更早的 tooth.json 把客户端构包放在
/// client / client_<x> 变体里，需要并回 "" / <x>；format 4（lip.toml）
/// 以及 v5 已折叠过的文档原样使用（再折叠无副作用）。
fn fold_client_entries(
    format: Option<u64>,
    variants: &Value,
) -> BTreeMap<String, Vec<ClientEntry>> {
    let Some(map) = variants.as_object() else {
        return BTreeMap::new();
    };
    let mut raw: BTreeMap<String, Vec<RawEntry>> = BTreeMap::new();
    for (name, entries) in map {
        let Some(items) = entries.as_array() else { continue };
        let parsed: Vec<RawEntry> = items.iter().filter_map(parse_raw_entry).collect();
        if !parsed.is_empty() {
            raw.insert(name.clone(), parsed);
        }
    }

    let mut folded = raw.clone();
    if format.map(|value| value < 4).unwrap_or(true) {
        let names: Vec<String> = raw.keys().cloned().collect();
        for name in names {
            let Some(base) = legacy_variant_base(&name) else { continue };
            let client: Vec<RawEntry> = raw
                .get(&name)
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|entry| entry.is_client)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if client.is_empty() {
                continue;
            }
            // 平台级替换：base 变体同平台的客户端构包让位给旧 client 变体。
            let platforms: Vec<String> = client.iter().map(|entry| entry.platform.clone()).collect();
            let mut merged: Vec<RawEntry> = folded
                .get(&base)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|entry| !(entry.is_client && platforms.contains(&entry.platform)))
                .collect();
            merged.extend(client);
            folded.insert(base, merged);
            folded.remove(&name);
        }
    }

    folded
        .into_iter()
        .filter_map(|(name, entries)| {
            let kept: Vec<ClientEntry> = entries
                .into_iter()
                .filter(|entry| {
                    entry.is_client && entry.platform.eq_ignore_ascii_case(ANDROID_PLATFORM)
                })
                .map(|entry| ClientEntry { deps: entry.deps })
                .collect();
            (!kept.is_empty()).then_some((name, kept))
        })
        .collect()
}

fn parse_raw_entry(value: &Value) -> Option<RawEntry> {
    let side = str_field(value, "side")?;
    let platform = str_field(value, "platform")?;
    Some(RawEntry {
        is_client: side.eq_ignore_ascii_case(CLIENT_SIDE),
        platform,
        deps: parse_deps(value.get("deps")),
    })
}

/// 解析条目依赖：去掉 #variant、丢弃空值 / 虚拟依赖 / 重复键（首个获胜）。
fn parse_deps(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(map) = value.and_then(Value::as_object) else {
        return out;
    };
    for (raw_key, raw_range) in map {
        let key = raw_key.split('#').next().unwrap_or("").trim();
        let range = raw_range.as_str().unwrap_or("").trim();
        if key.is_empty() || key.starts_with('@') || range.is_empty() {
            continue;
        }
        out.entry(key.to_string()).or_insert_with(|| range.to_string());
    }
    out
}

/// client → ""；client_<x> → <x>；其它名称不是旧变体。
fn legacy_variant_base(name: &str) -> Option<String> {
    if name == CLIENT_SIDE {
        return Some(String::new());
    }
    let rest = name.strip_prefix("client_")?;
    valid_variant_name(rest).then(|| rest.to_string())
}

fn valid_variant_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

/// 站点口径的变体优先级：client → 默认变体 → 其它按名称。
fn variant_order(name: &str) -> (u8, &str) {
    match name {
        "client" => (0, name),
        "" => (1, name),
        _ => (2, name),
    }
}

fn best_variant(variants: &BTreeMap<String, Vec<ClientEntry>>) -> Option<String> {
    variants
        .keys()
        .min_by(|left, right| variant_order(left.as_str()).cmp(&variant_order(right.as_str())))
        .cloned()
}

/// 最新版本里可用的首选变体；没有可安装版本时返回 None。
fn preferred_variant(docs: &[VersionDoc]) -> Option<String> {
    let mut order: Vec<&VersionDoc> = docs.iter().collect();
    order.sort_by(|left, right| compare_versions_desc(&left.version, &right.version));
    order
        .first()
        .and_then(|doc| best_variant(&doc.variants))
}

fn choose_variant(preferred: Option<&str>, variants: &BTreeMap<String, Vec<ClientEntry>>) -> String {
    if let Some(name) = preferred {
        if variants.contains_key(name) {
            return name.to_string();
        }
    }
    best_variant(variants).unwrap_or_default()
}

fn minecraft_dependency(deps: &BTreeMap<String, String>) -> Option<String> {
    deps.iter().find_map(|(key, range)| {
        let id = key.split('#').next().unwrap_or("");
        id.eq_ignore_ascii_case(MINECRAFT_DEP).then(|| range.trim().to_string())
    })
}

/// 合并同一变体多个条目的依赖（键序，首个获胜，对齐 Catalog.Index.mergedDeps）。
fn merged_dependencies(entries: Option<&Vec<ClientEntry>>) -> Vec<ContentDependency> {
    let mut merged: BTreeMap<String, String> = BTreeMap::new();
    for entry in entries.into_iter().flatten() {
        for (key, range) in &entry.deps {
            merged.entry(key.clone()).or_insert_with(|| range.clone());
        }
    }
    merged
        .into_iter()
        .map(|(key, range)| ContentDependency {
            ref_id: format!("lla:{key}"),
            name: format!("{key} {range}"),
            kind: "required".to_string(),
        })
        .collect()
}

/// 版本号倒序：可解析的 semver 按语义比较，否则退回字典序（不伪造顺序）。
fn compare_versions_desc(left: &str, right: &str) -> std::cmp::Ordering {
    let parse = |value: &str| semver::Version::parse(value.trim().trim_start_matches('v')).ok();
    match (parse(left), parse(right)) {
        (Some(left), Some(right)) => right.cmp(&left),
        _ => right.cmp(left),
    }
}

// ---------------------------------------------------------------- 资产解析

/// 解析一个版本的安卓直连资产；成功才缓存，失败由调用方降级为「无直链」。
async fn resolve_asset(
    kernel: &KernelContext,
    mod_id: &str,
    version: &DetailVersion,
) -> Option<ResolvedAsset> {
    let manifest_url = raw_manifest_url(version)?;
    let key = asset_cache_key(mod_id, &version.version, &version.variant);
    let variant = version.variant.clone();
    let result = crate::services::metadata_cache::load(
        kernel.paths().cache_dir(),
        &key,
        CATALOG_TTL_SECS,
        || fetch_resolved_asset(kernel, manifest_url, variant),
    )
    .await;
    match result {
        Ok(asset) => asset,
        Err(error) => {
            log::warn!(
                "[content-download] LeviMC 模组清单解析失败 {mod_id}@{}: {error}",
                version.version
            );
            None
        }
    }
}

async fn fetch_resolved_asset(
    kernel: &KernelContext,
    manifest_url: String,
    variant: String,
) -> Result<Option<ResolvedAsset>, KernelError> {
    let text = fetch_manifest_text(kernel, &manifest_url).await?;
    let environment = Environment::new(CLIENT_SIDE, ANDROID_PLATFORM);
    let file = parse_manifest_text(&text, &environment)?;
    Ok(select_asset(&file, &variant, &environment))
}

/// 依次尝试候选地址（镜像优先、直连兜底）拉取清单文本，限制大小。
pub(super) async fn fetch_manifest_text(kernel: &KernelContext, url: &str) -> Result<String, KernelError> {
    let mut last: Option<KernelError> = None;
    for candidate in kernel.github_proxy().candidates_for(url) {
        match fetch_text(&candidate).await {
            Ok(text) => return Ok(text),
            Err(error) => {
                log::warn!("[content-download] LeviMC 清单拉取失败 {candidate}: {error}");
                last = Some(error);
            }
        }
    }
    Err(last.unwrap_or_else(|| KernelError::Module("levimc_manifest_unavailable".into())))
}

async fn fetch_text(url: &str) -> Result<String, KernelError> {
    let mut response = super::http::client()
        .get(url)
        .timeout(CATALOG_REQUEST_TIMEOUT)
        .send()
        .await?
        .error_for_status()?;
    if response
        .content_length()
        .is_some_and(|length| length as usize > MANIFEST_MAX_BYTES)
    {
        return Err(KernelError::Module("levimc_manifest_too_large".into()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MANIFEST_MAX_BYTES {
            return Err(KernelError::Module("levimc_manifest_too_large".into()));
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| KernelError::Module("levimc_manifest_invalid".into()))
}

/// 解析 lip.toml（format 4）或 tooth.json（format 3）。
pub(super) fn parse_manifest_text(
    text: &str,
    environment: &Environment,
) -> Result<manifest::PackageFile, KernelError> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        let mut json: Value = serde_json::from_str(text)
            .map_err(|_| KernelError::Module("levimc_manifest_invalid".into()))?;
        render_tooth_templates(&mut json);
        manifest::from_tooth_json(&json, environment)
            .map_err(|error| KernelError::Module(format!("levimc_manifest_invalid: {error}")))?
            .ok_or_else(|| KernelError::Module("levimc_manifest_invalid".into()))
    } else {
        manifest::parse_package_file(text)
            .map(|(file, _)| file)
            .map_err(|error| KernelError::Module(format!("levimc_manifest_invalid: {error}")))
    }
}

/// tooth.json 的模板变量由包自身字段提供（与 LIP 引擎一致）。
fn render_tooth_templates(json: &mut Value) {
    let tooth = json
        .get("tooth")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let version = json
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    fn walk(value: &mut Value, tooth: &str, version: &str) {
        match value {
            Value::String(text) => {
                if text.contains("{{") {
                    // Some legacy URL templates already supply the GitHub host.
                    let value = if text.starts_with("https://github.com/{{tooth}}/") {
                        tooth.strip_prefix("github.com/").unwrap_or(tooth)
                    } else {
                        tooth
                    };
                    *text = text
                        .replace("{{tooth}}", value)
                        .replace("{{version}}", version)
                        .replace("{{path}}", tooth);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| walk(item, tooth, version)),
            Value::Object(map) => map.values_mut().for_each(|item| walk(item, tooth, version)),
            _ => {}
        }
    }
    walk(json, &tooth, &version);
}

/// 在清单里选出安卓可直装的资产。
///
/// 只接受 mcmod：它是 .mcmod / .levipack 归档（zip 根有 manifest.json + .so），
/// 正是本模块的解包落位格式。zip 资产生效依赖 place 展开（桌面 LeviLamina 布局），
/// 安卓端不执行该语义，因此仅在 place 为空时才接受。
fn select_asset(
    file: &manifest::PackageFile,
    variant: &str,
    environment: &Environment,
) -> Option<ResolvedAsset> {
    let mut order: Vec<&String> = Vec::new();
    for preferred in [variant, CLIENT_SIDE, ""] {
        if let Some(name) = file
            .variants
            .keys()
            .find(|key| key.as_str() == preferred)
        {
            if !order.contains(&name) {
                order.push(name);
            }
        }
    }
    let mut rest: Vec<&String> = file
        .variants
        .keys()
        .filter(|key| !order.contains(key))
        .collect();
    rest.sort();
    order.extend(rest);

    for name in order {
        let Some(entries) = file.variants.get(name) else {
            continue;
        };
        for entry in entries.iter().filter(|entry| {
            entry.side == environment.side && entry.platform == environment.platform
        }) {
            for asset in &entry.assets {
                if let Some(mut resolved) = resolved_asset(asset) {
                    resolved.variant = name.clone();
                    resolved.minecraft_range = minecraft_dependency(&entry.deps);
                    return Some(resolved);
                }
            }
        }
    }
    None
}

fn resolved_asset(asset: &manifest::Asset) -> Option<ResolvedAsset> {
    let (urls, kind) = match asset {
        manifest::Asset::Mcmod { urls } => (urls, "mcmod"),
        manifest::Asset::Zip { urls, place } if place.is_empty() => (urls, "zip"),
        _ => return None,
    };
    let url = urls
        .iter()
        .map(|url| url.trim())
        .find(|url| url.to_ascii_lowercase().starts_with("https://"))?;
    let filename = file_name_from_url(url)?;
    if !valid_asset_name(&filename) {
        return None;
    }
    Some(ResolvedAsset {
        filename,
        url: url.to_string(),
        variant: String::new(),
        minecraft_range: None,
        kind: kind.to_string(),
    })
}

/// 把 manifestUrl（GitHub blob 页）换成 raw 地址；缺失时按 releaseUrl + format 回退。
fn raw_manifest_url(version: &DetailVersion) -> Option<String> {
    if let Some(url) = version.manifest_url.as_deref() {
        if let Some(raw) = github_blob_to_raw(url) {
            return Some(raw);
        }
    }
    let release = version.release_url.as_deref()?;
    let (owner, repo, tag) = github_release(release)?;
    let file = if version.format == Some(4) {
        manifest::PACKAGE_FILE
    } else {
        manifest::LEGACY_PACKAGE_FILE
    };
    Some(format!(
        "https://raw.githubusercontent.com/{owner}/{repo}/{tag}/{file}"
    ))
}

// ---------------------------------------------------------------- 通用字段与标识

fn str_field(raw: &Value, key: &str) -> Option<String> {
    let text = raw.get(key).and_then(Value::as_str)?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// 只接受 https 字段（http / 相对路径 / 协议相对一律丢弃）。
fn https_field(raw: &Value, key: &str) -> Option<String> {
    let text = raw.get(key).and_then(Value::as_str)?.trim();
    if text.is_empty() || !text.to_ascii_lowercase().starts_with("https://") {
        return None;
    }
    Some(text.to_string())
}

fn u64_field(raw: &Value, key: &str) -> u64 {
    raw.get(key)
        .and_then(Value::as_u64)
        .or_else(|| {
            raw.get(key)
                .and_then(Value::as_str)
                .and_then(|text| text.trim().parse().ok())
        })
        .unwrap_or(0)
}

/// JSON 字符串数组：去空白、丢空串、保序去重。
fn string_array(value: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        let Some(text) = item.as_str().map(str::trim).filter(|text| !text.is_empty()) else {
            continue;
        };
        if !out.iter().any(|existing| existing.as_str() == text) {
            out.push(text.to_string());
        }
    }
    out
}

fn array_has_ci(value: Option<&Value>, want: &str) -> bool {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|item| item.trim().eq_ignore_ascii_case(want))
}

fn project_homepage(host: &str, owner: &str, repo: &str) -> String {
    if host.eq_ignore_ascii_case("github.com") {
        format!("https://github.com/{owner}/{repo}")
    } else {
        format!("https://{host}/{owner}/{repo}")
    }
}

fn file_name_from_url(url: &str) -> Option<String> {
    let path = url.split(|ch| ch == '?' || ch == '#').next().unwrap_or(url);
    path.rsplit('/')
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| name.to_string())
}

fn valid_mod_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MOD_ID_MAX_LEN
        && id.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// 模块路径单段：非空、非 . / ..、仅 ASCII 字母数字与 . _ -。
fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// 解析 v5 的模块路径 id（host/owner/repo）。
fn catalog_parts(id: &str) -> Option<(&str, &str, &str)> {
    let mut parts = id.trim().split('/');
    let host = parts.next()?;
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some()
        || !valid_segment(host)
        || !valid_segment(owner)
        || !valid_segment(repo)
        || !host.contains('.')
    {
        return None;
    }
    Some((host, owner, repo))
}

/// 把 v5 模块路径稳定映射为实例内的 mod 目录名。
///
/// 合法目录名（本地导入 / 旧目录）原样返回；模块路径取 owner-repo 并小写，
/// 超过 64 字节时截断并追加 8 位 FNV-1a 哈希——目录名必须跨版本稳定，
/// 否则升级会装出第二个目录。
pub fn mod_dir_name(id: &str) -> Option<String> {
    let id = id.trim();
    if valid_mod_id(id) {
        return Some(id.to_string());
    }
    let (_, owner, repo) = catalog_parts(id)?;
    let raw = format!("{owner}-{repo}");
    let slug: String = raw
        .chars()
        .map(|ch| {
            let lower = ch.to_ascii_lowercase();
            if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '.' | '_' | '-')
            {
                lower
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches(|ch| matches!(ch, '.' | '_' | '-')).to_string();
    if slug.is_empty() {
        return None;
    }
    if slug.len() <= MOD_ID_MAX_LEN {
        return valid_mod_id(&slug).then_some(slug);
    }
    let hash = format!("{:08x}", fnv1a_32(id.as_bytes()));
    let head: String = slug.chars().take(MOD_ID_MAX_LEN - 9).collect();
    let head = head.trim_end_matches(|ch| matches!(ch, '.' | '_' | '-'));
    let candidate = format!("{head}-{hash}");
    valid_mod_id(&candidate).then_some(candidate)
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in bytes {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

/// 本地导入目录名：把文件名 / 清单名规范成合法 mod id。
///
/// 非 ASCII 或非法字符被丢弃；两端的分隔符被裁掉；结果必须满足
/// valid_mod_id，否则返回 None 由调用方回退到稳定兜底名。
pub fn normalize_mod_id(value: &str) -> Option<String> {
    let mut out = String::new();
    for ch in value.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '.' | '_' | '-') {
            out.push(lower);
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(|c| matches!(c, '.' | '_' | '-')).to_string();
    valid_mod_id(&trimmed).then_some(trimmed)
}

fn valid_asset_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".mcmod")
        || lower.ends_with(".levipack")
        || lower.ends_with(".zip")
        || lower.ends_with(".so")
}

fn valid_sha256(digest: &str) -> bool {
    digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit())
}

/// github.com/<owner>/<repo>/blob/<ref...>/<file> → raw.githubusercontent.com。
fn github_blob_to_raw(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str()? != "github.com"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let parts: Vec<&str> = parsed.path_segments()?.collect();
    let [owner, repo, "blob", rest @ ..] = parts.as_slice() else {
        return None;
    };
    if rest.len() < 2 || !valid_segment(owner) || !valid_segment(repo) {
        return None;
    }
    let (file, reference) = rest.split_last()?;
    if !valid_segment(file) || reference.iter().any(|segment| !valid_segment(segment)) {
        return None;
    }
    let reference = reference.join("/");
    Some(format!(
        "https://raw.githubusercontent.com/{owner}/{repo}/{reference}/{file}"
    ))
}

/// github.com/<owner>/<repo>/releases/tag/<tag> → (owner, repo, tag)。
fn github_release(url: &str) -> Option<(String, String, String)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str()? != "github.com"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let parts: Vec<&str> = parsed.path_segments()?.collect();
    let [owner, repo, "releases", "tag", tag] = parts.as_slice() else {
        return None;
    };
    if !valid_segment(owner) || !valid_segment(repo) || !valid_segment(tag) {
        return None;
    }
    Some((owner.to_string(), repo.to_string(), tag.to_string()))
}

/// 对目录中有 SHA-256 的标准 GitHub Release 直链，优先尝试官方资产 API。
/// 返回长期有效的资产端点，由下载队列每次请求时跟随 GitHub 重定向。
pub(super) async fn github_asset_api(
    file: &ContentFile,
    github_proxy: &crate::services::github_proxy::GithubProxyService,
) -> Option<String> {
    let expected = file.sha256.as_deref()?;
    let direct = reqwest::Url::parse(&file.download_url).ok()?;
    let release = github_release_api(&direct)?.to_string();
    let mut metadata: Option<Value> = None;
    for url in github_proxy.candidates_for(&release) {
        let Ok(response) = super::http::client()
            .get(&url)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        if let Ok(value) = response.json::<Value>().await {
            metadata = Some(value);
            break;
        }
    }
    let metadata = metadata?;
    let asset_id = github_release_asset_id(&metadata, &direct, expected)?;
    let mut asset_url = github_release_api(&direct)?;
    asset_url.path_segments_mut().ok()?.pop().pop().push("assets").push(&asset_id.to_string());
    Some(asset_url.into())
}

fn github_release_api(direct: &reqwest::Url) -> Option<reqwest::Url> {
    if direct.scheme() != "https" || direct.host_str()? != "github.com"
        || !direct.username().is_empty() || direct.password().is_some() || direct.port().is_some()
        || direct.query().is_some() || direct.fragment().is_some()
    {
        return None;
    }
    let parts = direct.path_segments()?.collect::<Vec<_>>();
    let [owner, repo, "releases", "download", tag, filename] = parts.as_slice() else {
        return None;
    };
    if [owner, repo].into_iter().any(|part| {
        part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    }) || tag.is_empty() || filename.is_empty() {
        return None;
    }
    reqwest::Url::parse(&format!("https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}")).ok()
}

fn github_release_asset_id(metadata: &Value, direct: &reqwest::Url, expected: &str) -> Option<u64> {
    metadata.get("assets")?.as_array()?.iter().find_map(|asset| {
        let url = reqwest::Url::parse(asset.get("browser_download_url")?.as_str()?).ok()?;
        let digest = asset.get("digest")?.as_str()?.strip_prefix("sha256:")?;
        if &url != direct || !digest.eq_ignore_ascii_case(expected) {
            return None;
        }
        asset.get("id")?.as_u64().filter(|id| *id > 0)
    })
}

// ---------------------------------------------------------------- MC 版本匹配

/// 移植 `ModNativeLoader.matchesMinecraftVersionPattern`。
///
/// 支持三类写法：`>=1.2.3` 最低版本；含 `*` / `X` / `x` 的通配（`X` 处于完整段位
/// 时匹配多位数，否则匹配单数字）；无通配符则精确相等。
pub fn matches_minecraft_version(pattern: &str, minecraft_version: &str) -> bool {
    let pattern = pattern.trim();
    let version = minecraft_version.trim();
    if pattern.is_empty() || version.is_empty() {
        return false;
    }
    let pattern_chars: Vec<char> = pattern.chars().collect();
    let version_chars: Vec<char> = version.chars().collect();
    match_wildcard(&pattern_chars, &version_chars)
}

/// 逐段数字比较（缺失段补 0）；任一段非数字视为不可比较（返回 `None`）。
fn compare_minecraft_versions(left: &str, right: &str) -> Option<i32> {
    let l: Vec<char> = left.trim().chars().collect();
    let r: Vec<char> = right.trim().chars().collect();
    compare_segments(&l, &r)
}

/// 通配匹配：`*` 匹配任意长度；`X` / `x` 在「完整段位」上匹配多位数、
/// 否则匹配单数字；`>=` 前缀为最低版本；其余字符按字面量比较。
///
/// 直接在字符序列上做回溯，不生成也不解析正则——内核无 `regex` 依赖，
/// 而此处的模式全部来自本函数自己，语义自封闭。
fn match_wildcard(pattern: &[char], version: &[char]) -> bool {
    if let Some(rest) = strip_prefix_ci(pattern, ">=") {
        let trimmed = trim_trailing_zero(rest);
        return match compare_segments(version, trimmed) {
            Some(order) => order >= 0,
            // 版本段含非数字：无法比较即视为不兼容，而非默认放行。
            None => false,
        };
    }
    if !pattern.iter().any(|c| matches!(c, '*' | 'X' | 'x')) {
        return pattern == version;
    }
    match_from(pattern, 0, version, 0)
}

fn strip_prefix_ci<'a>(pattern: &'a [char], prefix: &str) -> Option<&'a [char]> {
    let head: Vec<char> = prefix.chars().collect();
    if pattern.len() >= head.len()
        && pattern[..head.len()]
            .iter()
            .zip(head.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    {
        Some(&pattern[head.len()..])
    } else {
        None
    }
}

/// 去掉尾部的空白（`>=1.2.3 ` 这类书写）。
fn trim_trailing_zero(mut pattern: &[char]) -> &[char] {
    while let Some(last) = pattern.last() {
        if last.is_whitespace() {
            pattern = &pattern[..pattern.len() - 1];
        } else {
            break;
        }
    }
    pattern
}

/// 逐段数字比较（缺失段补 0）；任一段非数字返回 `None`。
fn compare_segments(left: &[char], right: &[char]) -> Option<i32> {
    let l = to_segments(left)?;
    let r = to_segments(right)?;
    let count = l.len().max(r.len());
    for i in 0..count {
        let lv = l.get(i).copied().unwrap_or(0);
        let rv = r.get(i).copied().unwrap_or(0);
        if lv != rv {
            return Some(if lv > rv { 1 } else { -1 });
        }
    }
    Some(0)
}

fn to_segments(text: &[char]) -> Option<Vec<i64>> {
    let joined: String = text.iter().collect();
    if joined.is_empty() {
        return None;
    }
    joined.split('.').map(|part| part.parse::<i64>().ok()).collect()
}

fn match_from(pattern: &[char], pi: usize, version: &[char], vi: usize) -> bool {
    if pi == pattern.len() {
        return vi == version.len();
    }
    match pattern[pi] {
        '*' => (vi..=version.len()).any(|cut| match_from(pattern, pi + 1, version, cut)),
        'X' | 'x' => {
            // 与参考实现 `ModNativeLoader.matchesMinecraftVersionPattern` 的
            // 正则语义一致：完整段位（前后为 `.` 或边界）→ `\d+`（一位或多位）；
            // 段内 → `\d`（恰好一位）。
            let whole_component = (pi == 0 || pattern[pi - 1] == '.')
                && (pi + 1 == pattern.len() || pattern[pi + 1] == '.');
            let mut end = vi;
            while end < version.len() && version[end].is_ascii_digit() {
                end += 1;
            }
            let range = if whole_component {
                vi..=end
            } else {
                vi..=end.min(vi + 1)
            };
            range.rev().any(|cut| match_from(pattern, pi + 1, version, cut))
        }
        expected => {
            vi < version.len()
                && version[vi] == expected
                && match_from(pattern, pi + 1, version, vi + 1)
        }
    }
}

// ---------------------------------------------------------------- 落点解析

/// LIP uses SemVer for dependency ranges. Android APKs may append a fourth
/// numeric build segment: a nonzero build sorts after the three-part release.
fn dependency_version(version: &str) -> Option<semver::Version> {
    if let Ok(version) = semver::Version::parse(version) {
        return Some(version);
    }
    let (prefix, build) = version.rsplit_once('.')?;
    let build = build.parse::<u64>().ok()?;
    let mut version = semver::Version::parse(prefix).ok()?;
    if !version.pre.is_empty() || !version.build.is_empty() { return None; }
    if build != 0 { version.build = semver::BuildMetadata::new(&build.to_string()).ok()?; }
    Some(version)
}

fn require_android_range(range: Option<&str>, version: &str) -> Result<(), (&'static str, String)> {
    use crate::services::lip_engine::range::VersionRange;
    let Some(range) = range else { return Ok(()); };
    let parsed = VersionRange::parse(range).map_err(|_| (
        ERR_LLA_INCOMPATIBLE, format!("安卓构包声明了无法识别的 Minecraft 版本范围：{range}"),
    ))?;
    if dependency_version(version).is_some_and(|version| parsed.matches(&version)) {
        Ok(())
    } else {
        Err((ERR_LLA_INCOMPATIBLE, format!("当前实例的 Minecraft 版本 {version} 不兼容。安卓构包要求：{range}")))
    }
}

fn market_package_supports(patterns: &[&str], version: &str) -> bool {
    let terms = patterns.iter().flat_map(|pattern| pattern.split([',', ';'])).map(str::trim)
        .filter(|pattern| !pattern.is_empty()).collect::<Vec<_>>();
    terms.is_empty() || terms.into_iter().any(|pattern| {
        pattern.split_whitespace().all(|term| {
            let (op, raw) = [">=", "<=", "==", ">", "<", "="].into_iter()
                .find_map(|op| term.strip_prefix(op).map(|raw| (op, raw))).unwrap_or(("=", term));
            if raw.len() > 128 || version.len() > 128 || raw.is_empty() { return false; }
            if raw.contains(['*', 'x', 'X']) {
                return market_package_wildcard(raw.as_bytes(), version.as_bytes());
            }
            let core = |s: &str| s.split(['-', '+']).next().unwrap_or("").to_owned();
            compare_minecraft_versions(&core(version), &core(raw)).is_some_and(|order| match op {
                ">=" => order >= 0, "<=" => order <= 0, ">" => order > 0, "<" => order < 0, _ => order == 0,
            })
        })
    })
}

fn market_package_wildcard(pattern: &[u8], version: &[u8]) -> bool {
    if !version.split(|&b| b == b'.').all(|part| !part.is_empty() && part.iter().all(u8::is_ascii_digit)) {
        return false;
    }
    let mut reachable = vec![false; version.len() + 1];
    reachable[0] = true;
    for (pi, &ch) in pattern.iter().enumerate() {
        let mut next = vec![false; reachable.len()];
        let whole_x = (pi == 0 || pattern[pi - 1] == b'.')
            && (pi + 1 == pattern.len() || pattern[pi + 1] == b'.');
        next[0] = ch == b'*' && reachable[0];
        for i in 1..next.len() {
            next[i] = match ch {
                b'*' => reachable[i] || next[i - 1],
                b'x' | b'X' => version[i - 1].is_ascii_digit() && (reachable[i - 1] || (whole_x && next[i - 1])),
                _ => version[i - 1] == ch && reachable[i - 1],
            };
        }
        reachable = next;
    }
    reachable[version.len()] || (matches!(pattern.rsplit(|&b| b == b'.').next(), Some(b"x" | b"X"))
        && version.iter().enumerate().any(|(i, &b)| b == b'.' && reachable[i]))
}

/// 解析后的安卓安装目标（供 mod.rs 落盘与前端提示复用）。
#[derive(Debug, Clone)]
pub struct InstallTarget {
    /// 模组最终目录 <versions>/<name>/mods/<modDir>。
    pub mod_dir: PathBuf,
    /// 目标实例名（写入下载记录，用于完成后定位落点）。
    pub version: String,
    pub minecraft_version: String,
}

pub(super) fn android_instance_version(dir: &Path, version: &str) -> Result<String, (&'static str, String)> {
    let meta = crate::services::instance_metadata::VersionMeta::read(dir).ok_or((
        ERR_LLA_TARGET_NOT_FOUND, format!("版本 {version} 元数据缺失"),
    ))?;
    let android = meta.android.as_ref().ok_or_else(|| (
        ERR_LLA_TARGET_NOT_ANDROID, format!("版本 {version} 不是安卓实例，无法安装安卓原生模组"),
    ))?;
    let version = [android.version_name.as_str(), meta.game_version.as_str()]
        .into_iter().map(str::trim).find(|value| !value.is_empty() && *value != "0")
        .unwrap_or_default().to_owned();
    Ok(version)
}

/// 解析安卓 LL 模组落点：<versions>/<name>/mods/<modDir>。
///
/// 与桌面「无选中版本就回退缓存」刻意不同：安卓 mods 目录与游戏目录平行，
/// 下错位置 mod 不会生效且用户无感，因此目标不可用时直接报错。
pub fn resolve_install_target(
    kernel: &KernelContext,
    version: &str,
    mod_id: &str,
    game_versions: &[String],
) -> Result<InstallTarget, (&'static str, String)> {
    let mod_dir = mod_dir_name(mod_id)
        .ok_or((ERR_LLA_BAD_ARCHIVE, format!("非法的模组 id {mod_id}")))?;
    let dir = crate::services::instance_metadata::resolve_version_dir(&kernel.versions_root(), version)
        .map_err(|e| (ERR_LLA_TARGET_NOT_FOUND, e.payload()))?;
    let instance_version = android_instance_version(&dir, version)?;
    if !game_versions.is_empty() && !instance_version.is_empty() {
        if !game_versions
            .iter()
            .any(|pattern| matches_minecraft_version(pattern, &instance_version))
        {
            return Err((
                ERR_LLA_INCOMPATIBLE,
                format!(
                    "当前实例的 Minecraft 版本 {instance_version} 不兼容。发布方声明支持：{}",
                    game_versions.join("、")
                ),
            ));
        }
    }
    Ok(InstallTarget {
        mod_dir: dir.join("mods").join(mod_dir),
        version: version.to_string(),
        minecraft_version: instance_version,
    })
}

// ---------------------------------------------------------------- 对外接口

/// 目录里出现过的全部标签（升序去重），供前端平铺筛选栏。
pub async fn tags(kernel: &KernelContext) -> Result<Vec<String>, KernelError> {
    let data = catalog(kernel).await?;
    let mut out: Vec<String> = data
        .mods
        .iter()
        .flat_map(|m| m.tags.iter().cloned())
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// 列表：关键字搜索 + 标签 / 游戏版本过滤 + 排序 + 页码分页。
pub async fn list(
    kernel: &KernelContext,
    query: &ContentListQuery,
) -> Result<ContentListPage, KernelError> {
    let data = catalog(kernel).await?;
    let search = query.search.as_deref().unwrap_or("").trim().to_lowercase();
    let tag = query
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase);

    let mut matched: Vec<ContentItem> = data
        .mods
        .iter()
        .filter(|m| {
            search.is_empty()
                || m.name.to_lowercase().contains(&search)
                || m.id.to_lowercase().contains(&search)
                || m.description.to_lowercase().contains(&search)
        })
        // The index aggregates desktop and Android versions. Do not hide Android results
        // or fetch each project here; the selected release and archive are checked on install.
        .filter(|m| match tag.as_deref() {
            Some(want) => m.tags.iter().any(|value| value.to_lowercase() == want),
            None => true,
        })
        .map(mod_to_item)
        .collect();

    match normalize_sort(query.sort.as_deref()) {
        SORT_DOWNLOADS_ASC => matched.sort_by(|a, b| {
            a.download_count
                .cmp(&b.download_count)
                .then_with(|| a.name.cmp(&b.name))
        }),
        SORT_NAME_ASC => matched.sort_by(|a, b| a.name.cmp(&b.name)),
        SORT_UPDATED_DESC => matched.sort_by(|a, b| {
            b.latest_published_at
                .cmp(&a.latest_published_at)
                .then_with(|| a.name.cmp(&b.name))
        }),
        // 默认下载量降序（索引真实 downloads，不是伪造热度）。
        _ => matched.sort_by(|a, b| {
            b.download_count
                .cmp(&a.download_count)
                .then_with(|| a.name.cmp(&b.name))
        }),
    }

    let total = matched.len() as u64;
    let start = query.page as usize * PAGE_SIZE as usize;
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

/// 详情：v5 模组详情 → 安卓可安装版本与 GitHub Release 直链。
///
/// 只有存在 client + android-arm64 条目的版本会进入 files；只有 win-x64 条目的
/// 版本直接消失。详情里的资产解析失败时保留该版本但直链为空，由投递入口给出
/// 「未提供安卓直链」的明确错误，不伪造 URL。
pub async fn detail(kernel: &KernelContext, id: &str) -> Result<ContentDetail, KernelError> {
    let detail = catalog_detail(kernel, id).await?;
    let mut files: Vec<ContentFile> = Vec::new();
    for version in &detail.versions {
        let asset = resolve_asset(kernel, &detail.id, version).await;
        files.push(content_file(&detail.id, &detail.name, version, asset));
    }
    files.sort_by(|left, right| compare_versions_desc(&left.version, &right.version));
    let latest = files.first().map(|file| file.version.clone()).unwrap_or_default();
    Ok(ContentDetail {
        item: detail_item(&detail, latest),
        project_url: detail.project_url,
        repo_url: detail.repo_url,
        authors: (!detail.author.is_empty()).then_some(detail.author).into_iter().collect(),
        files,
        game_versions: Vec::new(),
        pack: None,
    })
}

async fn catalog_detail(kernel: &KernelContext, id: &str) -> Result<CatalogDetail, KernelError> {
    let mod_id = id.trim();
    if mod_id.is_empty() {
        return Err(KernelError::InvalidArgument("模组 id 不能为空".into()));
    }
    if crate::services::loader_catalog::is_levilamina_identifier(mod_id) {
        return Err(KernelError::InvalidArgument(
            super::LEVILAMINA_MANAGED_ERROR.into(),
        ));
    }
    let url = detail_url(mod_id).ok_or_else(|| {
        KernelError::InvalidArgument(format!("无效的安卓模组 id {mod_id}"))
    })?;
    let cache_key = detail_cache_key(mod_id);
    let raw = crate::services::metadata_cache::load(
        kernel.paths().cache_dir(),
        &cache_key,
        CATALOG_TTL_SECS,
        || fetch_detail_json(kernel, url, mod_id.to_string()),
    )
    .await?;
    parse_detail(&raw, mod_id)
}

pub(super) async fn selected_release(
    kernel: &KernelContext, id: &str, file_id: &str, instance_version: &str,
) -> Result<(ContentItem, ContentFile, Option<String>), KernelError> {
    let detail = catalog_detail(kernel, id).await?;
    let version = detail.versions.iter().find(|version| file_id == format!("lla-f:{}:{}", detail.id, version.version))
        .ok_or_else(|| KernelError::InvalidArgument(format!("找不到文件 `{file_id}`")))?;
    let asset = resolve_asset(kernel, &detail.id, version).await
        .ok_or_else(|| KernelError::InvalidArgument("该版本未提供安卓直链，请前往项目发布页手动下载".into()))?;
    let range = asset.minecraft_range.clone().or_else(|| {
        (asset.variant == version.variant).then(|| version.minecraft_range.clone()).flatten()
    });
    require_android_range(range.as_deref(), instance_version)
        .map_err(|(_, message)| KernelError::InvalidArgument(message))?;
    let item = detail_item(&detail, version.version.clone());
    let file = content_file(&detail.id, &detail.name, version, Some(asset));
    Ok((item, file, range))
}

fn detail_url(id: &str) -> Option<String> {
    let id = id.trim();
    catalog_parts(id)?;
    Some(format!("{DETAIL_BASE}{id}/index.json"))
}

async fn fetch_detail_json(
    kernel: &KernelContext,
    url: String,
    expected: String,
) -> Result<Value, KernelError> {
    fetch_json_through_proxy(kernel, &url, move |json: &Value| {
        detail_json_valid(json, &expected)
    })
    .await
}

fn content_file(
    id: &str,
    name: &str,
    version: &DetailVersion,
    asset: Option<ResolvedAsset>,
) -> ContentFile {
    ContentFile {
        id: format!("lla-f:{id}:{}", version.version),
        version: version.version.clone(),
        filename: asset
            .as_ref()
            .map(|asset| asset.filename.clone())
            .unwrap_or_else(|| format!("{name}.mcmod")),
        download_url: asset.map(|asset| asset.url).unwrap_or_default(),
        // v5 不提供资产大小与摘要；下载引擎会在完成后记录真实大小。
        size: 0,
        download_count: None,
        sha256: None,
        // UI treats this field as finite exact versions. Android ranges and unknown
        // archive restrictions must not masquerade as the shared desktop list.
        game_versions: Vec::new(),
        dependencies: version.dependencies.clone(),
        release_type: release_type_for(&version.version, version.prerelease),
        // 安卓链路不使用 lip variant 字段。
        variant: None,
        published_at_hint: version.released.clone(),
    }
}

// ---------------------------------------------------------------- 内部工具

fn mod_to_item(mod_: &CatalogMod) -> ContentItem {
    let (min_game_version, max_game_version) = version_bounds(&mod_.game_versions);
    ContentItem {
        id: format!("{}:{}", SOURCE_LL_ANDROID_PREFIX, mod_.id),
        source: SOURCE_LL_ANDROID.to_string(),
        content_type: TYPE_LL_MOD.to_string(),
        name: mod_.name.clone(),
        description: mod_.description.clone(),
        author: Some(mod_.author.clone()).filter(|author| !author.is_empty()),
        icon_url: mod_.icon_url.clone(),
        categories: mod_.tags.clone(),
        min_game_version,
        max_game_version,
        // 索引不含版本号；详情会把最新版本回填到 ContentDetail.item。
        latest_version: String::new(),
        download_count: mod_.download_count,
        latest_published_at: mod_.updated.clone(),
    }
}

fn detail_item(detail: &CatalogDetail, latest_version: String) -> ContentItem {
    let (min_game_version, max_game_version) = version_bounds(&detail.game_versions);
    ContentItem {
        id: format!("{}:{}", SOURCE_LL_ANDROID_PREFIX, detail.id),
        source: SOURCE_LL_ANDROID.to_string(),
        content_type: TYPE_LL_MOD.to_string(),
        name: detail.name.clone(),
        description: detail.description.clone(),
        author: Some(detail.author.clone()).filter(|author| !author.is_empty()),
        icon_url: detail.icon_url.clone(),
        categories: detail.tags.clone(),
        min_game_version,
        max_game_version,
        latest_version,
        download_count: detail.download_count,
        latest_published_at: detail.updated.clone(),
    }
}

/// 版本区间：可比较时取最小 / 最大，不可比较时退回字典序；空集合返回 None。
fn version_bounds(versions: &[String]) -> (Option<String>, Option<String>) {
    let mut sorted: Vec<&String> = versions.iter().collect();
    sorted.sort_by(|left, right| {
        match compare_minecraft_versions(left.as_str(), right.as_str()) {
            Some(order) if order > 0 => std::cmp::Ordering::Greater,
            Some(order) if order < 0 => std::cmp::Ordering::Less,
            Some(_) => std::cmp::Ordering::Equal,
            None => left.cmp(right),
        }
    });
    (
        sorted.first().map(|value| (*value).clone()),
        sorted.last().map(|value| (*value).clone()),
    )
}

/// 版本号 + 发布标记 → 发布渠道。
fn release_type_for(version: &str, prerelease: bool) -> String {
    let by_name = release_type_of(version);
    if by_name != "release" {
        by_name
    } else if prerelease {
        "beta".to_string()
    } else {
        "release".to_string()
    }
}

/// id 前缀（与 `model::SOURCE_LL_ANDROID` 配对）。
const SOURCE_LL_ANDROID_PREFIX: &str = "lla";

/// 版本号 → 发布渠道（含 `-rc` / `-beta` 视为预览 / 测试）。
fn release_type_of(version: &str) -> String {
    let lower = version.to_ascii_lowercase();
    if lower.contains("-rc") || lower.contains("-alpha") {
        "alpha".to_string()
    } else if lower.contains("-beta") {
        "beta".to_string()
    } else {
        "release".to_string()
    }
}

/// 本地导入预检结果（只读，不写实例目录）。
#[derive(Debug, Clone)]
pub struct ModArchiveInfo {
    pub name: String,
    pub author: String,
    pub version: String,
    pub entry: String,
    /// 清单声明的类型（`.levipack` 导入时会被规范为 `preload-native`）。
    pub manifest_type: String,
    pub minecraft_versions: Vec<String>,
}

/// Preview only the manifest and entry names; extraction stays in the installer.
pub fn inspect_mod_archive(archive: &Path) -> Result<ModArchiveInfo, (&'static str, String)> {
    use std::io::Read;
    let file = std::fs::File::open(archive)
        .map_err(|e| ("read_failed", format!("打开归档失败：{e}")))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| ("invalid_archive", format!("归档不是有效 ZIP：{e}")))?;
    let mut manifests = Vec::new();
    let mut so_files = Vec::new();
    for name in zip.file_names().filter(|name| !name.ends_with('/')) {
        let normalized = name.replace('\\', "/");
        if normalized.starts_with('/') { continue; }
        let Some(path) = sanitize_relative(&normalized) else { continue };
        if path.rsplit('/').next() == Some(MANIFEST_FILE) && !path.split('/').any(|part| part == "__MACOSX") {
            manifests.push((path, name.to_owned()));
        } else if path.to_ascii_lowercase().ends_with(".so") {
            so_files.push(path);
        }
    }
    manifests.sort_unstable();
    let mut roots: Vec<(&str, &str)> = Vec::new();
    for (path, name) in &manifests {
        let root = path.strip_suffix(MANIFEST_FILE).unwrap();
        if !roots.iter().any(|(parent, _)| root.starts_with(parent)) {
            roots.push((root, name));
        }
    }
    let (root, name) = match roots.as_slice() {
        [only] => *only,
        [] => return Err(("missing_manifest", "归档内找不到 manifest.json".into())),
        _ => return Err(("multiple_modules", "归档内存在多个模组目录，无法确定安装哪一个".into())),
    };
    let manifest_entry = zip.by_name(name)
        .map_err(|e| ("invalid_manifest", format!("读取 manifest.json 失败：{e}")))?;
    let mut raw = Vec::new();
    const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
    manifest_entry.take(MAX_MANIFEST + 1).read_to_end(&mut raw)
        .map_err(|e| ("invalid_manifest", format!("读取 manifest.json 失败：{e}")))?;
    if raw.len() as u64 > MAX_MANIFEST {
        return Err(("invalid_manifest", "manifest.json 超过体积限制".into()));
    }
    let manifest: Value = serde_json::from_slice(&raw)
        .map_err(|e| ("invalid_manifest", format!("manifest.json 解析失败：{e}")))?;
    if !manifest.is_object() {
        return Err(("invalid_manifest", "manifest.json 必须是 JSON 对象".into()));
    }
    let mut so_files: Vec<_> = so_files.iter().filter_map(|path| path.strip_prefix(root).map(str::to_owned)).collect();
    so_files.sort_unstable();
    so_files.dedup();
    let entry = resolve_entry(&manifest, &so_files)
        .ok_or(("missing_entry", "无法确定唯一 .so 入口".to_string()))?;
    let text = |key: &str| {
        manifest
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("")
            .to_string()
    };
    let minecraft_versions = manifest
        .get("minecraft_versions")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(ModArchiveInfo {
        name: text("name"),
        author: text("author"),
        version: text("version"),
        entry,
        manifest_type: text("type"),
        minecraft_versions,
    })
}

/// 安装归档或裸 .so，将有效的模组根直接落到 `target_dir`。
/// 工作目录位于同一文件系统内，校验完成后再替换旧版本。
pub fn install_archive(
    archive: &Path,
    target_dir: &Path,
    display: &ModDisplay,
) -> Result<(), (&'static str, String)> {
    install_archive_with_evidence(archive, target_dir, display, None, ManifestTypePolicy::Normalize, None).map(|_| ())
}

/// 安装 `.mcmod`：结构校验与安全标准与 `.levipack` 完全一致，
/// 但保留清单里已有的 `type`（发布方类型），便于后续 LeviLamina 区分。
pub fn install_archive_keep_type(
    archive: &Path,
    target_dir: &Path,
    display: &ModDisplay,
) -> Result<(), (&'static str, String)> {
    install_archive_with_evidence(archive, target_dir, display, None, ManifestTypePolicy::Preserve, None).map(|_| ())
}

/// manifest.type 的写入策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestTypePolicy {
    /// `.levipack`：强制规范为 `preload-native`。
    Normalize,
    /// `.mcmod`：清单已有 type 时保留，缺省才回退到 `preload-native`。
    Preserve,
}

pub(super) fn install_archive_with_evidence(
    archive: &Path, target_dir: &Path, display: &ModDisplay, receipt: Option<&super::ReceiptInput>,
    policy: ManifestTypePolicy, market: Option<MarketInstallCheck<'_>>,
) -> Result<Option<(String, String)>, (&'static str, String)> {
    let parent = target_dir
        .parent()
        .ok_or((ERR_LLA_INSTALL_FAILED, "模组目录缺少父级".to_string()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("创建模组目录失败：{e}")))?;

    let work = tempfile::Builder::new().prefix(".lla-").tempdir_in(parent)
        .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("创建暂存目录失败：{e}")))?;
    let staging = work.path().join("payload");
    std::fs::create_dir(&staging)
        .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("创建模组解包目录失败：{e}")))?;
    let mut sha256 = None;
    if archive.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("so")) {
        prepare_bare_library(archive, &staging)?;
    } else {
        let verified = receipt.and_then(|receipt| crate::registry::instance_source::snapshot_archive(archive, receipt.expected_sha256.as_deref()));
        let file = match verified {
            Some((file, hash)) => { sha256 = Some(hash); file }
            None => std::fs::File::open(archive)
                .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("打开归档失败：{e}")))?,
        };
        extract_archive(file, &staging)?;
    }
    let root = resolve_mod_root(&staging)?;
    finalize_mod_root(&root, display, policy, market)?;

    // 只串行化目录交换，同一模组的并发下载各自解包、校验。
    static COMMIT: parking_lot::Mutex<()> = parking_lot::const_mutex(());
    let _guard = COMMIT.lock();
    let backup = work.path().join("previous");
    let had_previous = target_dir.exists();
    if target_dir.join("manifest.json.close").is_file() {
        std::fs::rename(root.join(MANIFEST_FILE), root.join("manifest.json.close"))
            .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("保留模组停用状态失败：{e}")))?;
    }
    let evidence = sha256.and_then(|hash| crate::registry::instance_source::installed_pack_digest(&root).map(|tree| (tree, hash)));
    if had_previous {
        std::fs::rename(target_dir, &backup)
            .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("备份原模组目录失败：{e}")))?;
    }
    if let Err(e) = std::fs::rename(&root, target_dir) {
        if had_previous {
            if let Err(restore) = std::fs::rename(&backup, target_dir) {
                let saved = work.keep();
                return Err((ERR_LLA_INSTALL_FAILED, format!(
                    "落位失败：{e}；恢复失败：{restore}；原模组保存在 {}",
                    saved.join("previous").display()
                )));
            }
        }
        return Err((ERR_LLA_INSTALL_FAILED, format!("落位模组目录失败：{e}")));
    }
    Ok(evidence)
}

/// 裸库没有发布方清单，入口名由本模块固定，详见 [`BARE_LIBRARY_ENTRY`]。
const BARE_LIBRARY_ENTRY: &str = "libmodule.so";

/// 校验裸 `.so` 资产（ELF 头）。
///
/// 单文件 `.so` 没有 zip 容器，正常的归档预检走不通；导入预检必须先确认它确实是
/// 一个可加载的共享库，再交给安装链路生成清单。
pub fn verify_bare_library(archive: &Path) -> Result<(), (&'static str, String)> {
    use std::io::Read;
    let mut source = std::fs::File::open(archive)
        .map_err(|e| ("read_failed", format!("打开模组库失败：{e}")))?;
    let mut magic = [0u8; 4];
    if source.read_exact(&mut magic).is_err() || &magic != b"ELF" {
        return Err(("invalid_archive", "裸 .so 资产不是 ELF 共享库".into()));
    }
    Ok(())
}

/// 裸库没有发布方清单，以目录元数据生成 loader 可读取的清单。
fn prepare_bare_library(archive: &Path, staging: &Path) -> Result<(), (&'static str, String)> {
    verify_bare_library(archive)?;
    std::fs::copy(archive, staging.join(BARE_LIBRARY_ENTRY))
        .and_then(|_| std::fs::write(staging.join(MANIFEST_FILE), b"{}"))
        .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("暂存模组库失败：{e}")))?;
    Ok(())
}

/// 规范化 manifest 时使用的展示信息（来自目录条目，保证 manifest 自洽）。
#[derive(Debug, Clone)]
pub struct ModDisplay {
    pub name: String,
    pub author: String,
    pub version: String,
    pub minecraft_versions: Vec<String>,
}

/// 解压归档到 `out_dir`。
fn extract_archive(file: std::fs::File, out_dir: &Path) -> Result<(), (&'static str, String)> {
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| (ERR_LLA_BAD_ARCHIVE, format!("归档不是有效zip：{e}")))?;

    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| (ERR_LLA_BAD_ARCHIVE, format!("读取归档条目失败：{e}")))?;
        let Some(raw_name) = entry.enclosed_name() else {
            // 路径逃逸（`..` / 绝对路径）条目直接拒绝整个包，不做部分安装。
            return Err((
                ERR_LLA_BAD_ARCHIVE,
                "归档包含越界路径条目，已拒绝安装".to_string(),
            ));
        };
        if entry.is_dir() {
            continue;
        }
        let rel = raw_name.to_string_lossy().replace('\\', "/");
        let Some(safe) = sanitize_relative(&rel) else {
            return Err((ERR_LLA_BAD_ARCHIVE, format!("归档条目路径非法：`{rel}`")));
        };
        let target = out_dir.join(safe);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("创建目录失败：{e}")))?;
        }
        let mut output = std::fs::File::create(&target)
            .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("写入文件失败：{e}")))?;
        std::io::copy(&mut entry, &mut output)
            .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("解压失败：{e}")))?;
    }
    Ok(())
}

/// 二次防御性路径净化（`enclosed_name` 之外的兜底）。
fn sanitize_relative(rel: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in rel.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            p if p.contains(':') => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// 在 `staging` 内定位 mod 根、校验并规范化 manifest。
///
/// `staging` 本身是根时原地处理；否则要求其下**有且仅有一个**含
/// `manifest.json` 的候选目录（对齐 `FileHandler.findImportedModRoot`）。
pub(super) struct MarketInstallCheck<'a> {
    pub version: &'a str,
    pub range: Option<&'a str>,
}

fn finalize_mod_root(
    root: &Path, display: &ModDisplay, policy: ManifestTypePolicy, market: Option<MarketInstallCheck<'_>>,
) -> Result<(), (&'static str, String)> {
    let manifest_path = root.join(MANIFEST_FILE);
    let raw = std::fs::read(&manifest_path)
        .map_err(|e| (ERR_LLA_BAD_ARCHIVE, format!("模组缺少 manifest.json：{e}")))?;
    let mut manifest: Value = serde_json::from_slice(&raw)
        .map_err(|e| (ERR_LLA_BAD_ARCHIVE, format!("manifest.json 解析失败：{e}")))?;

    let so_files = collect_so_files(root);
    if so_files.is_empty() {
        return Err((
            ERR_LLA_BAD_ARCHIVE,
            "模组内没有任何 .so 入口".to_string(),
        ));
    }
    let entry = resolve_entry(&manifest, &so_files).ok_or((
        ERR_LLA_BAD_ARCHIVE,
        "无法确定唯一 .so 入口（manifest.entry 失效且存在多个候选）".to_string(),
    ))?;

    // 规范化：补齐 loader 依赖的字段，避免沿用发布方缺省的 manifest。
    {
        let map = manifest.as_object_mut().ok_or((
            ERR_LLA_BAD_ARCHIVE,
            "manifest.json 必须是 JSON 对象".into(),
        ))?;
        if let Some(check) = market {
            require_android_range(check.range, check.version)?;
            let bad_versions = || (ERR_LLA_BAD_ARCHIVE, "模组 minecraft_versions 格式不正确".into());
            let patterns = match map.get("minecraft_versions") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::String(pattern)) => vec![pattern.as_str()],
                Some(Value::Array(patterns)) => patterns.iter().map(|pattern| pattern.as_str().ok_or_else(bad_versions))
                    .collect::<Result<Vec<_>, _>>()?,
                _ => return Err(bad_versions()),
            };
            if !market_package_supports(&patterns, check.version)
                || (!display.minecraft_versions.is_empty() && !display.minecraft_versions.iter().any(|pattern| matches_minecraft_version(pattern, check.version)))
            {
                return Err((ERR_LLA_INCOMPATIBLE, format!("当前实例的 Minecraft 版本 {} 不符合模组支持的版本", check.version)));
            }
            // Only a native manifest can work in this market. Do not silently turn
            // a different, explicitly declared package type into an executable mod.
            match map.get("type") {
                Some(Value::String(kind)) if kind == MOD_TYPE => {},
                None | Some(Value::Null) => { map.insert("type".into(), Value::from(MOD_TYPE)); },
                Some(Value::String(kind)) if kind.trim().is_empty() => { map.insert("type".into(), Value::from(MOD_TYPE)); },
                _ => return Err((ERR_LLA_BAD_ARCHIVE, "安卓市场模组类型必须是 preload-native".into())),
            }
            for (key, fallback) in [("name", &display.name), ("author", &display.author), ("version", &display.version)] {
                if !map.get(key).and_then(Value::as_str).is_some_and(|value| !value.trim().is_empty()) {
                    map.insert(key.into(), Value::from(fallback.clone()));
                }
            }
            if map.get("minecraft_versions").is_none_or(Value::is_null) && !display.minecraft_versions.is_empty() {
                map.insert("minecraft_versions".into(), Value::from(display.minecraft_versions.clone()));
            }
        } else {
        let preserved_type = policy == ManifestTypePolicy::Preserve
            && map
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| !kind.trim().is_empty());
        if !preserved_type {
            map.insert("type".into(), Value::from(MOD_TYPE));
        }
        map.insert("name".into(), Value::from(display.name.clone()));
        map.insert("author".into(), Value::from(display.author.clone()));
        map.insert("version".into(), Value::from(display.version.clone()));
        map.insert(
            "minecraft_versions".into(),
            Value::from(display.minecraft_versions.clone()),
        );
        }
        map.insert("entry".into(), Value::from(entry.clone()));
    }
    let normalized = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("序列化 manifest 失败：{e}")))?;
    std::fs::write(&manifest_path, normalized)
        .map_err(|e| (ERR_LLA_INSTALL_FAILED, format!("写入 manifest 失败：{e}")))?;

    log::info!(
        "[content-download] 安卓模组就绪: {} (entry={entry})",
        root.display()
    );
    Ok(())
}

const MANIFEST_FILE: &str = "manifest.json";
/// preloader 要求的 mod 类型（与 `ModManager.PRELOAD_NATIVE_TYPE` 一致）。
const MOD_TYPE: &str = "preload-native";

/// 定位含 `manifest.json` 的 mod 根。
fn resolve_mod_root(root: &Path) -> Result<PathBuf, (&'static str, String)> {
    if root.join(MANIFEST_FILE).is_file() {
        return Ok(root.to_path_buf());
    }
    let mut candidates = Vec::new();
    collect_mod_roots(root, &mut candidates);
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err((ERR_LLA_BAD_ARCHIVE, "归档内找不到 manifest.json".to_string())),
        _ => Err((
            ERR_LLA_BAD_ARCHIVE,
            "归档内存在多个模组目录，无法确定安装哪一个".to_string(),
        )),
    }
}

fn collect_mod_roots(current: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || entry.file_name().to_string_lossy() == "__MACOSX" {
            continue;
        }
        if path.join(MANIFEST_FILE).is_file() {
            out.push(path);
            continue;
        }
        collect_mod_roots(&path, out);
    }
}

/// 递归收集 `.so` 相对路径（`/` 分隔，字典序）。
fn collect_so_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect_so_files_into(root, root, &mut out);
    out.sort();
    out
}

fn collect_so_files_into(root: &Path, current: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_so_files_into(root, &path, out);
            continue;
        }
        let is_so = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(".so"))
            .unwrap_or(false);
        if !is_so {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(root) {
            let normalized = rel.to_string_lossy().replace('\\', "/");
            if sanitize_relative(&normalized).is_some() {
                out.push(normalized);
            }
        }
    }
}

/// 解析 `.so` 入口：manifest.entry 有效则用之；否则唯一候选直接用；
/// 多个候选时按文件名匹配（对齐 `FileHandler.resolveEntryPath`）。
fn resolve_entry(manifest: &Value, so_files: &[String]) -> Option<String> {
    if let Some(entry) = manifest
        .get("entry")
        .and_then(Value::as_str)
        .and_then(normalize_entry_path)
    {
        if so_files.contains(&entry) {
            return Some(entry);
        }
    }
    if so_files.len() == 1 {
        return Some(so_files[0].clone());
    }
    None
}

/// 规整 entry 相对路径；绝对路径 / 含 `..` / 空段一律拒绝。
fn normalize_entry_path(entry: &str) -> Option<String> {
    let normalized = entry.trim().replace('\\', "/");
    if normalized.is_empty() || normalized.starts_with('/') {
        return None;
    }
    sanitize_relative(&normalized)
}

// ---------------------------------------------------------------- 记录映射

/// 从 `lla:<modId>` 还原裸 mod id。
pub fn parse_mod_id(content_id: &str) -> Option<&str> {
    content_id
        .strip_prefix(&format!("{SOURCE_LL_ANDROID_PREFIX}:"))
        .map(str::trim)
        .filter(|id| !id.is_empty())
}



// ---------------------------------------------------------------- 单测

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实 v5 索引的字段形态（取自 levimc.org/api/v5/mods/index.json 的实测响应）。
    fn sample_index() -> Value {
        serde_json::json!({
            "url": "https://levimc.org/mods/",
            "stats": { "projects": 232, "authors": 89, "versions": 2085 },
            "mods": [
                {
                    "id": "github.com/QYCottage/BedrockTools",
                    "name": "BedrockTools",
                    "description": "Utility, HUD, player, and visual modules for Minecraft Bedrock on Android.",
                    "owner": "QYCottage",
                    "logo": "https://raw.githubusercontent.com/QYCottage/BedrockTools/main/icon.png",
                    "tags": ["utility", "hud", "visual"],
                    "side": ["client"],
                    "platform": ["android-arm64"],
                    "gameVersions": [],
                    "games": {},
                    "downloads": 51977,
                    "updated": "2026-12-09T18:11:37Z",
                    "url": "https://levimc.org/mods/github.com/QYCottage/BedrockTools/",
                    "requiredBy": 0
                },
                {
                    "id": "github.com/LiteLDev/LegacyScriptEngine",
                    "name": "LegacyScriptEngine",
                    "description": "A plugin engine for running LLSE plugins on LeviLamina",
                    "owner": "LiteLDev",
                    "tags": ["library"],
                    "side": ["server", "client"],
                    "platform": ["win-x64"],
                    "gameVersions": ["1.26.60"],
                    "downloads": 59874,
                    "updated": "2026-12-10T08:34:04Z"
                },
                {
                    "id": "github.com/superx101/CALL",
                    "name": "CALL",
                    "description": "server only android build",
                    "owner": "superx101",
                    "tags": [],
                    "side": ["server"],
                    "platform": ["android-arm64", "win-x64"],
                    "gameVersions": ["1.26.60"],
                    "downloads": 1,
                    "updated": "2026-12-01T00:00:00Z"
                },
                {
                    "id": "github.com/LiteLDev/LeviLamina",
                    "name": "LeviLamina",
                    "description": "loader",
                    "owner": "LiteLDev",
                    "tags": ["loader"],
                    "side": ["server", "client"],
                    "platform": ["android-arm64"],
                    "downloads": 9,
                    "updated": "2026-12-01T00:00:00Z"
                },
                {
                    "id": "github.com/QYCottage/BedrockTools",
                    "name": "BedrockTools duplicate",
                    "owner": "QYCottage",
                    "side": ["client"],
                    "platform": ["android-arm64"],
                    "downloads": 1
                },
                {
                    "id": "not a module path",
                    "name": "bad",
                    "side": ["client"],
                    "platform": ["android-arm64"]
                }
            ]
        })
    }

    /// 真实 v5 详情的字段形态：现代 lip.toml（format 4）+ 旧 tooth.json（format 3）。
    fn sample_detail() -> Value {
        serde_json::json!({
            "url": "https://levimc.org/mods/github.com/QYCottage/BedrockTools/",
            "id": "github.com/QYCottage/BedrockTools",
            "name": "BedrockTools",
            "description": "Utility, HUD, player, and visual modules.",
            "owner": "QYCottage",
            "logo": "https://raw.githubusercontent.com/QYCottage/BedrockTools/main/icon.png",
            "repository": "https://github.com/QYCottage/BedrockTools",
            "stars": 64,
            "downloads": 51977,
            "updated": "2026-12-09T18:11:37Z",
            "side": ["client"],
            "platform": ["android-arm64"],
            "gameVersions": [],
            "games": {},
            "tags": ["utility", "hud"],
            "versions": [
                {
                    "version": "1.5.16",
                    "prerelease": false,
                    "released": "2026-12-09T18:11:37Z",
                    "releaseUrl": "https://github.com/QYCottage/BedrockTools/releases/tag/v1.5.16",
                    "manifestUrl": "https://github.com/QYCottage/BedrockTools/blob/v1.5.16/lip.toml",
                    "format": 4,
                    "variants": {
                        "": [
                            { "side": "client", "platform": "android-arm64", "deps": {} },
                            { "side": "client", "platform": "win-x64", "deps": { "github.com/LiteLDev/LeviLamina": "26.*" } }
                        ]
                    },
                    "games": {},
                    "deeplinks": { "": { "client": "levimc://install/github.com/QYCottage/BedrockTools?version=1.5.16&side=client" } }
                },
                {
                    "version": "1.0.0",
                    "prerelease": false,
                    "released": "2026-01-02T00:00:00Z",
                    "releaseUrl": "https://github.com/QYCottage/BedrockTools/releases/tag/v1.0.0",
                    "manifestUrl": "https://github.com/QYCottage/BedrockTools/blob/v1.0.0/tooth.json",
                    "variants": {
                        "client": [
                            { "side": "client", "platform": "android-arm64", "deps": { "github.com/LiteLDev/LeviLamina#client": "26.*" } }
                        ]
                    },
                    "games": { "client": ["1.21.0"] }
                },
                {
                    "version": "0.9.0",
                    "prerelease": false,
                    "released": "2025-12-01T00:00:00Z",
                    "releaseUrl": "https://github.com/QYCottage/BedrockTools/releases/tag/v0.9.0",
                    "manifestUrl": "https://github.com/QYCottage/BedrockTools/blob/v0.9.0/lip.toml",
                    "format": 4,
                    "variants": {
                        "": [ { "side": "client", "platform": "win-x64", "deps": {} } ]
                    },
                    "games": {}
                },
                {
                    "version": "0.8.0",
                    "prerelease": false,
                    "released": "2025-11-01T00:00:00Z",
                    "releaseUrl": "https://github.com/QYCottage/BedrockTools/releases/tag/v0.8.0",
                    "manifestUrl": "https://github.com/QYCottage/BedrockTools/blob/v0.8.0/tooth.json",
                    "variants": {
                        "": [ { "side": "server", "platform": "android-arm64", "deps": {} } ]
                    },
                    "games": {}
                }
            ]
        })
    }

    #[test]
    fn android_v5_index_keeps_only_client_android_and_skips_loader() {
        let catalog = parse_index(&sample_index());
        assert_eq!(catalog.mods.len(), 1, "只有 client + android-arm64 且非加载器的一条应保留");
        let item = &catalog.mods[0];
        assert_eq!(item.id, "github.com/QYCottage/BedrockTools");
        assert_eq!(item.name, "BedrockTools");
        assert_eq!(item.author, "QYCottage");
        assert_eq!(item.download_count, 51977);
        assert_eq!(item.updated, "2026-12-09T18:11:37Z");
        assert_eq!(item.tags, vec!["utility".to_string(), "hud".to_string(), "visual".to_string()]);
        assert_eq!(item.homepage_url.as_deref(), Some("https://github.com/QYCottage/BedrockTools"));
        // win-x64 包、server-only 包、LeviLamina 与非法 id 都不得进入安卓目录。
        assert!(!catalog.mods.iter().any(|m| m.id.contains("LegacyScriptEngine")));
        assert!(!catalog.mods.iter().any(|m| m.id.contains("CALL")));
        assert!(!catalog.mods.iter().any(|m| m.id.contains("LeviLamina")));
    }

    #[test]
    fn android_v5_index_validation_gates_cache() {
        assert!(index_json_valid(&sample_index()));
        assert!(!index_json_valid(&serde_json::json!({ "mods": [] })));
        assert!(!index_json_valid(&serde_json::json!({ "mods": [{ "name": "x" }] })));
        assert!(!index_json_valid(&serde_json::json!("<html>404</html>")));
    }

    #[test]
    fn android_v5_detail_filters_win_only_versions_and_folds_legacy_client_variant() {
        let detail =
            parse_detail(&sample_detail(), "github.com/QYCottage/BedrockTools").expect("应有安卓版本");
        assert_eq!(detail.name, "BedrockTools");
        assert_eq!(detail.author, "QYCottage");
        assert_eq!(detail.repo_url.as_deref(), Some("https://github.com/QYCottage/BedrockTools"));
        assert_eq!(
            detail.versions.iter().map(|v| v.version.as_str()).collect::<Vec<_>>(),
            vec!["1.5.16", "1.0.0"],
            "只有 win-x64 / server 条目的版本必须被丢弃"
        );
        let modern = &detail.versions[0];
        assert_eq!(modern.variant, "");
        assert!(modern.dependencies.is_empty());
        let legacy = &detail.versions[1];
        assert_eq!(legacy.variant, "", "旧 client 变体应折叠进默认变体");
        assert_eq!(legacy.minecraft_range, None);
        assert_eq!(legacy.dependencies.len(), 1);
        assert_eq!(
            legacy.dependencies[0].ref_id,
            "lla:github.com/LiteLDev/LeviLamina"
        );
        assert_eq!(legacy.dependencies[0].kind, "required");
    }

    #[test]
    fn android_v5_detail_without_android_entry_is_rejected() {
        let win_only = serde_json::json!({
            "id": "github.com/LiteLDev/LegacyScriptEngine",
            "name": "LegacyScriptEngine",
            "versions": [{
                "version": "1.0.0",
                "format": 4,
                "variants": { "": [{ "side": "client", "platform": "win-x64", "deps": {} }] }
            }]
        });
        assert!(parse_detail(&win_only, "github.com/LiteLDev/LegacyScriptEngine").is_err());
    }

    #[test]
    fn android_market_uses_android_range_not_shared_release_versions() {
        let raw = serde_json::json!({
            "version": "26.70.4", "format": 4, "games": {"client": ["1.26.60", "1.26.70"]},
            "variants": {"": [
                {"side": "client", "platform": "win-x64", "deps": {(MINECRAFT_DEP): "1.26.60"}},
                {"side": "client", "platform": "android-arm64", "deps": {(MINECRAFT_DEP): ">=1.26.70 <1.26.80"}}
            ]}
        });
        let doc = parse_version_doc(&raw).unwrap();
        let range = minecraft_dependency(&doc.variants[""][0].deps);
        assert_eq!(range.as_deref(), Some(">=1.26.70 <1.26.80"));
        assert!(require_android_range(range.as_deref(), "1.26.71.1").is_ok());
        assert!(require_android_range(range.as_deref(), "1.26.60").is_err());
        assert!(require_android_range(range.as_deref(), "1.26.80.1").is_err());
        assert!(require_android_range(Some("<=1.26.70"), "1.26.70.1").is_err());
        assert!(require_android_range(Some("nonsense"), "1.26.71.1").is_err());
    }

    #[test]
    fn android_market_preserves_real_package_contracts() {
        for (name, version, patterns, mc) in [
            ("bedrock_sodium", "1.0.7", serde_json::json!(["1.26.7*"]), "1.26.71.1"),
            ("Freecam", "4.3.0", serde_json::json!(["1.26.70*"]), "1.26.70.3"),
            ("MoreInfo", "1.1.0", serde_json::json!(["1.26.70.3", "1.26.71.1"]), "1.26.71.1"),
            ("LeviBoost", "0.2.1", serde_json::json!(["1.26.*"]), "1.26.71.1"),
            ("LHolo", "26.70.4", serde_json::json!(["1.26.7*", "26.7*"]), "1.26.71.1"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let manifest = serde_json::json!({
                "type": MOD_TYPE, "name": name, "version": version, "entry": "mod.so",
                "author": "publisher", "minecraft_versions": patterns, "custom": true
            });
            let archive = write_levipack(root.path(), &manifest.to_string(), &[("mod.so", b"ELF")]);
            let target = root.path().join("installed");
            let mut display = display();
            display.minecraft_versions.clear();
            install_archive_with_evidence(&archive, &target, &display, None, ManifestTypePolicy::Preserve,
                Some(MarketInstallCheck { version: mc, range: None })).unwrap();
            let actual: Value = serde_json::from_slice(&std::fs::read(target.join(MANIFEST_FILE)).unwrap()).unwrap();
            assert_eq!(actual, manifest);
        }
    }

    #[test]
    fn android_market_rejects_bad_update_before_replacing_disabled_install() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("installed");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("manifest.json.close"), b"previous").unwrap();
        for (kind, versions, code) in [
            (MOD_TYPE, serde_json::json!(["1.26.70*"]), ERR_LLA_INCOMPATIBLE),
            (MOD_TYPE, serde_json::json!([true]), ERR_LLA_BAD_ARCHIVE),
            ("other-type", serde_json::json!(["1.26.71.1"]), ERR_LLA_BAD_ARCHIVE),
        ] {
            let manifest = serde_json::json!({"type": kind, "minecraft_versions": versions});
            let archive = write_levipack(root.path(), &manifest.to_string(), &[("mod.so", b"ELF")]);
            let mut display = display();
            display.minecraft_versions.clear();
            let err = install_archive_with_evidence(&archive, &target, &display, None, ManifestTypePolicy::Preserve,
                Some(MarketInstallCheck { version: "1.26.71.1", range: None })).unwrap_err();
            assert_eq!(err.0, code);
            assert_eq!(std::fs::read(target.join("manifest.json.close")).unwrap(), b"previous");
        }
    }

    #[test]
    fn android_market_archive_patterns_match_loader_syntax() {
        assert!(market_package_supports(&["1.26.x"], "1.26.71.1"));
        assert!(market_package_supports(&[">=1.26.70 <1.26.80;1.27.0"], "1.27.0"));
        assert!(!market_package_supports(&["1.26.x0"], "1.26.0"));
        assert!(!market_package_supports(&["1.26.70.3"], "1.26.70.4"));
    }

    /// 构造一个最小可安装的 `.levipack`（zip）：`manifest.json` + 唯一 `.so`。
    fn write_levipack(root: &Path, manifest: &str, entries: &[(&str, &[u8])]) -> PathBuf {
        std::fs::create_dir_all(root).unwrap();
        let path = root.join("mod.levipack");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options: zip::write::FileOptions<'_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(MANIFEST_FILE, options).unwrap();
        std::io::Write::write_all(&mut zip, manifest.as_bytes()).unwrap();
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            std::io::Write::write_all(&mut zip, bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "copper_lla_{tag}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn display() -> ModDisplay {
        ModDisplay {
            name: "ChickPet".into(),
            author: "someone".into(),
            version: "1.0.0".into(),
            minecraft_versions: vec!["1.21.*".into()],
        }
    }

    #[test]
    fn install_unpacks_levipack_into_mod_dir() {
        let base = temp_dir("install_ok");
        let archive = write_levipack(
            &base,
            r#"{"type":"preload-native","name":"old","entry":"libchick.so"}"#,
            &[("libchick.so", b"\x7fELF"), ("config/config.json", b"{}")],
        );
        let target = base.join("mods").join("chickpet");

        install_archive(&archive, &target, &display()).expect("应安装成功");

        assert!(target.join("manifest.json").is_file());
        assert!(target.join("libchick.so").is_file());
        assert!(target.join("config").join("config.json").is_file());

        // manifest 被规范化：名称 / 作者 / 版本 / MC 版本来自目录条目。
        let raw = std::fs::read(target.join("manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(manifest["type"], MOD_TYPE);
        assert_eq!(manifest["name"], "ChickPet");
        assert_eq!(manifest["author"], "someone");
        assert_eq!(manifest["version"], "1.0.0");
        assert_eq!(manifest["entry"], "libchick.so");
        assert_eq!(manifest["minecraft_versions"][0], "1.21.*");

        // 暂存目录不得残留。
        assert!(!target.parent().unwrap().join(".chickpet.new").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_keep_type_preserves_manifest_type_and_inspect_reads_metadata() {
        let base = temp_dir("keep_type");
        let manifest = r#"{"type":"mcmod","name":"ChickPet","author":"someone","version":"1.0.0","entry":"libchick.so","minecraft_versions":["1.21.*"]}"#;
        let archive = write_levipack(&base, manifest, &[("libchick.so", b"\x7fELF")]);

        let info = inspect_mod_archive(&archive).expect("预检应通过");
        assert_eq!(info.name, "ChickPet");
        assert_eq!(info.entry, "libchick.so");
        assert_eq!(info.manifest_type, "mcmod");
        assert_eq!(info.minecraft_versions, vec!["1.21.*".to_string()]);

        let target = base.join("mods").join("chickpet");
        install_archive_keep_type(&archive, &target, &display()).expect("应安装成功");
        let raw = std::fs::read(target.join("manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(manifest["type"], "mcmod", "`.mcmod` 应保留清单类型");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn github_release_asset_requires_matching_url_and_checksum() {
        let direct = reqwest::Url::parse(
            "https://github.com/TANGY009/AnvilUncapped/releases/download/v1.1.2/AnvilUncapped.levipack",
        ).unwrap();
        assert_eq!(
            github_release_api(&direct).unwrap().as_str(),
            "https://api.github.com/repos/TANGY009/AnvilUncapped/releases/tags/v1.1.2",
        );
        let expected = "38f688853b6a20a67131bf848d81259cd6a745ddd4bf1e605e84ca03e2a44a3e";
        let metadata = serde_json::json!({"assets": [
            { "id": 1, "browser_download_url": direct.as_str() },
            { "id": 2, "browser_download_url": direct.as_str(), "digest": "sha256:other" },
            { "id": 3, "browser_download_url": "https://example.com/asset", "digest": format!("sha256:{expected}") },
            { "id": 4, "browser_download_url": direct.as_str(), "digest": format!("sha256:{expected}") },
        ]});
        assert_eq!(github_release_asset_id(&metadata, &direct, expected), Some(4));
        assert_eq!(github_release_asset_id(&metadata, &direct, "different"), None);
        let foreign = reqwest::Url::parse("https://github.com.example.org/a/b/releases/download/tag/file.zip").unwrap();
        assert!(github_release_api(&foreign).is_none());
    }

    #[test]
    fn install_places_nested_manifest_at_loader_root() {
        let base = tempfile::tempdir().unwrap();
        let archive = base.path().join("wrapped.levipack");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            ("AnvilUncapped/manifest.json", &br#"{"entry":"libAnvilUncapped.so"}"#[..]),
            ("AnvilUncapped/libAnvilUncapped.so", &b"\x7fELF"[..]),
            ("AnvilUncapped/icon.png", &b"icon"[..]),
        ] {
            zip.start_file(name, options).unwrap();
            std::io::Write::write_all(&mut zip, bytes).unwrap();
        }
        zip.finish().unwrap();
        let target = base.path().join("mods").join("anviluncapped");
        install_archive(&archive, &target, &display()).unwrap();
        assert!(target.join("manifest.json").is_file());
        assert!(target.join("libAnvilUncapped.so").is_file());
        assert!(target.join("icon.png").is_file());
        assert!(!target.join("AnvilUncapped").exists());
        assert_eq!(std::fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn install_generates_manifest_for_bare_library_and_preserves_disabled_state() {
        let base = tempfile::tempdir().unwrap();
        let asset = base.path().join("raw.so");
        std::fs::write(&asset, b"\x7fELF").unwrap();
        let target = base.path().join("mods").join("raw");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("manifest.json.close"), b"{}").unwrap();

        install_archive(&asset, &target, &display()).unwrap();
        assert!(!target.join(MANIFEST_FILE).exists());
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(target.join("manifest.json.close")).unwrap(),
        ).unwrap();
        assert_eq!(manifest["type"], MOD_TYPE);
        assert_eq!(manifest["entry"], "libmodule.so");
        assert_eq!(std::fs::read(target.join("libmodule.so")).unwrap(), b"\x7fELF");
    }

    #[test]
    fn install_overwrites_existing_mod() {
        let base = temp_dir("install_overwrite");
        let target = base.join("mods").join("chickpet");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("manifest.json"), "{}").unwrap();
        std::fs::write(target.join("stale.txt"), "old").unwrap();

        let archive = write_levipack(
            &base,
            r#"{"entry":"libchick.so"}"#,
            &[("libchick.so", b"\x7fELF")],
        );
        install_archive(&archive, &target, &display()).expect("更新应成功");

        assert!(target.join("libchick.so").is_file());
        // 更新语义是整体替换，不是合并。
        assert!(!target.join("stale.txt").exists());
        assert!(!target.parent().unwrap().join(".chickpet.bak").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_rejects_archive_without_so() {
        let base = temp_dir("install_noso");
        let archive = write_levipack(&base, r#"{"entry":"libx.so"}"#, &[]);
        let target = base.join("mods").join("chickpet");

        let error = install_archive(&archive, &target, &display()).unwrap_err();
        assert_eq!(error.0, ERR_LLA_BAD_ARCHIVE);
        // 失败不得留下半成品目录或暂存目录。
        assert!(!target.exists());
        assert!(!target.parent().unwrap().join(".chickpet.new").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_rejects_archive_without_manifest() {
        let base = temp_dir("install_nomanifest");
        let archive = write_levipack(&base, "{}", &[("libx.so", b"\x7fELF")]);
        // 把 manifest 换成一个非manifest 的文件，模拟结构不合法的包。
        let file = std::fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options: zip::write::FileOptions<'_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("readme.txt", options).unwrap();
        std::io::Write::write_all(&mut zip, b"hi").unwrap();
        zip.start_file("libx.so", options).unwrap();
        std::io::Write::write_all(&mut zip, b"\x7fELF").unwrap();
        zip.finish().unwrap();

        let target = base.join("mods").join("chickpet");
        let error = install_archive(&archive, &target, &display()).unwrap_err();
        assert_eq!(error.0, ERR_LLA_BAD_ARCHIVE);
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_rejects_ambiguous_entry() {
        let base = temp_dir("install_ambig");
        // 两个 `.so` 且 manifest.entry 指向不存在的文件 → 无法确定入口。
        let archive = write_levipack(
            &base,
            r#"{"entry":"missing.so"}"#,
            &[("liba.so", b"\x7fELF"), ("libb.so", b"\x7fELF")],
        );
        let target = base.join("mods").join("chickpet");
        let error = install_archive(&archive, &target, &display()).unwrap_err();
        assert_eq!(error.0, ERR_LLA_BAD_ARCHIVE);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_keeps_original_on_failure() {
        let base = temp_dir("install_rollback");
        let target = base.join("mods").join("chickpet");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("manifest.json"), r#"{"name":"keep"}"#).unwrap();

        // 非 zip 内容：解包阶段即判定为坏归档。
        let archive = write_levipack(&base, "{}", &[]);
        std::fs::write(&archive, b"not a zip at all").unwrap();

        let error = install_archive(&archive, &target, &display()).unwrap_err();
        assert_eq!(error.0, ERR_LLA_BAD_ARCHIVE);
        // 原目录必须完好无损。
        assert!(target.join("manifest.json").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn android_v5_lip_manifest_selects_android_mcmod() {
        let environment = Environment::new(CLIENT_SIDE, ANDROID_PLATFORM);
        let text = r#"format = 4
id = "github.com/LiteLDev/Arke"
version = "0.2.0"

[info]
name = "Arke"
description = "Shaders"
tags = ["visual", "shader"]
logo = "https://raw.githubusercontent.com/LiteLDev/Arke/main/assets/ARKE_logo.png"

[[variants.""]]
side = "client"
platform = "win-x64"

[[variants."".assets]]
type = "zip"
urls = ["https://github.com/LiteLDev/Arke/releases/download/v{{version}}/Arke-client-windows-x64.zip"]
place = [{ src = "arke/", dest = "mods/arke/" }]

[[variants.""]]
side = "client"
platform = "android-arm64"

[[variants."".assets]]
type = "mcmod"
urls = ["https://github.com/LiteLDev/Arke/releases/download/v{{version}}/Arke-client-android-arm64.mcmod"]
"#;
        let file = parse_manifest_text(text, &environment).expect("lip.toml 应可解析");
        let asset = select_asset(&file, "", &environment).expect("应命中安卓资产");
        assert_eq!(asset.kind, "mcmod");
        assert_eq!(asset.filename, "Arke-client-android-arm64.mcmod");
        assert_eq!(
            asset.url,
            "https://github.com/LiteLDev/Arke/releases/download/v0.2.0/Arke-client-android-arm64.mcmod"
        );
        assert!(!asset.url.contains("windows"), "win-x64 资产不得被选中");
    }

    #[test]
    fn android_v5_lip_manifest_rejects_placement_zip() {
        let environment = Environment::new(CLIENT_SIDE, ANDROID_PLATFORM);
        let text = r#"format = 4
id = "github.com/example/Placed"
version = "1.0.0"

[info]
name = "Placed"
description = "layout zip"

[[variants.""]]
side = "client"
platform = "android-arm64"

[[variants."".assets]]
type = "zip"
urls = ["https://github.com/example/Placed/releases/download/v{{version}}/Placed.zip"]
place = [{ src = "mods/", dest = "mods/" }]
"#;
        let file = parse_manifest_text(text, &environment).expect("lip.toml 应可解析");
        assert!(
            select_asset(&file, "", &environment).is_none(),
            "带 place 的 zip 依赖桌面布局展开，安卓端不能当可解包归档"
        );
    }

    #[test]
    fn android_v5_tooth_manifest_renders_templates() {
        let environment = Environment::new(CLIENT_SIDE, ANDROID_PLATFORM);
        let text = r#"{
  "format_version": 3,
  "format_uuid": "289f771f-2c9a-4d73-9f3f-8492495a924d",
  "tooth": "github.com/RealBatu20/Example",
  "version": "1.2.0",
  "info": { "name": "Example", "description": "legacy android mod" },
  "variants": [
    {
      "label": "client",
      "platform": "android-arm64",
      "assets": [
        {
          "type": "zip",
          "urls": ["https://github.com/{{tooth}}/releases/download/v{{version}}/Example.mcmod"]
        }
      ]
    }
  ]
}"#;
        let file = parse_manifest_text(text, &environment).expect("tooth.json 应可解析");
        let asset = select_asset(&file, "", &environment).expect("折叠后应命中 client 变体");
        assert_eq!(asset.kind, "zip");
        assert_eq!(asset.filename, "Example.mcmod");
        assert_eq!(
            asset.url,
            "https://github.com/RealBatu20/Example/releases/download/v1.2.0/Example.mcmod"
        );
    }

    #[test]
    fn android_v5_manifest_url_conversion() {
        assert_eq!(
            github_blob_to_raw("https://github.com/QYCottage/BedrockTools/blob/v1.5.16/lip.toml")
                .as_deref(),
            Some("https://raw.githubusercontent.com/QYCottage/BedrockTools/v1.5.16/lip.toml")
        );
        assert!(github_blob_to_raw(
            "https://example.com/QYCottage/BedrockTools/blob/v1.5.16/lip.toml"
        )
        .is_none());
        assert!(github_blob_to_raw(
            "https://github.com/QYCottage/BedrockTools/raw/v1.5.16/lip.toml"
        )
        .is_none());

        let release = DetailVersion {
            version: "0.2.0".to_string(),
            released: String::new(),
            prerelease: false,
            manifest_url: None,
            release_url: Some(
                "https://github.com/LiteLDev/Arke/releases/tag/v0.2.0".to_string(),
            ),
            format: Some(4),
            minecraft_range: None,
            variant: String::new(),
            dependencies: Vec::new(),
        };
        assert_eq!(
            raw_manifest_url(&release).as_deref(),
            Some("https://raw.githubusercontent.com/LiteLDev/Arke/v0.2.0/lip.toml")
        );
        let legacy = DetailVersion {
            format: None,
            ..release
        };
        assert_eq!(
            raw_manifest_url(&legacy).as_deref(),
            Some("https://raw.githubusercontent.com/LiteLDev/Arke/v0.2.0/tooth.json")
        );
    }

    #[test]
    fn android_v5_mod_dir_name_is_stable_and_safe() {
        assert_eq!(mod_dir_name("chickpet").as_deref(), Some("chickpet"));
        assert_eq!(
            mod_dir_name("github.com/QYCottage/BedrockTools").as_deref(),
            Some("qycottage-bedrocktools")
        );
        assert!(mod_dir_name("not a module path").is_none());
        let long = format!("github.com/{}/{}", "a".repeat(40), "b".repeat(40));
        let first = mod_dir_name(&long).expect("超长 id 也应得到目录名");
        assert!(valid_mod_id(&first));
        assert_eq!(first.len(), MOD_ID_MAX_LEN);
        assert_eq!(
            Some(first.clone()),
            mod_dir_name(&long),
            "目录名必须跨调用稳定，否则升级会装出第二个目录"
        );
    }

    #[test]
    fn mod_id_pattern_matches_reference() {
        assert!(valid_mod_id("chickpet"));
        assert!(valid_mod_id("4d-skin.v2_1"));
        assert!(!valid_mod_id("ChickPet"));
        assert!(!valid_mod_id("-leading"));
        assert!(!valid_mod_id(""));
        assert!(!valid_mod_id(&"a".repeat(65)));
    }

    #[test]
    fn sha256_must_be_64_hex() {
        assert!(valid_sha256(&"A1".repeat(32)));
        assert!(!valid_sha256(&"a".repeat(63)));
        assert!(!valid_sha256(&"z".repeat(64)));
    }

    #[test]
    fn minecraft_version_patterns() {
        assert!(matches_minecraft_version("1.21.130.20", "1.21.130.20"));
        assert!(!matches_minecraft_version("1.21.130.20", "1.21.130.21"));

        assert!(matches_minecraft_version("1.21.*", "1.21.130.20"));
        assert!(!matches_minecraft_version("1.21.*", "1.22.0.1"));

        // 完整段位的 `X` 语义等同 `\d+`（一位或多位），与参考实现一致。
        assert!(matches_minecraft_version("1.21.X", "1.21.130"));
        assert!(matches_minecraft_version("1.21.X", "1.21.5"));
        assert!(matches_minecraft_version("1.21.x.0", "1.21.5.0"));

        // 段内（非完整段位）的 `X` 语义等同 `\d`，只吃一位。
        assert!(matches_minecraft_version("1.2X.0", "1.21.0"));
        assert!(!matches_minecraft_version("1.2X.0", "1.211.0"));

        assert!(matches_minecraft_version(">=1.20.0", "1.21.130.20"));
        assert!(!matches_minecraft_version(">=1.22.0", "1.21.130.20"));
        assert!(matches_minecraft_version(">=26.51.0", "26.51.0"));

        assert!(!matches_minecraft_version("", "1.21.0"));
        assert!(!matches_minecraft_version("1.21.0", ""));
    }

    /// 真实 URL 单点验收（默认忽略）：
    /// cargo test -p copper-core --lib real_levimc_v5_android_catalog_parses -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "network: levimc.org + raw.githubusercontent.com"]
    async fn real_levimc_v5_android_catalog_parses() {
        let client = super::super::http::client();
        let index: Value = client
            .get(INDEX_URL)
            .timeout(CATALOG_REQUEST_TIMEOUT)
            .send()
            .await
            .expect("索引请求应成功")
            .error_for_status()
            .expect("索引状态码应正常")
            .json()
            .await
            .expect("索引应是 JSON");
        assert!(index_json_valid(&index), "真实索引应通过结构校验");
        let catalog = parse_index(&index);
        assert!(
            catalog
                .mods
                .iter()
                .any(|item| item.id == "github.com/QYCottage/BedrockTools"),
            "安卓目录应包含 BedrockTools，实际 {} 条",
            catalog.mods.len()
        );
        assert!(
            catalog
                .mods
                .iter()
                .all(|item| !item.id.contains("LegacyScriptEngine")),
            "只有 win-x64 的包不得进入安卓目录"
        );

        let url = detail_url("github.com/QYCottage/BedrockTools").expect("详情地址");
        let detail: Value = client
            .get(&url)
            .timeout(CATALOG_REQUEST_TIMEOUT)
            .send()
            .await
            .expect("详情请求应成功")
            .error_for_status()
            .expect("详情状态码应正常")
            .json()
            .await
            .expect("详情应是 JSON");
        let parsed = parse_detail(&detail, "github.com/QYCottage/BedrockTools")
            .expect("BedrockTools 应有安卓版本");
        let version = parsed.versions.first().expect("至少一个安卓版本");
        let manifest = raw_manifest_url(version).expect("应能定位到清单");
        assert!(
            manifest.starts_with("https://raw.githubusercontent.com/"),
            "清单应转换为 raw 地址，实际 {manifest}"
        );

        let environment = Environment::new(CLIENT_SIDE, ANDROID_PLATFORM);
        let text = fetch_text(&manifest).await.expect("清单应可下载");
        let file = parse_manifest_text(&text, &environment).expect("清单应可解析");
        let asset = select_asset(&file, &version.variant, &environment).expect("应有安卓直链资产");
        assert!(
            asset.url.starts_with("https://github.com/"),
            "直链应是 GitHub Release 资产，实际 {}",
            asset.url
        );
        assert!(
            asset.filename.ends_with(".mcmod"),
            "安卓资产应是 mcmod 归档，实际 {}",
            asset.filename
        );
        println!(
            "real v5: {} {} -> {} ({})",
            parsed.id, version.version, asset.filename, asset.url
        );
    }

    #[test]
    fn sanitize_relative_rejects_traversal() {
        assert_eq!(sanitize_relative("a/b.so").as_deref(), Some("a/b.so"));
        assert_eq!(sanitize_relative("./a.so").as_deref(), Some("a.so"));
        assert!(sanitize_relative("../evil.so").is_none());
        assert!(sanitize_relative("a/../../evil.so").is_none());
        assert!(sanitize_relative("").is_none());
    }

    #[test]
    fn normalize_entry_path_rejects_absolute() {
        assert_eq!(
            normalize_entry_path("lib\\a.so").as_deref(),
            Some("lib/a.so")
        );
        assert!(normalize_entry_path("/abs/a.so").is_none());
        assert!(normalize_entry_path("a/../../b.so").is_none());
    }

    #[test]
    fn mod_id_roundtrip() {
        assert_eq!(parse_mod_id("lla:chickpet"), Some("chickpet"));
        assert_eq!(parse_mod_id("lip:owner/repo"), None);
        assert_eq!(parse_mod_id("lla:"), None);
    }

    #[test]
    fn release_type_detects_prerelease() {
        assert_eq!(release_type_of("1.0.0"), "release");
        assert_eq!(release_type_of("26.10.0-rc.1"), "alpha");
        assert_eq!(release_type_of("1.0.0-beta2"), "beta");
    }

    #[test]
    fn https_field_rejects_insecure() {
        let raw = serde_json::json!({ "a": "http://e.com/x", "b": "https://e.com/y", "c": "//e.com" });
        assert!(https_field(&raw, "a").is_none());
        assert_eq!(https_field(&raw, "b").as_deref(), Some("https://e.com/y"));
        assert!(https_field(&raw, "c").is_none());
    }

    #[test]
    fn asset_name_suffix_gate() {
        assert!(valid_asset_name("a.mcmod"));
        assert!(valid_asset_name("a.levipack"));
        assert!(valid_asset_name("a.ZIP"));
        assert!(valid_asset_name("libx.so"));
        assert!(!valid_asset_name("a.exe"));
        assert!(!valid_asset_name("a.tar.gz"));
    }

    #[test]
    fn version_compare_missing_segments_are_zero() {
        assert_eq!(compare_minecraft_versions("1.21", "1.21.0"), Some(0));
        assert_eq!(compare_minecraft_versions("1.21.1", "1.21"), Some(1));
        assert_eq!(compare_minecraft_versions("1.20", "1.21"), Some(-1));
        assert_eq!(compare_minecraft_versions("1.x", "1.21"), None);
    }
}
