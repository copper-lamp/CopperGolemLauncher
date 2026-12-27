//! User-confirmed import tickets. External paths never reach the commit command.
//!
//! # 扫描结果
//!
//! `imports_pick` / `imports_drop` / `imports_pending` 返回 [`ImportScan`]：成功的文件进入
//! 预览票据队列，失败的文件带稳定错误码返回给前端翻译。单个文件失败不会再清空其它
//! 文件已经建好的票据——旧的「一损俱损」行为会让多选导入变得不可用。
use std::{collections::HashMap, path::{Path, PathBuf}, time::{Duration, Instant}};
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{Manager, State};
use crate::{error::{CommandError, CommandResult, KernelError}, state::KernelContext};
use super::into_command_error;
use crate::modules::bepack;
use crate::modules::content_download::install_target::{self, ExtKind};
use crate::modules::content_download::ll_android;

/// 最多同时保留的预览票据数。
const MAX_TICKETS: usize = 32;
/// 单文件大小上限（512 MiB）。
const MAX_IMPORT_BYTES: u64 = 512 * 1024 * 1024;
/// 票据有效期。
const TICKET_TTL: Duration = Duration::from_secs(1800);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview { pub ticket: String, pub filename: String, pub kind: String, pub name: String, pub version: Option<String>, pub permissions: Vec<String>, pub module_id: Option<String>, pub publisher_verified: bool, pub installed_version: Option<String>, pub sha256: String, pub native_backend: bool, pub native_capabilities: Vec<String>, #[serde(skip_serializing_if = "Option::is_none")] pub bepack: Option<bepack::Preview> }

/// 单个文件的预检失败。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportFailure {
    pub filename: String,
    /// 稳定错误码，前端据此翻译成用户可读原因。
    pub code: String,
    /// 安全、简短的技术补充，不含完整路径。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ImportFailure {
    fn new(filename: impl Into<String>, code: &str, detail: Option<String>) -> Self {
        Self { filename: filename.into(), code: code.to_string(), detail }
    }
}

/// 一次扫描的完整结果。
#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ImportScan {
    pub previews: Vec<ImportPreview>,
    pub failures: Vec<ImportFailure>,
    pub cancelled: bool,
}

/// 安卓模组导入的提交信息（`.levipack` / `.mcmod`）。
#[derive(Clone)]
struct ModTicket {
    folder: String,
    name: String,
    author: String,
    version: String,
    minecraft_versions: Vec<String>,
    /// `true` 表示 `.levipack`，安装时规范为 `preload-native`。
    levipack: bool,
}

#[derive(Clone)]
struct Ticket {
    path: PathBuf,
    work: PathBuf,
    created: Instant,
    preview: ImportPreview,
    module: Option<ModTicket>,
    pack_roots: Option<Vec<PathBuf>>,
}

#[derive(Default)]
pub struct ImportCoordinator { tickets: Mutex<HashMap<String, Ticket>>, pending: Mutex<Vec<PathBuf>> }

impl ImportCoordinator {
    pub fn receive(&self, paths: impl IntoIterator<Item=PathBuf>) { let mut pending = self.pending.lock(); for path in paths { if pending.len() >= MAX_TICKETS { break; } if accepted(&path) { pending.push(path); } } }
}

/// 手动导入接受的扩展名。
///
/// 裸 `.so` 只在安卓有意义：它没有 zip 容器，由该平台的预加载模组链路安装；
/// 桌面上没有对应加载器，直接按不支持处理。
fn accepted(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) else {
        return false;
    };
    if extension == "so" { return cfg!(target_os = "android"); }
    matches!(extension.as_str(), "mcpack"|"mcaddon"|"addon"|"mcworld"|"mctemplate"|"zip"|"cglm"|"mcmod"|"levipack"|"bepack")
}

fn is_mcmod(path: &Path) -> bool { path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mcmod")) }

fn is_levipack(path: &Path) -> bool { path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("levipack")) }

fn extension_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// 预检失败：稳定错误码 + 可选安全详情。
struct InspectError { code: &'static str, detail: Option<String> }

impl InspectError {
    fn code(code: &'static str) -> Self { Self { code, detail: None } }

    fn kernel(error: KernelError, fallback: &'static str) -> Self {
        let (code, detail) = match &error {
            KernelError::Coded { code: crate::registry::modules::ANDROID_LEGACY_SCHEMA, .. } =>
                (crate::registry::modules::ANDROID_LEGACY_SCHEMA, safe_detail(&error.payload())),
            KernelError::Io(e) => match e.kind() {
                std::io::ErrorKind::PermissionDenied => ("permission_denied", None),
                _ if matches!(e.raw_os_error(), Some(28 | 112)) => ("disk_full", None),
                _ => (fallback, None),
            },
            KernelError::Conflict(_) => ("conflict", None),
            KernelError::Cancelled(_) => ("cancelled", None),
            // 条目数 / 展开体积超限是「包太大」而不是「包坏了」，单独成码，
            // 前端才能给出可操作的原因，而不是笼统的「无法识别」。
            KernelError::InvalidArgument(message)
                if message.contains("too many entries") || message.contains("size limit") || message.contains("oversized") =>
                ("archive_too_large", None),
            // 条目名含 Windows 不允许的字符（`?` / `*` / 结尾点等）或符号链接。
            // 这类归档整体拒绝（不能猜一个改名规则，否则包内相对路径全乱），
            // 但必须让用户知道是「文件名不合法」，而不是「内容损坏」。
            KernelError::InvalidArgument(message) if message.contains("非法路径条目") => ("invalid_entry_path", None),
            KernelError::InvalidArgument(message) if message.contains("符号链接") => ("unsupported_archive", None),
            KernelError::InvalidArgument(message) if message.contains("不少于") || message.contains("duplicate path") => ("archive_too_large", None),
            _ => (fallback, safe_detail(&error.payload())),
        };
        Self { code, detail }
    }
}

/// 只保留不含路径 / URL / 邮箱的短消息，避免把私有信息带到前端。
fn safe_detail(message: &str) -> Option<String> {
    let lower = message.to_ascii_lowercase();
    if ["\\", "/", ":/", "http://", "https://", "@"].iter().any(|marker| lower.contains(marker)) {
        return None;
    }
    Some(message.chars().take(300).collect())
}

/// Read pack metadata from the ZIP index without opening unrelated entries.
fn inspect_indexed_content(path: &Path, extension: &str) -> Result<(&'static str, Vec<PathBuf>, String), KernelError> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)
        .map_err(|e| KernelError::InvalidArgument(format!("Invalid resource archive: {e}")))?;
    if matches!(extension, "zip" | "mcworld" | "mctemplate") {
        let worlds = indexed_markers(&zip, "level.dat");
        if !worlds.is_empty() || extension != "zip" {
            let [(root, level)] = worlds.as_slice() else {
                return Err(KernelError::InvalidArgument("Expected exactly one world root (level.dat)".into()));
            };
            let level = zip.by_name(level).map_err(|e| KernelError::InvalidArgument(format!("Cannot open level.dat: {e}")))?;
            if level.is_dir() || level.size() == 0 {
                return Err(KernelError::InvalidArgument("World level.dat is empty".into()));
            }
            drop(level);
            let template = zip.file_names().find(|name| {
                name.rsplit(['/', '\\']).next() == Some("manifest.json") &&
                    install_target::sanitize_relative(&name.replace('\\', "/")).is_some_and(|path| Path::new(&path).parent() == Some(root.as_path()))
            }).map(str::to_owned);
            if extension == "mctemplate" || (extension == "zip" && template.is_some()) {
                let entry = template.ok_or_else(|| KernelError::InvalidArgument("World template manifest is missing".into()))?;
                let manifest = read_indexed_manifest(&mut zip, &entry)?;
                if !crate::services::content_archive::has_template_module(&manifest) {
                    return Err(KernelError::InvalidArgument("World template manifest must declare a world_template module".into()));
                }
                return Ok(("template", vec![root.clone()], manifest_name(&manifest)?));
            }
            return Ok(("world", vec![root.clone()], String::new()));
        }
    }
    let candidates = indexed_markers(&zip, "manifest.json");
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut display = String::new();
    for (root, name) in candidates {
        let manifest = read_indexed_manifest(&mut zip, &name)?;
        let name = manifest_name(&manifest)?;
        let modules = manifest.get("modules").and_then(serde_json::Value::as_array).filter(|modules| !modules.is_empty())
            .ok_or_else(|| KernelError::InvalidArgument("Resource manifest modules are missing".into()))?;
        if !modules.iter().all(|module| module.get("type").and_then(serde_json::Value::as_str).is_some_and(|kind| !kind.trim().is_empty())) {
            return Err(KernelError::InvalidArgument("Resource manifest module type is missing".into()));
        }
        if display.is_empty() && !matches!(name.as_str(), "pack.name" | "pack.description") { display = name; }
        roots.push(root);
    }
    if roots.is_empty() {
        return if extension == "zip" && crate::services::content_archive::shader_index_layout(&mut zip) {
            Ok(("shader", Vec::new(), String::new()))
        } else {
            Err(KernelError::InvalidArgument("Resource archive has no manifest.json".into()))
        };
    }
    let kind = if matches!(extension, "mcaddon" | "addon") || roots.len() > 1 { "addon" } else { "pack" };
    Ok((kind, roots, display))
}

fn indexed_markers(zip: &zip::ZipArchive<std::fs::File>, marker: &str) -> Vec<(PathBuf, String)> {
    let mut paths: Vec<_> = zip.file_names().filter_map(|name| {
        if name.rsplit(['/', '\\']).next() != Some(marker) { return None; }
        let normalized = install_target::sanitize_relative(&name.replace('\\', "/"))?;
        let root = Path::new(&normalized).parent()?;
        if root.components().count() > 4 || root.iter().any(|part| {
            let part = part.to_string_lossy();
            part.starts_with('.') || part.eq_ignore_ascii_case("__MACOSX")
        }) { return None; }
        Some((root.to_owned(), name.to_owned()))
    }).collect();
    paths.sort_unstable();
    let mut selected: Vec<(PathBuf, String)> = Vec::new();
    for (root, name) in paths {
        if !selected.iter().any(|(parent, _)| root.starts_with(parent)) {
            selected.push((root, name));
        }
    }
    selected
}

fn read_indexed_manifest(zip: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Result<serde_json::Value, KernelError> {
    let entry = zip.by_name(name).map_err(|e| KernelError::InvalidArgument(format!("Cannot open manifest.json: {e}")))?;
    crate::services::content_archive::read_bedrock_manifest(entry)
}

fn manifest_name(manifest: &serde_json::Value) -> Result<String, KernelError> {
    manifest.pointer("/header/name").and_then(serde_json::Value::as_str).map(str::trim).filter(|name| !name.is_empty())
        .map(str::to_owned).ok_or_else(|| KernelError::InvalidArgument("Resource manifest name is missing".into()))
}

fn sha256_of(path: &Path) -> Result<String, InspectError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut digest = Sha256::new();
    let mut file = std::fs::File::open(path).map_err(|e| InspectError::kernel(e.into(), "read_failed"))?;
    let mut buffer = [0u8; 65536];
    loop {
        let count = file.read(&mut buffer).map_err(|e| InspectError::kernel(e.into(), "read_failed"))?;
        if count == 0 { break; }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn inspect_mcmod(snapshot: &Path, work: &Path, filename: &str, sha256: String, ticket: String) -> Result<Ticket, InspectError> {
    let archive = crate::services::lip_engine::archive::ArchiveView::from_zip(snapshot)
        .map_err(|e| InspectError { code: "invalid_archive", detail: safe_detail(&e.to_string()) })?;
    let name = crate::services::lip_engine::workspace::inspect_mcmod_name(&archive)
        .map_err(|e| InspectError { code: "invalid_manifest", detail: safe_detail(&e.to_string()) })?;
    Ok(Ticket { path: snapshot.to_path_buf(), work: work.to_path_buf(), created: Instant::now(), module: None, pack_roots: None, preview: ImportPreview { ticket, filename: filename.to_owned(), kind: "llomd".into(), name, version: None, permissions: vec![], module_id: None, publisher_verified: false, installed_version: None, sha256, native_backend: false, native_capabilities: Vec::new(), bepack: None } })
}

/// 安卓原生模块 / 模组归档预览：读取清单和 ZIP 索引中的 `.so` 入口。
fn inspect_android_module(snapshot: &Path, work: &Path, filename: &str, sha256: String, ticket: String, levipack: bool) -> Result<Ticket, InspectError> {
    let info = ll_android::inspect_mod_archive(snapshot)
        .map_err(|(code, detail)| InspectError { code: known_lla_code(code), detail: safe_detail(&detail) })?;
    let stem = Path::new(filename).file_stem().and_then(|value| value.to_str()).unwrap_or("mod");
    let folder = ll_android::normalize_mod_id(stem)
        .or_else(|| ll_android::normalize_mod_id(&info.name))
        .unwrap_or_else(|| format!("mod-{}", sha256.chars().take(8).collect::<String>()));
    let name = if info.name.is_empty() { stem.to_string() } else { info.name.clone() };
    let version = (!info.version.is_empty()).then(|| info.version.clone());
    let preview = ImportPreview { ticket, filename: filename.to_owned(), kind: (if levipack || info.manifest_type.eq_ignore_ascii_case("preload-native") { "native_module" } else { "mod" }).into(), name: name.clone(), version, permissions: vec![], module_id: Some(folder.clone()), publisher_verified: false, installed_version: None, sha256, native_backend: false, native_capabilities: Vec::new(), bepack: None };
    Ok(Ticket {
        path: snapshot.to_path_buf(),
        work: work.to_path_buf(),
        created: Instant::now(),
        preview,
        pack_roots: None,
        module: Some(ModTicket {
            folder,
            name,
            author: info.author,
            version: info.version,
            minecraft_versions: info.minecraft_versions,
            levipack,
        }),
    })
}

/// 预检返回的错误码只允许稳定集合，未知码统一视为坏归档。
fn known_lla_code(code: &'static str) -> &'static str {
    match code {
        "invalid_archive" | "missing_manifest" | "invalid_manifest" | "missing_entry"
        | "multiple_modules" | "read_failed" | "publish_failed" | "permission_denied" | "disk_full" => code,
        _ => "invalid_archive",
    }
}

fn inspect(path: &Path, cache: &Path) -> Result<Ticket, InspectError> {
    if !accepted(path) { return Err(InspectError::code("unsupported_type")); }
    let metadata = std::fs::symlink_metadata(path).map_err(|e| InspectError::kernel(e.into(), "read_failed"))?;
    if !bepack::no_link(&metadata) { return Err(InspectError::code("invalid_archive")); }
    if !metadata.is_file() { return Err(InspectError::code("read_failed")); }
    if metadata.len() > MAX_IMPORT_BYTES { return Err(InspectError::code("size_exceeded")); }
    let extension = extension_of(path);
    let filename = display_name(path);
    let work = cache.join(format!("import-{}", uuid::Uuid::new_v4())); std::fs::create_dir_all(&work).map_err(|e| InspectError::kernel(e.into(), "publish_failed"))?;
    let result = inspect_into(path, &work, &extension, &filename);
    if result.is_err() { let _ = std::fs::remove_dir_all(&work); } result
}

/// 安卓收件箱用 `<uuid>--<原始文件名>` 落盘，避免同名覆盖同时保留用户可见的名字。
fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.chars().enumerate().all(|(index, ch)| match index {
            8 | 13 | 18 | 23 => ch == '-',
            _ => ch.is_ascii_hexdigit(),
        })
}

/// 展示用文件名：剥离收件箱的 UUID 前缀，其余平台原样返回。
fn display_name(path: &Path) -> String {
    let name = path.file_name().and_then(|value| value.to_str()).unwrap_or("resource");
    if let Some((prefix, rest)) = name.split_once("--") {
        if is_uuid(prefix) && !rest.is_empty() { return rest.to_string(); }
    }
    name.to_string()
}

fn inspect_into(path: &Path, work: &Path, extension: &str, filename: &str) -> Result<Ticket, InspectError> {
    use std::io::{Read, Write};
    let filename = filename.to_owned();
    let snapshot = work.join(format!("snapshot.{extension}"));
    let mut input = std::fs::File::open(path).map_err(|e| InspectError::kernel(e.into(), "read_failed"))?;
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(&snapshot).map_err(|e| InspectError::kernel(e.into(), "publish_failed"))?;
    if std::io::copy(&mut Read::by_ref(&mut input).take(MAX_IMPORT_BYTES + 1), &mut output).map_err(|e| InspectError::kernel(e.into(), "read_failed"))? > MAX_IMPORT_BYTES {
        return Err(InspectError::code("size_exceeded"));
    }
    output.flush().map_err(|e| InspectError::kernel(e.into(), "publish_failed"))?;
    output.sync_all().map_err(|e| InspectError::kernel(e.into(), "publish_failed"))?;
    drop(output);
    let indexed_pack = if matches!(extension, "mcpack" | "mcaddon" | "addon" | "zip" | "mcworld" | "mctemplate") {
        let fallback = if matches!(extension, "mcworld" | "mctemplate") { "world_invalid" } else { "resource_invalid" };
        Some(inspect_indexed_content(&snapshot, extension).map_err(|e| InspectError::kernel(e, fallback))?)
    } else { None };
    let sha256 = if indexed_pack.is_some() { String::new() } else { sha256_of(&snapshot)? };
    let ticket = uuid::Uuid::new_v4().to_string();
    if extension == "so" {
        // 裸共享库没有 zip 容器：只校验 ELF 头，其余交给安卓预加载模组链路。
        if !cfg!(target_os = "android") { return Err(InspectError::code("android_only")); }
        return inspect_bare_library(&snapshot, &filename, sha256, ticket);
    }
    if extension == "mcmod" {
        return if cfg!(target_os = "android") {
            inspect_android_module(&snapshot, work, &filename, sha256, ticket, false)
        } else {
            inspect_mcmod(&snapshot, work, &filename, sha256, ticket)
        };
    }
    if extension == "levipack" {
        // `.levipack` 只作为安卓原生模块导入入口；桌面没有对应的加载器。
        if !cfg!(target_os = "android") { return Err(InspectError::code("android_only")); }
        return inspect_android_module(&snapshot, work, &filename, sha256, ticket, true);
    }
    let fallback = match extension {
        "mcworld" | "mctemplate" => "world_invalid",
        "cglm" => "module_invalid",
        "bepack" => "invalid_archive",
        _ => "resource_invalid",
    };
    let mut preview = ImportPreview { ticket, filename: filename.clone(), kind: String::new(), name: install_target::dir_name_hint(&filename), version: None, permissions: vec![], module_id: None, publisher_verified: false, installed_version: None, sha256, native_backend: false, native_capabilities: Vec::new(), bepack: None };
    let mut pack_roots = None;
    if let Some((kind, paths, name)) = indexed_pack {
        preview.kind = kind.into();
        if !name.is_empty() { preview.name = name; }
        pack_roots = Some(paths);
    } else if extension == "bepack" {
        let pack = bepack::inspect(&snapshot).map_err(|e| InspectError::kernel(e, fallback))?;
        preview.kind = "bepack".into();
        preview.name.clone_from(&pack.name);
        preview.version = Some(pack.version.clone());
        preview.bepack = Some(pack);
    } else if extension == "cglm" {
        let m = crate::registry::package::inspect_manifest(&snapshot).map_err(|e| InspectError::kernel(e, fallback))?;
        if !m.supports_current_platform() || !m.accepts_launcher(env!("CARGO_PKG_VERSION")) { return Err(InspectError::code("incompatible_version")); }
        if let Some(backend) = m.native_backend() {
            preview.native_backend = true;
            preview.native_capabilities = backend.capabilities.clone();
        }
        preview.kind = "module".into(); preview.name = m.display_name; preview.version = Some(m.version); preview.permissions = m.permissions; preview.module_id = Some(m.id);
    } else {
        return Err(InspectError::code("unsupported_type"));
    }
    Ok(Ticket { path: snapshot, work: work.to_path_buf(), created: Instant::now(), preview, module: None, pack_roots })
}

/// 裸 `.so` 预检：校验 ELF 头，按文件名生成模组目录与展示信息。
///
/// 单文件共享库没有清单，安装链路（`ll_android::prepare_bare_library`）会补一份
/// 最小清单并固定入口名；这里只负责让它进入预览队列。
fn inspect_bare_library(
    snapshot: &Path,
    filename: &str,
    sha256: String,
    ticket: String,
) -> Result<Ticket, InspectError> {
    ll_android::verify_bare_library(snapshot)
        .map_err(|(code, detail)| InspectError { code: known_lla_code(code), detail: safe_detail(&detail) })?;
    let stem = Path::new(filename).file_stem().and_then(|value| value.to_str()).unwrap_or("module");
    let name = stem.trim().to_string();
    if name.is_empty() { return Err(InspectError::code("missing_filename")); }
    let folder = ll_android::normalize_mod_id(&name)
        .unwrap_or_else(|| format!("mod-{}", sha256.chars().take(8).collect::<String>()));
    let preview = ImportPreview {
        ticket,
        filename: filename.to_owned(),
        kind: "native_module".into(),
        name: name.clone(),
        version: None,
        permissions: vec![],
        module_id: Some(folder.clone()),
        publisher_verified: false,
        installed_version: None,
        sha256,
        native_backend: false,
        native_capabilities: Vec::new(),
        bepack: None,
    };
    Ok(Ticket {
        path: snapshot.to_path_buf(),
        work: snapshot.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")),
        created: Instant::now(),
        preview,
        pack_roots: None,
        module: Some(ModTicket {
            folder,
            name,
            author: String::new(),
            version: String::new(),
            minecraft_versions: Vec::new(),
            levipack: false,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn native_import_extensions_are_platform_aware() {
        assert!(accepted(Path::new("test.mcmod")));
        assert!(accepted(Path::new("test.levipack")));
        // 裸 .so 只对安卓有意义：桌面没有对应加载器，必须按不支持处理。
        assert_eq!(accepted(Path::new("test.so")), cfg!(target_os = "android"));
        assert_eq!(accepted(Path::new("TEST.SO")), cfg!(target_os = "android"));
        assert!(is_mcmod(Path::new("test.MCMOD")));
        assert!(is_levipack(Path::new("test.LEVIPACK")));
    }
    #[test]
    fn inbox_names_restore_the_original_filename() {
        let id = uuid::Uuid::new_v4().to_string();
        let inbox = Path::new("cache").join(format!("{id}--My Pack.mcpack"));
        assert_eq!(display_name(&inbox), "My Pack.mcpack");
        assert_eq!(display_name(Path::new("plain.mcpack")), "plain.mcpack");
        // 普通文件名里的 `--` 不能被当成收件箱前缀剥离。
        assert_eq!(display_name(Path::new("a--b.mcpack")), "a--b.mcpack");
    }
    #[test]
    fn local_pack_preview_reads_indexed_manifests_only() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("addon.mcaddon");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("Wrapper/Behavior/manifest.json", options).unwrap();
        zip.write_all(br#"{"header":{"name":"Behavior"},"modules":[{"type":"script"}]}"#).unwrap();
        zip.start_file("Wrapper/Behavior/nested/manifest.json", options).unwrap();
        zip.write_all(b"Not a standalone pack manifest").unwrap();
        zip.start_file("Wrapper/Resources/manifest.json", options).unwrap();
        zip.write_all(br#"{"header":{"name":"Resources"},"modules":[{"type":"resources"}]}"#).unwrap();
        zip.finish().unwrap();
        let ticket = inspect(&path, temp.path()).unwrap_or_else(|err| panic!("{}", err.code));
        assert_eq!(ticket.preview.kind, "addon");
        assert_eq!(ticket.pack_roots.as_deref().unwrap(), [PathBuf::from("Wrapper/Behavior"), PathBuf::from("Wrapper/Resources")]);
        let roots = crate::services::instance_layout::ContentRoots { com_mojang: temp.path().join("mojang"), users_root: temp.path().join("users"), worlds: None };
        install_target::install_confirmed(&ticket.path, ExtKind::Addon, &roots, &ticket.preview.name, false, ticket.pack_roots.as_deref()).unwrap();
        assert!(roots.com_mojang.join("behavior_packs/Behavior/nested/manifest.json").is_file());
        assert!(roots.com_mojang.join("resource_packs/Resources/manifest.json").is_file());
        assert!(!ticket.work.join("inspect").exists());

        let bad = temp.path().join("incomplete.mcpack");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&bad).unwrap());
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(br#"{"header":{"name":"Incomplete"}}"#).unwrap();
        zip.finish().unwrap();
        assert_eq!(inspect(&bad, temp.path()).err().unwrap().code, "resource_invalid");
    }

    #[test]
    fn commented_bedrock_mcpack_previews_and_installs_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join(format!("{}--护眼包.mcpack", uuid::Uuid::new_v4()));
        let manifest = r#"{
            "header": { "name": "护眼包" }, // Name
            "modules": [{ "type": "resources" }],
            "metadata": { "url": "https://example.com/a//b", "note": "\"//\"", "authors": [
                "作者" // 中文注释
            ] }
        } // EOF"#;
        let bytes = [b"\xef\xbb\xbf".as_slice(), manifest.as_bytes()].concat();
        let parsed = crate::services::content_archive::parse_bedrock_manifest(&bytes).unwrap();
        assert_eq!(parsed["metadata"]["url"], "https://example.com/a//b");
        assert_eq!(parsed["metadata"]["note"], "\"//\"");
        assert!(crate::services::content_archive::parse_bedrock_manifest(b"{\"a\": tru// comment\ne}").is_err());

        let mut zip = zip::ZipWriter::new(std::fs::File::create(&source).unwrap());
        zip.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&bytes).unwrap();
        zip.finish().unwrap();
        let ticket = inspect(&source, temp.path()).unwrap_or_else(|err| panic!("{}: {:?}", err.code, err.detail));
        assert_eq!(ticket.preview.filename, "护眼包.mcpack");
        assert_eq!(ticket.preview.name, "护眼包");
        assert_eq!(ticket.preview.kind, "pack");
        let roots = crate::services::instance_layout::ContentRoots {
            com_mojang: temp.path().join("mojang"),
            users_root: temp.path().join("users"),
            worlds: None,
        };
        install_target::install_confirmed(&ticket.path, ExtKind::Pack, &roots, &ticket.preview.name, false, ticket.pack_roots.as_deref()).unwrap();
        assert_eq!(std::fs::read(roots.com_mojang.join("resource_packs/护眼包/manifest.json")).unwrap(), bytes);
    }

    #[test]
    fn indexed_world_template_and_shader_previews_do_not_extract() {
        let temp = tempfile::tempdir().unwrap();
        for (filename, kind, entries) in [
            ("save.mcworld", "world", vec![("wrapper/save/level.dat", &b"level data"[..])]),
            ("template.mctemplate", "template", vec![("wrapper/template/level.dat", &b"level data"[..]), ("wrapper/template/manifest.json", &br#"{"header":{"name":"Template"},"modules":[{"type":"world_template"}]}"#[..])]),
            ("shader.zip", "shader", vec![("wrapper/shaders/test.txt", &b"shader"[..])]),
        ] {
            let path = temp.path().join(filename);
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (name, bytes) in entries {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
            let ticket = inspect(&path, temp.path()).unwrap_or_else(|e| panic!("{filename}: {}", e.code));
            assert_eq!(ticket.preview.kind, kind);
            assert!(ticket.preview.sha256.is_empty());
            assert!(!ticket.work.join("inspect").exists());
        }
    }

    #[test]
    fn inspected_snapshot_survives_source_change_and_unknown_zip_is_rejected() {
        let root = std::env::temp_dir().join(format!("import-ticket-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let archive = root.join("pack.mcpack");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        zip.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(br#"{"header":{"name":"Example"},"modules":[{"type":"resources"}]}"#).unwrap(); zip.finish().unwrap();
        let item = match inspect(&archive, &root) { Ok(item) => item, Err(error) => panic!("unexpected failure: {}", error.code) };
        let snapshot = std::fs::read(&item.path).unwrap();
        std::fs::write(&archive, b"changed externally").unwrap();
        assert_eq!(std::fs::read(&item.path).unwrap(), snapshot);
        assert_eq!(item.preview.kind, "pack"); assert!(item.preview.sha256.is_empty());
        assert!(!item.work.join("inspect").exists());
        let unknown = root.join("unknown.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&unknown).unwrap());
        zip.start_file("readme.txt", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"not a resource").unwrap(); zip.finish().unwrap();
        let error = match inspect(&unknown, &root) { Ok(_) => panic!("expected an inspection failure"), Err(error) => error };
        assert_eq!(error.code, "resource_invalid");
        std::fs::remove_dir_all(root).unwrap();
    }
}

fn enqueue(app: &tauri::AppHandle, kernel: &KernelContext, paths: Vec<PathBuf>) -> ImportScan {
    let state = app.state::<ImportCoordinator>();
    let mut scan = ImportScan::default();
    let mut capacity = {
        let mut tickets = state.tickets.lock();
        tickets.retain(|_, ticket| { if ticket.created.elapsed() > TICKET_TTL { let _ = std::fs::remove_dir_all(&ticket.work); false } else { true } });
        MAX_TICKETS.saturating_sub(tickets.len())
    };
    for path in paths {
        let filename = display_name(&path);
        if capacity == 0 {
            scan.failures.push(ImportFailure::new(filename, "queue_full", None));
            continue;
        }
        match inspect(&path, &kernel.paths().cache_dir()) {
            Ok(mut ticket) => {
                if ticket.preview.kind == "module" {
                    if let Some(id) = &ticket.preview.module_id {
                        ticket.preview.installed_version = std::fs::read(kernel.paths().modules_dir().join(id).join("module.json")).ok()
                            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                            .and_then(|value| value.get("version").and_then(|v| v.as_str()).map(str::to_owned));
                    }
                }
                scan.previews.push(ticket.preview.clone());
                state.tickets.lock().insert(ticket.preview.ticket.clone(), ticket);
                capacity -= 1;
            }
            Err(error) => scan.failures.push(ImportFailure::new(filename, error.code, error.detail)),
        }
    }
    scan
}

#[tauri::command]
pub fn imports_pick(app: tauri::AppHandle, kernel: State<'_, KernelContext>) -> CommandResult<ImportScan> {
    #[cfg(target_os = "android")]
    {
        // `kernel` 只在桌面分支读取待处理队列；显式忽略避免 Android 构建告警。
        let _ = &kernel;
        use tauri_plugin_opener::OpenerExt;
        app.opener().open_url("coppergolem://import-resource", None::<&str>)
            .map_err(|_| into_command_error(KernelError::InvalidArgument("Unable to open Android file picker".into())))?;
        return Ok(ImportScan::default());
    }
    #[cfg(not(target_os = "android"))]
    {
    use tauri_plugin_dialog::DialogExt;
    let paths = app.dialog().file().add_filter("Minecraft / Copper", &["mcpack","mcaddon","addon","mcworld","mctemplate","zip","cglm","mcmod","bepack"]).blocking_pick_files().unwrap_or_default();
    let paths = paths.into_iter().map(|p| p.into_path().map_err(|_| into_command_error(KernelError::InvalidArgument("Invalid file selection".into())))).collect::<CommandResult<Vec<_>>>()?;
    Ok(enqueue(&app, kernel.inner(), paths))
    }
}

#[tauri::command]
pub fn imports_drop(app: tauri::AppHandle, kernel: State<'_, KernelContext>, paths: Vec<String>) -> CommandResult<ImportScan> {
    Ok(enqueue(&app, kernel.inner(), paths.into_iter().map(PathBuf::from).collect()))
}

/// 安卓收件箱目录。
///
/// Kotlin 写入 `Context.getCacheDir()/global-import`，对应 Tauri 的
/// `app_cache_dir()`；内核自己的 `cache_dir` 在安卓下是 `<dataDir>/files/cache`，
/// **两者不是同一个目录**。只扫内核缓存会让两端永远看不到同一批文件，
/// 用户侧表现为「一直读取中 / 外部打开毫无反应」。这里同时扫描两个目录，
/// 兼容历史落盘位置。
#[cfg(target_os = "android")]
fn android_inbox_dirs(app: &tauri::AppHandle, kernel: &KernelContext) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(dir) = app.path().app_cache_dir() {
        dirs.push(dir.join("global-import"));
    }
    let kernel_inbox = kernel.paths().cache_dir().join("global-import");
    if !dirs.contains(&kernel_inbox) { dirs.push(kernel_inbox); }
    dirs
}

/// 读取安卓 SAF 收件箱：成功文件、结构化失败项与取消标记都在这里汇合。
#[cfg(target_os = "android")]
fn take_android_inbox(app: &tauri::AppHandle, kernel: &KernelContext) -> (Vec<PathBuf>, Vec<ImportFailure>, bool) {
    let mut accepted_paths = Vec::new();
    let mut failures = Vec::new();
    let mut cancelled = false;
    for inbox in android_inbox_dirs(app, kernel) {
        let Ok(entries) = std::fs::read_dir(&inbox) else { continue };
        for entry in entries.flatten().take(96) {
            let path = entry.path();
            match extension_of(&path).as_str() {
                "error" => { failures.push(read_failure_file(&path)); let _ = std::fs::remove_file(&path); }
                "cancelled" => { cancelled = true; let _ = std::fs::remove_file(&path); }
                // 复制中的文件：等 Kotlin 完成后重命名，下一轮再处理。
                "partial" => {}
                _ if accepted(&path) => accepted_paths.push(path),
                _ => {}
            }
        }
    }
    (accepted_paths, failures, cancelled)
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn read_failure_file(path: &Path) -> ImportFailure {
    #[derive(serde::Deserialize)]
    struct Raw { code: Option<String>, filename: Option<String>, detail: Option<String> }
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    let parsed = serde_json::from_str::<Raw>(&raw).ok();
    let raw_code = parsed
        .as_ref()
        .and_then(|item| item.code.as_deref())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let (filename, detail) = match parsed {
        Some(item) => (item.filename.unwrap_or_default(), item.detail.and_then(|detail| safe_detail(&detail))),
        None => (String::new(), None),
    };
    let code = match raw_code.as_str() {
        "unsupported_type" | "missing_filename" | "size_exceeded" | "queue_full" | "read_failed" | "publish_failed" => raw_code,
        _ => "read_failed".to_string(),
    };
    ImportFailure::new(filename, &code, detail)
}

#[tauri::command]
pub fn imports_pending(app: tauri::AppHandle, kernel: State<'_, KernelContext>) -> CommandResult<ImportScan> {
    let paths = std::mem::take(&mut *app.state::<ImportCoordinator>().pending.lock());
    #[cfg(target_os = "android")]
    {
        let (inbox_paths, mut failures, cancelled) = take_android_inbox(&app, kernel.inner());
        let mut pending = paths;
        pending.extend(inbox_paths.iter().cloned());
        let mut scan = enqueue(&app, kernel.inner(), pending);
        scan.cancelled = cancelled;
        failures.append(&mut scan.failures);
        scan.failures = failures;
        // 收件箱文件已复制进票据工作目录，原件必须清掉，否则会被重复预检。
        for path in inbox_paths { let _ = std::fs::remove_file(path); }
        return Ok(scan);
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(enqueue(&app, kernel.inner(), paths))
    }
}

#[tauri::command]
pub fn imports_cancel(app: tauri::AppHandle, ticket: String) {
    if let Some(item) = app.state::<ImportCoordinator>().tickets.lock().remove(&ticket) { let _ = std::fs::remove_dir_all(item.work); }
}

#[tauri::command]
pub async fn imports_commit(app: tauri::AppHandle, kernel: State<'_, KernelContext>, ticket: String, instance: Option<String>, replace: bool, acknowledge_risk: bool) -> CommandResult<()> {
    let state = app.state::<ImportCoordinator>();
    let bepack_ticket = {
        let mut tickets = state.tickets.lock();
        if tickets.get(&ticket).is_some_and(|item| item.preview.bepack.is_some()) {
            tickets.remove(&ticket)
        } else { None }
    };
    if let Some(item) = bepack_ticket {
        let result = if item.created.elapsed() > TICKET_TTL {
            Err(KernelError::InvalidArgument("Import ticket expired".into()))
        } else if let Some(name) = instance {
            bepack::install(kernel.inner(), &item.path, &item.preview.sha256, &name, acknowledge_risk).await
        } else {
            Err(KernelError::InvalidArgument("Choose a name for the new instance".into()))
        };
        if result.is_ok() || item.created.elapsed() > TICKET_TTL {
            let _ = std::fs::remove_dir_all(&item.work);
        } else {
            state.tickets.lock().insert(ticket, item);
        }
        if result.is_ok() {
            kernel.events().publish("imports.completed", serde_json::json!({"kind":"bepack"}));
            kernel.events().publish("home.content-changed", serde_json::json!({}));
        }
        return result.map_err(into_command_error);
    }
    commit_existing(&app, kernel.inner(), ticket, instance, replace, acknowledge_risk)
}

fn verify_snapshot(path: &Path, expected: &str) -> CommandResult<()> {
    let hash = sha256_of(path).map_err(|error| CommandError::import_failure(error.code, "无法读取导入文件，请重新选择。"))?;
    if hash != expected {
        return Err(CommandError::import_failure("conflict", "导入文件已发生变化，请重新选择文件。"));
    }
    Ok(())
}

fn lla_failure(code: &str) -> CommandError {
    let (code, message): (&'static str, &'static str) = match code {
        "missing_manifest" => ("missing_manifest", "压缩包内缺少 manifest.json，无法识别为游戏资源。"),
        "invalid_manifest" => ("invalid_manifest", "manifest.json 无法解析，或缺少必要字段。"),
        "missing_entry" => ("missing_entry", "压缩包内没有可加载的 .so 入口。"),
        "multiple_modules" => ("multiple_modules", "压缩包内包含多个模组，无法确定安装哪一个。"),
        "permission_denied" => ("permission_denied", "没有写入权限，请检查存储权限或目标目录。"),
        "disk_full" => ("disk_full", "存储空间不足。"),
        "read_failed" => ("read_failed", "无法读取所选文件，请重新选择。"),
        "publish_failed" | "ERR_LLA_INSTALL_FAILED" => ("publish_failed", "文件写入失败，请重试。"),
        "incompatible_version" | "ERR_LLA_INCOMPATIBLE" => ("incompatible_version", "该模组不支持当前实例的 Minecraft 版本。"),
        "not_android_instance" | "ERR_LLA_TARGET_NOT_ANDROID" => ("not_android_instance", "当前实例不是安卓实例，无法安装该模组。"),
        "ERR_LLA_TARGET_NOT_FOUND" => ("instance_not_found", "目标实例不存在或已被删除。"),
        _ => ("invalid_archive", "文件不是有效的压缩包，可能已损坏。"),
    };
    CommandError::import_failure(code, message)
}

/// `.levipack` / `.mcmod` 提交：校验快照、锁定安卓实例、原子替换模组目录。
fn commit_android_module(kernel: &KernelContext, item: &Ticket, instance: Option<String>, replace: bool) -> CommandResult<()> {
    let meta = item.module.as_ref().ok_or_else(|| CommandError::import_failure("invalid_archive", "导入信息不完整，请重新选择文件。"))?;
    verify_snapshot(&item.path, &item.preview.sha256)?;
    let instance = instance.map(|value| value.trim().to_string()).filter(|value| !value.is_empty())
        .ok_or_else(|| CommandError::import_failure("instance_required", "请选择目标实例。"))?;
    let target = ll_android::resolve_install_target(kernel, &instance, &meta.folder, &meta.minecraft_versions)
        .map_err(|(code, _)| lla_failure(code))?;
    if target.mod_dir.exists() && !replace {
        return Err(CommandError::import_failure("conflict", "已存在同名模组，确认替换后才能继续。"));
    }
    let display = ll_android::ModDisplay {
        name: meta.name.clone(),
        author: meta.author.clone(),
        version: meta.version.clone(),
        minecraft_versions: meta.minecraft_versions.clone(),
    };
    let result = if meta.levipack {
        ll_android::install_archive(&item.path, &target.mod_dir, &display)
    } else {
        ll_android::install_archive_keep_type(&item.path, &target.mod_dir, &display)
    };
    result.map_err(|(code, _)| lla_failure(code))?;
    kernel.events().publish("imports.completed", serde_json::json!({ "kind": item.preview.kind, "moduleId": meta.folder }));
    kernel.events().publish("mods.changed", serde_json::json!({ "name": instance }));
    Ok(())
}

fn map_install_error(error: KernelError, kind: &str) -> CommandError {
    match error {
        KernelError::Conflict(_) => CommandError::import_failure("conflict", "已存在同名内容，需要确认替换后才能继续。"),
        KernelError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied => CommandError::import_failure("permission_denied", "没有写入权限，请检查存储权限或目标目录。"),
        KernelError::Io(e) if matches!(e.raw_os_error(), Some(28 | 112)) => CommandError::import_failure("disk_full", "存储空间不足。"),
        _ if matches!(kind, "world" | "template") => CommandError::import_failure("world_invalid", "世界结构不完整，缺少必要的世界数据。"),
        _ if kind == "shader" => CommandError::import_failure("shader_invalid", "光影包无法写入目标实例的 Arke 光影目录。"),
        _ => CommandError::import_failure("resource_invalid", "资源包结构不完整或无法识别。"),
    }
}

fn commit_existing(app: &tauri::AppHandle, kernel: &KernelContext, ticket: String, instance: Option<String>, replace: bool, acknowledge_risk: bool) -> CommandResult<()> {
    let state = app.state::<ImportCoordinator>();
    let item = state.tickets.lock().get(&ticket).cloned()
        .ok_or_else(|| CommandError::import_failure("expired", "导入票据已过期或已使用，请重新选择文件。"))?;
    if item.created.elapsed() > TICKET_TTL {
        if let Some(expired) = state.tickets.lock().remove(&ticket) { let _ = std::fs::remove_dir_all(expired.work); }
        return Err(CommandError::import_failure("expired", "导入票据已过期，请重新选择文件。"));
    }
    if item.preview.bepack.is_some() {
        return Err(CommandError::import_failure("conflict", "导入状态已变化，请重新选择文件。"));
    }
    let instance_name = instance.clone();
    let result = (|| -> CommandResult<()> {
        if item.preview.kind == "module" {
            if !acknowledge_risk { return Err(CommandError::import_failure("acknowledge_required", "需要确认信任该来源后才能继续。")); }
            let native = app.state::<crate::registry::native_backend::NativeBackends>();
            // Replacing a module whose backend already ran in-process would leave
            // the old image mapped, so the imported version could never start.
            if let Some(id) = item.preview.module_id.as_deref() {
                if let Err(error) = crate::registry::native_install::reject_loaded_backend(&native, id) {
                    return Err(CommandError::import_failure("restart_required", error.message));
                }
            }
            crate::registry::install::install_confirmed_package(
                kernel, &item.path, &item.preview.sha256, replace,
                &|id| native.retire_checked(id).map_err(|error| KernelError::Module(error.to_string())),
            ).map_err(|error| {
                if matches!(error, KernelError::Conflict(_)) { CommandError::import_failure("conflict", "已存在同名内容，需要确认替换后才能继续。") }
                else if matches!(error, KernelError::Coded { code: crate::registry::modules::ANDROID_LEGACY_SCHEMA, .. }) {
                    CommandError::import_failure(crate::registry::modules::ANDROID_LEGACY_SCHEMA, error.friendly())
                }
                else { CommandError::import_failure("module_invalid", "模块安装失败，请检查文件或权限。") }
            })?;
        } else if item.module.is_some() {
            commit_android_module(kernel, &item, instance, replace)?;
        } else {
            if item.pack_roots.is_none() { verify_snapshot(&item.path, &item.preview.sha256)?; }
            let instance = instance.ok_or_else(|| CommandError::import_failure("instance_required", "请选择目标实例。"))?;
            if item.preview.kind == "shader" {
                // 光影包原样进 Arke 目录（<实例>/mods/arke/shaderpacks），不解包：
                // Arke 只读该目录里的 zip。
                install_target::place_shader_pack_confirmed(
                    kernel, &instance, &item.path, &item.preview.filename, replace,
                ).map_err(|error| map_install_error(error, "shader"))?;
                return Ok(());
            }
            let roots = crate::services::instance_access::content_roots_for_write(&kernel.versions_root(), &instance)
                .map_err(|_| CommandError::import_failure("instance_not_found", "目标实例不存在或不可写入。"))?;
            if item.preview.kind == "llomd" {
                return Err(CommandError::import_failure("wrong_page", "该文件应在安卓端的原生模块或模组页导入。"));
            }
            let ext = match item.preview.kind.as_str() { "world" => ExtKind::World, "template" => ExtKind::Template, "addon" => ExtKind::Addon, _ => ExtKind::Pack };
            install_target::install_confirmed(&item.path, ext, &roots, &item.preview.name, replace, item.pack_roots.as_deref()).map_err(|error| map_install_error(error, &item.preview.kind))?;
        }
        Ok(())
    })();
    if result.is_ok() {
        kernel.events().publish("imports.completed", serde_json::json!({ "kind": item.preview.kind, "moduleId": item.preview.module_id }));
        match item.preview.kind.as_str() {
            "module" => {
                if let Some(id) = item.preview.module_id.as_deref() {
                    crate::commands::modules::boot_module_after_install(kernel, id);
                }
                kernel.events().publish("modules-changed", serde_json::json!({ "id": item.preview.module_id }));
            }
            "native_module" | "mod" => {
                kernel.events().publish("mods.changed", serde_json::json!({ "name": instance_name.unwrap_or_default() }));
            }
            _ => { kernel.events().publish("home.content-changed", serde_json::json!({})); }
        }
    }
    if result.is_ok() {
        state.tickets.lock().remove(&ticket);
        let _ = std::fs::remove_dir_all(&item.work);
    }
    result
}
