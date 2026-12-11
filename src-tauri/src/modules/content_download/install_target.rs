//! 内容落点解析与解包安装。
//!
//! 后缀名决定下载后是否进入解包流程；落点还要看实际内容。市场下载的 ZIP
//! 容器即使使用通用或包后缀，也应先识别世界根，不能误装其中的内嵌包。
//! CF 远端类别（`content_type`）用于缺少包模块类型时的兜底。MCBE 只识别
//! **解包后的目录**，所以走 `Install` 的路径必须真正解包落位——把 `.mcpack`
//! 原样丢进加载目录不会被加载，那是最容易让人以为「装好了」却毫无效果的假成功。
//!
//! 四种落点：
//! - [`PlacementKind::Install`]：解包后原子落位到版本的游戏目录；
//! - [`PlacementKind::ShaderPack`]：光影包原样落进实例的 Arke 光影目录
//!   （`<mods>/arke/shaderpacks`），**不解包**——Arke 直接读 zip；
//! - [`PlacementKind::DownloadOnly`]：落系统「下载」目录，纯下载不安装
//!   （无实例、或后缀名本就不是可安装内容）；
//! - [`PlacementKind::LlpMod`]：安卓 LL 模组，由 `ll_android` 既有链路处理。
//!
//! 解包 / 落位的安全约束：
//! - zip slip：条目路径必须同时通过 `enclosed_name()` 与 [`sanitize_relative`]，
//!   任何绝对路径 / `..` / 盘符一律拒绝安装整个归档；
//! - 原子落位：新内容先落到同卷的 `.<name>.new`，再 `rename` 到位，替换旧内容
//!   走 `.bak` 回滚。同卷 rename 是原子的，因此不存在「装到一半、加载目录里
//!   是个半截包」的中间态。

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::error::KernelError;
use crate::modules::home::{content, isolate::TEMPLATES_DIR};
use crate::modules::home::meta;
use crate::services::paths::ensure_writable_dir;
use crate::state::KernelContext;

use super::model::{TYPE_BEHAVIOR_PACK, TYPE_SHADER, TYPE_TEXTURE_PACK};

/// 加载目录名（与 `home/content.rs` 的枚举口径一致）。
const BEHAVIOR_PACKS: &str = "behavior_packs";
const RESOURCE_PACKS: &str = "resource_packs";
const WORLDS_DIR: &str = "minecraftWorlds";
const SHARED_GAME_DIR: &str = "games/com.mojang";
const MANIFEST_FILE: &str = "manifest.json";

/// 解包中间目录名（置于 `com.mojang` 下，与目标同卷；点开头使游戏扫描时忽略）。
const EXTRACT_DIR: &str = ".copper-extract";
#[path = "install_transaction.rs"]
mod transaction;
static INSTALL_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
/// addon 内层扫描的最大深度：真实包普遍是「顶层目录 / manifest」，少数会多套一层；
/// 再深就可能是包内资源目录，继续递归既慢又可能把子包误当独立包。
const ADDON_SCAN_DEPTH: usize = 4;

// ---------------------------------------------------------------- 分类

/// 按后缀名判定的内容种类。
///
/// 刻意不把 `content_type` 编码进来：它是**兜底**信息，只在
/// [`manifest_module_type`] 里参与判定，混进分类枚举会让「谁说了算」
/// 这件事变得不可见。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtKind {
    /// 行为 / 材质包（`.mcpack`）：解包后按 manifest 判行为还是材质。
    Pack,
    /// 插件包（`.mcaddon` / `.addon`）：可同时含多个行为层 / 材质层，
    /// 且并无固定的 `pack/` + `resourcepacks/` 目录约定（真实 CurseForge
    /// 归档普遍是任意命名的顶层目录），安装期按 manifest 逐个判定。
    Addon,
    /// 模板（`.mctemplate`）。
    Template,
    /// 世界（`.mcworld`）。
    World,
    /// 纯 zip：解包后若非包，降级为纯下载。
    Zip,
    /// 安卓 LL 模组归档。
    Llp,
}

/// 按文件名后缀分类（供投递期与安装期共用）。
pub fn classify(filename: &str) -> Option<ExtKind> {
    classify_extension(filename)
}

/// 目录名兜底：文件名去后缀后净化。
pub fn dir_name_hint(filename: &str) -> String {
    fallback_dir_name(filename)
}

fn classify_extension(filename: &str) -> Option<ExtKind> {
    let lower = filename.to_ascii_lowercase();
    let ext = Path::new(&lower).extension().and_then(|e| e.to_str())?;
    Some(match ext {
        "mcpack" => ExtKind::Pack,
        // 官方扩展名是 `.mcaddon`；部分项目 / 手动改名会用 `.addon`，
        // 二者容器结构完全一致（zip），必须走同一条多包落位逻辑。
        "mcaddon" | "addon" => ExtKind::Addon,
        "mctemplate" => ExtKind::Template,
        "mcworld" => ExtKind::World,
        "levipack" | "so" => ExtKind::Llp,
        "zip" => ExtKind::Zip,
        _ => return None,
    })
}

/// 单个安装目标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallTargetPath {
    /// 目标加载目录的绝对路径（不含条目名）。
    pub load_dir: PathBuf,
    /// 目标条目目录名。
    pub dir_name: String,
}

impl InstallTargetPath {
    /// 目标条目的完整绝对路径。
    pub fn full_path(&self) -> PathBuf {
        self.load_dir.join(&self.dir_name)
    }
}

/// 解包安装计划：一个归档可能落 1~2 处（`.mcaddon`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallPlan {
    pub version: String,
    pub targets: Vec<InstallTargetPath>,
    /// 归档落地后的删除策略：解包成功即删暂存。
    pub staging: String,
}

/// 可序列化的内容根视图。
///
/// 之所以要把 `content::ContentRoots` 转一层再序列化：`ContentRoots` 本身
/// 不带 `Serialize`（内核内部类型，不该为一次 IPC 暴露），而落点必须连同
/// 根路径一起下发到前端 `plan` 结果、并冻结进 `target` 列供安装钩子使用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ContentRootsView {
    /// 共享内容根（`.../com.mojang`）。
    pub com_mojang: String,
    /// 用户目录根（`.../Users`），世界包定位用。UWP 实例没有这一层，为空串。
    pub users_root: String,
    /// 世界目录的确定落点（UWP 用）；GDK 为 `None`（要运行时探测玩家目录）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worlds: Option<String>,
}

impl From<&content::ContentRoots> for ContentRootsView {
    fn from(roots: &content::ContentRoots) -> Self {
        Self {
            com_mojang: roots.com_mojang.to_string_lossy().into_owned(),
            users_root: roots.users_root.to_string_lossy().into_owned(),
            worlds: roots
                .worlds
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
        }
    }
}

impl ContentRootsView {
    /// 还原成安装钩子使用的 `ContentRoots`。
    pub fn to_roots(&self) -> content::ContentRoots {
        content::ContentRoots {
            com_mojang: PathBuf::from(&self.com_mojang),
            users_root: PathBuf::from(&self.users_root),
            worlds: self.worlds.as_ref().map(PathBuf::from),
        }
    }
}

/// 落点类型（前端据此决定是否弹确认）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PlacementKind {
    /// 解包安装到指定版本。`roots` 在此冻结，下载完成钩子直接用它落位。
    Install {
        version: String,
        roots: ContentRootsView,
        notice: Option<String>,
    },
    /// 光影包：原样落进实例的 Arke 光影目录，不解包。
    ///
    /// `shaderpacks` 是该目录，`Placement::dir` 是最终文件路径。
    ShaderPack { version: String, shaderpacks: String },
    /// 落系统「下载」目录，不安装。
    DownloadOnly { dir: String },
    /// 安卓 LL 模组（由 `ll_android` 处理，本模块不落位）。
    LlpMod { version: String },
}

/// 落点类型 + 前端可直接展示的信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    #[serde(flatten)]
    pub kind: PlacementKind,
    /// 落点目录（`install` 时为暂存路径，安装完成后改写为真实目录）。
    pub dir: String,
    /// 落点类别（`install` / `download_only`），供下载中心展示。
    pub install_kind: &'static str,
}

impl Placement {
    pub fn version(&self) -> Option<&str> {
        match &self.kind {
            PlacementKind::Install { version, .. }
            | PlacementKind::ShaderPack { version, .. }
            | PlacementKind::LlpMod { version } => Some(version.as_str()),
            PlacementKind::DownloadOnly { .. } => None,
        }
    }
}

// ---------------------------------------------------------------- 解析

/// 解析最终落点。
///
/// 判定顺序：
/// 1. 光影包（`content_type = shader`）→ 实例的 Arke 光影目录（不解包）；
/// 2. 后缀名不是已知归档 → 系统「下载」目录（纯下载）；
/// 3. `.levipack` / `.so` → 交给 `ll_android` 链路；
/// 4. 版本根本无可用实例 → 系统「下载」目录（前端须弹确认告知用户）；
/// 5. 有实例 → 版本内安装目标（`Install`）。
///
/// 第 3 步与「实例存在但内容根不可用」是**两回事**：后者是可恢复的临时状态
/// （非隔离实例没启动过游戏），此时**直接报错**而非降级——降级会让用户以为
/// 内容已装进游戏，实际躺在下载目录里。
pub fn resolve(
    kernel: &KernelContext,
    filename: &str,
    version: Option<&str>,
    content_type: Option<&str>,
) -> Result<Placement, KernelError> {
    // 光影先于后缀判定：光影包同样是 zip，但按普通归档解包会让 Arke 找不到它。
    if content_type == Some(TYPE_SHADER) {
        return resolve_shader_pack(kernel, filename, version);
    }
    let Some(ext) = classify_extension(filename) else {
        return Ok(download_only(kernel, filename));
    };
    if ext == ExtKind::Llp {
        let version = version
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                KernelError::InvalidArgument("请先在开始页选择要安装的版本".into())
            })?
            .to_string();
        return Ok(Placement {
            kind: PlacementKind::LlpMod { version },
            dir: String::new(),
            install_kind: "install",
        });
    }

    let Some(version) = version.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(download_only(kernel, filename));
    };
    // 目标版本必须**真实存在**（目录 + 元数据都在），而不是「版本根下有没有
    // 任何版本」。全局判空会在「有实例 A、没有实例 B、偏偏选中了 B」时误判成
    // 可安装，随后在内容根解析处报一个跟用户操作无关的错；版本不存在就是
    // 没有可用实例，按纯下载处理（前端据此弹确认）。
    if !instance_exists(kernel, version) {
        return Ok(download_only(kernel, filename));
    }
    // 内容根不可用（实例元数据异常 / 骨架建不出来）→ 报错，不静默降级。
    // 用写入侧口径：投递是写操作，必须落在标准布局上，并顺带把骨架建好，
    // 否则「装完游戏还没启动过」的实例会没有落点目录。
    let roots = content::content_roots_for_write(kernel, version)?;

    // 暂存目录先建好并探测可写：内容根可用但缓存不可写是可能的，
    // 让它在投递前就带着路径报错，而不是等下载完成才失败。
    let staging = staging_path(kernel, filename);
    ensure_writable_dir(&staging_parent(&staging), "内容暂存")?;

    Ok(Placement {
        kind: PlacementKind::Install {
            version: version.to_string(),
            roots: ContentRootsView::from(&roots),
            notice: None,
        },
        dir: staging.to_string_lossy().into_owned(),
        install_kind: "install",
    })
}

/// 目标实例是否真实存在（版本目录 + 可读元数据）。
///
/// 与 [`content::content_roots_for_write`] 的存在性前提一致，但**不创建任何
/// 目录**：这里只是判定「有没有可用实例」，不产生副作用。
fn instance_exists(kernel: &KernelContext, version: &str) -> bool {
    let Ok(dir) = meta::resolve_version_dir(&kernel.versions_root(), version) else {
        return false;
    };
    meta::VersionMeta::read(&dir).is_some()
}

/// 光影包落点：`<版本目录>/mods/arke/shaderpacks/<文件名>`。
///
/// Arke 直接扫描该目录里的 zip（不读解包后的目录），所以这里保留下载到的归档
/// 本身：不暂存、不解包，下载完成即视为已安装。
///
/// 版本为空或该版本没有实例时**降级为纯下载**，与其它内容一致：前端据此弹
/// 「没有可用实例」的确认，而不是把光影悄悄丢进一个不存在的目录。
fn resolve_shader_pack(
    kernel: &KernelContext,
    filename: &str,
    version: Option<&str>,
) -> Result<Placement, KernelError> {
    let Some(version) = version.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(download_only(kernel, filename));
    };
    if !instance_exists(kernel, version) {
        return Ok(download_only(kernel, filename));
    }
    let shaderpacks = crate::modules::home::mods::mods_dir(kernel, version, true)?
        .join("arke")
        .join("shaderpacks");
    ensure_writable_dir(&shaderpacks, "光影包目录")?;

    Ok(Placement {
        kind: PlacementKind::ShaderPack {
            version: version.to_string(),
            shaderpacks: shaderpacks.to_string_lossy().into_owned(),
        },
        dir: shaderpacks
            .join(sanitize_filename(filename))
            .to_string_lossy()
            .into_owned(),
        install_kind: "shaderpack",
    })
}

/// Arke 光影加载器的安装状态（装光影前的前置校验）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArkeStatus {
    /// 实例里是否真的装了 Arke。
    pub installed: bool,
    pub version: String,
    /// `<版本目录>/mods/arke`。
    pub dir: String,
    /// `<版本目录>/mods/arke/shaderpacks`。
    pub shaderpacks: String,
}

/// 判定实例里的 Arke 是否可用。
///
/// 不能只看目录存在：解压失败或用户手删文件都会留下空目录，那是假阳性——
/// 用户永远等不到「请先安装 Arke」的提示，光影下了也加载不出来。
/// Arke 发布包会在 `mods/arke` 里放 `arke.dll` 与 `manifest.json`，任一存在即视为已装
/// （Windows 文件系统大小写不敏感，无需再处理大小写差异）。
pub fn arke_status(kernel: &KernelContext, version: &str) -> Result<ArkeStatus, KernelError> {
    let version_dir = meta::resolve_version_dir(&kernel.versions_root(), version)?;
    let dir = version_dir.join("mods").join("arke");
    let installed = ["arke.dll", "manifest.json"]
        .iter()
        .any(|file| dir.join(file).is_file());
    Ok(ArkeStatus {
        installed,
        version: version.to_string(),
        dir: dir.to_string_lossy().into_owned(),
        shaderpacks: dir.join("shaderpacks").to_string_lossy().into_owned(),
    })
}

/// 落系统「下载」目录。
///
/// 平台不提供下载目录时（Android / 未实现的平台）退回内核缓存目录，并
/// 带上说明——不静默假装「下载目录」可用，那会让提示文案指向一个错的地方。
fn download_only(kernel: &KernelContext, filename: &str) -> Placement {
    let name = sanitize_filename(filename);
    let configured = kernel.settings().get_or("download.fallback_dir", String::new());
    let configured = configured.trim();
    if !configured.is_empty() {
        let dir = std::path::PathBuf::from(configured);
        match crate::services::paths::ensure_writable_dir(&dir, "自定义下载目录") {
            Ok(()) => return download_only_at(&dir, &name),
            Err(e) => log::warn!("[content-download] 自定义下载目录不可写 {dir:?}: {e}，回退系统下载目录"),
        }
    }
    let dirs = kernel.backends().user_dirs().clone();
    match dirs.downloads_dir() {
        Some(dir) => {
            if let Err(e) = crate::services::paths::ensure_writable_dir(&dir, "下载目录") {
                log::warn!("[content-download] 下载目录不可写 {dir:?}: {e}");
                return cache_download_only(kernel, filename);
            }
            download_only_at(&dir, &name)
        }
        None => cache_download_only(kernel, filename),
    }
}

fn download_only_at(dir: &std::path::Path, name: &str) -> Placement {
    Placement {
        kind: PlacementKind::DownloadOnly {
            dir: dir.to_string_lossy().into_owned(),
        },
        dir: dir.join(name).to_string_lossy().into_owned(),
        install_kind: "download_only",
    }
}

/// 平台无下载目录时的兜底：内核缓存。
fn cache_download_only(kernel: &KernelContext, filename: &str) -> Placement {
    let dir = kernel.paths().cache_dir().join("content");
    let _ = std::fs::create_dir_all(&dir);
    Placement {
        kind: PlacementKind::DownloadOnly {
            dir: dir.to_string_lossy().into_owned(),
        },
        dir: dir.join(sanitize_filename(filename)).to_string_lossy().into_owned(),
        install_kind: "download_only",
    }
}

/// 暂存归档路径：`cache/content/staging/<净化文件名>`。
pub fn staging_path(kernel: &KernelContext, filename: &str) -> PathBuf {
    let dir = kernel.paths().cache_dir().join("content").join("staging");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(sanitize_filename(filename))
}

fn staging_parent(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

// ---------------------------------------------------------------- 解包安装

/// 暂存归档解包并原子落位。
///
/// 返回落位目录（`.mcaddon` 双落位时返回主目标，即行为层目录）。
#[cfg(test)]
pub fn install_staged(
    archive: &Path,
    ext: ExtKind,
    content_type: &str,
    roots: &content::ContentRoots,
    dir_name_hint: &str,
) -> Result<PathBuf, KernelError> {
    install_staged_with_receipts(archive, ext, content_type, roots, dir_name_hint, None)
}

pub(super) fn install_staged_with_receipts(
    archive: &Path,
    ext: ExtKind,
    content_type: &str,
    roots: &content::ContentRoots,
    dir_name_hint: &str,
    evidence: Option<&super::ReceiptInput>,
) -> Result<PathBuf, KernelError> {
    if !archive.is_file() {
        return Err(KernelError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("内容归档不存在：{}", archive.display()),
        )));
    }
    // 解包必须与目标加载目录**同卷**：落位靠 `rename`（同卷才原子，跨卷在
    // Windows 直接失败、在 Unix 退化成隐式拷贝）。内容根与内核缓存目录
    // `cache` 通常不在同一分区，因此不能解到 `archive` 旁边。
    //
    // 放在 `com.mojang` 下而不是加载目录里：`.copper-extract` 落在
    // `behavior_packs/` 内会被游戏当成一个坏掉的包扫到。
    let _lock = INSTALL_LOCK.lock();
    let _process_lock = transaction::lock(&roots.com_mojang.join(".copper-transactions"))?;
    transaction::recover(&roots.com_mojang.join(".copper-transactions"))?;
    let extract_root = roots.com_mojang.join(format!("{EXTRACT_DIR}-{}", uuid::Uuid::new_v4()));
    ensure_writable_dir(&extract_root, "内容解包")?;
    // 行为包常以 `.mcaddon` 分发；只对 Pack/Zip 采信证据会让它们永远没有回执。
    let verified = evidence.filter(|_| matches!(ext, ExtKind::Pack | ExtKind::Zip | ExtKind::Addon | ExtKind::Template | ExtKind::World))
        .and_then(|input| crate::registry::instance_source::snapshot_archive(archive, input.expected_sha256.as_deref()));
    let remote = verified.as_ref().zip(evidence).map(|((_, sha256), input)| super::RemoteSource {
        url: input.url.clone(),
        sha256: sha256.clone(),
    });
    let extracted = match verified {
        Some((file, _)) => extract_archive_file(file, &extract_root),
        None => extract_archive(archive, &extract_root),
    };
    let outcome = extracted.and_then(|extracted| {
        // A marketplace .zip/.mcpack/.mcaddon can contain a world, including its
        // own resource and behavior packs. Classify the world before scanning manifests.
        let world = if matches!(ext, ExtKind::Zip | ExtKind::Pack | ExtKind::Addon) {
            find_world_root(&extracted)?
        } else {
            None
        };
        let placed = if let Some(root) = world {
            let template = read_manifest(&root).as_ref().is_some_and(has_template_module);
            place_world_content(&root, template, roots, dir_name_hint, true)?
        } else if ext == ExtKind::Addon {
            return place_addon_confirmed(&extracted, content_type, roots, dir_name_hint, true, remote.as_ref());
        } else {
            dispatch(extracted, ext, content_type, roots, dir_name_hint, true)?
        };
        if let Some(remote) = &remote {
            record_landed_source(&placed, remote);
        }
        Ok(placed)
    });
    // 解包中间态无价值，无论成败都清掉。
    let _ = std::fs::remove_dir_all(&extract_root);
    let placed = outcome?;

    // 归档已成功落位，暂存可以删了（失败时保留便于重试与排查）。
    let _ = std::fs::remove_file(archive);
    Ok(placed)
}

fn record_landed_source(path: &Path, remote: &super::RemoteSource) {
    if let Some(tree) = crate::registry::instance_source::installed_pack_digest(path) {
        super::write_source_receipt(path, &tree, remote);
    }
}

/// Import commit: explicit replacement, and worlds always receive a fresh directory.
pub fn install_confirmed(archive: &Path, ext: ExtKind, roots: &content::ContentRoots, hint: &str, replace: bool) -> Result<PathBuf, KernelError> {
    let _lock = INSTALL_LOCK.lock();
    let _process_lock = transaction::lock(&roots.com_mojang.join(".copper-transactions"))?;
    transaction::recover(&roots.com_mojang.join(".copper-transactions"))?;
    let work = roots.com_mojang.join(format!("{EXTRACT_DIR}-{}", uuid::Uuid::new_v4()));
    ensure_writable_dir(&work, "内容导入")?;
    let result = extract_archive(archive, &work).and_then(|extracted| dispatch(extracted, ext, "", roots, hint, replace));
    let _ = std::fs::remove_dir_all(work);
    result
}

/// 按后缀名与解出结构决定落点并落位。
fn dispatch(
    extracted: PathBuf,
    ext: ExtKind,
    content_type: &str,
    roots: &content::ContentRoots,
    dir_name_hint: &str,
    replace: bool,
) -> Result<PathBuf, KernelError> {
    match ext {
        ExtKind::World => place_world_content(
            &resolve_world_root(&extracted)?, false, roots, dir_name_hint, replace,
        ),
        ExtKind::Template => place_world_content(
            &resolve_template_root(&extracted)?, true, roots, dir_name_hint, replace,
        ),
        ExtKind::Pack | ExtKind::Zip => {
            let root = resolve_pack_root(&extracted).ok_or_else(|| {
                KernelError::InvalidArgument(
                    "压缩包内未找到有效的资源包（缺少 manifest.json）".into(),
                )
            })?;
            let load_dir = match manifest_module_type(&root, content_type) {
                Some(ModuleType::Data) => roots.com_mojang.join(BEHAVIOR_PACKS),
                _ => roots.com_mojang.join(RESOURCE_PACKS),
            };
            let dir_name = read_pack_name(&root).unwrap_or_else(|| dir_name_hint.to_string());
            let target = InstallTargetPath {
                load_dir,
                dir_name,
            };
            place_transaction(&root, &target, roots, replace)
        }
        ExtKind::Addon => place_addon_confirmed(&extracted, content_type, roots, dir_name_hint, replace, None),
        ExtKind::Llp => Err(KernelError::InvalidArgument(
            "安卓模组归档不由本路径安装".into(),
        )),
    }
}

fn place_world_content(
    root: &Path,
    template: bool,
    roots: &content::ContentRoots,
    hint: &str,
    replace: bool,
) -> Result<PathBuf, KernelError> {
    let dir_name = read_pack_name(root).unwrap_or_else(|| hint.to_string());
    let target = if template {
        InstallTargetPath { load_dir: roots.com_mojang.join(TEMPLATES_DIR), dir_name }
    } else {
        InstallTargetPath {
            load_dir: worlds_dir_for(roots),
            dir_name: format!("{dir_name}-{}", uuid::Uuid::new_v4()),
        }
    };
    // A playable world is a fresh save and must never replace an existing one.
    place_transaction(root, &target, roots, template && replace)
}

/// addon 落位：按 manifest 扫描归档内**所有**包，分别落到行为 / 材质目录。
///
/// 真实 CurseForge addon 并不遵守早期假设的 `pack/` + `resourcepacks/` 布局：
/// 顶层目录名通常是作者自拟的（`Xxx [BP]` / `Xxx RS` / `Xxx Addon`），
/// 一个 addon 还可能含 2 个行为包（主体 + 额外内容）。因此这里改为：
/// 1. 从解包根递归找 `manifest.json`，命中即视为一个包并停止向下（避免把包内
///    子目录误当独立包）；
/// 2. 用 manifest 的 `modules[].type` 判定行为（data / script）还是材质
///    （resources / shader），缺失时用 CF 类别兜底；
/// 3. 逐个原子落位，任一失败回滚本次已落位的包——只装一半比不装更糟。
#[cfg(test)]
fn place_addon(extracted: &Path, content_type: &str, roots: &content::ContentRoots, hint: &str) -> Result<PathBuf, KernelError> {
    place_addon_confirmed(extracted, content_type, roots, hint, true, None)
}

fn place_addon_confirmed(
    extracted: &Path,
    content_type: &str,
    roots: &content::ContentRoots,
    dir_name_hint: &str,
    replace: bool,
    remote: Option<&super::RemoteSource>,
) -> Result<PathBuf, KernelError> {
    let pack_roots = discover_addon_pack_roots(extracted);
    let receipt_roots = remote.and_then(|_| addon_receipt_roots(extracted));
    if pack_roots.is_empty() {
        // 布局对不上：宁可不装，也不猜一个目录硬塞。
        return Err(KernelError::InvalidArgument(
            "插件包内未找到 manifest.json，无法确定安装位置".into(),
        ));
    }

    // 先确定「包根 → 目标加载目录」的完整列表，再统一落位：中途失败时才能
    // 准确回滚已经落下的那部分。
    let fallback = fallback_module_type(content_type);
    // 行为包优先落位：`.mcaddon` 的主语义通常是行为层，记录里展示的主落点
    // 也应该是它。资源包随后落位，两类各自保持扫描顺序。
    let mut behavior_targets: Vec<(PathBuf, InstallTargetPath)> = Vec::new();
    let mut resource_targets: Vec<(PathBuf, InstallTargetPath)> = Vec::new();
    let mut used: std::collections::HashSet<(PathBuf, String)> = std::collections::HashSet::new();
    for root in pack_roots {
        let (has_behavior, has_resources) = match manifest_module_kinds(&root) {
            Some((behavior, resources)) => (behavior, resources),
            // manifest 里没有任何已知 module：退回 CF 类别，至少装到一侧。
            None => (fallback == ModuleType::Data, fallback == ModuleType::Resources),
        };
        if !has_behavior && !has_resources {
            // manifest 可读但没有已知 module（自定义类型）：仍按 CF 类别兜底，
            // 避免整包被静默跳过。
            if fallback == ModuleType::Data {
                push_addon_target(&root, &roots.com_mojang.join(BEHAVIOR_PACKS), dir_name_hint, &mut used, &mut behavior_targets);
            } else {
                push_addon_target(&root, &roots.com_mojang.join(RESOURCE_PACKS), dir_name_hint, &mut used, &mut resource_targets);
            }
            continue;
        }
        if has_behavior {
            push_addon_target(&root, &roots.com_mojang.join(BEHAVIOR_PACKS), dir_name_hint, &mut used, &mut behavior_targets);
        }
        if has_resources {
            push_addon_target(&root, &roots.com_mojang.join(RESOURCE_PACKS), dir_name_hint, &mut used, &mut resource_targets);
        }
    }
    behavior_targets.extend(resource_targets);
    let targets = behavior_targets;

    let targets: Vec<_> = targets.into_iter().map(|(source, target)| (source, target.full_path())).collect();
    if !replace && targets.iter().any(|(_, target)| target.exists()) { return Err(KernelError::Conflict("Existing resource requires explicit replacement confirmation".into())); }
    let placed = transaction::commit(&targets, &roots.com_mojang.join(".copper-transactions"), || Ok(()))?;
    if placed.is_empty() {
        return Err(KernelError::InvalidArgument(
            "插件包内未找到可安装的行为包或材质包".into(),
        ));
    }
    // No receipt can escape a failed transaction. Keep the install locks held
    // through hashing and writing so a later marketplace install cannot replace
    // these paths or race this add-on's receipt updates.
    if let (Some(remote), Some([behavior, resource])) = (remote, receipt_roots) {
        let behavior_dir = roots.com_mojang.join(BEHAVIOR_PACKS);
        for ((source, _), path) in targets.iter().zip(&placed) {
            let selected = if path.parent() == Some(behavior_dir.as_path()) {
                behavior.as_ref()
            } else {
                resource.as_ref()
            };
            if selected == Some(source) {
                record_landed_source(path, remote);
            }
        }
    }
    // 行为包优先作为主落点（`.mcaddon` 的主语义通常是行为层）。
    Ok(placed[0].clone())
}

/// CI gives an archive-root manifest precedence; otherwise a multi-pack archive is
/// selected by exact module types in immediate child manifests. Marketplace routing
/// also accepts deeper layouts and aliases, but those alone are not source evidence.
fn addon_receipt_roots(extracted: &Path) -> Option<[Option<PathBuf>; 2]> {
    fn entries(root: &Path) -> Option<Vec<std::fs::DirEntry>> {
        std::fs::read_dir(root).ok()?.collect::<Result<_, _>>().ok()
    }

    let top_level = entries(extracted)?;
    let has_manifest = |entries: &[std::fs::DirEntry]| {
        entries.iter().any(|entry| entry.file_name() == MANIFEST_FILE && entry.path().is_file())
    };
    let candidates = if has_manifest(&top_level) {
        vec![extracted.to_path_buf()]
    } else {
        let mut candidates = Vec::new();
        for entry in top_level {
            if entry.file_type().ok()?.is_dir() && has_manifest(&entries(&entry.path())?) {
                candidates.push(entry.path());
            }
        }
        candidates
    };

    // CI treats any matching module as a candidate (even in a mixed manifest).
    // BePack runtime, however, requires a pack's modules to agree with its kind.
    // Count all CI matches before excluding a mixed candidate from receipt output.
    let mut matches = [Vec::new(), Vec::new()];
    for candidate in candidates {
        let path = candidate.join(MANIFEST_FILE);
        if path.metadata().ok()?.len() > 1024 * 1024 { return None; }
        let manifest = read_manifest(&candidate)?;
        if let Some(modules) = manifest.get("modules").and_then(Value::as_array) {
            let kind_of = |module: &Value| match module.get("type").and_then(Value::as_str) {
                Some("data" | "script") => Some(0),
                Some("resources") => Some(1),
                _ => None,
            };
            for (kind, roots) in matches.iter_mut().enumerate() {
                if modules.iter().any(|module| kind_of(module) == Some(kind)) {
                    let homogeneous = modules.iter().all(|module| kind_of(module) == Some(kind));
                    roots.push((candidate.clone(), homogeneous));
                }
            }
        }
    }
    Some(matches.map(|mut roots| match roots.pop() {
        Some((root, true)) if roots.is_empty() => Some(root),
        _ => None,
    }))
}

/// 追加一个 addon 包落点；同名目标自动加序号，避免同一 addon 内的两个包互相覆盖。
fn push_addon_target(
    source: &Path,
    load_dir: &Path,
    dir_name_hint: &str,
    used: &mut std::collections::HashSet<(PathBuf, String)>,
    out: &mut Vec<(PathBuf, InstallTargetPath)>,
) {
    let base = read_pack_name(source)
        .or_else(|| {
            source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .and_then(|name| sanitize_dir_name(&name))
        })
        .unwrap_or_else(|| dir_name_hint.to_string());
    let mut dir_name = base.clone();
    let mut sequence = 2;
    while !used.insert((load_dir.to_path_buf(), dir_name.clone())) {
        dir_name = format!("{base} ({sequence})");
        sequence += 1;
    }
    out.push((
        source.to_path_buf(),
        InstallTargetPath {
            load_dir: load_dir.to_path_buf(),
            dir_name,
        },
    ));
}

/// 在解包目录内递归定位所有包根（含 `manifest.json` 的目录）。
///
/// 命中后不再向下：一个包的资源目录里也可能出现同名的 `manifest.json` 副本，
/// 继续扫描会把同一个包当成多个。目录顺序排序后返回，保证多包同名时的序号稳定。
pub(crate) fn discover_addon_pack_roots(root: &Path) -> Vec<PathBuf> {
    discover_content_roots(root, MANIFEST_FILE)
}

fn discover_content_roots(root: &Path, marker: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, marker: &str, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > ADDON_SCAN_DEPTH {
            return;
        }
        if dir.join(marker).is_file() {
            out.push(dir.to_path_buf());
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with('.') || name == "__macosx" {
                    return None;
                }
                Some(path)
            })
            .collect();
        dirs.sort();
        for child in dirs {
            walk(&child, marker, depth + 1, out);
        }
    }

    let mut roots = Vec::new();
    walk(root, marker, 0, &mut roots);
    roots
}

fn place_transaction(src: &Path, target: &InstallTargetPath, roots: &content::ContentRoots, replace: bool) -> Result<PathBuf, KernelError> {
    let path = target.full_path();
    if path.exists() && !replace { return Err(KernelError::Conflict("Existing resource requires explicit replacement confirmation".into())); }
    transaction::commit(&[(src.to_path_buf(), path.clone())], &roots.com_mojang.join(".copper-transactions"), || Ok(()))?;
    Ok(path)
}

/// 把 `src` 目录内容原子搬到 `target`。
///
/// 流程：目标已存在 → 改名为 `.<name>.bak`；`src` 改名为目标；成功后删 `.bak`。
/// 中途失败回滚 `.bak`，绝不留下「目录不存在」的窗口——加载目录里条目
/// 忽有忽无会让游戏侧的行为不可预测。
#[cfg(test)]
fn place_one(src: &Path, target: &InstallTargetPath) -> Result<PathBuf, KernelError> {
    let load_dir = target.load_dir.as_path();
    let final_path = target.full_path();
    std::fs::create_dir_all(load_dir)?;

    let staging = load_dir.join(format!(".{}.new", target.dir_name));
    let backup = load_dir.join(format!(".{}.bak", target.dir_name));
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&backup);
    copy_dir(src, &staging)?;

    let had_previous = final_path.exists();
    if had_previous {
        std::fs::rename(&final_path, &backup).map_err(|e| {
            KernelError::Io(std::io::Error::new(
                e.kind(),
                format!("备份已存在内容失败（{}）：{e}", final_path.display()),
            ))
        })?;
    }
    if let Err(e) = std::fs::rename(&staging, &final_path) {
        if had_previous {
            let _ = std::fs::rename(&backup, &final_path);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(KernelError::Io(std::io::Error::new(
            e.kind(),
            format!("落位失败（{}）：{e}", final_path.display()),
        )));
    }
    if had_previous {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(final_path)
}

/// 世界包落点目录。
///
/// 与 `home/content.rs::first_player_worlds_dir` 同一口径：真实存档在
/// `<Users>/<首个玩家>/games/com.mojang/minecraftWorlds`，找不到玩家目录时
/// 退回 `<com_mojang>/minecraftWorlds`。这里重写一遍而不是调用内核的
/// `content::worlds_dir`，是因为下载完成钩子拿不到 `KernelContext`（落点
/// 已在投递时冻结），而扫描 `users_root` 本身只需要冻结下来的两个路径。
///
/// 注意 `shared` 是**直接**从 `com_mojang` 往下拼：再补一层
/// `games/com.mojang` 会得到 `.../com.mojang/games/com.mojang/minecraftWorlds`
/// 这种游戏永远不读的路径，与 `content::load_dir_for` 的世界兜底也会分叉。
fn worlds_dir_for(roots: &content::ContentRoots) -> PathBuf {
    if let Some(worlds) = &roots.worlds {
        return worlds.clone();
    }
    let shared = roots.com_mojang.join(WORLDS_DIR);
    let Ok(entries) = std::fs::read_dir(&roots.users_root) else {
        return shared;
    };
    let mut fallback: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("Shared") || name.starts_with('.') {
            continue;
        }
        let worlds = path.join(SHARED_GAME_DIR).join(WORLDS_DIR);
        if worlds.is_dir() {
            return worlds;
        }
        fallback.get_or_insert(worlds);
    }
    // 玩家目录存在但 `minecraftWorlds` 还没生成时，用它当落点而不是
    // `com.mojang/minecraftWorlds`：游戏会把存档写在**玩家**目录下，写到
    // Shared 里等于下完就找不到。这里返回的目录由 `place_one` 负责创建。
    fallback.unwrap_or(shared)
}

/// 递归复制目录（不跟随符号链接——归档里出现链接即拒绝，见 `extract_archive`）。
fn copy_dir(src: &Path, dst: &Path) -> Result<(), KernelError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| {
                KernelError::Io(std::io::Error::new(
                    e.kind(),
                    format!("复制 {} 失败：{e}", from.display()),
                ))
            })?;
        }
    }
    Ok(())
}

/// 解包 zip 到 `out_dir`。
///
/// 双层防护：先 `enclosed_name()` 拒绝穿越路径，再 [`sanitize_relative`] 拒绝
/// 绝对路径 / 盘符 / `..`。单层防护不够——`enclosed_name` 只规范化分隔符，
/// `C:/x` 这类带盘符的条目在 Windows 上仍能拼出越界路径。
pub(crate) fn extract_archive(archive: &Path, out_dir: &Path) -> Result<PathBuf, KernelError> {
    extract_archive_file(std::fs::File::open(archive)?, out_dir)
}

fn extract_archive_file(file: std::fs::File, out_dir: &Path) -> Result<PathBuf, KernelError> {
    let mut zip = zip::ZipArchive::new(file).map_err(|e| {
        KernelError::InvalidArgument(format!("内容归档不是有效的 zip：{e}"))
    })?;
    use std::io::Read;
    const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
    const MAX_FILE: u64 = 512 * 1024 * 1024;
    if zip.len() > 10_000 { return Err(KernelError::InvalidArgument("Archive has too many entries".into())); }
    let mut total = 0u64;
    let mut seen = std::collections::HashSet::new();
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|e| {
            KernelError::InvalidArgument(format!("读取归档条目失败：{e}"))
        })?;
        let Some(raw_name) = entry.enclosed_name() else {
            return Err(KernelError::InvalidArgument(
                "归档含越界路径条目，已拒绝安装".into(),
            ));
        };
        let is_dir = entry.is_dir();
        // 符号链接在 Windows 上不常用，但 Unix 打包的包可能带；
        // 其目标路径同样可能越界，直接拒绝而不是按普通文件写出去。
        if entry
            .unix_mode()
            .is_some_and(|m| m & 0o170_000 == 0o120_000)
        {
            return Err(KernelError::InvalidArgument(
                "归档含符号链接条目，已拒绝安装".into(),
            ));
        }
        let rel = raw_name.to_string_lossy().replace('\\', "/");
        let Some(safe) = sanitize_relative(&rel) else {
            return Err(KernelError::InvalidArgument(format!(
                "归档含非法路径条目 `{rel}`，已拒绝安装"
            )));
        };
        if !seen.insert(safe.to_lowercase()) || entry.size() > MAX_FILE {
            return Err(KernelError::InvalidArgument("Archive duplicate path or oversized file".into()));
        }
        let target = out_dir.join(&safe);
        if is_dir { std::fs::create_dir_all(&target)?; continue; }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut output = std::fs::File::create(&target)?;
        let copied = std::io::copy(&mut entry.take(MAX_FILE.min(MAX_BYTES.saturating_sub(total)) + 1), &mut output)?;
        total = total.checked_add(copied).ok_or_else(|| KernelError::InvalidArgument("Archive size overflow".into()))?;
        if copied > MAX_FILE || total > MAX_BYTES { return Err(KernelError::InvalidArgument("Archive expanded size limit exceeded".into())); }
    }
    Ok(out_dir.to_path_buf())
}

/// 规范化归档内相对路径：`..` / 空段 / 盘符 / 绝对路径一律拒绝。
fn sanitize_relative(rel: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in rel.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            p if p.contains(':') || p.ends_with('.') || p.ends_with(' ') || p.chars().any(|c| c.is_control() || matches!(c, '<'|'>'|'"'|'|'|'?'|'*')) => return None,
            p if { let base = p.split('.').next().unwrap_or("").to_ascii_uppercase(); matches!(base.as_str(), "CON"|"PRN"|"AUX"|"NUL") || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && matches!(base.as_bytes()[3], b'1'..=b'9')) } => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// 单包归档必须能唯一定位游戏实际扫描的目录。
fn resolve_pack_root(extracted: &Path) -> Option<PathBuf> {
    let mut roots = discover_addon_pack_roots(extracted);
    (roots.len() == 1).then(|| roots.remove(0))
}

fn find_world_root(extracted: &Path) -> Result<Option<PathBuf>, KernelError> {
    let mut roots = discover_content_roots(extracted, "level.dat").into_iter();
    let root = roots.next();
    if roots.next().is_some() {
        return Err(KernelError::InvalidArgument(
            "World archive must contain exactly one world root (level.dat)".into(),
        ));
    }
    Ok(root)
}

pub(crate) fn resolve_world_root(extracted: &Path) -> Result<PathBuf, KernelError> {
    find_world_root(extracted)?.ok_or_else(|| {
        KernelError::InvalidArgument(
            "World archive must contain exactly one world root (level.dat)".into(),
        )
    })
}

pub(crate) fn resolve_template_root(extracted: &Path) -> Result<PathBuf, KernelError> {
    let root = resolve_world_root(extracted)?;
    let manifest: Value = serde_json::from_reader(std::fs::File::open(root.join(MANIFEST_FILE))?)
        .map_err(|err| KernelError::InvalidArgument(format!("Invalid world template manifest: {err}")))?;
    if !has_template_module(&manifest) {
        return Err(KernelError::InvalidArgument("World template manifest must declare a world_template module".into()));
    }
    Ok(root)
}

fn has_template_module(manifest: &Value) -> bool {
    manifest
        .get("modules")
        .and_then(Value::as_array)
        .is_some_and(|modules| {
            modules.iter().any(|module| {
                module.get("type").and_then(Value::as_str) == Some("world_template")
            })
        })
}

fn read_manifest(root: &Path) -> Option<Value> {
    serde_json::from_reader(std::fs::File::open(root.join(MANIFEST_FILE)).ok()?).ok()
}

/// 读 `manifest.json` 的显示名。
///
/// MCBE 官方字段是 `header.name`；早期实现只读 `pack_name`，导致真实包
/// 永远拿不到名字、退化成归档文件名，一个 addon 内的多个包会互相覆盖。
fn read_pack_name(root: &Path) -> Option<String> {
    let manifest = read_manifest(root)?;
    let name = manifest
        .get("header")
        .and_then(|header| header.get("name"))
        .and_then(Value::as_str)
        .or_else(|| manifest.get("pack_name").and_then(Value::as_str))?
        .trim();
    sanitize_dir_name(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModuleType {
    /// 材质 / 光影（`resources` / `shader`）。
    Resources,
    /// 行为（`data` / `script`）。
    Data,
}

/// manifest 声明的包类型；返回「是否含行为 / 是否含材质」。
///
/// 一个 manifest 可能同时声明两类 module（例如行为包带脚本），addon 也可能
/// 含多个 manifest。这里只回答「这个包应该落到哪一侧」，不强行二选一。
fn manifest_module_kinds(root: &Path) -> Option<(bool, bool)> {
    let manifest = read_manifest(root)?;
    let modules = manifest.get("modules")?.as_array()?;
    let mut behavior = false;
    let mut resources = false;
    for module in modules {
        match module
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("data" | "script" | "javascript") => behavior = true,
            Some("resources" | "shader") => resources = true,
            _ => {}
        }
    }
    Some((behavior, resources))
}

/// 判定行为包还是材质包（单落点场景：`.mcpack` / `.zip`）。
///
/// manifest 的 `modules[].type` 是权威；缺失时用 CF 类别兜底
/// （`behavior_pack` → 行为，其余 → 材质）。这是唯一允许 `content_type`
/// 参与判定的地方。
fn manifest_module_type(root: &Path, content_type: &str) -> Option<ModuleType> {
    match manifest_module_kinds(root) {
        Some((true, _)) => Some(ModuleType::Data),
        Some((_, true)) => Some(ModuleType::Resources),
        // manifest 可读但没有已知 module：按 CF 类别兜底。
        Some((false, false)) => Some(fallback_module_type(content_type)),
        // manifest 不可读 / 结构异常：交给调用方决定（`.mcpack` 会报错）。
        None => None,
    }
}

/// CF 类别兜底。
fn fallback_module_type(content_type: &str) -> ModuleType {
    match content_type {
        TYPE_BEHAVIOR_PACK => ModuleType::Data,
        TYPE_TEXTURE_PACK | TYPE_SHADER => ModuleType::Resources,
        // 未知类别按材质处理：材质包放错目录只是不生效，行为包放错目录
        // 可能影响世界加载，保守的一侧是材质。
        _ => ModuleType::Resources,
    }
}

// ---------------------------------------------------------------- 净化

/// 净化目录名（防路径穿越 / 保留名 / 控制字符）。
///
/// 比 [`sanitize_filename`] 更严：目录名会参与 `place_one` 的
/// `.<name>.new` / `.<name>.bak` 临时名，必须排除 `.`、`..` 这类整名。
pub fn sanitize_dir_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim().to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// 解包前用不上的目录名兜底：文件名去后缀。
fn fallback_dir_name(filename: &str) -> String {
    let stem = Path::new(filename)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "content".to_string());
    sanitize_dir_name(&stem).unwrap_or_else(|| "content".to_string())
}

/// 净化写入磁盘的文件名（防路径穿越）。
pub fn sanitize_filename(name: &str) -> String {
    let base = name.trim();
    if base.is_empty() {
        return "download.bin".to_string();
    }
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        "download.bin".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_classification_covers_known_suffixes() {
        assert_eq!(classify_extension("A.mcpack"), Some(ExtKind::Pack));
        assert_eq!(classify_extension("a.MCPACK"), Some(ExtKind::Pack));
        assert_eq!(classify_extension("a.mcaddon"), Some(ExtKind::Addon));
        assert_eq!(classify_extension("a.addon"), Some(ExtKind::Addon));
        assert_eq!(classify_extension("a.ADDON"), Some(ExtKind::Addon));
        assert_eq!(classify_extension("a.mctemplate"), Some(ExtKind::Template));
        assert_eq!(classify_extension("a.mcworld"), Some(ExtKind::World));
        assert_eq!(classify_extension("a.zip"), Some(ExtKind::Zip));
        assert_eq!(classify_extension("a.levipack"), Some(ExtKind::Llp));
        assert_eq!(classify_extension("a.dll"), None);
        assert_eq!(classify_extension("无后缀"), None);
    }

    /// zip slip：穿越 / 盘符 / 绝对路径必须被拒。
    #[test]
    fn sanitize_relative_rejects_escapes() {
        assert_eq!(sanitize_relative("pack/manifest.json").as_deref(), Some("pack/manifest.json"));
        assert_eq!(sanitize_relative("./pack/a.json").as_deref(), Some("pack/a.json"));
        assert_eq!(sanitize_relative("../evil"), None);
        assert_eq!(sanitize_relative("a/../../evil"), None);
        assert_eq!(sanitize_relative("C:/Windows/evil"), None);
        assert_eq!(sanitize_relative(""), None);
    }

    #[test]
    fn dir_name_sanitization_drops_traversal() {
        assert_eq!(sanitize_dir_name("  ..  "), None);
        assert_eq!(sanitize_dir_name("."), None);
        assert_eq!(sanitize_dir_name("a/b").as_deref(), Some("a_b"));
        assert_eq!(sanitize_dir_name("正常名").as_deref(), Some("正常名"));
    }

    #[test]
    fn fallback_module_type_by_content_type() {
        assert_eq!(fallback_module_type(TYPE_BEHAVIOR_PACK), ModuleType::Data);
        assert_eq!(fallback_module_type(TYPE_TEXTURE_PACK), ModuleType::Resources);
        assert_eq!(fallback_module_type(TYPE_SHADER), ModuleType::Resources);
        assert_eq!(fallback_module_type("未知"), ModuleType::Resources);
    }

    /// 解包后单层 / 多套一层的包都能定位到 manifest。
    #[test]
    fn pack_root_resolves_flat_and_nested() {
        let base = std::env::temp_dir().join("copper-pack-root-test");
        let _ = std::fs::remove_dir_all(&base);
        let flat = base.join("flat");
        std::fs::create_dir_all(&flat).unwrap();
        std::fs::write(flat.join(MANIFEST_FILE), "{}").unwrap();
        assert_eq!(resolve_pack_root(&flat), Some(flat.clone()));

        let nested = base.join("nested");
        std::fs::create_dir_all(nested.join("inner")).unwrap();
        std::fs::write(nested.join("inner").join(MANIFEST_FILE), "{}").unwrap();
        assert_eq!(resolve_pack_root(&nested), Some(nested.join("inner")));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// manifest 的 modules.type 优先于 CF 类别。
    #[test]
    fn manifest_module_type_wins_over_content_type() {
        let base = std::env::temp_dir().join("copper-manifest-type-test");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join(MANIFEST_FILE),
            r#"{"pack_name":"x","modules":[{"type":"data"}]}"#,
        )
        .unwrap();
        // CF 类别说材质包，但 manifest 说行为包 → 听 manifest 的。
        assert_eq!(manifest_module_type(&base, TYPE_TEXTURE_PACK), Some(ModuleType::Data));

        std::fs::write(
            base.join(MANIFEST_FILE),
            r#"{"pack_name":"x","modules":[{"type":"resources"}]}"#,
        )
        .unwrap();
        assert_eq!(
            manifest_module_type(&base, TYPE_BEHAVIOR_PACK),
            Some(ModuleType::Resources)
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 世界落点：玩家目录优先；`com.mojang` 下**不得**再拼一层
    /// `games/com.mojang`（那是一个游戏永远不读的路径）。
    #[test]
    fn worlds_dir_prefers_player_and_never_double_nests() {
        let base = std::env::temp_dir().join("copper-worlds-dir-test");
        let _ = std::fs::remove_dir_all(&base);
        let cm = base.join("Users").join("Shared").join(SHARED_GAME_DIR);
        std::fs::create_dir_all(&cm).unwrap();
        let roots = content::ContentRoots {
            com_mojang: cm.clone(),
            users_root: base.join("Users"),
            worlds: None,
        };
        // 没有玩家目录 → 退回 com.mojang/minecraftWorlds（不多套一层）
        assert_eq!(worlds_dir_for(&roots), cm.join(WORLDS_DIR));

        // 玩家目录下已有 minecraftWorlds → 用它
        let player_worlds = base
            .join("Users")
            .join("PlayerOne")
            .join(SHARED_GAME_DIR)
            .join(WORLDS_DIR);
        std::fs::create_dir_all(&player_worlds).unwrap();
        assert_eq!(worlds_dir_for(&roots), player_worlds);

        let fixed = cm.join(WORLDS_DIR);
        let roots = content::ContentRoots { worlds: Some(fixed.clone()), ..roots };
        assert_eq!(worlds_dir_for(&roots), fixed);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// place_one 必须真正落位，且不留 `.new` / `.bak` 残留。
    #[test]
    fn place_one_lands_and_cleans_up() {
        let base = std::env::temp_dir().join("copper-place-one-test");
        let _ = std::fs::remove_dir_all(&base);
        let load = base.join("behavior_packs");
        let src = base.join("src");
        std::fs::create_dir_all(&load).unwrap();
        std::fs::create_dir_all(src.join("textures")).unwrap();
        std::fs::write(src.join(MANIFEST_FILE), "{}").unwrap();
        std::fs::write(src.join("textures").join("a.png"), "x").unwrap();

        let target = InstallTargetPath {
            load_dir: load.clone(),
            dir_name: "pack".into(),
        };
        let landed = place_one(&src, &target).unwrap();
        assert_eq!(landed, load.join("pack"));
        assert!(landed.join("textures").join("a.png").is_file());

        // 二次安装覆盖同名内容。
        std::fs::write(src.join(MANIFEST_FILE), r#"{"v":2}"#).unwrap();
        place_one(&src, &target).unwrap();
        assert!(landed.join(MANIFEST_FILE).is_file());

        let leftovers: Vec<String> = std::fs::read_dir(&load)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "残留临时目录: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&base);
    }
    /// 真实 addon 没有 `pack/` + `resourcepacks/` 布局：顶层目录名作者自拟，
    /// 且可能含多个行为包。这里用三个包验证「按 manifest 全量落位 + 不互相覆盖」。
    #[test]
    fn addon_scans_all_manifest_roots_and_classifies_by_modules() {
        let base = std::env::temp_dir().join("copper-addon-scan-test");
        let _ = std::fs::remove_dir_all(&base);
        let extracted = base.join("extracted");
        let behavior = extracted.join("Xxx [BP]");
        let extra = extracted.join("Xxx Extra");
        let resources = extracted.join("Xxx RS");
        std::fs::create_dir_all(&behavior).unwrap();
        std::fs::create_dir_all(&extra).unwrap();
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(
            behavior.join(MANIFEST_FILE),
            r#"{"header":{"name":"Xxx Behavior"},"modules":[{"type":"data"},{"type":"script"}]}"#,
        )
        .unwrap();
        std::fs::write(
            extra.join(MANIFEST_FILE),
            r#"{"header":{"name":"Xxx Extra"},"modules":[{"type":"data"}]}"#,
        )
        .unwrap();
        std::fs::write(
            resources.join(MANIFEST_FILE),
            r#"{"header":{"name":"Xxx Resources"},"modules":[{"type":"resources"}]}"#,
        )
        .unwrap();

        let com_mojang = base.join("com.mojang");
        std::fs::create_dir_all(&com_mojang).unwrap();
        let roots = content::ContentRoots {
            com_mojang: com_mojang.clone(),
            users_root: base.join("Users"),
            worlds: None,
        };
        let landed = place_addon(&extracted, TYPE_BEHAVIOR_PACK, &roots, "fallback").unwrap();

        // 主落点必须是行为包之一（扫描按目录名排序，不保证具体是哪一个）。
        assert!(landed.starts_with(com_mojang.join(BEHAVIOR_PACKS)));
        assert!(com_mojang
            .join(BEHAVIOR_PACKS)
            .join("Xxx Extra")
            .join(MANIFEST_FILE)
            .is_file());
        assert!(com_mojang
            .join(RESOURCE_PACKS)
            .join("Xxx Resources")
            .join(MANIFEST_FILE)
            .is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 顶层 manifest（`.addon` 直接是一个包）也要能识别。
    #[test]
    fn addon_root_pack_uses_header_name() {
        let base = std::env::temp_dir().join("copper-addon-root-test");
        let _ = std::fs::remove_dir_all(&base);
        let extracted = base.join("extracted");
        let roots = content::ContentRoots {
            com_mojang: base.join("com.mojang"),
            users_root: base.join("Users"),
            worlds: None,
        };
        std::fs::create_dir_all(&roots.com_mojang).unwrap();
        std::fs::create_dir_all(&extracted).unwrap();
        std::fs::write(
            extracted.join(MANIFEST_FILE),
            r#"{"header":{"name":"Root Pack"},"modules":[{"type":"resources"}]}"#,
        )
        .unwrap();
        let landed = place_addon(&extracted, TYPE_BEHAVIOR_PACK, &roots, "fallback").unwrap();
        assert_eq!(landed, roots.com_mojang.join(RESOURCE_PACKS).join("Root Pack"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 同一个 addon 内两个包同名时自动加序号，不能互相覆盖。
    #[test]
    fn addon_duplicate_names_get_stable_suffix() {
        let base = std::env::temp_dir().join("copper-addon-dup-test");
        let _ = std::fs::remove_dir_all(&base);
        let extracted = base.join("extracted");
        for dir in ["a", "b"] {
            let pack = extracted.join(dir);
            std::fs::create_dir_all(&pack).unwrap();
            std::fs::write(
                pack.join(MANIFEST_FILE),
                r#"{"header":{"name":"Same"},"modules":[{"type":"data"}]}"#,
            )
            .unwrap();
        }
        let roots = content::ContentRoots {
            com_mojang: base.join("com.mojang"),
            users_root: base.join("Users"),
            worlds: None,
        };
        place_addon(&extracted, TYPE_BEHAVIOR_PACK, &roots, "fallback").unwrap();
        let load = roots.com_mojang.join(BEHAVIOR_PACKS);
        assert!(load.join("Same").is_dir());
        assert!(load.join("Same (2)").is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn confirmed_pack_requires_replace_and_data_goes_to_behavior() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("import-pack-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let archive = base.join("pack.mcpack");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        writer.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(br#"{"header":{"name":"Data Pack"},"modules":[{"type":"data"}]}"#).unwrap(); writer.finish().unwrap();
        let roots = content::ContentRoots { com_mojang: base.join("mojang"), users_root: base.join("users"), worlds: None };
        let target = install_confirmed(&archive, ExtKind::Pack, &roots, "fallback", false).unwrap();
        assert_eq!(target, roots.com_mojang.join(BEHAVIOR_PACKS).join("Data Pack"));
        std::fs::write(target.join("old"), b"old bytes").unwrap();
        assert!(matches!(install_confirmed(&archive, ExtKind::Pack, &roots, "fallback", false), Err(KernelError::Conflict(_))));
        assert_eq!(std::fs::read(target.join("old")).unwrap(), b"old bytes");
        install_confirmed(&archive, ExtKind::Pack, &roots, "fallback", true).unwrap();
        assert!(!target.join("old").exists());
        assert!(install_confirmed(&archive, ExtKind::Template, &roots, "fallback", false).is_err());
        let template_archive = base.join("wrapped.mctemplate");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&template_archive).unwrap());
        writer.start_file("wrapper/template/manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(br#"{"header":{"name":"World Template"},"modules":[{"type":"world_template"}]}"#).unwrap();
        writer.start_file("wrapper/template/level.dat", zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(b"level data fixture").unwrap();
        writer.finish().unwrap();
        let template = install_confirmed(&template_archive, ExtKind::Template, &roots, "fallback", false).unwrap();
        assert_eq!(template, roots.com_mojang.join(TEMPLATES_DIR).join("World Template"));
        assert!(template.join(MANIFEST_FILE).is_file());
        assert!(template.join("level.dat").is_file());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn archive_rejects_case_collisions_and_reserved_names() {
        use std::io::Write;
        for names in [["a.txt", "A.txt"], ["CON.txt", "good.txt"], ["../escape", "good.txt"]] {
            let base = std::env::temp_dir().join(format!("import-archive-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&base).unwrap();
            let archive = base.join("a.zip"); let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            for name in names { writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap(); writer.write_all(b"x").unwrap(); }
            writer.finish().unwrap();
            assert!(extract_archive(&archive, &base.join("out")).is_err());
            std::fs::remove_dir_all(base).unwrap();
        }
    }

    fn write_marketplace_archive(path: &Path, files: &[(&str, &[u8])]) {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for &(name, bytes) in files {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn marketplace_world_uses_frozen_android_worlds_root_and_keeps_embedded_packs() {
        let base = tempfile::tempdir().unwrap();
        let com_mojang = base.path().join("instance/runtime/external/games/com.mojang");
        let worlds = com_mojang.join(WORLDS_DIR);
        let roots = content::ContentRoots {
            com_mojang: com_mojang.clone(),
            users_root: base.path().join("Users"),
            worlds: Some(worlds.clone()),
        };
        let files: &[(&str, &[u8])] = &[
            ("wrapper/Map/level.dat", b"world data fixture"),
            ("wrapper/Map/db/CURRENT", b"MANIFEST-000001"),
            ("wrapper/Map/resource_packs/custom/manifest.json", br#"{"header":{"name":"Embedded"},"modules":[{"type":"resources"}]}"#),
        ];
        let mut placed = Vec::new();
        for filename in ["Map.zip", "Map.mcpack", "Map.mcaddon", "Map.mcworld"] {
            let archive = base.path().join(filename);
            write_marketplace_archive(&archive, files);
            let world = install_staged(
                &archive, classify(filename).unwrap(), TYPE_TEXTURE_PACK, &roots, dir_name_hint(filename).as_str(),
            ).unwrap();
            assert_eq!(world.parent(), Some(worlds.as_path()));
            assert!(world.join("level.dat").is_file());
            assert!(world.join("db/CURRENT").is_file());
            assert!(world.join("resource_packs/custom/manifest.json").is_file());
            assert!(!archive.exists());
            assert!(!placed.contains(&world));
            placed.push(world);
        }
        assert_eq!(std::fs::read_dir(worlds).unwrap().count(), 4);
        assert!(!com_mojang.join(RESOURCE_PACKS).exists());
    }

    #[test]
    fn marketplace_zip_routes_world_template_by_its_own_manifest() {
        let base = tempfile::tempdir().unwrap();
        let archive = base.path().join("Template.zip");
        let roots = content::ContentRoots {
            com_mojang: base.path().join("com.mojang"),
            users_root: base.path().join("Users"),
            worlds: None,
        };
        write_marketplace_archive(&archive, &[
            ("wrapped/level.dat", b"world data fixture"),
            ("wrapped/manifest.json", br#"{"header":{"name":"Template"},"modules":[{"type":"world_template"}]}"#),
        ]);
        let landed = install_staged(&archive, ExtKind::Zip, "unknown", &roots, "Template").unwrap();
        assert_eq!(landed, roots.com_mojang.join(TEMPLATES_DIR).join("Template"));
        assert!(landed.join("level.dat").is_file());
        assert!(!roots.com_mojang.join(RESOURCE_PACKS).exists());
        assert!(!roots.com_mojang.join(WORLDS_DIR).exists());
    }

    #[test]
    fn marketplace_zip_rejects_multiple_worlds_without_falling_back_to_pack() {
        let base = tempfile::tempdir().unwrap();
        let archive = base.path().join("Maps.zip");
        let roots = content::ContentRoots {
            com_mojang: base.path().join("com.mojang"),
            users_root: base.path().join("Users"),
            worlds: None,
        };
        write_marketplace_archive(&archive, &[
            ("map_a/level.dat", b"first"),
            ("map_b/level.dat", b"second"),
            ("pack/manifest.json", br#"{"modules":[{"type":"resources"}]}"#),
        ]);
        let result = install_staged(&archive, ExtKind::Zip, TYPE_TEXTURE_PACK, &roots, "Maps");
        assert!(matches!(result, Err(KernelError::InvalidArgument(_))));
        assert!(!roots.com_mojang.join(RESOURCE_PACKS).exists());
        assert!(!roots.com_mojang.join(WORLDS_DIR).exists());
        assert!(archive.is_file());
    }

    #[test]
    fn marketplace_zip_without_world_still_installs_resource_pack() {
        let base = tempfile::tempdir().unwrap();
        let archive = base.path().join("Texture.zip");
        let roots = content::ContentRoots {
            com_mojang: base.path().join("com.mojang"),
            users_root: base.path().join("Users"),
            worlds: None,
        };
        write_marketplace_archive(&archive, &[
            ("wrapped/manifest.json", br#"{"header":{"name":"Textures"},"modules":[{"type":"resources"}]}"#),
        ]);
        let landed = install_staged(&archive, ExtKind::Zip, TYPE_BEHAVIOR_PACK, &roots, "Texture").unwrap();
        assert_eq!(landed, roots.com_mojang.join(RESOURCE_PACKS).join("Textures"));
        assert!(landed.join(MANIFEST_FILE).is_file());
    }

    #[test]
    fn marketplace_behavior_pack_stays_a_pack_even_for_a_maps_project() {
        let base = tempfile::tempdir().unwrap();
        let roots = content::ContentRoots {
            com_mojang: base.path().join("com.mojang"),
            users_root: base.path().join("Users"),
            worlds: None,
        };
        let files: &[(&str, &[u8])] = &[(
            "wrapped/manifest.json",
            br#"{"header":{"name":"Behavior"},"modules":[{"type":"data"}]}"#,
        )];
        for (filename, project_type) in [
            ("Behavior.zip", TYPE_BEHAVIOR_PACK),
            ("Behavior.mcpack", super::super::model::TYPE_WORLD),
            ("Behavior.mcaddon", super::super::model::TYPE_WORLD),
        ] {
            let archive = base.path().join(filename);
            write_marketplace_archive(&archive, files);
            let landed = install_staged(
                &archive, classify(filename).unwrap(), project_type, &roots, "Behavior",
            ).unwrap();
            assert_eq!(landed, roots.com_mojang.join(BEHAVIOR_PACKS).join("Behavior"));
            assert!(landed.join(MANIFEST_FILE).is_file());
        }
        assert!(!roots.com_mojang.join(WORLDS_DIR).exists());
        assert!(!roots.com_mojang.join(TEMPLATES_DIR).exists());
    }

    #[test]
    fn marketplace_mcaddon_receipts_require_verified_selectable_landed_trees() {
        use sha2::{Digest, Sha256};
        use crate::registry::instance_source::installed_pack_digest;
        use super::super::{receipts, ReceiptInput};

        for (ambiguous_behavior, verified, block_resource, expected_count) in [
            (false, true, false, 2),
            (true, true, false, 1),
            (false, false, false, 0),
            (false, true, true, 0),
        ] {
            let base = tempfile::tempdir().unwrap();
            std::fs::write(base.path().join(crate::modules::home::meta::META_FILE), b"{}").unwrap();
            let roots = content::ContentRoots {
                com_mojang: base.path().join("com.mojang"),
                users_root: base.path().join("Users"),
                worlds: None,
            };
            let archive = base.path().join("Combo.mcaddon");
            let mut files: Vec<(&str, &[u8])> = vec![
                ("A Behavior/manifest.json", br#"{"header":{"name":"Installed BP"},"modules":[{"type":"data"}]}"#),
                ("A Behavior/loot_tables/example.json", br#"{"pools":[]}"#),
                ("B Resources/manifest.json", br#"{"header":{"name":"Installed RP"},"modules":[{"type":"resources"}]}"#),
                ("B Resources/texts/en_US.lang", b"example=Resources"),
            ];
            if ambiguous_behavior {
                files.push(("C Behavior/manifest.json", br#"{"header":{"name":"Extra BP"},"modules":[{"type":"script"}]}"#));
            }
            write_marketplace_archive(&archive, &files);
            let sha256 = format!("{:x}", Sha256::digest(std::fs::read(&archive).unwrap()));
            let input = ReceiptInput {
                url: "https://example.com/Combo.mcaddon".into(),
                expected_sha256: Some(if verified { sha256.clone() } else { "0".repeat(64) }),
            };

            let behavior = roots.com_mojang.join(BEHAVIOR_PACKS).join("Installed BP");
            let resource_dir = roots.com_mojang.join(RESOURCE_PACKS);
            let resource = resource_dir.join("Installed RP");
            if block_resource {
                std::fs::create_dir_all(&behavior).unwrap();
                std::fs::write(behavior.join("original.txt"), b"original").unwrap();
                std::fs::write(&resource_dir, b"blocked").unwrap();
            }
            let outcome = install_staged_with_receipts(
                &archive, ExtKind::Addon, TYPE_BEHAVIOR_PACK, &roots, "Combo", Some(&input),
            );
            if block_resource {
                assert!(outcome.is_err());
                assert_eq!(std::fs::read(behavior.join("original.txt")).unwrap(), b"original");
                assert!(!behavior.join(MANIFEST_FILE).exists());
                assert!(receipts::read(base.path()).is_empty());
                assert!(archive.is_file());
                continue;
            }
            assert_eq!(outcome.unwrap(), behavior);
            assert!(!archive.exists());
            if ambiguous_behavior {
                assert!(roots.com_mojang.join(BEHAVIOR_PACKS).join("Extra BP").is_dir());
            }

            let receipts = receipts::read(base.path());
            assert_eq!(receipts.len(), expected_count);
            let bp_digest = installed_pack_digest(&behavior).unwrap();
            let rp_digest = installed_pack_digest(&resource).unwrap();
            assert_ne!(bp_digest, rp_digest);
            for (path, kind, digest, expected) in [
                (&behavior, "behavior-pack", &bp_digest, verified && !ambiguous_behavior),
                (&resource, "resource-pack", &rp_digest, verified),
            ] {
                let key = receipts::relative_key(base.path(), path).unwrap();
                assert_eq!(receipts.contains_key(&key), expected);
                if let Some(receipt) = receipts.get(&key) {
                    assert_eq!(receipt.kind, kind);
                    assert_eq!(receipt.tree_sha256.as_deref(), Some(digest.as_str()));
                    assert_eq!(receipt.archive_sha256.as_deref(), Some(sha256.as_str()));
                    assert_eq!(receipt.url.as_deref(), Some(input.url.as_str()));
                }
            }
        }
    }

    /// 端到端：真实 addon 结构（任意命名多包）经 `install_staged` 解包、落位，
    /// 并删除暂存归档。
    #[test]
    fn install_staged_addon_places_all_packs_and_removes_archive() {
        use std::io::Write;
        let base = std::env::temp_dir().join("copper-addon-e2e-test");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let archive = base.join("sample.addon");
        {
            let file = std::fs::File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options: zip::write::FileOptions<'_, ()> =
                zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, manifest) in [
                ("Pack [BP]/manifest.json", r#"{"header":{"name":"Sample BP"},"modules":[{"type":"data"}]}"#),
                ("Pack [RP]/manifest.json", r#"{"header":{"name":"Sample RP"},"modules":[{"type":"resources"}]}"#),
            ] {
                zip.start_file(name, options).unwrap();
                zip.write_all(manifest.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        let roots = content::ContentRoots {
            com_mojang: base.join("com.mojang"),
            users_root: base.join("Users"),
            worlds: None,
        };
        std::fs::create_dir_all(&roots.com_mojang).unwrap();
        let landed = install_staged(&archive, ExtKind::Addon, "", &roots, "fallback").unwrap();
        assert_eq!(landed, roots.com_mojang.join(BEHAVIOR_PACKS).join("Sample BP"));
        assert!(roots.com_mojang.join(RESOURCE_PACKS).join("Sample RP").join(MANIFEST_FILE).is_file());
        assert!(!archive.exists(), "落位成功后暂存归档必须删除");
        let _ = std::fs::remove_dir_all(&base);
    }
}