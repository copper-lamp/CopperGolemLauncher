//! 内容下载模块 · LIP 提供器（LL 模组）。
//!
//! 数据源为 lipr 索引导 `https://lipr.levimc.org/levilauncher.json`（与 LeviLauncher 一致）。
//! 该索引仅提供**元数据**（包信息、variants、各版本及版本依赖），不含每版本的直链下载
//! 地址。因此：
//! - 列表 / 详情 / 依赖展示可完整提供；
//! - 「下载」需借助用户预装的 lip（BDS 环境）执行安装，模块提供 lip 环境探测与安装命令，
//!   不伪造直链。
//!
//! 索引整体拉取并缓存（TTL），列表在内存中按关键字 / 页码分页。

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use crate::error::KernelError;
use crate::state::KernelContext;

use super::model::{
    normalize_sort, ContentDependency, ContentDetail, ContentFile, ContentItem, ContentListPage,
    ContentListQuery, PAGE_SIZE, SOURCE_LIP, SORT_DOWNLOADS_ASC, SORT_NAME_ASC, TYPE_LL_MOD,
};

/// lipr 索引导地址（与 LeviLauncher 前端一致）。
const INDEX_URL: &str = "https://lipr.levimc.org/levilauncher.json";
/// 索引缓存 TTL（秒）。
const INDEX_TTL_SECS: u64 = 3600;

type SharedCache = tokio::sync::Mutex<Option<(std::time::Instant, IndexData)>>;

fn cache() -> &'static SharedCache {
    static CACHE: OnceLock<SharedCache> = OnceLock::new();
    CACHE.get_or_init(|| tokio::sync::Mutex::new(None))
}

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
    /// preferredVariant（client 优先，否则第一个）。
    preferred_variants: Vec<Variant>,
}

#[derive(Debug, Clone)]
struct Variant {
    key: String,
    label: String,
    /// version → 依赖（key → range）。
    versions: Vec<(String, HashMap<String, String>)>,
}

/// 拉取最新索引（带 TTL 缓存）。
async fn index(_kernel:&KernelContext) -> Result<IndexData, KernelError> {
    // Only the normalized operation result is persisted. Layered caches must not
    // give a stale source a fresh validation timestamp.
    let raw:Value=super::http::client().get(INDEX_URL).send().await?.error_for_status()?.json().await?;
    if raw.get("packages").and_then(Value::as_object).is_none(){return Err(KernelError::Module("lipr_index_invalid".into()));}
    Ok(parse_index(&raw))
}
#[allow(dead_code)]
async fn memory_index() -> Result<IndexData, KernelError> {
    {
        let g = cache().lock().await;
        if let Some((t, data)) = g.as_ref() {
            if t.elapsed().as_secs() < INDEX_TTL_SECS {
                return Ok(data.clone());
            }
        }
    }

    refresh_index().await?;
    cache().lock().await.as_ref().map(|(_,data)|data.clone()).ok_or_else(||KernelError::Module("lipr_index_missing".into()))
}
/// 后台只刷新元数据；失败保留此前成功解析的索引，不影响已安装工具。
pub(crate) async fn refresh_index() -> Result<(),KernelError> {
    let json: Value = super::http::client()
        .get(INDEX_URL)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    replace_index(&mut *cache().lock().await,&json)
}
fn replace_index(slot:&mut Option<(std::time::Instant,IndexData)>,json:&Value)->Result<(),KernelError>{
    if json.get("packages").and_then(Value::as_object).is_none(){return Err(KernelError::Module("lipr_index_invalid".into()));}
    let data=parse_index(json);
    *slot=Some((std::time::Instant::now(),data));
    Ok(())
}

// ---------------------------------------------------------------- 解析（可单测）

/// 把 lipr 索引 JSON 解析为内部模型。缺字段容错，返回空表而非报错。
fn parse_index(json: &Value) -> IndexData {
    let mut packages = HashMap::new();
    let Some(root) = json.as_object() else {
        return IndexData::default();
    };
    let Some(pkgs) = root.get("packages").and_then(Value::as_object) else {
        return IndexData::default();
    };
    for (identifier, val) in pkgs {
        let Some(v) = val.as_object() else {
            continue;
        };
        let info = v.get("info").and_then(Value::as_object);
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(identifier)
            .trim()
            .to_string();
        // 加载器本体由实例加载器管理，不能作为内容出现在市场里。
        if super::is_levilamina_identifier(identifier) || super::is_levilamina_name(&name) {
            continue;
        }
        let description = info
            .and_then(|i| i.get("description"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let tags: Vec<String> = info
            .and_then(|i| i.get("tags"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let avatar_url = info
            .and_then(|i| i.get("avatar_url"))
            .and_then(Value::as_str)
            .map(|s| s.to_string());
        let hotness = v
            .get("stargazer_count")
            .or_else(|| v.get("stars"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0);

        // variants
        let variants_obj = v.get("variants").and_then(Value::as_object);
        let mut variants: Vec<Variant> = Vec::new();
        if let Some(variants_obj) = variants_obj {
            for (key, meta) in variants_obj {
                let Some(meta) = meta.as_object() else {
                    continue;
                };
                let Some(variants_map) = meta.get("versions").and_then(Value::as_object) else {
                    continue;
                };
                let mut versions: Vec<(String, HashMap<String, String>)> = Vec::new();
                for (vers, vmeta) in variants_map {
                    let deps = vmeta
                        .get("dependencies")
                        .and_then(Value::as_object)
                        .map(|d| {
                            d.iter()
                                .filter_map(|(k, range)| {
                                    range.as_str().map(|r| (k.clone(), r.to_string()))
                                })
                                .collect::<HashMap<String, String>>()
                        })
                        .unwrap_or_default();
                    versions.push((vers.clone(), deps));
                }
                versions.sort_by(|a, b| cmp_versions(&b.0, &a.0));
                variants.push(Variant {
                    key: key.clone(),
                    label: meta
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or(key)
                        .to_string(),
                    versions,
                });
            }
        }
        // client 优先排序
        variants.sort_by_key(|v| match v.key.to_lowercase().as_str() {
            "client" => 0,
            "" => 1,
            _ => 2,
        });

        packages.insert(
            identifier.clone(),
            Package {
                identifier: identifier.clone(),
                name,
                description,
                author: infer_author(identifier),
                avatar_url,
                tags,
                hotness,
                preferred_variants: variants,
            },
        );
    }
    IndexData { packages }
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

/// 语义化版本比较（降序用：返回 >0 表示 a<b）。
fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let pa = parse_semver(a);
    let pb = parse_semver(b);
    match (pa, pb) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

/// 解析 semver 为可比较元组；解析失败返回 None。
fn parse_semver(v: &str) -> Option<(u32, u32, u32)> {
    let s = v.trim().trim_start_matches('v');
    let core = s.split('-').next().unwrap_or(s);
    let mut it = core.split('.');
    let major: u32 = it.next()?.parse().ok()?;
    let minor: u32 = it.next().unwrap_or("0").parse().ok()?;
    let patch: u32 = it.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

// ---------------------------------------------------------------- 对外接口

/// 列表：关键字搜索 + 排序 + 页码分页。
///
/// 游戏版本过滤对 LL 模组不适用：lipr 索引只声明 LeviLamina 依赖，没有 MCBE
/// 游戏版本元数据，因此指定 `game_version` 时返回空列表（不伪造匹配）。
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
    // 游戏版本过滤对 LL 模组不成立：lipr 索引没有 MC 版本元数据。
    // 旧实现直接返回空结果，于是用户一旦选过版本筛选，整个 LL 来源就"搜不到"。
    // 现在的语义是**不按版本过滤**（宁可多给，也不静默吞掉整个来源）。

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
        // downloads_desc 与 updated_desc：索引无更新时间，统一按热度降序（>= 而非伪造时间）。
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
    let key = identifier.split('#').next().unwrap_or(identifier).to_string();
    if super::is_levilamina_identifier(&key) {
        return Err(KernelError::InvalidArgument(super::LEVILAMINA_MANAGED_ERROR.into()));
    }
    let data = index(_kernel).await?;
    let pkg = data
        .packages
        .get(&key)
        .ok_or_else(|| KernelError::InvalidArgument(format!("包 `lip:{key}` 不存在")))?;

    let item = package_to_item(pkg);
    // A failed/absent catalog leaves targets unknown; never infer MCBE from package semver.
    let catalog = match super::loader_catalog::LoaderCatalog::load(_kernel.paths().cache_dir(), _kernel.github_proxy()).await {
        Ok(catalog) => catalog,
        Err(error) => {
            log::warn!("[content-download] LIP target game catalog unavailable: {error}");
            super::loader_catalog::LoaderCatalog::default()
        }
    };
    let mut files: Vec<ContentFile> = Vec::new();
    for variant in &pkg.preferred_variants {
        for (vers, deps) in &variant.versions {
            let dependencies: Vec<ContentDependency> = deps
                .iter()
                .map(|(k, range)| ContentDependency {
                    ref_id: format!("lip:{}", k.split('#').next().unwrap_or(k)),
                    // 索引导不含依赖方名字，详情跳转后再解析。
                    name: format!("{k} {range}"),
                    kind: "required".into(),
                })
                .collect();
            let loader_ranges: Vec<&str> = deps.iter().filter_map(|(dependency, range)| {
                let (package, variant) = dependency.split_once('#').unwrap_or((dependency.as_str(), ""));
                (package.eq_ignore_ascii_case("github.com/LiteLDev/LeviLamina")
                    && (variant.is_empty() || variant.eq_ignore_ascii_case("client")))
                    .then_some(range.as_str())
            }).collect();
            let game_versions = catalog.games_for_loader_ranges(&loader_ranges);
            files.push(ContentFile {
                id: format!("lip-f:{key}:{}:{vers}", variant.key),
                version: vers.clone(),
                filename: format!("{key}@{vers}"),
                // lip 无直链，交由安装流程处理。
                download_url: String::new(),
                size: 0,
                sha256: None,
                game_versions,
                dependencies,
                release_type: if vers.contains('-') { "beta" } else { "release" }.into(),
                // variant 独立下发给 lipd（包引用 `github.com/owner/repo#<variant>`）。
                variant: Some(variant.key.clone()),
                published_at_hint: String::new(),
            });
        }
    }
    // Keep variants distinct: the file id and install reference carry their variant.
    files.sort_by(|a, b| cmp_versions(&b.version, &a.version));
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
/// lipr 索引导只声明项目 identifier，不含文档；readme 从对应 GitHub 仓库抓取。
/// 非 GitHub 项目（或无对应仓库）返回 `None`，不伪造内容。
pub async fn readme(
    _kernel: &KernelContext,
    identifier: &str,
    locale: &str,
) -> Result<Option<String>, KernelError> {
    let key = identifier.split('#').next().unwrap_or(identifier);
    if super::is_levilamina_identifier(key) {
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
    let latest = p
        .preferred_variants
        .first()
        .and_then(|v| v.versions.first().map(|(v, _)| v.clone()))
        .unwrap_or_else(|| "latest".to_string());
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
        latest_version: latest,
        download_count: p.hotness.max(0) as u64,
        latest_published_at: String::new(),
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

    fn sample_json() -> Value {
        serde_json::json!({
            "packages": {
                "liteldev/tstamp": {
                    "info": {
                        "name": "TSTAMP",
                        "description": "时间戳显示",
                        "tags": ["utility", "chat"],
                        "avatar_url": "http://x/avatar.png"
                    },
                    "updated_at": "2026-01-01",
                    "stargazer_count": 42,
                    "variants": {
                        "client": {
                            "label": "Client Side",
                            "versions": {
                                "1.3.0": {
                                    "dependencies": {
                                        "github.com/liteldev/levilamina": ">=0.14.0"
                                    }
                                },
                                "1.2.0": {
                                    "dependencies": {
                                        "github.com/liteldev/levilamina": ">=0.13.0"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        })
    }

    #[test]
    fn invalid_refresh_preserves_last_good_index() {
        let mut slot=None;replace_index(&mut slot,&sample_json()).unwrap();
        let before=slot.as_ref().unwrap().0;let count=slot.as_ref().unwrap().1.packages.len();assert!(count>0);
        for invalid in [serde_json::json!(null),serde_json::json!({"packages":[]}),serde_json::json!({"error":"upstream changed"})]{assert!(replace_index(&mut slot,&invalid).is_err());assert_eq!(slot.as_ref().unwrap().0,before);assert_eq!(slot.as_ref().unwrap().1.packages.len(),count);}
        replace_index(&mut slot,&serde_json::json!({"packages":{}})).unwrap();assert!(slot.unwrap().1.packages.is_empty());
    }
    #[test]
    fn parse_index_orders_versions_descending() {
        let data = parse_index(&sample_json());
        let pkg = data.packages.get("liteldev/tstamp").unwrap();
        assert_eq!(pkg.name, "TSTAMP");
        assert_eq!(pkg.author, "liteldev");
        let v = pkg.preferred_variants.first().unwrap();
        assert_eq!(v.versions[0].0, "1.3.0");
        assert_eq!(v.versions[1].0, "1.2.0");
    }

    #[test]
    fn package_to_item_maps_fields() {
        let data = parse_index(&sample_json());
        let pkg = data.packages.get("liteldev/tstamp").unwrap();
        let item = package_to_item(pkg);
        assert_eq!(item.id, "lip:liteldev/tstamp");
        assert_eq!(item.source, SOURCE_LIP);
        assert_eq!(item.content_type, TYPE_LL_MOD);
        assert_eq!(item.latest_version, "1.3.0");
        assert_eq!(item.download_count, 42);
        assert!(item.categories.contains(&"utility".to_string()));
    }

    #[test]
    fn semver_parse_and_compare() {
        assert_eq!(parse_semver("1.3.0"), Some((1, 3, 0)));
        assert_eq!(parse_semver("v1.2"), Some((1, 2, 0)));
        assert_eq!(parse_semver("1.3.0-beta.1"), Some((1, 3, 0)));
        assert_eq!(parse_semver("abc"), None);
        assert_eq!(cmp_versions("1.3.0", "1.2.0"), std::cmp::Ordering::Greater);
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