//! Android instance-folder backup and independent Levi archive translation.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::error::KernelError;
use crate::services::{android_package as apk, instance_metadata as meta};

fn invalid(message: impl Into<String>) -> KernelError {
    KernelError::InvalidArgument(message.into())
}

fn zip_error(error: zip::result::ZipError) -> KernelError {
    match error {
        zip::result::ZipError::Io(error) => error.into(),
        other => invalid(format!("实例备份 ZIP: {other}")),
    }
}

#[cfg(target_os = "android")]
pub(crate) async fn save_backup(
    app: &tauri::AppHandle, instance: PathBuf, filename: String,
) -> Result<bool, KernelError> {
    crate::services::native_save::save(app, filename, "application/octet-stream", move |destination| {
        export(&instance, destination)
    }).await
}

pub fn export(instance: &Path, destination: &Path) -> Result<(), KernelError> {
    if !fs::symlink_metadata(instance)?.file_type().is_dir() {
        return Err(invalid("实例目录无效"));
    }
    let mut archive = ZipWriter::new(BufWriter::new(File::create(destination)?));
    // Iterative traversal includes hidden files and empty directories. Never
    // follow links outside the instance or silently omit unsupported entries.
    let mut dirs = vec![(instance.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| invalid("实例包含非 UTF-8 文件名"))?;
            let relative = format!("{prefix}{name}");
            if !safe_path(&relative) {
                return Err(invalid(format!("实例文件名无法写入备份: {relative}")));
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                let folder = format!("{relative}/");
                archive
                    .add_directory(&folder, SimpleFileOptions::default())
                    .map_err(zip_error)?;
                dirs.push((entry.path(), folder));
            } else if kind.is_file() {
                let mut input = File::open(entry.path())?;
                // APKs and most Bedrock archives are already compressed.
                let method = if [".apk", ".bundle", ".zip"]
                    .iter()
                    .any(|s| relative.ends_with(s))
                {
                    CompressionMethod::Stored
                } else {
                    CompressionMethod::Deflated
                };
                archive
                    .start_file(
                        relative,
                        SimpleFileOptions::default()
                            .compression_method(method)
                            .large_file(true),
                    )
                    .map_err(zip_error)?;
                io::copy(&mut input, &mut archive)?;
            } else {
                return Err(invalid(format!("无法备份链接或特殊文件: {relative}")));
            }
        }
    }
    archive.finish().map_err(zip_error)?.flush()?;
    Ok(())
}

pub fn is_backup(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            name.ends_with(".mcpe") || name.ends_with(".levibackup.zip")
        })
}

// Apply the same validation on Android and Windows test hosts. Reject rooted
// paths, empty/dot components, Windows prefixes, backslashes and NULs.
fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

const LEVI_ANDROID: &str = "android-arm64";
const GAME_FILES: &str = "game/files";

#[derive(Debug)]
enum Layout {
    Copper,
    LeviLegacy {
        version: Option<String>,
    },
    LeviPortable {
        platform_prefix: Option<String>,
        version: Option<String>,
    },
}

fn read_levi_layout(archive: &mut ZipArchive<File>) -> Result<Layout, KernelError> {
    let manifest = archive.by_name("manifest.json").map_err(zip_error)?;
    const LIMIT: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    manifest.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid("Levi 备份清单过大"));
    }
    let manifest: Value = serde_json::from_slice(&bytes)?;
    match (
        manifest["format"].as_str(),
        manifest["schemaVersion"].as_u64(),
    ) {
        (Some("levilauncher_instance_backup"), Some(1)) => Ok(Layout::LeviLegacy {
            version: manifest["versionName"].as_str().map(str::to_owned),
        }),
        (Some("levimc_instance_backup"), Some(1 | 2)) => {
            let rid = manifest["source"]["rid"].as_str();
            let platform_prefix = (rid == Some(LEVI_ANDROID)
                && manifest["platform"][LEVI_ANDROID].is_object())
            .then(|| format!("platform/{LEVI_ANDROID}/"));
            Ok(Layout::LeviPortable {
                platform_prefix,
                version: manifest["source"]["gameVersion"]
                    .as_str()
                    .map(str::to_owned),
            })
        }
        _ => Err(invalid("不支持的 Levi 实例备份格式或版本")),
    }
}

fn levi_target(path: &str) -> Option<String> {
    let (scope, relative) = path.split_once('/')?;
    match (scope, relative) {
        ("package", "base.apk") | ("profile", "base.apk.levi") => Some(apk::BASE_APK.into()),
        ("package" | "profile", split) if split.starts_with("splits/") => {
            let name = split.strip_prefix("splits/")?;
            let name = name.strip_suffix(".levi").unwrap_or(name);
            (!name.contains('/') && name.ends_with(".apk"))
                .then(|| format!("{}/{name}.bundle", apk::SPLITS_DIR))
        }
        ("profile" | "shared", rel) => {
            let relative = rel
                .strip_prefix("internal/")
                .or_else(|| rel.strip_prefix("external/"))?;
            relative
                .starts_with("games/com.mojang/")
                .then(|| format!("{GAME_FILES}/{relative}"))
        }
        _ => None,
    }
}

fn portable_target(path: &str) -> Option<String> {
    let root = crate::services::instance_layout::SHARED_GAME_DIR;
    if let Some(rest) = path.strip_prefix("worlds/") {
        return Some(format!("{GAME_FILES}/{root}/minecraftWorlds/{rest}"));
    }
    let (kind, rest) = path.strip_prefix("packs/")?.split_once('/')?;
    let group = match kind {
        "behavior" => "behavior_packs",
        "resource" => "resource_packs",
        "skin" => "skin_packs",
        _ => return None,
    };
    Some(format!("{GAME_FILES}/{root}/{group}/{rest}"))
}

fn target(layout: &Layout, path: &str) -> Option<String> {
    match layout {
        Layout::Copper => Some(path.into()),
        Layout::LeviLegacy { .. } => levi_target(path),
        Layout::LeviPortable {
            platform_prefix, ..
        } => portable_target(path)
            .or_else(|| levi_target(path.strip_prefix(platform_prefix.as_deref()?)?)),
    }
}

fn levi_apk_scope<'a>(layout: &Layout, path: &'a str) -> Option<&'a str> {
    let scoped = match layout {
        Layout::Copper => return None,
        Layout::LeviLegacy { .. } => path,
        Layout::LeviPortable {
            platform_prefix, ..
        } => path.strip_prefix(platform_prefix.as_deref()?)?,
    };
    let (scope, _) = scoped.split_once('/')?;
    Some(scope)
}

fn check_cancel(cancelled: &dyn Fn() -> bool) -> Result<(), KernelError> {
    if cancelled() {
        return Err(KernelError::Cancelled("实例恢复已取消".into()));
    }
    Ok(())
}

fn extract(
    archive: &mut ZipArchive<File>,
    layout: &Layout,
    staging: &Path,
    progress: &dyn Fn(apk::ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<(), KernelError> {
    let mut entries = Vec::new();
    let mut installed_apk = false;
    let mut profile_apk = false;
    for index in 0..archive.len() {
        check_cancel(cancelled)?;
        let entry = archive.by_index(index).map_err(zip_error)?;
        let directory = entry.is_dir();
        let path = if directory {
            entry.name().trim_end_matches('/')
        } else {
            entry.name()
        };
        if !safe_path(path)
            || entry
                .unix_mode()
                .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(invalid(format!("实例备份包含非法 ZIP 条目: {path}")));
        }
        let Some(relative) = target(layout, path) else {
            continue;
        };
        let apk_scope = if relative == apk::BASE_APK || relative.starts_with("splits/") {
            levi_apk_scope(layout, path)
        } else {
            None
        };
        if !directory && relative == apk::BASE_APK {
            installed_apk |= apk_scope == Some("package");
            profile_apk |= apk_scope == Some("profile");
        }
        entries.push((
            index,
            relative,
            directory,
            entry.size(),
            apk_scope.map(str::to_owned),
        ));
    }
    let mut selected = Vec::new();
    let mut targets = HashSet::new();
    let mut total = 0u64;
    for (index, relative, directory, size, apk_scope) in entries {
        if (installed_apk && apk_scope.as_deref() == Some("profile"))
            || (!installed_apk && profile_apk && apk_scope.as_deref() == Some("package"))
        {
            continue;
        }
        if !targets.insert(relative.clone()) {
            return Err(invalid(format!("实例备份包含重复目标: {relative}")));
        }
        total = total
            .checked_add(size)
            .ok_or_else(|| invalid("实例备份解压大小溢出"))?;
        selected.push((index, relative, directory));
    }
    let mut done = 0u64;
    let mut buffer = vec![0u8; 1024 * 1024];
    progress(apk::ImportStage::Extracting, done, total);
    for (index, relative, directory) in selected {
        check_cancel(cancelled)?;
        let dest = staging.join(relative);
        if directory {
            fs::create_dir_all(&dest)?;
            continue;
        }
        fs::create_dir_all(
            dest.parent()
                .expect("relative destination has staging parent"),
        )?;
        let mut output = File::options().write(true).create_new(true).open(dest)?;
        let mut entry = archive.by_index(index).map_err(zip_error)?;
        loop {
            check_cancel(cancelled)?;
            let n = entry.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            let next = done
                .checked_add(n as u64)
                .filter(|next| *next <= total)
                .ok_or_else(|| invalid("实例备份解压数据超出 ZIP 声明大小"))?;
            output.write_all(&buffer[..n])?;
            done = next;
            progress(apk::ImportStage::Extracting, done, total);
        }
    }
    Ok(())
}

/// Copy only the launcher package payload from an unambiguous, exact-version Copper instance.
/// Never borrow any game-data path, native library cache, loader, or instance settings.
fn borrow_exact_runtime(
    root: &Path,
    payload: &Path,
    version: Option<&str>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), KernelError> {
    let missing = || {
        invalid("备份未包含安卓游戏 APK；请先安装与备份完全相同的安卓游戏版本，或使用包含游戏 APK 的备份")
    };
    let version = version
        .filter(|v| !apk::missing_version_name(v))
        .ok_or_else(missing)?;
    let mut candidate = None;
    for entry in fs::read_dir(root)? {
        check_cancel(cancelled)?;
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let dir = entry.path();
        let base = dir.join(apk::BASE_APK);
        if !fs::symlink_metadata(&base).is_ok_and(|m| m.file_type().is_file()) {
            continue;
        }
        let Some(metadata) = meta::VersionMeta::read(&dir).and_then(|v| v.android) else {
            continue;
        };
        if metadata.version_name != version {
            continue;
        }
        let Ok(identity) = apk::read_base_identity(&dir) else {
            continue;
        };
        if identity.package_name != apk::MCBE_PACKAGE || identity.version_name != version {
            continue;
        }
        if candidate.replace(dir).is_some() {
            return Err(invalid(
                "有多个匹配备份版本的实例，无法确定应使用哪一套游戏 APK；请使用包含游戏 APK 的备份",
            ));
        }
    }
    let candidate = candidate.ok_or_else(missing)?;
    let mut files = vec![(candidate.join(apk::BASE_APK), payload.join(apk::BASE_APK))];
    let splits = candidate.join(apk::SPLITS_DIR);
    if fs::symlink_metadata(&splits).is_ok_and(|meta| meta.file_type().is_dir()) {
        fs::create_dir_all(payload.join(apk::SPLITS_DIR))?;
        for entry in fs::read_dir(splits)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(apk::SPLIT_SUFFIX)
            {
                files.push((
                    entry.path(),
                    payload.join(apk::SPLITS_DIR).join(entry.file_name()),
                ));
            }
        }
    }
    let mut buffer = vec![0; 1024 * 1024];
    for (source, destination) in files {
        let mut input = File::open(source)?;
        let mut output = File::options()
            .write(true)
            .create_new(true)
            .open(destination)?;
        loop {
            check_cancel(cancelled)?;
            let bytes = input.read(&mut buffer)?;
            if bytes == 0 {
                break;
            }
            output.write_all(&buffer[..bytes])?;
        }
    }
    Ok(())
}

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn restore(
    root: &Path,
    name: &str,
    transaction: &Path,
    source: &Path,
    on_finalizing: impl FnOnce(),
    progress: &dyn Fn(apk::ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<apk::ApkImportResult, KernelError> {
    use copper_native_module_protocol::downloads::BackupFormat;
    let format = if source.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mcpe")) {
        BackupFormat::Mcpe
    } else {
        BackupFormat::LeviBackup
    };
    restore_with_format(root, name, transaction, source, format, on_finalizing, progress, cancelled)
}

pub(crate) fn restore_with_format(
    root: &Path,
    name: &str,
    transaction: &Path,
    source: &Path,
    format: copper_native_module_protocol::downloads::BackupFormat,
    on_finalizing: impl FnOnce(),
    progress: &dyn Fn(apk::ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<apk::ApkImportResult, KernelError> {
    use copper_native_module_protocol::downloads::BackupFormat;
    let _transaction = Staging(transaction.into());
    meta::validate_version_name(root, name)?;
    let payload = transaction.join("restored-instance");
    fs::create_dir(&payload)?;
    let mut archive = ZipArchive::new(File::open(source)?).map_err(zip_error)?;
    let layout = match format {
        BackupFormat::Mcpe => Layout::Copper,
        BackupFormat::LeviBackup => read_levi_layout(&mut archive)?,
    };
    extract(&mut archive, &layout, &payload, progress, cancelled)?;
    drop(archive);

    // A restored copy is a new instance, even when the source still exists.
    match fs::remove_file(payload.join(crate::registry::instance_source::ID_FILE)) {
        Ok(()) => {},
        Err(error) if error.kind() == io::ErrorKind::NotFound => {},
        Err(error) => return Err(error.into()),
    }

    if !payload.join(apk::BASE_APK).is_file() {
        let version = match &layout {
            Layout::Copper => return Err(invalid(".mcpe 缺少 base.apk.bundle")),
            Layout::LeviLegacy { version } | Layout::LeviPortable { version, .. } => {
                version.as_deref()
            }
        };
        if payload.join(apk::SPLITS_DIR).exists() {
            return Err(invalid(
                "Levi 备份包含拆分 APK 但缺少主 APK，无法安全重建游戏包",
            ));
        }
        borrow_exact_runtime(root, &payload, version, cancelled)?;
    }
    let mut package =
        apk::inspect_base_observed(&payload.join(apk::BASE_APK), progress, cancelled)?;
    let splits = payload.join(apk::SPLITS_DIR);
    if splits.is_dir() {
        for entry in fs::read_dir(splits)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(apk::SPLIT_SUFFIX)
            {
                package.has_splits = true;
            }
        }
    }
    let mut restored = match layout {
        Layout::Copper => {
            let mut version = meta::VersionMeta::read(&payload)
                .filter(|version| version.android.is_some())
                .ok_or_else(|| invalid(".mcpe 缺少有效的安卓 version.json"))?;
            version.registered = false;
            version
        }
        _ => meta::VersionMeta {
            version_type: "release".into(),
            created_at: meta::now_rfc3339(),
            ..Default::default()
        },
    };
    restored.name = name.into();
    restored.game_version.clone_from(&package.version_name);
    restored.enable_isolation = true;
    restored.android = Some(meta::AndroidVersionMeta {
        package_name: package.package_name.clone(),
        version_code: package.version_code,
        version_name: package.version_name.clone(),
        abi: package.abi.clone(),
        package_dir: name.into(),
        lib_cache_dir: format!("runtime_libs/{name}"),
        show_mod_panel: restored.android.as_ref().and_then(|meta| meta.show_mod_panel),
        mod_panel_reset_id: restored.android.as_ref().and_then(|meta| meta.mod_panel_reset_id.clone()),
    });
    fs::write(
        payload.join(apk::PACKAGE_JSON),
        serde_json::to_vec_pretty(&package)?,
    )?;
    meta::VersionMeta::write(&payload, &restored)?;
    crate::modules::game_download::import::verify_imported_instance(&payload, name)?;
    check_cancel(cancelled)?;
    on_finalizing();
    meta::validate_version_name(root, name)?;
    place_restored_instance(&payload, &root.join(name))?;
    Ok(apk::ApkImportResult {
        instance_name: name.into(),
        package_info: package,
    })
}

#[cfg(target_os = "android")]
fn place_restored_instance(source: &Path, target: &Path) -> Result<(), KernelError> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = |value: &Path| CString::new(value.as_os_str().as_bytes())
        .map_err(|_| invalid("备份恢复路径包含 NUL"));
    let source = path(source)?;
    let target = path(target)?;
    // SAFETY: both pointers reference live NUL-terminated paths for the syscall.
    let result = unsafe {
        libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, source.as_ptr(),
            libc::AT_FDCWD, target.as_ptr(), 1u32 /* RENAME_NOREPLACE */)
    };
    if result == 0 { return Ok(()); }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::AlreadyExists {
        return Err(KernelError::Conflict("恢复目标实例已存在".into()));
    }
    // Never fall back to a replacing rename if the filesystem cannot do this atomically.
    Err(error.into())
}

#[cfg(not(target_os = "android"))]
fn place_restored_instance(source: &Path, target: &Path) -> Result<(), KernelError> {
    fs::rename(source, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(instance: &Path) {
        fs::create_dir_all(instance.join("game/empty")).unwrap();
        fs::write(instance.join(".private"), b"full instance contents").unwrap();
        apk::write_test_apk(
            &instance.join(apk::BASE_APK),
            apk::MCBE_PACKAGE,
            "1.26.70.3",
        );
        meta::VersionMeta::write(
            instance,
            &meta::VersionMeta {
                name: "Original".into(),
                game_version: "1.26.70.3".into(),
                version_type: "release".into(),
                launch_args: "retained".into(),
                android: Some(meta::AndroidVersionMeta {
                    package_name: apk::MCBE_PACKAGE.into(),
                    version_code: 1,
                    version_name: "1.26.70.3".into(),
                    abi: "arm64-v8a".into(),
                    package_dir: "Original".into(),
                    lib_cache_dir: "runtime_libs/Original".into(),
                    show_mod_panel: None,
                    mod_panel_reset_id: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
    }

    #[test]
    fn copper_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let original = root.join("Original");
        seed(&original);
        let transaction = root.join(".transaction");
        fs::create_dir(&transaction).unwrap();
        let archive = transaction.join("source.mcpe");
        assert!(is_backup(&archive));
        export(&original, &archive).unwrap();
        restore(
            root,
            "Restored",
            &transaction,
            &archive,
            || {},
            &|_, _, _| {},
            &|| false,
        )
        .unwrap();
        assert!(!transaction.exists());
        let restored = root.join("Restored");
        assert!(restored.join("game/empty").is_dir());
        assert_eq!(
            fs::read(restored.join(".private")).unwrap(),
            b"full instance contents"
        );
        let restored = meta::VersionMeta::read(&restored).unwrap();
        assert_eq!(restored.launch_args, "retained");
        assert_eq!(restored.android.unwrap().package_dir, "Restored");
    }

    #[test]
    fn portable_backup_uses_only_exact_version_package_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        seed(&root.join("Original"));
        let transaction = root.join(".transaction");
        fs::create_dir(&transaction).unwrap();
        let source = transaction.join("source.levibackup.zip");
        let mut zip = ZipWriter::new(File::create(&source).unwrap());
        zip.start_file("manifest.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"format":"levimc_instance_backup","schemaVersion":2,"source":{"rid":"windows-x64","gameVersion":"1.26.70.3"}}"#).unwrap();
        zip.start_file("worlds/Test/levelname.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"Test").unwrap();
        zip.finish().unwrap();
        restore(
            root,
            "Imported",
            &transaction,
            &source,
            || {},
            &|_, _, _| {},
            &|| false,
        )
        .unwrap();
        let restored = root.join("Imported");
        assert!(restored.join(apk::BASE_APK).is_file());
        assert!(!restored.join(".private").exists());
        assert!(restored
            .join("game/files/games/com.mojang/minecraftWorlds/Test/levelname.txt")
            .is_file());
    }

    #[test]
    fn rejects_archive_traversal_paths() {
        for path in [
            "../file",
            "dir/../file",
            "/rooted",
            "C:/rooted",
            "a\\b",
            "a//b",
        ] {
            assert!(!safe_path(path), "{path}");
        }
        assert!(safe_path(".hidden/世界"));
    }
}
