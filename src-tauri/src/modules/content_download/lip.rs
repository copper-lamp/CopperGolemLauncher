//! 桌面 LL 模组目录：LeviMC v5 索引与按包详情。
//! 目录只提供元数据；安装仍由内置 LIP 从仓库读取清单和资产。

use std::collections::HashMap;

use serde_json::Value;

use crate::error::KernelError;
use crate::state::KernelContext;

use super::model::{
    normalize_sort, ContentDependency, ContentDetail, ContentFile, ContentItem, ContentListPage,
    ContentListQuery, PAGE_SIZE, SOURCE_LIP, SORT_DOWNLOADS_ASC, SORT_NAME_ASC, TYPE_LL_MOD,
};

const INDEX_URL: &str = "https://levimc.org/api/v5/mods/index.json";
/// 索引缓存 TTL（秒）。
const INDEX_TTL_SECS: u64 = 3600;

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

/// 公共目录：代理与直连错峰竞速，只有完整、可解析的目录能获胜。
async fn fetch_json<T: Send + 'static>(url: reqwest::Url, validate: impl Fn(&Value) -> Result<T, KernelError> + Clone + Send + Sync + 'static) -> Result<Value, KernelError> {
    let mut tasks = tokio::task::JoinSet::new();
    for (index, (_, client)) in crate::services::http_client::public_transports().into_iter().enumerate() {
        let url = url.clone();
        let validate = validate.clone();
        tasks.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(index as u64 * 400)).await;
            tokio::time::timeout(std::time::Duration::from_secs(8), async {
                let mut response = client.get(url).send().await?.error_for_status()?;
                let mut body = Vec::new();
                while let Some(chunk) = response.chunk().await? {
                    if body.len() + chunk.len() > INDEX_MAX_BYTES {
                        return Err(KernelError::Module("levimc_v5_too_large".into()));
                    }
                    body.extend_from_slice(&chunk);
                }
                let raw: Value = serde_json::from_slice(&body)?;
                validate(&raw)?;
                Ok::<_, KernelError>(raw)
            }).await.map_err(|_| KernelError::Config("LIP 目录请求超时".into()))?
        });
    }
    let mut errors = Vec::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(Ok(raw)) => return Ok(raw),
            Ok(Err(error)) => errors.push(error.to_string()),
            Err(error) => errors.push(error.to_string()),
        }
    }
    Err(KernelError::Config(format!("LIP 目录不可达：{}", errors.join("；"))))
}

async fn index(kernel: &KernelContext) -> Result<IndexData, KernelError> {
    let root = kernel.paths().cache_dir();
    let raw = crate::services::metadata_cache::load_background(
        &root, INDEX_CACHE_KEY, INDEX_TTL_SECS, || fetch_json(INDEX_URL.parse().expect("static index URL"), parse_valid_index),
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

/// 详情：identifier → 版本文件 + 依赖。
pub async fn detail(_kernel: &KernelContext, identifier: &str) -> Result<ContentDetail, KernelError> {
    let base = identifier.split('#').next().unwrap_or(identifier);
    let key = if base.split('/').count() == 2 { format!("github.com/{base}") } else { base.to_owned() };
    if crate::services::loader_catalog::is_levilamina_identifier(&key) {
        return Err(KernelError::InvalidArgument(super::LEVILAMINA_MANAGED_ERROR.into()));
    }
    let url = detail_url(&key).ok_or_else(|| KernelError::InvalidArgument(format!("无效的 LIP 包：{key}")))?;
    let cache_key = format!("content/lip/desktop-v5-detail/{}", key.to_ascii_lowercase());
    let expected = key.clone();
    let raw = crate::services::metadata_cache::load_background(
        &_kernel.paths().cache_dir(), &cache_key, INDEX_TTL_SECS,
        move || fetch_json(url, move |raw| validate_detail(raw, &expected)),
    ).await?;
    validate_detail(&raw, &key)?;
    let pkg = package_row(&raw).ok_or_else(|| KernelError::InvalidArgument(format!("无效的 LIP 包：{key}")))?;
    let mut item = package_to_item(&pkg);
    let platform = crate::services::lip_engine::Environment::current().platform;
    let mut files: Vec<ContentFile> = Vec::new();
    for release in raw["versions"].as_array().into_iter().flatten() {
        let vers = text(release, "version");
        if semver::Version::parse(vers).is_err() { continue; }
        let Some(variants) = release.get("variants").and_then(Value::as_object) else { continue; };
        for (variant, entries) in variants {
            let Some(entry) = entries.as_array().into_iter().flatten()
                .find(|entry| text(entry, "side") == "client" && text(entry, "platform") == platform) else { continue; };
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
            let game_versions = strings(release.pointer("/games/client")).map(str::to_owned).collect();
            files.push(ContentFile {
                id: format!("lip-f:{key}:{}:{vers}", variant),
                version: vers.into(),
                filename: format!("{key}@{vers}"),
                // lip 无直链，交由安装流程处理。
                download_url: String::new(),
                size: 0,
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
    if let Some(file) = files.first() { item.latest_version = file.version.clone(); }
    let mut game_versions: Vec<String> = files.iter().flat_map(|file| file.game_versions.iter().cloned()).collect();
    game_versions.sort_by(|a, b| {
        let parts = |value: &str| value.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
        parts(b).cmp(&parts(a)).then_with(|| b.cmp(a))
    });
    game_versions.dedup();

    Ok(ContentDetail {
        item,
        project_url: infer_project_url(&pkg.identifier),
        repo_url: infer_project_url(&pkg.identifier),
        authors: {
            let mut a = Vec::new();
            if !pkg.author.is_empty() {
                a.push(pkg.author.clone());
            }
            a
        },
        files,
        game_versions,
        pack: None,
    })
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
    let Ok(resp) = super::http::client().get(url).timeout(README_REQUEST_TIMEOUT).send().await else {
        return Fetched::Unreachable;
    };
    classify_text_response(resp.status(), resp.text().await.ok())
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

fn infer_project_url(identifier: &str) -> Option<String> {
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