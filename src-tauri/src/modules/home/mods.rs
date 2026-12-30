//! 模组管理（文件层）：`<版本目录>/mods/<模组文件夹>/manifest.json`。
//!
//! 协议对齐 LeviLauncher / LiteLoader（`libs/LeviLauncher/internal/mods/mods.go`）：
//! - 清单文件名 `manifest.json`，字段 `name / entry / version / type / author`；
//! - 启用 / 停用 = `manifest.json` ⇄ `manifest.json.close` 改名；
//! - 删除 = 移除整个模组文件夹。
//!
//! **范围**：本模块只做文件层管理，不涉及模组加载器本体（注入 / 预加载）。
//! 模组能否真正生效取决于版本内是否已安装加载器，本页不做保证。
//!
//! **导入安全**：压缩包内路径经规范化（拒绝 `..` / 绝对路径 / 盘符），拒绝符号链接，
//! 包内 `manifest.json` 必须唯一、`entry` 必须命中；解包先落 staging 临时目录，
//! 完成后原子替换目标目录；重名默认拒绝（`KernelError::Conflict`），`overwrite` 显式覆盖。

use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::KernelError;
use crate::state::KernelContext;

use crate::services::instance_metadata::resolve_version_dir;

/// 清单文件名。
pub const MANIFEST_FILE: &str = "manifest.json";
/// 停用态清单后缀（改名即停用）。
pub const MANIFEST_DISABLED_SUFFIX: &str = ".close";
/// 单 DLL 导入的默认模组类型。
pub const DEFAULT_DLL_TYPE: &str = "preload-native";
/// 单 DLL 导入的默认版本号。
pub const DEFAULT_DLL_VERSION: &str = "0.0.0";
/// 单 DLL 导入的大小上限（防误选超大文件）。
const MAX_DLL_BYTES: u64 = 64 * 1024 * 1024;
/// 加载器本体在模组目录里的规范名（文件夹 / 清单 / 入口都可能是这个值）。
const LEVILAMINA_NAME: &str = "LeviLamina";
/// 加载器由实例加载器模块管理，模组列表必须对它只读且不可见。
const LEVILAMINA_MANAGED: &str = "levilamina_managed_by_loader: LeviLamina 由加载器管理，不能在模组列表中修改";

/// 模组清单（与 LeviLauncher `types.ModManifestJson` 一致）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModManifest {
    pub name: String,
    #[serde(default)]
    pub entry: String,
    #[serde(default)]
    pub version: String,
    #[serde(default, rename = "type")]
    pub mod_type: String,
    /// 空作者不落盘（与 LeviLauncher 一致）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// 介绍文案（可选扩展，LeviLauncher 清单里没有这一项，缺省为空）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// 图标文件名（可选扩展，相对模组目录；缺省时回退 pack_icon.png / icon.png）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// 客户端 / 服务端标记（LeviLamina 清单里的 platform）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub platform: String,
    /// 清单里的其它扩展字段（LeviLamina 本体用 extraInfo 放 sentry 配置）；
    /// 原样保留，导入 / 编辑回写时不能丢。
    #[serde(default, rename = "extraInfo", skip_serializing_if = "Option::is_none")]
    pub extra_info: Option<Value>,
}

/// 模组视图（前端列表用）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModView {
    /// 模组文件夹名（后续操作的句柄）。
    pub folder: String,
    pub name: String,
    pub version: String,
    pub mod_type: String,
    pub author: String,
    pub entry: String,
    pub enabled: bool,
    /// 模组文件夹绝对路径。
    pub path: String,
    /// 介绍文案；清单里没有时为空串。
    pub description: String,
    /// 图标 data URL；没有图标为 None，前端回退到默认图标。
    pub icon: Option<String>,
    /// 该模组对应的内容下载记录 id（手动导入的模组为 None，「详情」入口据此启用）。
    pub source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lip_package: Option<LipPackageView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LipPackageView {
    pub key: String,
    pub id: String,
    pub variant: String,
    pub version: String,
    pub explicit: bool,
}

/// 模组清单结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModListResult {
    pub mods: Vec<ModView>,
    /// 缺少清单被跳过的目录数（前端据此提示）。
    pub skipped: usize,
}

/// 是否加载器本体：文件夹、清单名或入口命中都算。
///
/// lip 安装的 LeviLamina 通常落在 `mods/LeviLamina`，但用户也可能把它解到别的
/// 文件夹；只认文件夹名会漏掉后者，导致“屏蔽”形同虚设。
fn is_levilamina_mod(folder: &str, manifest: &ModManifest) -> bool {
    folder.trim().eq_ignore_ascii_case(LEVILAMINA_NAME)
        || manifest.name.trim().eq_ignore_ascii_case(LEVILAMINA_NAME)
        || manifest.entry.trim().eq_ignore_ascii_case("LeviLamina.dll")
        || manifest.entry.trim().eq_ignore_ascii_case("LeviLamina.so")
}

fn is_levilamina_view(view: &ModView) -> bool {
    view.folder.trim().eq_ignore_ascii_case(LEVILAMINA_NAME)
        || view.name.trim().eq_ignore_ascii_case(LEVILAMINA_NAME)
        || view.entry.trim().eq_ignore_ascii_case("LeviLamina.dll")
        || view.entry.trim().eq_ignore_ascii_case("LeviLamina.so")
}

/// 任何会改动模组文件的入口都先过这一关。
fn ensure_mod_manageable(root: &Path, folder: &str) -> Result<PathBuf, KernelError> {
    if folder.trim().eq_ignore_ascii_case(LEVILAMINA_NAME) {
        return Err(KernelError::InvalidArgument(LEVILAMINA_MANAGED.into()));
    }
    let dir = resolve_mod_dir(root, folder)?;
    if let Some((manifest, _)) = load_manifest(&dir) {
        if is_levilamina_mod(folder, &manifest) {
            return Err(KernelError::InvalidArgument(LEVILAMINA_MANAGED.into()));
        }
    }
    Ok(dir)
}

// ---------------------------------------------------------------- 上下文绑定层

pub(crate) use crate::services::instance_metadata::mods_dir_at;
use crate::services::instance_metadata::ensure_mod_management_allowed;

pub fn mods_dir(kernel: &KernelContext, name: &str, create: bool) -> Result<PathBuf, KernelError> {
    #[cfg(windows)]
    if super::compat_directory::is_id(name) {
        let dir = mods_dir_at(&super::compat_directory::resolve(kernel, name)?.path);
        if create { std::fs::create_dir_all(&dir)?; }
        return Ok(dir);
    }
    crate::services::instance_metadata::mods_dir(&kernel.versions_root(), name, create)
}

/// 列出模组。
pub fn list_mods(kernel: &KernelContext, name: &str) -> Result<ModListResult, KernelError> {
    let dir = mods_dir(kernel, name, true)?;
    let mut result = list_mods_at(&dir)?;
    // 加载器本体由实例加载器管理：列表里隐藏，避免用户把它当普通模组删除。
    result.mods.retain(|view| !is_levilamina_view(view));
    Ok(result)
}

/// Keep UI file changes (especially manifest toggles) outside a lip transaction.
#[cfg(windows)]
fn lock_mod_write(root: &Path) -> Result<Option<crate::services::lip_engine::WorkspaceLock>, KernelError> {
    use crate::services::{lip_engine as lip, loader_recovery};
    let Some(workspace) = root.parent().filter(|parent| parent.join(".lip").is_dir()) else { return Ok(None) };
    let lock = lip::acquire_workspace_lock(workspace).map_err(loader_recovery::map_lip)?;
    if lip::workspace::has_pending(workspace) {
        return Err(KernelError::Conflict("recovery_required".into()).with_code("pc_mod_updates", "recovery_required"));
    }
    Ok(Some(lock))
}

/// List only installed Android preload-native modules with a safe shared-library entry.
pub fn list_android_native_modules(kernel: &KernelContext, name: &str) -> Result<ModListResult, KernelError> {
    let root = mods_dir(kernel, name, false)?;
    let mut result = list_mods_at(&root)?;
    result.mods.retain(|view| {
        !is_levilamina_view(view) && is_android_native_module(&root, &view.folder, view.enabled)
    });
    Ok(result)
}

/// Toggle or remove only a validated Android preload-native module.
pub fn set_android_native_module_enabled(kernel: &KernelContext, name: &str, folder: &str, enabled: bool) -> Result<(), KernelError> {
    let root = mods_dir(kernel, name, false)?;
    ensure_mod_manageable(&root, folder)?;
    let dir = validate_android_native_module(&root, folder)?;
    let (manifest, current_enabled) = load_manifest(&dir).ok_or_else(|| KernelError::InvalidArgument("Android native module manifest is invalid".into()))?;
    validate_native_entry(&dir, &manifest.entry)?;
    if current_enabled != enabled { set_enabled_at(&root, folder, enabled)?; }
    publish_changed(kernel, name);
    Ok(())
}

pub fn remove_android_native_module(kernel: &KernelContext, name: &str, folder: &str) -> Result<(), KernelError> {
    let root = mods_dir(kernel, name, false)?;
    ensure_mod_manageable(&root, folder)?;
    validate_android_native_module(&root, folder)?;
    remove_mod_at(&root, folder)?;
    publish_changed(kernel, name);
    Ok(())
}

fn is_android_native_module(root: &Path, folder: &str, enabled: bool) -> bool {
    validate_android_native_module(root, folder).ok().and_then(|dir| {
        let manifest_name = if enabled { MANIFEST_FILE.to_owned() } else { disabled_manifest_name() };
        let manifest = read_manifest(&dir.join(manifest_name))?;
        if manifest.mod_type != DEFAULT_DLL_TYPE { return None; }
        validate_native_entry(&dir, &manifest.entry).ok().map(|_| ())
    }).is_some()
}

fn validate_android_native_module(root: &Path, folder: &str) -> Result<PathBuf, KernelError> {
    let dir = resolve_mod_dir(root, folder)?;
    if std::fs::symlink_metadata(&dir)?.file_type().is_symlink() {
        return Err(KernelError::InvalidArgument("Native module directories cannot be symlinks".into()));
    }
    let (manifest, _) = load_manifest(&dir).ok_or_else(|| KernelError::InvalidArgument("Android native module manifest is invalid".into()))?;
    if manifest.mod_type != DEFAULT_DLL_TYPE { return Err(KernelError::InvalidArgument("Not an Android native module".into())); }
    validate_native_entry(&dir, &manifest.entry)?;
    Ok(dir)
}

fn validate_native_entry(dir: &Path, entry: &str) -> Result<PathBuf, KernelError> {
    let normalized = normalize_archive_path(entry.trim()).ok_or_else(|| KernelError::InvalidArgument("Invalid native module entry".into()))?;
    if normalized.is_empty() || !normalized.to_ascii_lowercase().ends_with(".so") { return Err(KernelError::InvalidArgument("Native module entry must be a .so file".into())); }
    let root = std::fs::canonicalize(dir)?;
    let candidate = root.join(normalized.replace('/', std::path::MAIN_SEPARATOR_STR));
    let mut cursor = root.clone();
    for part in normalized.split('/') {
        cursor.push(part);
        if std::fs::symlink_metadata(&cursor)?.file_type().is_symlink() {
            return Err(KernelError::InvalidArgument("Native module entry cannot traverse symlinks".into()));
        }
    }
    let path = std::fs::canonicalize(candidate)?;
    if !path.starts_with(&root) || !path.is_file() { return Err(KernelError::InvalidArgument("Native module entry escapes its module directory".into())); }
    Ok(path)
}

/// 批量启用 / 停用（多选操作）。只广播一次变更事件.
pub fn set_mods_enabled(
    kernel: &KernelContext,
    name: &str,
    folders: &[String],
    enabled: bool,
) -> Result<usize, KernelError> {
    let root = mods_dir(kernel, name, false)?;
    #[cfg(windows)]
    let _guard = lock_mod_write(&root)?;
    let mut changed = 0usize;
    for folder in folders {
        ensure_mod_manageable(&root, folder)?;
        set_enabled_at(&root, folder, enabled)?;
        changed += 1;
    }
    if changed > 0 {
        publish_changed(kernel, name);
    }
    Ok(changed)
}

/// 批量删除（多选操作）。只广播一次变更事件。
pub fn remove_mods(
    kernel: &KernelContext,
    name: &str,
    folders: &[String],
) -> Result<usize, KernelError> {
    let root = mods_dir(kernel, name, false)?;
    #[cfg(windows)]
    let _guard = lock_mod_write(&root)?;
    let mut removed = 0usize;
    #[cfg(windows)]
    for folder in folders { crate::commands::pc_mod_updates::ensure_unowned(&root, folder)?; }
    for folder in folders {
        ensure_mod_manageable(&root, folder)?;
        remove_mod_at(&root, folder)?;
        removed += 1;
    }
    if removed > 0 {
        publish_changed(kernel, name);
    }
    Ok(removed)
}

/// 从 ZIP 导入模组（`source` 为本地压缩包路径）。
pub fn import_zip(
    kernel: &KernelContext,
    name: &str,
    source: &str,
    overwrite: bool,
) -> Result<ModView, KernelError> {
    let root = mods_dir(kernel, name, true)?;
    #[cfg(windows)]
    let _guard = lock_mod_write(&root)?;
    let view = import_zip_at(&root, Path::new(source), overwrite)?;
    publish_changed(kernel, name);
    Ok(view)
}

/// 从单个 DLL 导入模组（自动生成清单）。
pub fn import_dll(
    kernel: &KernelContext,
    name: &str,
    source: &str,
    mod_name: &str,
    mod_type: &str,
    version: &str,
    overwrite: bool,
) -> Result<ModView, KernelError> {
    let root = mods_dir(kernel, name, true)?;
    #[cfg(windows)]
    let _guard = lock_mod_write(&root)?;
    let view = import_dll_at(
        &root,
        Path::new(source),
        mod_name,
        mod_type,
        version,
        overwrite,
    )?;
    publish_changed(kernel, name);
    Ok(view)
}

/// 启用 / 停用模组。
pub fn set_mod_enabled(
    kernel: &KernelContext,
    name: &str,
    folder: &str,
    enabled: bool,
) -> Result<(), KernelError> {
    let root = mods_dir(kernel, name, false)?;
    #[cfg(windows)]
    let _guard = lock_mod_write(&root)?;
    ensure_mod_manageable(&root, folder)?;
    set_enabled_at(&root, folder, enabled)?;
    publish_changed(kernel, name);
    Ok(())
}

/// 删除模组（移除整个模组文件夹）。
pub fn remove_mod(kernel: &KernelContext, name: &str, folder: &str) -> Result<(), KernelError> {
    let root = mods_dir(kernel, name, false)?;
    #[cfg(windows)]
    let _guard = lock_mod_write(&root)?;
    #[cfg(windows)]
    crate::commands::pc_mod_updates::ensure_unowned(&root, folder)?;
    ensure_mod_manageable(&root, folder)?;
    remove_mod_at(&root, folder)?;
    publish_changed(kernel, name);
    Ok(())
}

/// 编辑模组清单（`name / entry / version / type / author`；`type` 为自由文本）。
#[allow(clippy::too_many_arguments)]
pub fn save_mod_manifest(
    kernel: &KernelContext,
    name: &str,
    folder: &str,
    mod_name: &str,
    entry: &str,
    version: &str,
    mod_type: &str,
    author: &str,
) -> Result<ModView, KernelError> {
    let root = mods_dir(kernel, name, false)?;
    #[cfg(windows)]
    let _guard = lock_mod_write(&root)?;
    ensure_mod_manageable(&root, folder)?;
    let view = save_manifest_at(&root, folder, mod_name, entry, version, mod_type, author)?;
    publish_changed(kernel, name);
    Ok(view)
}

/// 广播模组变更（事件名点号转连字符后前端订阅 `mods-changed`）。
fn publish_changed(kernel: &KernelContext, name: &str) {
    kernel
        .events()
        .publish("mods.changed", serde_json::json!({ "name": name }));
}

// ---------------------------------------------------------------- 纯文件层

/// 列出模组目录下的模组（无清单目录跳过并计数）。
pub(crate) fn list_mods_at(root: &Path) -> Result<ModListResult, KernelError> {
    let mut mods = Vec::new();
    let mut skipped = 0usize;
    if root.is_dir() {
        for entry in std::fs::read_dir(root)?.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let folder = entry.file_name().to_string_lossy().into_owned();
            // 跳过临时目录（导入 staging / 覆盖备份）。
            if folder.starts_with('.') {
                continue;
            }
            match load_manifest(&path) {
                Some((manifest, enabled)) => {
                    mods.push(to_view(&path, folder, manifest, enabled));
                }
                None => skipped += 1,
            }
        }
    }
    mods.sort_by_key(|m| m.folder.to_lowercase());
    Ok(ModListResult { mods, skipped })
}

/// Scan only manifest metadata for background market work (never read local images here).
#[cfg(windows)]
pub(crate) fn local_manifest_summaries(root: &Path) -> Result<Vec<(String, String, String)>, KernelError> {
    let mut result = Vec::new();
    if !root.is_dir() { return Ok(result); }
    let canonical = root.canonicalize()?;
    for entry in std::fs::read_dir(root)?.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if folder.starts_with('.') || !path.is_dir() || !path.canonicalize().is_ok_and(|p| p == canonical.join(&folder)) { continue; }
        if let Some((manifest, _)) = load_manifest(&path) {
            if !is_levilamina_mod(&folder, &manifest) {
                result.push((folder, manifest.name, manifest.version));
            }
        }
    }
    result.sort();
    Ok(result)
}

/// 启用 / 停用：清单文件改名（幂等，状态已一致时直接返回）。
fn set_enabled_at(root: &Path, folder: &str, enabled: bool) -> Result<(), KernelError> {
    let dir = resolve_mod_dir(root, folder)?;
    let enabled_path = dir.join(MANIFEST_FILE);
    let disabled_path = dir.join(disabled_manifest_name());
    if enabled {
        if enabled_path.is_file() {
            return Ok(());
        }
        if !disabled_path.is_file() {
            return Err(KernelError::InvalidArgument("模组清单缺失".into()));
        }
        std::fs::rename(&disabled_path, &enabled_path)?;
    } else {
        if disabled_path.is_file() {
            return Ok(());
        }
        if !enabled_path.is_file() {
            return Err(KernelError::InvalidArgument("模组清单缺失".into()));
        }
        std::fs::rename(&enabled_path, &disabled_path)?;
    }
    Ok(())
}

/// 删除模组文件夹。
fn remove_mod_at(root: &Path, folder: &str) -> Result<(), KernelError> {
    let dir = resolve_mod_dir(root, folder)?;
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

/// 编辑清单：保留清单中的其它字段，仅覆盖这 5 项。
#[allow(clippy::too_many_arguments)]
fn save_manifest_at(
    root: &Path,
    folder: &str,
    mod_name: &str,
    entry: &str,
    version: &str,
    mod_type: &str,
    author: &str,
) -> Result<ModView, KernelError> {
    let dir = resolve_mod_dir(root, folder)?;
    let mod_name = mod_name.trim();
    let entry = entry.trim();
    let version = version.trim();
    let mod_type = mod_type.trim();
    let author = author.trim();
    if mod_name.is_empty() || entry.is_empty() || version.is_empty() || mod_type.is_empty() {
        return Err(KernelError::InvalidArgument(
            "名称 / 入口 / 版本 / 类型均不能为空".into(),
        ));
    }

    // 启用态与停用态的清单文件都要同步（存在哪个写哪个）。
    let mut targets: Vec<(PathBuf, bool)> = Vec::new();
    let enabled_path = dir.join(MANIFEST_FILE);
    let disabled_path = dir.join(disabled_manifest_name());
    if enabled_path.is_file() {
        targets.push((enabled_path, true));
    }
    if disabled_path.is_file() {
        targets.push((disabled_path, false));
    }
    if targets.is_empty() {
        return Err(KernelError::InvalidArgument("模组清单缺失".into()));
    }

    for (path, _) in &targets {
        let mut map = read_manifest_map(path)?;
        set_ci(&mut map, "name", Value::String(mod_name.into()));
        set_ci(&mut map, "entry", Value::String(entry.into()));
        set_ci(&mut map, "version", Value::String(version.into()));
        set_ci(&mut map, "type", Value::String(mod_type.into()));
        if author.is_empty() {
            remove_ci(&mut map, "author");
        } else {
            set_ci(&mut map, "author", Value::String(author.into()));
        }
        write_manifest_map(path, &map)?;
    }

    // 视图从磁盘重读：编辑只覆盖 5 个字段，介绍 / 图标等扩展字段要跟着清单走，
    // 不能在内存里拼一个缺字段的结构体。
    let (manifest, enabled) = load_manifest(&dir)
        .ok_or_else(|| KernelError::InvalidArgument("模组清单缺失".into()))?;
    Ok(to_view(&dir, folder.trim().to_string(), manifest, enabled))
}

/// ZIP 导入核心：解包 → 校验 → staging → 原子替换。
fn import_zip_at(root: &Path, source: &Path, overwrite: bool) -> Result<ModView, KernelError> {
    std::fs::create_dir_all(root)?;
    let file = File::open(source)
        .map_err(|e| KernelError::InvalidArgument(format!("无法读取压缩包: {e}")))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| KernelError::InvalidArgument(format!("压缩包解析失败: {e}")))?;

    let layout = inspect_archive(&mut archive)?;
    #[cfg(windows)]
    crate::commands::pc_mod_updates::ensure_unowned(root, &layout.folder)?;
    let target = root.join(&layout.folder);
    if target.exists() && !overwrite {
        return Err(KernelError::Conflict(format!(
            "模组文件夹 `{}` 已存在",
            layout.folder
        )));
    }

    let staging = staging_dir(root);
    std::fs::create_dir_all(&staging)?;
    if let Err(e) = extract_archive(&mut archive, &layout.manifest_dir, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if let Err(e) = replace_dir(&staging, &target, overwrite) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }

    let (manifest, enabled) = load_manifest(&target)
        .ok_or_else(|| KernelError::InvalidArgument("导入后清单缺失".into()))?;
    Ok(to_view(&target, layout.folder, manifest, enabled))
}

/// 单 DLL 导入核心：写入 DLL + 生成清单。
fn import_dll_at(
    root: &Path,
    source: &Path,
    mod_name: &str,
    mod_type: &str,
    version: &str,
    overwrite: bool,
) -> Result<ModView, KernelError> {
    std::fs::create_dir_all(root)?;
    let file_name = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| KernelError::InvalidArgument("非法的 DLL 路径".into()))?;
    if !file_name.to_ascii_lowercase().ends_with(".dll") {
        return Err(KernelError::InvalidArgument("请选择 DLL 文件".into()));
    }
    let stem = &file_name[..file_name.len() - ".dll".len()];
    let folder = {
        let given = mod_name.trim();
        if given.is_empty() { stem } else { given }
    }
    .to_string();
    validate_folder_name(&folder)?;
    validate_folder_name(file_name.as_str())?;

    if std::fs::metadata(source)?.len() > MAX_DLL_BYTES {
        return Err(KernelError::InvalidArgument("DLL 文件过大".into()));
    }

    #[cfg(windows)]
    crate::commands::pc_mod_updates::ensure_unowned(root, &folder)?;
    let target = root.join(&folder);
    if target.exists() && !overwrite {
        return Err(KernelError::Conflict(format!("模组文件夹 `{folder}` 已存在")));
    }

    let data = std::fs::read(source)?;
    let manifest = ModManifest {
        name: folder.clone(),
        entry: file_name.clone(),
        version: if version.trim().is_empty() {
            DEFAULT_DLL_VERSION.into()
        } else {
            version.trim().into()
        },
        mod_type: if mod_type.trim().is_empty() {
            DEFAULT_DLL_TYPE.into()
        } else {
            mod_type.trim().into()
        },
        author: String::new(),
        description: String::new(),
        icon: String::new(),
        ..Default::default()
    };

    let staging = staging_dir(root);
    std::fs::create_dir_all(&staging)?;
    let extracted = (|| -> Result<(), KernelError> {
        std::fs::write(staging.join(&file_name), &data)?;
        write_manifest(&staging.join(MANIFEST_FILE), &manifest)
    })();
    if let Err(e) = extracted {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if let Err(e) = replace_dir(&staging, &target, overwrite) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }

    let (saved, enabled) = load_manifest(&target)
        .ok_or_else(|| KernelError::InvalidArgument("导入后清单缺失".into()))?;
    Ok(to_view(&target, folder, saved, enabled))
}

/// 压缩包布局（目标模组文件夹名 + 清单所在层级）。
struct ArchiveLayout {
    /// 目标模组文件夹名（清单所在目录名，或根布局下的模组名）。
    folder: String,
    /// 清单所在目录（相对包根；根布局为空串）。
    manifest_dir: String,
}

/// 扫描压缩包：拒绝非法路径与符号链接，定位唯一清单并校验 `entry` 命中。
fn inspect_archive<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Result<ArchiveLayout, KernelError> {
    let mut files: Vec<String> = Vec::new();
    let mut manifest_dir: Option<String> = None;
    let mut manifest_raw: Option<Vec<u8>> = None;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| KernelError::InvalidArgument(format!("压缩包解析失败: {e}")))?;
        if entry.is_symlink() {
            return Err(KernelError::InvalidArgument("压缩包内含符号链接".into()));
        }
        let raw_name = entry.name().to_string();
        let normalized = normalize_archive_path(&raw_name).ok_or_else(|| {
            KernelError::InvalidArgument(format!("压缩包内含非法路径: {raw_name}"))
        })?;
        if normalized.is_empty() || entry.is_dir() {
            continue;
        }
        let base = normalized.rsplit('/').next().unwrap_or(&normalized);
        if base.eq_ignore_ascii_case(MANIFEST_FILE) {
            if manifest_dir.is_some() {
                return Err(KernelError::InvalidArgument(
                    "压缩包内含多个 manifest.json".into(),
                ));
            }
            let mut raw = Vec::new();
            entry
                .read_to_end(&mut raw)
                .map_err(|e| KernelError::InvalidArgument(format!("压缩包读取失败: {e}")))?;
            manifest_dir = Some(
                normalized
                    .rsplit_once('/')
                    .map(|(dir, _)| dir.to_string())
                    .unwrap_or_default(),
            );
            manifest_raw = Some(raw);
        }
        files.push(normalized);
    }

    let manifest_raw = manifest_raw
        .ok_or_else(|| KernelError::InvalidArgument("压缩包内缺少 manifest.json".into()))?;
    let manifest_dir = manifest_dir.unwrap_or_default();
    let manifest = parse_manifest(&manifest_raw)
        .map_err(|_| KernelError::InvalidArgument("manifest.json 格式错误".into()))?;
    for (label, value) in [
        ("name", &manifest.name),
        ("entry", &manifest.entry),
        ("version", &manifest.version),
        ("type", &manifest.mod_type),
    ] {
        if value.trim().is_empty() {
            return Err(KernelError::InvalidArgument(format!(
                "manifest.json 缺少字段 {label}"
            )));
        }
    }

    let folder = if manifest_dir.is_empty() {
        manifest.name.trim().to_string()
    } else {
        manifest_dir
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string()
    };
    validate_folder_name(&folder)?;

    // entry 相对清单所在目录，必须命中包内文件。
    let entry_path = normalize_archive_path(manifest.entry.trim())
        .ok_or_else(|| KernelError::InvalidArgument("manifest.json 的 entry 非法".into()))?;
    if entry_path.is_empty() {
        return Err(KernelError::InvalidArgument("manifest.json 的 entry 非法".into()));
    }
    let prefix = if manifest_dir.is_empty() {
        String::new()
    } else {
        format!("{manifest_dir}/")
    };
    let hit = files.iter().any(|file| {
        let relative = if prefix.is_empty() {
            Some(file.as_str())
        } else {
            file.strip_prefix(&prefix)
        };
        matches!(relative, Some(rel) if rel.eq_ignore_ascii_case(&entry_path))
    });
    if !hit {
        return Err(KernelError::InvalidArgument(format!(
            "压缩包内未找到入口文件 {entry_path}"
        )));
    }

    Ok(ArchiveLayout {
        folder,
        manifest_dir,
    })
}

/// 把清单所在目录下的条目平铺解到 `staging`（清单目录之外的条目忽略）。
fn extract_archive<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    manifest_dir: &str,
    staging: &Path,
) -> Result<(), KernelError> {
    let prefix = if manifest_dir.is_empty() {
        String::new()
    } else {
        format!("{manifest_dir}/")
    };
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| KernelError::InvalidArgument(format!("压缩包解析失败: {e}")))?;
        let raw_name = entry.name().to_string();
        let normalized = normalize_archive_path(&raw_name).ok_or_else(|| {
            KernelError::InvalidArgument(format!("压缩包内含非法路径: {raw_name}"))
        })?;
        let relative = if prefix.is_empty() {
            normalized
        } else {
            match normalized.strip_prefix(&prefix) {
                Some(rest) => rest.to_string(),
                None => continue,
            }
        };
        if relative.is_empty() {
            continue;
        }
        let target = staging.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if entry.is_symlink() {
            return Err(KernelError::InvalidArgument("压缩包内含符号链接".into()));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

/// 原子替换目标目录：`staging` → `target`；覆盖时先把旧目录挪到备份，失败则回滚。
fn replace_dir(staging: &Path, target: &Path, overwrite: bool) -> Result<(), KernelError> {
    if !target.exists() {
        std::fs::rename(staging, target)?;
        return Ok(());
    }
    if !overwrite {
        return Err(KernelError::Conflict(format!(
            "模组文件夹 `{}` 已存在",
            target.file_name().unwrap_or_default().to_string_lossy()
        )));
    }
    // 备份必须与目标同级：放进目标目录内部会变成「目录移入自身」而被系统拒绝。
    let backup = sibling_staging(target);
    std::fs::rename(target, &backup)?;
    if let Err(e) = std::fs::rename(staging, target) {
        if let Err(rollback) = std::fs::rename(&backup, target) {
            log::error!("[home] 模组导入回滚失败: {rollback}");
        }
        return Err(KernelError::Io(e));
    }
    if let Err(e) = std::fs::remove_dir_all(&backup) {
        log::warn!("[home] 模组导入后清理备份失败: {e}");
    }
    Ok(())
}

/// 模组目录内的临时目录（解包 staging 用；同盘，保证 rename 原子）。
fn staging_dir(parent: &Path) -> PathBuf {
    parent.join(format!(".mod-tmp-{}", uuid::Uuid::new_v4()))
}

/// 与目标同级的临时目录（覆盖备份用；不能落在目标目录内部）。
fn sibling_staging(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or(target);
    parent.join(format!(".mod-tmp-{}", uuid::Uuid::new_v4()))
}

/// 停用态清单文件名。
fn disabled_manifest_name() -> String {
    format!("{MANIFEST_FILE}{MANIFEST_DISABLED_SUFFIX}")
}

/// 读取模组清单：优先启用态，其次停用态；两者都不可读返回 `None`。
fn load_manifest(mod_dir: &Path) -> Option<(ModManifest, bool)> {
    if let Some(manifest) = read_manifest(&mod_dir.join(MANIFEST_FILE)) {
        return Some((manifest, true));
    }
    read_manifest(&mod_dir.join(disabled_manifest_name())).map(|manifest| (manifest, false))
}

/// 解析模组目录：必须是模组目录下的直接子目录（防路径逃逸）。
fn resolve_mod_dir(root: &Path, folder: &str) -> Result<PathBuf, KernelError> {
    let folder = folder.trim();
    if folder.is_empty() || folder == "." || folder == ".." {
        return Err(KernelError::InvalidArgument("非法的模组文件夹名".into()));
    }
    validate_folder_name(folder)?;
    let dir = root.join(folder);
    if !dir.is_dir() {
        return Err(KernelError::InvalidArgument(format!(
            "模组 `{folder}` 不存在"
        )));
    }
    Ok(dir)
}

/// 校验模组文件夹名 / 文件名：单段、无分隔符与盘符、符合 Windows 命名规则。
fn validate_folder_name(name: &str) -> Result<(), KernelError> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err(KernelError::InvalidArgument("非法的模组文件夹名".into()));
    }
    if name.len() > 96 {
        return Err(KernelError::InvalidArgument("模组文件夹名过长".into()));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(KernelError::InvalidArgument("模组文件夹名不能以点或空格结尾".into()));
    }
    if name.chars().any(|c| {
        matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') || c.is_control()
    }) {
        return Err(KernelError::InvalidArgument("模组文件夹名含非法字符".into()));
    }
    Ok(())
}

/// 规范化压缩包内路径。返回 `None` 表示非法（绝对路径 / 盘符 / `..` 逃逸），
/// 返回空串表示该条目规范化后无有效路径（如包根目录），调用方应跳过。
fn normalize_archive_path(raw: &str) -> Option<String> {
    let unified = raw.trim().replace('\\', "/");
    let stripped = unified.trim_start_matches("./");
    if stripped.starts_with('/') || stripped.contains(':') {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in stripped.split('/') {
        match segment {
            "" | "." => continue,
            ".." => return None,
            other => segments.push(other),
        }
    }
    Some(segments.join("/"))
}

/// 读取清单为结构体（键名大小写不敏感，与 LeviLauncher `JsonCompatBytes` 同义）。
fn read_manifest(path: &Path) -> Option<ModManifest> {
    let raw = std::fs::read(path).ok()?;
    parse_manifest(&raw).ok()
}

/// 按 LeviLauncher `JsonCompatBytes` 规则清理 JSON 注释和尾随逗号。
fn json_compat_bytes(raw: &[u8]) -> Vec<u8> {
    // UTF-8 BOM 会让 serde_json 直接判为非法 JSON，先剥掉。
    let raw = if raw.len() >= 3 && raw[0] == 0xEF && raw[1] == 0xBB && raw[2] == 0xBF {
        &raw[3..]
    } else {
        raw
    };
    let mut without_comments = Vec::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < raw.len() {
        let byte = raw[index];
        if in_string {
            without_comments.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'\"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'\"' {
            in_string = true;
            without_comments.push(byte);
            index += 1;
        } else if byte == b'/' && index + 1 < raw.len() && raw[index + 1] == b'/' {
            index += 2;
            while index < raw.len() && raw[index] != b'\n' {
                index += 1;
            }
        } else if byte == b'/' && index + 1 < raw.len() && raw[index + 1] == b'*' {
            index += 2;
            while index + 1 < raw.len() && !(raw[index] == b'*' && raw[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(raw.len());
        } else {
            without_comments.push(byte);
            index += 1;
        }
    }

    let mut cleaned = Vec::with_capacity(without_comments.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < without_comments.len() {
        let byte = without_comments[index];
        if in_string {
            cleaned.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'\"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'\"' {
            in_string = true;
            cleaned.push(byte);
            index += 1;
        } else if byte == b',' {
            let mut next = index + 1;
            while next < without_comments.len() && without_comments[next].is_ascii_whitespace() {
                next += 1;
            }
            if next == without_comments.len() || !matches!(without_comments[next], b'}' | b']') {
                cleaned.push(byte);
            }
            index += 1;
        } else {
            cleaned.push(byte);
            index += 1;
        }
    }
    cleaned
}

/// 解析清单字节。
fn parse_manifest(raw: &[u8]) -> Result<ModManifest, KernelError> {
    let value: Value = serde_json::from_slice(&json_compat_bytes(raw))?;
    let map = value
        .as_object()
        .ok_or_else(|| KernelError::InvalidArgument("模组清单格式错误".into()))?;
    Ok(ModManifest {
        name: str_ci(map, "name"),
        entry: str_ci(map, "entry"),
        version: str_ci(map, "version"),
        mod_type: str_ci(map, "type"),
        author: str_ci(map, "author"),
        description: str_ci(map, "description"),
        icon: str_ci(map, "icon"),
        platform: str_ci(map, "platform"),
        extra_info: get_ci(map, "extraInfo").cloned(),
    })
}

/// 大小写不敏感取键：清单里的字段名大小写并不统一。
fn get_ci<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn str_ci(map: &serde_json::Map<String, Value>, key: &str) -> String {
    get_ci(map, key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// 大小写不敏感写键：已有同名键就地替换，保住原键名（extraInfo 不会被改成小写）。
fn set_ci(map: &mut serde_json::Map<String, Value>, key: &str, value: Value) {
    if let Some(existing) = map.keys().find(|k| k.eq_ignore_ascii_case(key)).cloned() {
        map.insert(existing, value);
    } else {
        map.insert(key.to_string(), value);
    }
}

fn remove_ci(map: &mut serde_json::Map<String, Value>, key: &str) {
    if let Some(existing) = map.keys().find(|k| k.eq_ignore_ascii_case(key)).cloned() {
        map.remove(&existing);
    }
}

/// 读取清单原始键值（保留未知字段，键名统一小写）。
fn read_manifest_map(path: &Path) -> Result<serde_json::Map<String, Value>, KernelError> {
    let raw = std::fs::read(path)?;
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::Map::new());
    }
    let value: Value = serde_json::from_slice(&json_compat_bytes(&raw))?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| KernelError::InvalidArgument("模组清单格式错误".into()))
}

/// 写清单键值。
fn write_manifest_map(path: &Path, map: &serde_json::Map<String, Value>) -> Result<(), KernelError> {
    let raw = serde_json::to_vec_pretty(&Value::Object(map.clone()))?;
    write_bytes_atomic(path, &raw)
}

/// 写清单结构体。
fn write_manifest(path: &Path, manifest: &ModManifest) -> Result<(), KernelError> {
    write_bytes_atomic(path, &serde_json::to_vec_pretty(manifest)?)
}

/// 原子写文件（临时文件 + 改名），避免留下半截清单。
fn write_bytes_atomic(path: &Path, raw: &[u8]) -> Result<(), KernelError> {
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    {
        let mut file = File::create(&tmp)?;
        file.write_all(raw)?;
        file.sync_all()?;
    }
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(KernelError::Io(e));
    }
    Ok(())
}

/// 构建前端视图。
fn to_view(dir: &Path, folder: String, manifest: ModManifest, enabled: bool) -> ModView {
    let icon = mod_icon(dir, &manifest.icon);
    // 清单缺 name 时用文件夹名兜底，不能因为一个字段就让整个模组消失。
    let name = if manifest.name.trim().is_empty() {
        folder.clone()
    } else {
        manifest.name
    };
    ModView {
        folder,
        name,
        version: manifest.version,
        mod_type: manifest.mod_type,
        author: manifest.author,
        entry: manifest.entry,
        enabled,
        path: dir.to_string_lossy().into_owned(),
        description: manifest.description,
        icon,
        source_id: None,
        lip_package: None,
    }
}

/// 清单未指定图标时兼容包根目录的常用图标名。
const ICON_CANDIDATES: [&str; 3] = ["icon.png", "pack_icon.png", "logo.png"];
/// 模组图标字节上限：列表里每个模组一张，过大宁可回退默认图标。
const MOD_ICON_MAX_BYTES: u64 = 1024 * 1024;

/// 读取模组图标并转成 data URL。
///
/// 清单图标允许包内相对路径（包括 assets/icon.png）；规范化后校验真实路径仍在
/// 模组目录内，拒绝绝对路径、父目录跳转和符号链接逃逸。
fn mod_icon(dir: &Path, declared: &str) -> Option<String> {
    let root = std::fs::canonicalize(dir).ok()?;
    let read_icon = |relative: &str| {
        let relative = relative.trim().replace('\\', "/");
        if relative.is_empty() || relative.starts_with('/') || relative.contains(':')
            || relative.split('/').any(|part| part == "..")
        {
            return None;
        }
        let path = std::fs::canonicalize(root.join(relative)).ok()?;
        if !path.starts_with(&root) {
            return None;
        }
        crate::modules::home::content::read_image_data_url(&path, MOD_ICON_MAX_BYTES)
            .ok()
            .flatten()
    };
    read_icon(declared).or_else(|| ICON_CANDIDATES.iter().find_map(|name| read_icon(name)))
}

// ---------------------------------------------------------------- 更新检查

#[cfg(test)]
mod tests {
    #[test]
    fn parses_levi_launcher_json_compat_syntax() {
        let raw = br#"{
            // comments are allowed in the manifest
            "Name": "Example",
            "entry": "main.dll",
            "version": "1.2.3",
            "description": "text with // and /* markers",
        }"#;
        let manifest = parse_manifest(raw).unwrap();
        assert_eq!(manifest.name, "Example");
        assert_eq!(manifest.entry, "main.dll");
        assert_eq!(manifest.version, "1.2.3");
        assert_eq!(manifest.description, "text with // and /* markers");
    }

    /// 真实 LeviLamina 清单：带 BOM、带 extraInfo 扩展字段、native 模组带 platform。
    #[test]
    fn parses_real_levilamina_manifests() {
        let raw = b"\xEF\xBB\xBF{\n  \"name\": \"LeviLamina\",\n  \"entry\": \"LeviLamina.dll\",\n  \"version\": \"26.51.9\",\n  \"type\": \"preload-native\",\n  \"extraInfo\": { \"sentryDsn\": \"https://example.invalid/1\" }\n}";
        let manifest = parse_manifest(raw).unwrap();
        assert_eq!(manifest.name, "LeviLamina");
        assert_eq!(manifest.entry, "LeviLamina.dll");
        assert_eq!(manifest.mod_type, "preload-native");
        assert_eq!(
            manifest
                .extra_info
                .as_ref()
                .and_then(|value| value.get("sentryDsn"))
                .and_then(Value::as_str),
            Some("https://example.invalid/1")
        );

        let native = br#"{"name":"Lamium","entry":"Lamium.dll","version":"0.3.1","type":"native","platform":"client"}"#;
        let manifest = parse_manifest(native).unwrap();
        assert_eq!(manifest.mod_type, "native");
        assert_eq!(manifest.platform, "client");
    }

    /// 编辑清单不能弄丢 / 改名加载器自己的扩展字段。
    #[test]
    fn editing_manifest_keeps_extra_info_key_casing() {
        let root = temp_root("keeps-extra");
        let mod_dir = root.join("LeviLamina");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(
            mod_dir.join(MANIFEST_FILE),
            r#"{"name":"LeviLamina","entry":"LeviLamina.dll","version":"26.51.9","type":"preload-native","author":"x","extraInfo":{"sentryDsn":"d"}}"#,
        )
        .unwrap();

        save_manifest_at(
            &root,
            "LeviLamina",
            "LeviLamina",
            "LeviLamina.dll",
            "26.51.10",
            "preload-native",
            "",
        )
        .unwrap();

        let map = read_manifest_map(&mod_dir.join(MANIFEST_FILE)).unwrap();
        assert_eq!(
            map.get("extraInfo")
                .and_then(|value| value.get("sentryDsn"))
                .and_then(Value::as_str),
            Some("d")
        );
        assert!(map.get("extrainfo").is_none());
        assert_eq!(map.get("version").and_then(Value::as_str), Some("26.51.10"));
        // 作者清空时键直接移除，而不是留一个空字符串。
        assert!(!map.contains_key("author"));
    }

    #[test]
    fn android_native_entries_require_a_contained_real_so_file() {
        let root = temp_root("native-entry");
        let module = root.join("module");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("libmodule.so"), b"so").unwrap();
        assert!(validate_native_entry(&module, "libmodule.so").is_ok());
        assert!(validate_native_entry(&module, "sub/../libmodule.so").is_err());
        assert!(validate_native_entry(&module, "missing.so").is_err());
        assert!(validate_native_entry(&module, "module.dll").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn android_native_modules_ignore_non_native_and_invalid_entries() {
        let root = temp_root("native-filter");
        let native = root.join("native");
        let regular = root.join("regular");
        std::fs::create_dir_all(&native).unwrap();
        std::fs::create_dir_all(&regular).unwrap();
        std::fs::write(native.join(MANIFEST_FILE), manifest_json("Native", "lib.so")).unwrap();
        std::fs::write(native.join("lib.so"), b"so").unwrap();
        std::fs::write(regular.join(MANIFEST_FILE), br#"{"name":"Regular","entry":"lib.so","version":"1","type":"behavior_pack"}"#).unwrap();
        assert!(is_android_native_module(&root, "native", true));
        assert!(!is_android_native_module(&root, "regular", true));
        std::fs::remove_file(native.join("lib.so")).unwrap();
        assert!(!is_android_native_module(&root, "native", true));
        let _ = std::fs::remove_dir_all(root);
    }
    use super::*;
    use std::io::Cursor;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("copper_home_mods_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 构造一个压缩包（返回内存字节），条目为 `(路径, 内容)`。
    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn write_zip(root: &Path, file_name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
        let path = root.join(file_name);
        std::fs::write(&path, build_zip(entries)).unwrap();
        path
    }

    fn manifest_json(name: &str, entry: &str) -> Vec<u8> {
        format!(
            r#"{{"name":"{name}","entry":"{entry}","version":"1.0.0","type":"preload-native","author":"tester"}}"#
        )
        .into_bytes()
    }

    /// 模组目录下残留的临时 / 备份目录数。
    fn temp_leftovers(root: &Path) -> usize {
        std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".mod-tmp-"))
            .count()
    }

    #[test]
    fn manifest_roundtrip_and_toggle() {
        let root = temp_root("toggle");
        let mod_dir = root.join("mod-a");
        std::fs::create_dir_all(&mod_dir).unwrap();
        write_manifest(&mod_dir.join(MANIFEST_FILE), &ModManifest {
            name: "ModA".into(),
            entry: "mod-a.dll".into(),
            version: "1.2.3".into(),
            mod_type: "preload-native".into(),
            author: "tester".into(),
            description: String::new(),
            icon: String::new(),
            ..Default::default()
        })
        .unwrap();

        let listed = list_mods_at(&root).unwrap();
        assert_eq!(listed.mods.len(), 1);
        assert_eq!(listed.skipped, 0);
        assert!(listed.mods[0].enabled);
        assert_eq!(listed.mods[0].name, "ModA");
        assert_eq!(listed.mods[0].entry, "mod-a.dll");

        // 停用：清单改名，列表显示停用态。
        set_enabled_at(&root, "mod-a", false).unwrap();
        assert!(mod_dir.join("manifest.json.close").is_file());
        assert!(!mod_dir.join(MANIFEST_FILE).exists());
        let listed = list_mods_at(&root).unwrap();
        assert!(!listed.mods[0].enabled);
        // 幂等
        set_enabled_at(&root, "mod-a", false).unwrap();

        // 启用：改回。
        set_enabled_at(&root, "mod-a", true).unwrap();
        assert!(mod_dir.join(MANIFEST_FILE).is_file());
        assert!(list_mods_at(&root).unwrap().mods[0].enabled);

        // 删除。
        remove_mod_at(&root, "mod-a").unwrap();
        assert!(!mod_dir.exists());
    }

    #[test]
    fn list_skips_dir_without_manifest() {
        let root = temp_root("skip");
        std::fs::create_dir_all(root.join("no-manifest")).unwrap();
        std::fs::create_dir_all(root.join(".mod-tmp-x")).unwrap();
        let listed = list_mods_at(&root).unwrap();
        assert!(listed.mods.is_empty());
        assert_eq!(listed.skipped, 1);
    }

    #[test]
    fn archive_path_normalization() {
        assert_eq!(normalize_archive_path("a/b/c.dll").as_deref(), Some("a/b/c.dll"));
        assert_eq!(normalize_archive_path("./a\\b.dll").as_deref(), Some("a/b.dll"));
        assert_eq!(normalize_archive_path("a/./b").as_deref(), Some("a/b"));
        assert_eq!(normalize_archive_path("/etc/passwd"), None);
        assert_eq!(normalize_archive_path("C:\\evil.dll"), None);
        assert_eq!(normalize_archive_path("../evil.dll"), None);
        assert_eq!(normalize_archive_path("a/../../evil.dll"), None);
        assert_eq!(normalize_archive_path("").as_deref(), Some(""));
    }

    #[test]
    fn folder_name_validation() {
        assert!(validate_folder_name("mod-a").is_ok());
        assert!(validate_folder_name("").is_err());
        assert!(validate_folder_name("..").is_err());
        assert!(validate_folder_name("a/b").is_err());
        assert!(validate_folder_name("a:b").is_err());
        assert!(validate_folder_name("ends.").is_err());
    }

    #[test]
    fn zip_import_nested_layout() {
        let root = temp_root("zip_nested");
        let source = write_zip(
            &root,
            "mod.zip",
            &[
                ("MyMod/manifest.json", &manifest_json("MyMod", "MyMod.dll")),
                ("MyMod/MyMod.dll", b"binary"),
                ("MyMod/sub/data.txt", b"data"),
                ("MyMod/assets/readme.md", b"# readme"),
            ],
        );
        let view = import_zip_at(&root, &source, false).unwrap();
        assert_eq!(view.folder, "MyMod");
        assert_eq!(view.name, "MyMod");
        assert!(view.enabled);
        assert!(root.join("MyMod").join("MyMod.dll").is_file());
        assert!(root.join("MyMod").join("sub").join("data.txt").is_file());
        // staging 清理干净
        assert_eq!(temp_leftovers(&root), 0);

        // 重名：默认拒绝（Conflict），显式覆盖成功后内容被替换。
        let err = import_zip_at(&root, &source, false).unwrap_err();
        assert!(matches!(err, KernelError::Conflict(_)));
        std::fs::write(root.join("MyMod").join("stale.txt"), b"stale").unwrap();
        import_zip_at(&root, &source, true).unwrap();
        assert!(!root.join("MyMod").join("stale.txt").exists());
        assert_eq!(temp_leftovers(&root), 0, "覆盖后不应残留临时目录");
    }

    #[test]
    fn zip_import_root_layout_uses_mod_name() {
        let root = temp_root("zip_root");
        let source = write_zip(
            &root,
            "root.zip",
            &[
                ("manifest.json", &manifest_json("RootMod", "root.dll")),
                ("root.dll", b"binary"),
            ],
        );
        let view = import_zip_at(&root, &source, false).unwrap();
        assert_eq!(view.folder, "RootMod");
        assert!(root.join("RootMod").join("root.dll").is_file());
    }

    #[test]
    fn zip_import_rejects_unsafe_archives() {
        let root = temp_root("zip_bad");

        // entry 未命中
        let source = write_zip(
            &root,
            "missing-entry.zip",
            &[
                ("m/manifest.json", &manifest_json("m", "absent.dll")),
                ("m/present.dll", b"binary"),
            ],
        );
        assert!(import_zip_at(&root, &source, false).is_err());

        // 多个 manifest
        let source = write_zip(
            &root,
            "two-manifest.zip",
            &[
                ("m/manifest.json", &manifest_json("m", "a.dll")),
                ("m/a.dll", b"binary"),
                ("m/inner/manifest.json", &manifest_json("inner", "b.dll")),
                ("m/inner/b.dll", b"binary"),
            ],
        );
        assert!(import_zip_at(&root, &source, false).is_err());

        // 路径逃逸
        let source = write_zip(
            &root,
            "escape.zip",
            &[
                ("m/manifest.json", &manifest_json("m", "a.dll")),
                ("m/a.dll", b"binary"),
                ("../evil.dll", b"evil"),
            ],
        );
        let err = import_zip_at(&root, &source, false).unwrap_err();
        assert!(matches!(err, KernelError::InvalidArgument(_)));

        // 缺少清单
        let source = write_zip(&root, "no-manifest.zip", &[("m/a.dll", b"binary")]);
        assert!(import_zip_at(&root, &source, false).is_err());

        // 清单字段缺失
        let source = write_zip(
            &root,
            "empty-name.zip",
            &[
                ("m/manifest.json", br#"{"name":"","entry":"a.dll","version":"1","type":"t"}"#),
                ("m/a.dll", b"binary"),
            ],
        );
        assert!(import_zip_at(&root, &source, false).is_err());
    }

    #[test]
    fn dll_import_generates_manifest() {
        let root = temp_root("dll");
        let source = root.join("MyNative.dll");
        std::fs::write(&source, b"MZ-binary").unwrap();

        // 默认：文件夹名 = 文件名词干，类型 = preload-native，版本 0.0.0。
        let view = import_dll_at(&root, &source, "", "", "", false).unwrap();
        assert_eq!(view.folder, "MyNative");
        assert_eq!(view.mod_type, DEFAULT_DLL_TYPE);
        assert_eq!(view.version, DEFAULT_DLL_VERSION);
        assert_eq!(view.entry, "MyNative.dll");
        let manifest = read_manifest(&root.join("MyNative").join(MANIFEST_FILE)).unwrap();
        assert_eq!(manifest.name, "MyNative");
        assert!(manifest.author.is_empty());

        // 重名默认拒绝，显式覆盖后清单被重写。
        let err = import_dll_at(&root, &source, "", "", "", false).unwrap_err();
        assert!(matches!(err, KernelError::Conflict(_)));
        let view = import_dll_at(&root, &source, "MyNative", "custom-type", "2.0.0", true).unwrap();
        assert_eq!(view.folder, "MyNative");
        assert_eq!(view.mod_type, "custom-type");
        assert_eq!(view.version, "2.0.0");

        // 非 DLL 拒绝。
        let other = root.join("note.txt");
        std::fs::write(&other, b"text").unwrap();
        assert!(import_dll_at(&root, &other, "", "", "", false).is_err());
    }

    #[test]
    fn save_manifest_edits_fields_and_keeps_extras() {
        let root = temp_root("edit");
        let mod_dir = root.join("mod-a");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(
            mod_dir.join(MANIFEST_FILE),
            br#"{"Name":"ModA","entry":"a.dll","version":"1.0.0","type":"preload-native","author":"old","custom":42}"#,
        )
        .unwrap();

        let view = save_manifest_at(&root, "mod-a", "Renamed", "b.dll", "2.0.0", "script", "new").unwrap();
        assert_eq!(view.name, "Renamed");
        assert_eq!(view.entry, "b.dll");
        assert_eq!(view.mod_type, "script");
        assert_eq!(view.author, "new");
        let raw = std::fs::read_to_string(mod_dir.join(MANIFEST_FILE)).unwrap();
        assert!(raw.contains("\"custom\": 42"), "未知字段应保留: {raw}");
        // 键名大小写是清单作者写的，回写时原样保留，不能悄悄改成小写。
        assert!(raw.contains("\"Name\": \"Renamed\""), "原始键名应保留: {raw}");
        assert!(!raw.contains("\"name\""), "不应多出小写重复键: {raw}");

        // 作者留空 → 字段被移除。
        save_manifest_at(&root, "mod-a", "Renamed", "b.dll", "2.0.0", "script", "").unwrap();
        let raw = std::fs::read_to_string(mod_dir.join(MANIFEST_FILE)).unwrap();
        assert!(!raw.contains("author"), "空作者不应落盘: {raw}");

        // 停用态也要同步写入。
        set_enabled_at(&root, "mod-a", false).unwrap();
        save_manifest_at(&root, "mod-a", "Disabled", "b.dll", "2.0.0", "script", "x").unwrap();
        let raw =
            std::fs::read_to_string(mod_dir.join("manifest.json.close")).unwrap();
        assert!(raw.contains("\"Name\": \"Disabled\""), "停用态也要保住原始键名: {raw}");

        // 必填校验。
        assert!(save_manifest_at(&root, "mod-a", "", "b.dll", "1", "t", "").is_err());
        // 非法目录名。
        assert!(remove_mod_at(&root, "../evil").is_err());
    }
}
