//! Shared finalization for APK/APKS imports.
//!
//! The SAF picker and the Google Play installer both end with the same
//! transaction: unpack into a staging directory, atomically move it into
//! `versions/<name>`, write `version.json`, then self-check. Keeping one
//! implementation means a Play-installed instance is indistinguishable from a
//! manually imported one, and the failure rollback rules cannot drift.

use std::path::Path;

use crate::error::KernelError;
use crate::services::instance_metadata::{self as meta, AndroidVersionMeta, VersionMeta};

use crate::services::android_package as apk;

/// Unpack `source` into `staging`, place it as `<root>/<name>`, and self-check.
///
/// On any failure the staging/instance directory is removed: a directory without
/// a readable `version.json` is not a usable instance and must not linger.
pub fn finalize_import(
    root: &Path,
    name_hint: &str,
    staging: &Path,
    source: &Path,
    on_finalizing: impl FnOnce(),
    progress: &dyn Fn(apk::ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<apk::ApkImportResult, KernelError> {
    let name = meta::sanitize_instance_name(name_hint);
    if let Err(error) = meta::validate_version_name(root, &name) {
        let _ = std::fs::remove_dir_all(staging);
        return Err(error);
    }

    let imported = match apk::import_file_with_progress(source, staging, progress, cancelled) {
        Ok(info) => info,
        Err(error) => {
            let _ = std::fs::remove_dir_all(staging);
            return Err(error);
        }
    };

    let instance_dir = root.join(&name);
    if instance_dir.exists() {
        let _ = std::fs::remove_dir_all(staging);
        return Err(KernelError::Conflict(format!(
            "实例 `{name}` 已存在，请先删除或重命名"
        )));
    }
    on_finalizing();
    std::fs::rename(staging, &instance_dir).map_err(|error| {
        let _ = std::fs::remove_dir_all(staging);
        KernelError::Io(error)
    })?;

    let meta = VersionMeta {
        name: name.clone(),
        game_version: imported.version_name.clone(),
        version_type: "release".into(),
        enable_isolation: true,
        created_at: meta::now_rfc3339(),
        android: Some(AndroidVersionMeta {
            package_name: imported.package_name.clone(),
            version_code: imported.version_code,
            version_name: imported.version_name.clone(),
            abi: imported.abi.clone(),
            package_dir: name.clone(),
            lib_cache_dir: format!("runtime_libs/{name}"),
            show_mod_panel: None,
            mod_panel_reset_id: None,
        }),
        ..Default::default()
    };
    if let Err(error) = VersionMeta::write(&instance_dir, &meta) {
        let _ = std::fs::remove_dir_all(&instance_dir);
        return Err(error);
    }
    if let Err(error) = verify_imported_instance(&instance_dir, &name) {
        let _ = std::fs::remove_dir_all(&instance_dir);
        return Err(error);
    }

    Ok(apk::ApkImportResult {
        instance_name: name,
        package_info: imported,
    })
}

/// Post-import self-check: the directory name, metadata and Android host
/// locator contract must agree.
///
/// Covers three real failures seen in practice:
/// - `name` / `packageDir` disagreeing with the directory name;
/// - a native-library cache path other than `runtime_libs/<instance>`;
/// - missing `versionName` / `packageName`.
pub fn verify_imported_instance(instance_dir: &Path, name: &str) -> Result<(), KernelError> {
    let meta = VersionMeta::read(instance_dir).ok_or_else(|| {
        KernelError::InvalidArgument(format!("实例 `{name}` 的 version.json 无法读取"))
    })?;
    if meta.name != name {
        return Err(KernelError::InvalidArgument(format!(
            "实例元数据名 `{}` 与目录名 `{name}` 不一致",
            meta.name
        )));
    }
    let android = meta.android.ok_or_else(|| {
        KernelError::InvalidArgument(format!("实例 `{name}` 缺少安卓元数据，无法作为安卓实例启动"))
    })?;
    if android.package_dir != name {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 的 packageDir `{}` 与目录名不一致",
            android.package_dir
        )));
    }
    if android.lib_cache_dir != format!("runtime_libs/{name}") {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 的原生库缓存路径 `{}` 不符合 runtime_libs/<实例名> 约定",
            android.lib_cache_dir
        )));
    }
    if apk::missing_version_name(&android.version_name) {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 缺少版本号，无法确定原生库加载顺序"
        )));
    }
    if android.package_name.trim().is_empty() {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 缺少包名，无法校验游戏包身份"
        )));
    }
    Ok(())
}
