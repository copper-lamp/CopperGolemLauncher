//! GitHub 统一加速服务：把通往 GitHub 的流量收敛到一组可测速、可排序的镜像节点。
//!
//! 设计要点（见 docs/铜核心/GitHub代理.md）：
//!
//! - 唯一改写入口：所有 GitHub 地址都经 GithubProxyService::candidates 生成候选链，
//!   业务代码不再各写一套镜像前缀。
//! - 按能力选路：API / Raw / Git 三种流量能力不同，自动模式各自挑当前最快的可用节点；
//!   固定节点不具备该能力时跳过，绝不把 API 请求送进只支持文件的节点。
//! - 直连兜底：候选链最后始终是原始地址。代理全挂也不会让功能直接不可用。
//! - 测速是延迟而不是带宽：只测首字节到达时间，用于排序，不承诺下载速度。
//! - 区域默认：中国大陆首次启动默认开启，其它地区默认关闭；只写一次，
//!   用户手动改过之后不再覆盖（见 initialize_region_default）。
//!
//! 节点定义是静态的（内置 8 个），但顺序、可用性、自定义节点全部来自设置与测速缓存，
//! 因此换节点不需要改业务代码。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use parking_lot::{Mutex, RwLock};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::error::KernelError;
use crate::registry::events::EventBus;
use crate::services::http_client;
use crate::services::paths::Paths;
use crate::services::settings::SettingsService;

/// 总开关。关闭时 candidates 只返回原始地址。
pub const KEY_ENABLED: &str = "github.proxy.enabled";
/// 选路模式：auto（自动按能力选最快）/ manual（固定节点）。
pub const KEY_MODE: &str = "github.proxy.mode";
/// 手动模式下固定的节点 id。
pub const KEY_SELECTED: &str = "github.proxy.selected";
/// 用户自定义节点前缀（字符串数组）。
pub const KEY_CUSTOM: &str = "github.proxy.custom";
/// 检测到的地区（ISO 3166-1 alpha-2，如 CN）。
pub const KEY_REGION: &str = "github.proxy.region";
/// 地区来源（windows-geo / env / unknown）。
pub const KEY_REGION_SOURCE: &str = "github.proxy.region_source";
/// 是否已经执行过按地区写默认值。刻意没有默认值：
/// SettingsService::contains 用它区分「从未写过」与「写过但值为 false」。
pub const KEY_REGION_DEFAULT_APPLIED: &str = "github.proxy.region_default_applied";

/// 测速缓存有效期。过期后仍展示旧结果，但不再参与排序。
const PROBE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// 单次测速请求上限。镜像节点在晚高峰可能抖到数秒，8 秒是还能用与别等了的分界。
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
/// 同时探测的节点数。太高会把出口带宽本身打成瓶颈。
const PROBE_CONCURRENCY: usize = 4;
/// 候选链里最多保留几个代理地址（不含最后一条直连）。
const MAX_PROXY_CANDIDATES: usize = 2;
/// 测速事件名（前端 listen 同名事件）。
pub const PROBE_EVENT: &str = "github-proxy-probe";
/// 自定义节点前缀最大长度。
const MAX_CUSTOM_PREFIX_LEN: usize = 300;

/// GitHub 地址类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubUrlKind {
    /// api.github.com 的 JSON 接口。
    Api,
    /// raw.githubusercontent.com 或仓库内 raw 文件。
    Raw,
    /// Git smart-HTTP（LIP 的只读 git 客户端）。
    Git,
    /// Release 资产 / 仓库归档。
    Asset,
}

impl GithubUrlKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Raw => "raw",
            Self::Git => "git",
            Self::Asset => "asset",
        }
    }

    /// 测速覆盖的三类能力。资产复用 Raw 的结果。
    fn probe_kinds() -> [Self; 3] {
        [Self::Api, Self::Raw, Self::Git]
    }

    fn capability(self) -> Self {
        match self {
            Self::Asset => Self::Raw,
            other => other,
        }
    }
}

/// 节点能力位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities(u8);

impl Capabilities {
    const API: u8 = 1 << 0;
    const RAW: u8 = 1 << 1;
    const GIT: u8 = 1 << 2;
    const ASSET: u8 = 1 << 3;

    /// 全部能力（gh-proxy 系列实测 API / raw / git 都可用）。
    pub const ALL: Self = Self(Self::API | Self::RAW | Self::GIT | Self::ASSET);
    /// 只有文件与 Git，没有 JSON API。
    pub const FILES_ONLY: Self = Self(Self::RAW | Self::GIT | Self::ASSET);
    /// 只有文件下载，没有 Git smart-HTTP（路径式节点会把 POST 302 成 GET）。
    pub const DOWNLOADS: Self = Self(Self::RAW | Self::ASSET);

    pub fn supports(self, kind: GithubUrlKind) -> bool {
        let bit = match kind {
            GithubUrlKind::Api => Self::API,
            GithubUrlKind::Raw => Self::RAW,
            GithubUrlKind::Git => Self::GIT,
            GithubUrlKind::Asset => Self::ASSET,
        };
        self.0 & bit != 0
    }

    /// 前端展示用的能力列表。
    pub fn labels(self) -> Vec<&'static str> {
        [GithubUrlKind::Api, GithubUrlKind::Raw, GithubUrlKind::Git, GithubUrlKind::Asset]
            .into_iter()
            .filter(|kind| self.supports(*kind))
            .map(GithubUrlKind::as_str)
            .collect()
    }
}

/// 节点把原始 GitHub 地址改写成镜像地址的方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RewriteStyle {
    /// 把完整原始 URL 拼在前缀后，例如 gh-proxy 系列。
    Prefix,
    /// 去掉 GitHub 域名后按路径拼在前缀后，例如 github.bibk.top。
    GitHubPath,
}

/// 一个 GitHub 加速节点。
#[derive(Debug, Clone)]
pub struct ProxyNode {
    pub id: String,
    pub label: String,
    /// 供应商。同一供应商的多个入口不互相作为主备，避免一次故障全灭。
    pub provider: String,
    /// 前缀模板。{url} 表示按模板替换，否则按「前缀 + 原始地址」拼接。
    pub prefix: String,
    pub capabilities: Capabilities,
    pub builtin: bool,
    style: RewriteStyle,
}

impl ProxyNode {
    pub fn rewrite(&self, url: &str) -> Option<String> {
        if !is_github_url(url) {
            return None;
        }
        if self.style == RewriteStyle::GitHubPath {
            return rewrite_github_path(&self.prefix, url);
        }
        if self.prefix.contains("{url}") {
            let candidate = self.prefix.replace("{url}", url);
            return candidate.starts_with("https://").then_some(candidate);
        }
        let prefix = self.prefix.trim_end_matches('/');
        if prefix.is_empty() {
            return None;
        }
        let candidate = format!("{prefix}/{url}");
        candidate.starts_with("https://").then_some(candidate)
    }
}

/// 路径式镜像：raw.githubusercontent.com/o/r/ref/path 变成
/// https://mirror/o/r/raw/ref/path，github.com/o/r/... 只去掉域名。
///
/// 这类节点不能接受「前缀 + 完整 URL」：那会返回一个 200 的 HTML 错误页，
/// 让上层把解析失败误判成网络成功。无法安全映射的资产域名直接放弃候选，
/// 由候选链里的其它节点或原始地址兜底。
fn rewrite_github_path(prefix: &str, url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let raw_path = parsed.path().trim_start_matches('/');
    let path = match host.as_str() {
        "raw.githubusercontent.com" => {
            let mut segments = raw_path.splitn(4, '/');
            let owner = segments.next().filter(|part| !part.is_empty())?;
            let repo = segments.next().filter(|part| !part.is_empty())?;
            let git_ref = segments.next().filter(|part| !part.is_empty())?;
            let rest = segments.next().filter(|part| !part.is_empty())?;
            format!("/{owner}/{repo}/raw/{git_ref}/{rest}")
        }
        "github.com" | "www.github.com" => {
            // 仓库页 / releases / archive / .git 都按原路径转发；至少要有 owner/repo。
            if raw_path.split('/').filter(|part| !part.is_empty()).count() < 2 {
                return None;
            }
            format!("/{raw_path}")
        }
        _ => return None,
    };
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return None;
    }
    let mut candidate = format!("{prefix}{path}");
    // Git 智能 HTTP 依赖 ?service=git-upload-pack；丢掉查询串会让路径式节点直接失效。
    if let Some(query) = parsed.query() {
        candidate.push('?');
        candidate.push_str(query);
    }
    if let Some(fragment) = parsed.fragment() {
        candidate.push('#');
        candidate.push_str(fragment);
    }
    candidate.starts_with("https://").then_some(candidate)
}

/// 内置节点。顺序即静态优先级（无测速数据时的默认顺序）。
///
/// 这 8 个端点是 2026-11-30 实测后保留的：全部能取 raw 文件；只有前 5 个能取
/// api.github.com。wget.la 与 imciel 还能走 Git smart-HTTP，bibk 是路径式节点，
/// Git 的 POST 会被 302 改写成 GET，因此只标记 DOWNLOADS。
pub fn builtin_nodes() -> Vec<ProxyNode> {
    vec![
        node("gh-proxy.com", "gh-proxy.com", "gh-proxy", "https://gh-proxy.com", Capabilities::ALL),
        node("gh-proxy.org", "gh-proxy.org", "gh-proxy", "https://gh-proxy.org", Capabilities::ALL),
        node("edgeone.gh-proxy.org", "EdgeOne", "gh-proxy", "https://edgeone.gh-proxy.org", Capabilities::ALL),
        node("v6.gh-proxy.org", "gh-proxy v6", "gh-proxy", "https://v6.gh-proxy.org", Capabilities::ALL),
        node("hk.gh-proxy.org", "gh-proxy HK", "gh-proxy", "https://hk.gh-proxy.org", Capabilities::ALL),
        // bibk 是路径式节点：Git 的 info/refs 与 upload-pack 都会 302 到 gh.bibk.top，
        // reqwest 对 302 会把 POST 改成 GET，git 协商必然失败，因此只标记文件能力。
        path_node("github.bibk.top", "bibk", "bibk", "https://github.bibk.top", Capabilities::DOWNLOADS),
        node("wget.la", "wget.la", "wget", "https://wget.la", Capabilities::FILES_ONLY),
        node("ghproxy.imciel.com", "imciel", "imciel", "https://ghproxy.imciel.com", Capabilities::FILES_ONLY),
    ]
}

fn node(id: &str, label: &str, provider: &str, prefix: &str, capabilities: Capabilities) -> ProxyNode {
    ProxyNode {
        id: id.to_string(),
        label: label.to_string(),
        provider: provider.to_string(),
        prefix: prefix.to_string(),
        capabilities,
        builtin: true,
        style: RewriteStyle::Prefix,
    }
}

fn path_node(id: &str, label: &str, provider: &str, prefix: &str, capabilities: Capabilities) -> ProxyNode {
    ProxyNode {
        style: RewriteStyle::GitHubPath,
        ..node(id, label, provider, prefix, capabilities)
    }
}

/// 判断地址是否落在 GitHub 域。只改写这些域，避免把自建分发 / CDN 也塞进第三方代理。
pub fn is_github_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return false;
    }
    matches!(
        parsed.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("github.com")
            | Some("www.github.com")
            | Some("api.github.com")
            | Some("raw.githubusercontent.com")
            | Some("objects.githubusercontent.com")
            | Some("release-assets.githubusercontent.com")
            | Some("codeload.github.com")
            | Some("gist.githubusercontent.com")
    )
}

/// 判断 URL 类别。返回 None 表示是 GitHub 域名但不是可代理地址（例如仓库网页）。
pub fn classify(url: &str) -> Option<GithubUrlKind> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let path = parsed.path();
    match host.as_str() {
        "api.github.com" => Some(GithubUrlKind::Api),
        "raw.githubusercontent.com" | "gist.githubusercontent.com" => Some(GithubUrlKind::Raw),
        "objects.githubusercontent.com" | "release-assets.githubusercontent.com" | "codeload.github.com" => {
            Some(GithubUrlKind::Asset)
        }
        "github.com" | "www.github.com" => {
            if path.ends_with(".git") || path.contains("/info/refs") {
                Some(GithubUrlKind::Git)
            } else if path.contains("/releases/download/") || path.contains("/archive/") {
                Some(GithubUrlKind::Asset)
            } else if path.contains("/raw/") {
                Some(GithubUrlKind::Raw)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 一条测速结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecord {
    pub node_id: String,
    pub kind: GithubUrlKind,
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub measured_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeCache {
    updated_at: u64,
    records: Vec<ProbeRecord>,
}

/// 前端展示的节点视图。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyNodeView {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub prefix: String,
    pub builtin: bool,
    pub capabilities: Vec<&'static str>,
    /// 能力 -> 延迟毫秒；无数据为 None。
    pub latency_ms: HashMap<String, Option<u64>>,
    /// 能力 -> 是否可用；无数据为 None。
    pub available: HashMap<String, Option<bool>>,
    /// 能力 -> 最近失败原因。
    pub errors: HashMap<String, Option<String>>,
}

/// 设置页 / 命令层使用的完整快照。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubProxySnapshot {
    pub enabled: bool,
    pub mode: &'static str,
    pub selected: String,
    pub region: String,
    pub region_source: String,
    pub nodes: Vec<ProxyNodeView>,
    pub probe_running: bool,
    pub probe_started_at: Option<u64>,
    pub probe_done: u32,
    pub probe_total: u32,
    pub probed_at: Option<u64>,
    pub probe_fresh: bool,
}

struct ProbeState {
    running: bool,
    started_at: Option<u64>,
    done: u32,
    total: u32,
    token: Option<CancellationToken>,
}

/// GitHub 统一加速服务。
pub struct GithubProxyService {
    settings: Arc<SettingsService>,
    events: Arc<EventBus>,
    cache_path: PathBuf,
    client: Client,
    cache: RwLock<ProbeCache>,
    records: RwLock<HashMap<String, ProbeRecord>>,
    probe: Mutex<ProbeState>,
}

/// 注册表文件在 GitHub 上的原始地址。固定 commit 时 raw 也必须钉在同一 commit；
/// 只有 main/空值才回退到会前进的分支引用。
fn registry_raw_url(path: &str, commit: &str) -> (String, bool) {
    let pinned = !commit.trim().is_empty() && !commit.eq_ignore_ascii_case("main");
    let raw = if pinned {
        format!("https://raw.githubusercontent.com/copper-lamp/cgl-libs/{}/{path}", commit.trim())
    } else {
        format!("https://raw.githubusercontent.com/copper-lamp/cgl-libs/refs/heads/main/{path}")
    };
    (raw, pinned)
}

impl GithubProxyService {
    /// 构建服务。测速缓存同步读取：文件很小，放在启动阶段比异步回填简单。
    pub fn new(settings: Arc<SettingsService>, events: Arc<EventBus>, paths: &Paths) -> Self {
        let cache_path = paths.cache_dir().join("github-proxy").join("probe.json");
        let cache = load_cache(&cache_path);
        let records = cache
            .records
            .iter()
            .cloned()
            .map(|record| (record_key(&record.node_id, record.kind), record))
            .collect();
        let client = http_client::client_builder(Duration::from_secs(20))
            .user_agent(concat!("copper-golem/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("failed to build reqwest client");
        Self {
            settings,
            events,
            cache_path,
            client,
            cache: RwLock::new(cache),
            records: RwLock::new(records),
            probe: Mutex::new(ProbeState {
                running: false,
                started_at: None,
                done: 0,
                total: 0,
                token: None,
            }),
        }
    }

    pub fn enabled(&self) -> bool {
        self.settings.get_or(KEY_ENABLED, false)
    }

    pub fn mode(&self) -> &'static str {
        match self.settings.get::<String>(KEY_MODE).as_deref() {
            Some("manual") => "manual",
            _ => "auto",
        }
    }

    pub fn selected(&self) -> String {
        self.settings
            .get::<String>(KEY_SELECTED)
            .unwrap_or_else(|| "gh-proxy.com".to_string())
    }

    pub fn custom_prefixes(&self) -> Vec<String> {
        self.settings
            .get::<Vec<String>>(KEY_CUSTOM)
            .unwrap_or_default()
            .into_iter()
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect()
    }

    /// 当前全部节点：内置 + 自定义。
    pub fn nodes(&self) -> Vec<ProxyNode> {
        let mut nodes = builtin_nodes();
        for prefix in self.custom_prefixes() {
            if let Some(node) = custom_node(&prefix) {
                if !nodes.iter().any(|existing| existing.prefix == node.prefix) {
                    nodes.push(node);
                }
            }
        }
        nodes
    }

    pub fn region(&self) -> String {
        self.settings.get::<String>(KEY_REGION).unwrap_or_default()
    }

    pub fn region_source(&self) -> String {
        self.settings.get::<String>(KEY_REGION_SOURCE).unwrap_or_default()
    }

    /// 把 GitHub 地址展开成按优先级排列的候选链。非 GitHub 地址原样返回。
    ///
    /// - 代理关闭：只返回原始地址。
    /// - 代理开启：最多 2 个镜像，最后一条永远是原始地址。
    /// - 同一个供应商最多 1 个备用入口，避免一次供应商故障把候选链全灭。
    pub fn candidates(&self, url: &str, kind: GithubUrlKind) -> Vec<String> {
        if !is_github_url(url) {
            return vec![url.to_string()];
        }
        if !self.enabled() {
            return vec![url.to_string()];
        }
        let ranked = self.ranked_nodes(kind);
        let mut out: Vec<String> = Vec::new();
        let mut per_provider: HashMap<&str, usize> = HashMap::new();
        for max_per_provider in [1usize, 2usize] {
            for node in &ranked {
                if out.len() >= MAX_PROXY_CANDIDATES {
                    break;
                }
                if !node.capabilities.supports(kind) {
                    continue;
                }
                let used = per_provider.get(node.provider.as_str()).copied().unwrap_or(0);
                if used >= max_per_provider {
                    continue;
                }
                let Some(candidate) = node.rewrite(url) else {
                    continue;
                };
                if out.contains(&candidate) {
                    continue;
                }
                out.push(candidate);
                per_provider.insert(node.provider.as_str(), used + 1);
            }
            if out.len() >= MAX_PROXY_CANDIDATES {
                break;
            }
        }
        if !out.iter().any(|candidate| candidate == url) {
            out.push(url.to_string());
        }
        out
    }

    /// 自动判断类别并展开候选链；无法判断类别的地址原样返回。
    /// 供不直接依赖本服务的子系统（如 LIP 引擎）注入的候选解析器。
    pub fn resolver(
        self: &std::sync::Arc<Self>,
    ) -> std::sync::Arc<dyn Fn(&str) -> Vec<String> + Send + Sync> {
        let service = self.clone();
        std::sync::Arc::new(move |url: &str| service.candidates_for(url))
    }

    pub fn candidates_for(&self, url: &str) -> Vec<String> {
        match classify(url) {
            Some(kind) => self.candidates(url, kind),
            None => vec![url.to_string()],
        }
    }

    /// 注册表文件候选：代理候选链 + jsDelivr 固定 commit。
    ///
    /// 当调用方已经知道具体 commit（签名文件、分片）时，jsDelivr 的
    /// `@commit` 入口必须排在最前：raw 的 `refs/heads/main` 会随着仓库前进
    /// 而变化，拿最新分支的签名去验旧索引必然失败，拿最新分片也必然撞哈希。
    /// 只有 commit 未知或已退化为 main 时，才保持「代理链在前、jsDelivr 兜底」。
    pub fn registry_candidates(&self, path: &str, commit: &str) -> Vec<String> {
        let path = path.trim().trim_start_matches('/');
        let commit = if commit.trim().is_empty() { "main" } else { commit.trim() };
        let (raw, pinned) = registry_raw_url(path, commit);
        // 代理开关关闭时不得偷走 jsDelivr：注册表必须与用户的网络选择一致。
        if !self.enabled() {
            return vec![raw];
        }
        let jsdelivr = format!("https://cdn.jsdelivr.net/gh/copper-lamp/cgl-libs@{commit}/{path}");
        let mut out: Vec<String> = Vec::new();
        if pinned {
            out.push(jsdelivr.clone());
        }
        for candidate in self.candidates(&raw, GithubUrlKind::Raw) {
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
        if !pinned && !out.contains(&jsdelivr) {
            out.push(jsdelivr);
        }
        out
    }

    /// 某类流量的节点排序：自动模式按测速延迟，固定模式把选中节点提到最前。
    fn ranked_nodes(&self, kind: GithubUrlKind) -> Vec<ProxyNode> {
        let mut nodes = self.nodes();
        let static_rank: HashMap<String, usize> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.clone(), index))
            .collect();
        if self.mode() == "manual" {
            let selected = self.selected();
            nodes.sort_by_key(|node| {
                let is_selected = node.id == selected;
                (!is_selected, static_rank.get(&node.id).copied().unwrap_or(usize::MAX))
            });
            return nodes;
        }
        let fresh = self.probe_is_fresh();
        let records = self.records.read();
        nodes.sort_by_key(|node| {
            let index = static_rank.get(&node.id).copied().unwrap_or(usize::MAX);
            if !fresh {
                return (1u8, 0u64, index);
            }
            match records.get(&record_key(&node.id, kind.capability())) {
                Some(record) if record.ok => (0u8, record.latency_ms.unwrap_or(u64::MAX), index),
                Some(_) => (2u8, u64::MAX, index),
                None => (1u8, 0u64, index),
            }
        });
        nodes
    }

    fn probe_is_fresh(&self) -> bool {
        let updated = self.cache.read().updated_at;
        updated > 0 && now_secs().saturating_sub(updated) <= PROBE_TTL.as_secs()
    }

    pub fn snapshot(&self) -> GithubProxySnapshot {
        let records = self.records.read();
        let fresh = self.probe_is_fresh();
        let nodes = self
            .nodes()
            .into_iter()
            .map(|node| {
                let mut latency_ms = HashMap::new();
                let mut available = HashMap::new();
                let mut errors = HashMap::new();
                for kind in GithubUrlKind::probe_kinds() {
                    let record = records.get(&record_key(&node.id, kind));
                    latency_ms.insert(kind.as_str().to_string(), record.and_then(|record| record.latency_ms));
                    // 缓存过期后旧的可用性不再成立，返回未知而不是「不可用」，
                    // 避免设置页把 24 小时前的失败当成当前状态。
                    available.insert(
                        kind.as_str().to_string(),
                        record.and_then(|record| fresh.then_some(record.ok)),
                    );
                    errors.insert(
                        kind.as_str().to_string(),
                        record.and_then(|record| record.error.clone()),
                    );
                }
                ProxyNodeView {
                    id: node.id,
                    label: node.label,
                    provider: node.provider,
                    prefix: node.prefix,
                    builtin: node.builtin,
                    capabilities: node.capabilities.labels(),
                    latency_ms,
                    available,
                    errors,
                }
            })
            .collect();
        let updated_at = self.cache.read().updated_at;
        let probe = self.probe.lock();
        GithubProxySnapshot {
            enabled: self.enabled(),
            mode: self.mode(),
            selected: self.selected(),
            region: self.region(),
            region_source: self.region_source(),
            nodes,
            probe_running: probe.running,
            probe_started_at: probe.started_at,
            probe_done: probe.done,
            probe_total: probe.total,
            probed_at: (updated_at > 0).then_some(updated_at),
            probe_fresh: fresh,
        }
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), KernelError> {
        self.settings.set(KEY_ENABLED, &enabled)?;
        self.mark_region_default_applied();
        Ok(())
    }

    pub fn set_mode(&self, mode: &str) -> Result<(), KernelError> {
        let mode = match mode {
            "manual" => "manual",
            "auto" => "auto",
            other => return Err(KernelError::InvalidArgument(format!("未知代理模式: {other}"))),
        };
        self.settings.set(KEY_MODE, &mode.to_string())?;
        self.mark_region_default_applied();
        Ok(())
    }

    pub fn set_selected(&self, id: &str) -> Result<(), KernelError> {
        let id = id.trim();
        if !self.nodes().iter().any(|node| node.id == id) {
            return Err(KernelError::InvalidArgument(format!("代理节点不存在: {id}")));
        }
        self.settings.set(KEY_SELECTED, &id.to_string())?;
        self.mark_region_default_applied();
        Ok(())
    }

    /// 新增自定义节点前缀。返回保存后的完整列表。
    pub fn add_custom(&self, prefix: &str) -> Result<Vec<String>, KernelError> {
        let normalized = normalize_custom_prefix(prefix)?;
        let mut list = self.custom_prefixes();
        if !list.iter().any(|item| item.eq_ignore_ascii_case(&normalized)) {
            list.push(normalized);
        }
        self.settings.set(KEY_CUSTOM, &list)?;
        self.mark_region_default_applied();
        Ok(self.custom_prefixes())
    }

    /// 删除自定义节点前缀。返回保存后的完整列表。
    pub fn remove_custom(&self, prefix: &str) -> Result<Vec<String>, KernelError> {
        let normalized = normalize_custom_prefix(prefix).unwrap_or_else(|_| prefix.trim().to_string());
        let mut list = self.custom_prefixes();
        list.retain(|item| !item.eq_ignore_ascii_case(&normalized));
        self.settings.set(KEY_CUSTOM, &list)?;
        if self.selected() == custom_node_id(&normalized) {
            self.settings.set(KEY_SELECTED, &"gh-proxy.com".to_string())?;
        }
        self.mark_region_default_applied();
        Ok(list)
    }

    /// 用户手动改过代理设置后，锁定地区默认，避免下次启动被首次检测覆盖。
    fn mark_region_default_applied(&self) {
        if self.settings.contains(KEY_REGION_DEFAULT_APPLIED) {
            return;
        }
        if let Err(error) = self.settings.set(KEY_REGION_DEFAULT_APPLIED, &true) {
            log::warn!("[github-proxy] 记录地区默认已应用失败: {error}");
        }
    }

    /// 首次启动按地区写默认开关。只写一次，用户改过之后不再覆盖。
    /// 检测失败时不写 region_default_applied，下次启动再试。
    pub fn initialize_region_default(&self) {
        if self.settings.contains(KEY_REGION_DEFAULT_APPLIED) {
            return;
        }
        let Some((region, source)) = detect_region() else {
            log::warn!("[github-proxy] 地区检测失败，保持默认关闭并在下次启动重试");
            return;
        };
        let enabled = region.eq_ignore_ascii_case("CN");
        if let Err(error) = self.settings.set(KEY_REGION, &region) {
            log::warn!("[github-proxy] 写入地区失败: {error}");
            return;
        }
        let _ = self.settings.set(KEY_REGION_SOURCE, &source);
        let _ = self.settings.set(KEY_ENABLED, &enabled);
        let _ = self.settings.set(KEY_REGION_DEFAULT_APPLIED, &true);
        log::info!("[github-proxy] 地区 {region}（{source}），默认开关: {enabled}");
    }

    /// 对全部节点 × 三种能力测速。force=false 时命中新鲜缓存直接返回。
    pub async fn probe(&self, force: bool) -> Result<(), KernelError> {
        if !force && self.probe_is_fresh() {
            return Ok(());
        }
        let token = {
            let mut state = self.probe.lock();
            if state.running {
                return Err(KernelError::Conflict("代理测速已在进行中".into()));
            }
            let token = CancellationToken::new();
            state.running = true;
            state.started_at = Some(now_secs());
            state.done = 0;
            state.token = Some(token.clone());
            state.total = 0;
            token
        };

        let nodes = self.nodes();
        let mut jobs = Vec::new();
        for node in &nodes {
            for kind in GithubUrlKind::probe_kinds() {
                if !node.capabilities.supports(kind) {
                    continue;
                }
                let Some(target) = node.rewrite(probe_url(kind)) else {
                    continue;
                };
                jobs.push((node.id.clone(), kind, target));
            }
        }
        let total = jobs.len() as u32;
        self.probe.lock().total = total;
        self.events.publish(
            PROBE_EVENT,
            json!({
                "running": true,
                "nodeId": Value::Null,
                "kind": Value::Null,
                "ok": Value::Null,
                "latencyMs": Value::Null,
                "status": Value::Null,
                "error": Value::Null,
                "done": 0,
                "total": total,
            }),
        );

        let client = self.client.clone();
        let stream = futures_util::stream::iter(jobs.into_iter().map(|(node_id, kind, target)| {
            let client = client.clone();
            let token = token.clone();
            async move {
                if token.is_cancelled() {
                    return None;
                }
                let started = Instant::now();
                // 取消必须立刻打断在途请求：只靠请求结束后检查 token，
                // 点取消后界面还要等最多一个超时周期（8s）才安静下来。
                let outcome = tokio::select! {
                    _ = token.cancelled() => return None,
                    outcome = tokio::time::timeout(PROBE_TIMEOUT, client.get(&target).send()) => outcome,
                };
                let record = match outcome {
                    Err(_) => ProbeRecord {
                        node_id,
                        kind,
                        ok: false,
                        latency_ms: None,
                        status: None,
                        error: Some("timeout".into()),
                        measured_at: now_secs(),
                    },
                    Ok(Err(error)) => ProbeRecord {
                        node_id,
                        kind,
                        ok: false,
                        latency_ms: None,
                        status: None,
                        error: Some(error.to_string()),
                        measured_at: now_secs(),
                    },
                    Ok(Ok(response)) => {
                        let status = response.status();
                        let ok = status.is_success() || status.is_redirection();
                        ProbeRecord {
                            node_id,
                            kind,
                            ok,
                            latency_ms: Some(started.elapsed().as_millis() as u64),
                            status: Some(status.as_u16()),
                            error: (!ok).then(|| format!("HTTP {status}")),
                            measured_at: now_secs(),
                        }
                    }
                };
                if token.is_cancelled() {
                    None
                } else {
                    Some(record)
                }
            }
        }))
        .buffer_unordered(PROBE_CONCURRENCY);

        let mut stream = Box::pin(stream);
        while let Some(record) = stream.next().await {
            let Some(record) = record else {
                continue;
            };
            {
                let mut records = self.records.write();
                records.insert(record_key(&record.node_id, record.kind), record.clone());
            }
            let done = {
                let mut state = self.probe.lock();
                state.done = state.done.saturating_add(1);
                state.done
            };
            self.events.publish(
                PROBE_EVENT,
                json!({
                    "running": true,
                    "nodeId": record.node_id,
                    "kind": record.kind.as_str(),
                    "ok": record.ok,
                    "latencyMs": record.latency_ms,
                    "status": record.status,
                    "error": record.error,
                    "done": done,
                    "total": total,
                }),
            );
        }

        let cancelled = token.is_cancelled();
        if !cancelled {
            self.save_cache();
        }
        let done = {
            let mut state = self.probe.lock();
            state.running = false;
            state.token = None;
            state.done
        };
        self.events.publish(
            PROBE_EVENT,
            json!({
                "running": false,
                "nodeId": Value::Null,
                "kind": Value::Null,
                "ok": Value::Null,
                "latencyMs": Value::Null,
                "status": Value::Null,
                "error": Value::Null,
                "done": done,
                "total": total,
                "cancelled": cancelled,
            }),
        );
        Ok(())
    }

    /// 取消正在进行的测速。没有测速时是空操作。
    pub fn cancel_probe(&self) {
        if let Some(token) = self.probe.lock().token.take() {
            token.cancel();
        }
    }

    fn save_cache(&self) {
        let records: Vec<ProbeRecord> = self.records.read().values().cloned().collect();
        let cache = ProbeCache {
            updated_at: now_secs(),
            records,
        };
        if let Some(parent) = self.cache_path.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                log::warn!("[github-proxy] 创建测速缓存目录失败: {error}");
                return;
            }
        }
        match serde_json::to_vec_pretty(&cache) {
            Ok(bytes) => {
                if let Err(error) = std::fs::write(&self.cache_path, bytes) {
                    log::warn!("[github-proxy] 写入测速缓存失败: {error}");
                }
            }
            Err(error) => log::warn!("[github-proxy] 序列化测速缓存失败: {error}"),
        }
        *self.cache.write() = cache;
    }
}

fn record_key(node_id: &str, kind: GithubUrlKind) -> String {
    format!("{node_id}|{}", kind.capability().as_str())
}

fn probe_url(kind: GithubUrlKind) -> &'static str {
    match kind {
        GithubUrlKind::Api => "https://api.github.com/repos/octocat/Hello-World",
        GithubUrlKind::Raw => "https://raw.githubusercontent.com/octocat/Hello-World/master/README",
        GithubUrlKind::Git => {
            "https://github.com/octocat/Hello-World.git/info/refs?service=git-upload-pack"
        }
        // Asset 没有独立探测，复用 Raw。
        GithubUrlKind::Asset => "https://raw.githubusercontent.com/octocat/Hello-World/master/README",
    }
}

/// 自定义节点：前缀式（https://host）或模板式（https://host/{url}）。
fn custom_node(prefix: &str) -> Option<ProxyNode> {
    let normalized = normalize_custom_prefix(prefix).ok()?;
    let sample = normalized.replace("{url}", "https://github.com/octocat/Hello-World");
    let host = reqwest::Url::parse(&sample).ok()?.host_str()?.to_string();
    Some(ProxyNode {
        id: format!("custom:{normalized}"),
        label: host,
        provider: "custom".to_string(),
        prefix: normalized,
        // 自定义节点能力未知：允许用于所有流量，测速会把不可用的能力标出来。
        capabilities: Capabilities::ALL,
        builtin: false,
        style: RewriteStyle::Prefix,
    })
}

fn custom_node_id(prefix: &str) -> String {
    format!("custom:{prefix}")
}

/// 校验并规范化自定义前缀。
fn normalize_custom_prefix(prefix: &str) -> Result<String, KernelError> {
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return Err(KernelError::InvalidArgument("代理地址不能为空".into()));
    }
    if prefix.len() > MAX_CUSTOM_PREFIX_LEN {
        return Err(KernelError::InvalidArgument("代理地址过长".into()));
    }
    if prefix.chars().any(char::is_whitespace) {
        return Err(KernelError::InvalidArgument("代理地址不能包含空白字符".into()));
    }
    let sample = prefix.replace("{url}", "https://github.com/octocat/Hello-World");
    let parsed = reqwest::Url::parse(&sample)
        .map_err(|_| KernelError::InvalidArgument("代理地址必须是合法的 http(s) URL".into()))?;
    if parsed.scheme() != "https" {
        return Err(KernelError::InvalidArgument("代理地址只支持 https".into()));
    }
    if parsed.host_str().is_none() {
        return Err(KernelError::InvalidArgument("代理地址缺少主机名".into()));
    }
    Ok(prefix.trim_end_matches('/').to_string())
}

fn load_cache(path: &Path) -> ProbeCache {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return ProbeCache::default();
    };
    serde_json::from_str(&raw).unwrap_or_else(|error| {
        log::warn!("[github-proxy] 测速缓存损坏，已忽略: {error}");
        ProbeCache::default()
    })
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// 地区检测：Windows 走系统地理信息，其它平台退回环境变量。
/// 返回值是 (ISO 3166-1 alpha-2, 来源)。检测不到时返回 None，由调用方决定重试。
fn detect_region() -> Option<(String, String)> {
    #[cfg(windows)]
    if let Some(region) = windows_region() {
        return Some((region, "windows-geo".to_string()));
    }
    #[cfg(target_os = "android")]
    if let Some(region) = crate::platform::keystore::android_locale_region() {
        return Some((region, "system".to_string()));
    }
    if let Some(region) = env_region() {
        return Some((region, "env".to_string()));
    }
    None
}

#[cfg(windows)]
fn windows_region() -> Option<String> {
    use windows::Win32::Globalization::{GetGeoInfoW, GetUserGeoID, GEOCLASS_NATION, GEO_ISO2};
    unsafe {
        let geo_id = GetUserGeoID(GEOCLASS_NATION);
        if geo_id < 0 {
            return None;
        }
        let mut buffer = [0u16; 8];
        // windows crate 用切片长度表达 cchData；第 4 个参数是 LangId，0 表示语言中立。
        // 不要把缓冲区长度再传一遍：那个位置会被当成语言 ID，返回全零。
        let written = GetGeoInfoW(geo_id, GEO_ISO2, Some(&mut buffer), 0);
        if written <= 0 {
            return None;
        }
        let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
        let region = String::from_utf16_lossy(&buffer[..end]).trim().to_ascii_uppercase();
        (region.len() == 2).then_some(region)
    }
}

/// 环境变量兜底：LC_ALL / LANG 形如 zh_CN.UTF-8，取地区段。
fn env_region() -> Option<String> {
    for key in ["LC_ALL", "LC_CTYPE", "LANG"] {
        let Ok(value) = std::env::var(key) else {
            continue;
        };
        let locale = value.split('.').next().unwrap_or(&value);
        let Some((_, region)) = locale.split_once('_') else {
            continue;
        };
        let region: String = region
            .chars()
            .filter(|ch| ch.is_ascii_alphabetic())
            .take(2)
            .collect::<String>()
            .to_ascii_uppercase();
        if region.len() == 2 {
            return Some(region);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_github_traffic() {
        assert_eq!(
            classify("https://api.github.com/repos/a/b/releases/latest"),
            Some(GithubUrlKind::Api)
        );
        assert_eq!(
            classify("https://raw.githubusercontent.com/a/b/main/x.json"),
            Some(GithubUrlKind::Raw)
        );
        assert_eq!(
            classify("https://github.com/a/b/releases/download/v1/x.zip"),
            Some(GithubUrlKind::Asset)
        );
        assert_eq!(
            classify("https://github.com/a/b.git"),
            Some(GithubUrlKind::Git)
        );
        assert_eq!(classify("https://github.com/a/b"), None);
        assert_eq!(classify("https://example.com/a"), None);
    }

    #[test]
    fn rewrites_prefix_and_template() {
        let prefix = node("x", "x", "x", "https://proxy.example", Capabilities::ALL);
        assert_eq!(
            prefix.rewrite("https://raw.githubusercontent.com/a/b").as_deref(),
            Some("https://proxy.example/https://raw.githubusercontent.com/a/b")
        );
        let template = node("y", "y", "y", "https://proxy.example/{url}", Capabilities::ALL);
        assert_eq!(
            template.rewrite("https://github.com/a/b").as_deref(),
            Some("https://proxy.example/https://github.com/a/b")
        );
        assert!(template.rewrite("https://example.com/a").is_none());
    }

    #[test]
    fn custom_prefix_is_validated_and_normalized() {
        assert_eq!(
            normalize_custom_prefix(" https://mirror.example// ").unwrap(),
            "https://mirror.example"
        );
        assert!(normalize_custom_prefix("mirror.example").is_err());
        assert!(normalize_custom_prefix("https://mirror.example/a b").is_err());
        assert_eq!(
            normalize_custom_prefix("https://mirror.example/{url}").unwrap(),
            "https://mirror.example/{url}"
        );
    }

    #[test]
    fn registry_raw_url_is_pinned_to_requested_commit() {
        // 固定 commit 时 raw 也必须钉在同一个 commit：若回退到 refs/heads/main，
        // 拿到的会是最新签名/分片，与旧索引不匹配，验签或 sha256 必然失败。
        let (raw, pinned) = registry_raw_url(
            "index.json.minisig",
            "fa71563783849eb8e092ce1093fdb40ed2030015",
        );
        assert!(pinned);
        assert_eq!(
            raw,
            "https://raw.githubusercontent.com/copper-lamp/cgl-libs/fa71563783849eb8e092ce1093fdb40ed2030015/index.json.minisig"
        );

        let (raw, pinned) = registry_raw_url("index.json", "main");
        assert!(!pinned);
        assert_eq!(
            raw,
            "https://raw.githubusercontent.com/copper-lamp/cgl-libs/refs/heads/main/index.json"
        );
    }

    #[test]
    fn rewrites_path_style_nodes_without_leaking_assets() {
        let bibk = path_node(
            "github.bibk.top",
            "bibk",
            "bibk",
            "https://github.bibk.top",
            Capabilities::DOWNLOADS,
        );
        assert_eq!(
            bibk.rewrite("https://raw.githubusercontent.com/copper-lamp/cgl-libs/main/index.json")
                .as_deref(),
            Some("https://github.bibk.top/copper-lamp/cgl-libs/raw/main/index.json")
        );
        // Git 智能 HTTP 的查询串必须原样保留。
        assert_eq!(
            bibk.rewrite(
                "https://github.com/LiteLDev/levilamina-client-version-db.git/info/refs?service=git-upload-pack"
            )
            .as_deref(),
            Some(
                "https://github.bibk.top/LiteLDev/levilamina-client-version-db.git/info/refs?service=git-upload-pack"
            )
        );
        // 资产域无法按路径映射：宁可放弃候选，也不能把 200 的 HTML 当成功。
        assert!(bibk
            .rewrite("https://objects.githubusercontent.com/github-production-release-asset/x?token=1")
            .is_none());
        assert!(bibk.rewrite("https://github.com/only-owner").is_none());
        assert!(bibk.rewrite("https://example.com/a/b").is_none());
    }

    #[test]
    fn files_only_nodes_never_take_api() {
        assert!(!Capabilities::FILES_ONLY.supports(GithubUrlKind::Api));
        assert!(Capabilities::FILES_ONLY.supports(GithubUrlKind::Raw));
        assert!(Capabilities::FILES_ONLY.supports(GithubUrlKind::Git));
        assert!(Capabilities::ALL.supports(GithubUrlKind::Api));
        // 路径式节点只能下载文件，Git 协商不能交给它。
        assert!(!Capabilities::DOWNLOADS.supports(GithubUrlKind::Git));
        assert!(Capabilities::DOWNLOADS.supports(GithubUrlKind::Asset));
    }
}

pub(crate) fn fixed_github_release(url: &reqwest::Url) -> bool {
    let Some(segments) = url.path_segments() else { return false; };
    matches!(segments.collect::<Vec<_>>().as_slice(), [owner, repo, "releases", "download", tag, asset]
        if !owner.is_empty() && !repo.is_empty() && !asset.is_empty() && !tag.is_empty() && !tag.eq_ignore_ascii_case("latest"))
}
