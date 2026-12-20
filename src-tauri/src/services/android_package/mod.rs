//! Android APK/APKS import.
//!
//! Layout produced inside an instance directory (matched by
//! `CopperGameLayout` on the Android side):
//!
//! ```text
//! <versions>/<instance>/
//!   base.apk.bundle          single base APK
//!   splits/<name>.apk.bundle split APKs, flat
//!   package.json             importer record (package / version / digest)
//! ```
//!
//! The `.apk.bundle` suffix keeps APK payloads distinguishable from packages
//! intended for Android installation while preserving their ZIP contents.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::error::KernelError;

mod axml;
use axml::AndroidManifestIdentity;

/// Minecraft Bedrock's official package name.
pub const MCBE_PACKAGE: &str = "com.mojang.minecraftpe";

/// Base APK file name inside the instance directory.
pub const BASE_APK: &str = "base.apk.bundle";
/// Split APK directory inside the instance directory.
pub const SPLITS_DIR: &str = "splits";
/// Split APK file suffix.
pub const SPLIT_SUFFIX: &str = ".apk.bundle";
/// Importer record written next to the packages.
pub const PACKAGE_JSON: &str = "package.json";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApkPackageInfo {
    pub package_name: String,
    pub version_code: u64,
    pub version_name: String,
    pub abi: String,
    pub sha256: String,
    pub has_splits: bool,
    #[serde(default)]
    pub icon_png: Option<String>,
}

/// 导入结果：**规整后的实例名** + 从包内解出的身份信息。
///
/// 实例名必须由内核回传，而不是让调用方沿用自己提交的名字：这个名字同时是
/// 版本目录名与安卓宿主定位实例的键，两侧各推导一次就会分叉
/// （见 `docs/安卓端能力差距与优先级.md` P0-2）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApkImportResult {
    /// 权威实例名（= `<versions>/<instance_name>` 目录名）。
    pub instance_name: String,
    pub package_info: ApkPackageInfo,
}

/// 导入阶段。前端按阶段把字节进度映射到整卡百分比区间。
///
/// 阶段分开而不是并成一条总量：`.apks` 解包时总体积要等 `base.apk` 落地才知道，
/// 提前折算会让进度条先冲到 100% 再退回 30%，不如两段各自单调。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportStage {
    /// 把 `.apks` 条目解到 `splits/`。
    Extracting,
    /// 对 base APK 计算摘要（同时读清单与 ABI）。
    Hashing,
}

impl ImportStage {
    /// 阶段名：与前端进度视图里的 `stage` 字段一致。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extracting => "extracting",
            Self::Hashing => "hashing",
        }
    }
}

/// 分块大小：与安卓宿主复制粒度一致；1MB 一次回调既不淹没前端，也能及时响应取消。
const IO_CHUNK: usize = 1024 * 1024;

/// 流式计算摘要，每 1MB 回调一次 `progress(Hashing, 已读, 总长)`，并检查取消。
fn sha256_file_observed(
    path: &Path,
    progress: &dyn Fn(ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<String, KernelError> {
    let mut f = File::open(path)?;
    let total = f.metadata().map(|meta| meta.len()).unwrap_or(0);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; IO_CHUNK];
    let mut done = 0u64;
    loop {
        if cancelled() {
            return Err(KernelError::Cancelled("APK 导入已取消".into()));
        }
        let n = f.read(&mut buf)?;
        if n == 0 { break; }
        h.update(&buf[..n]);
        done += n as u64;
        progress(ImportStage::Hashing, done, total.max(done));
    }
    Ok(format!("{:x}", h.finalize()))
}

/// 分块搬运并上报进度；命中取消时立即返回 [`KernelError::Cancelled`]。
///
/// 调用方负责清理事务目录——取消与失败走同一条清理路径，不留下半个 APK。
fn copy_chunked(
    reader: &mut impl Read,
    writer: &mut impl Write,
    stage: ImportStage,
    done: &mut u64,
    total: u64,
    progress: &dyn Fn(ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<(), KernelError> {
    let mut buf = vec![0u8; IO_CHUNK];
    loop {
        if cancelled() {
            return Err(KernelError::Cancelled("APK 导入已取消".into()));
        }
        let n = reader.read(&mut buf)?;
        if n == 0 { break; }
        writer.write_all(&buf[..n])?;
        *done += n as u64;
        progress(stage, *done, total.max(*done));
    }
    Ok(())
}

/// Read `AndroidManifest.xml` out of an APK and decode it.
fn read_manifest(zip: &mut ZipArchive<File>) -> Result<AndroidManifestIdentity, KernelError> {
    let entry = zip
        .by_name("AndroidManifest.xml")
        .map_err(|_| KernelError::InvalidArgument("APK 缺少 AndroidManifest.xml".into()))?;
    const MAX_MANIFEST_SIZE: u64 = 4 * 1024 * 1024;
    let mut xml = Vec::new();
    entry.take(MAX_MANIFEST_SIZE + 1).read_to_end(&mut xml)?;
    if xml.len() as u64 > MAX_MANIFEST_SIZE {
        return Err(KernelError::InvalidArgument("APK 清单体积超出限制".into()));
    }
    let mut identity = axml::read_identity(&xml)?;
    if identity.package_name != MCBE_PACKAGE {
        return Err(KernelError::InvalidArgument(format!(
            "不是 Minecraft Bedrock 包: {}",
            identity.package_name
        )));
    }
    identity.version_name = identity.version_name.trim().to_owned();
    if missing_version_name(&identity.version_name) {
        return Err(KernelError::InvalidArgument("APK 清单缺少有效的 Minecraft 版本名".into()));
    }
    Ok(identity)
}

pub(crate) fn missing_version_name(name: &str) -> bool {
    matches!(name.trim(), "" | "0")
}

fn open_archive(path: &Path) -> Result<ZipArchive<File>, KernelError> {
    ZipArchive::new(File::open(path)?)
        .map_err(|e| KernelError::InvalidArgument(format!("APK ZIP 无效: {e}")))
}

/// Read the instance base manifest without hashing or unpacking game data.
pub(crate) fn read_base_identity(instance_dir: &Path) -> Result<AndroidManifestIdentity, KernelError> {
    read_manifest(&mut open_archive(&base_apk_path(instance_dir))?)
}

/// Read the first ABI represented by an APK without rejecting other layouts.
fn discover_abi(zip: &mut ZipArchive<File>) -> String {
    for index in 0..zip.len() {
        let name = match zip.by_index(index) {
            Ok(entry) => entry.name().to_string(),
            Err(_) => continue,
        };
        let Some(rest) = name.strip_prefix("lib/") else {
            continue;
        };
        let Some(abi) = rest.split('/').next() else {
            continue;
        };
        if !abi.is_empty() && name.ends_with(".so") {
            return abi.to_string();
        }
    }
    String::new()
}

/// Validate the base APK package and build its import record.
///
/// Package and version fields come from the binary manifest, not from the caller.
pub fn inspect_base(path: &Path) -> Result<ApkPackageInfo, KernelError> {
    inspect_base_observed(path, &|_, _, _| {}, &|| false)
}

/// 读取 base APK 的清单与 ABI，并在同一遍流式读取里算出摘要并上报进度。
pub(crate) fn inspect_base_observed(
    path: &Path,
    progress: &dyn Fn(ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<ApkPackageInfo, KernelError> {
    if !path.is_file() {
        return Err(KernelError::InvalidArgument("APK 文件不存在".into()));
    }
    let mut zip = open_archive(path)?;
    let identity = read_manifest(&mut zip)?;
    let abi = discover_abi(&mut zip);
    drop(zip);

    Ok(ApkPackageInfo {
        package_name: identity.package_name,
        version_code: identity.version_code,
        version_name: identity.version_name,
        abi,
        sha256: sha256_file_observed(path, progress, cancelled)?,
        has_splits: false,
        icon_png: None,
    })
}

/// Import one APK or an `.apks` bundle into `staging`.
///
/// The source must already be inside `staging`. A single APK is renamed into
/// its final package path; an APKS bundle is extracted and removed on success.
/// The caller atomically renames `staging` into the instance directory and
/// discards it on any error.
pub fn import_file(source: &Path, staging: &Path) -> Result<ApkPackageInfo, KernelError> {
    import_file_with_progress(source, staging, &|_, _, _| {}, &|| false)
}

/// 带进度与取消的导入。
///
/// 进度按阶段分别上报（见 [`ImportStage`]）：解包阶段的分母是 `.apks` 体积，
/// 哈希阶段的分母是 base APK 体积，两段由前端各自映射到卡片上的百分比区间，
/// 这样即使中途才知道 base 大小，进度也不会倒退。
pub fn import_file_with_progress(
    source: &Path,
    staging: &Path,
    progress: &dyn Fn(ImportStage, u64, u64),
    cancelled: &dyn Fn() -> bool,
) -> Result<ApkPackageInfo, KernelError> {
    if !source.is_file() {
        return Err(KernelError::InvalidArgument("APK 文件不存在".into()));
    }
    let is_apks = source
        .extension()
        .and_then(|v| v.to_str())
        .map(|v| v.eq_ignore_ascii_case("apks"))
        .unwrap_or(false);
    if !is_apks && !is_apk_extension(source) {
        return Err(KernelError::InvalidArgument("只支持 .apk 或 .apks 文件".into()));
    }

    fs::create_dir_all(staging)?;
    if !source.starts_with(staging) || source == staging {
        return Err(KernelError::InvalidArgument(
            "APK 导入源必须位于事务目录内".into(),
        ));
    }
    let base = staging.join(BASE_APK);
    let mut split_count = 0usize;
    let source_size = source.metadata().map(|meta| meta.len()).unwrap_or(0);
    let mut extracted = 0u64;

    if is_apks {
        let f = File::open(source)?;
        let mut archive = ZipArchive::new(f)
            .map_err(|e| KernelError::InvalidArgument(format!("APKS ZIP 无效: {e}")))?;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| KernelError::InvalidArgument(format!("读取 APKS 失败: {e}")))?;
            let name = entry.name().to_string();
            if !name.ends_with(".apk") {
                continue;
            }
            if name.contains('/') || name.contains('\\') || name.contains("..") {
                return Err(KernelError::InvalidArgument(format!(
                    "APKS 条目名非法: {name}"
                )));
            }
            let is_base = name.eq_ignore_ascii_case("base.apk");
            let dst = if is_base {
                base.clone()
            } else {
                split_count += 1;
                staging
                    .join(SPLITS_DIR)
                    .join(format!("{name}{SPLIT_SUFFIX}"))
            };
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = File::create(&dst)?;
            copy_chunked(
                &mut entry,
                &mut out,
                ImportStage::Extracting,
                &mut extracted,
                source_size,
                progress,
                cancelled,
            )?;
            out.flush()?;
        }
        if !base.is_file() {
            return Err(KernelError::InvalidArgument("APKS 缺少 base.apk".into()));
        }
        fs::remove_file(source)?;
    } else {
        fs::rename(source, &base)?;
    }

    let mut info = inspect_base_observed(&base, progress, cancelled)?;
    info.has_splits = split_count > 0;
    let record = serde_json::to_vec_pretty(&info)?;
    fs::write(staging.join(PACKAGE_JSON), record)?;
    Ok(info)
}

fn is_apk_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .map(|v| v.eq_ignore_ascii_case("apk"))
        .unwrap_or(false)
}

/// Path of the base APK for an instance directory.
pub fn base_apk_path(instance_dir: &Path) -> std::path::PathBuf {
    instance_dir.join(BASE_APK)
}

#[cfg(test)]
pub(crate) fn write_test_apk(path: &Path, package: &str, version: &str) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    zip.start_file("AndroidManifest.xml", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(&axml::test_manifest(package, version)).unwrap();
    zip.finish().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apk_import_result_uses_frontend_field_names() {
        let result = ApkImportResult {
            instance_name: "My_Instance".into(),
            package_info: ApkPackageInfo {
                package_name: "example.app".into(),
                version_code: 42,
                version_name: "1.2.3".into(),
                abi: "arm64-v8a".into(),
                sha256: "digest".into(),
                has_splits: true,
                icon_png: None,
            },
        };
        assert_eq!(serde_json::to_value(result).unwrap(), serde_json::json!({
            "instanceName": "My_Instance",
            "packageInfo": {
                "packageName": "example.app",
                "versionCode": 42,
                "versionName": "1.2.3",
                "abi": "arm64-v8a",
                "sha256": "digest",
                "hasSplits": true,
                "iconPng": null
            }
        }));
    }

    #[test]
    fn fresh_import_records_manifest_version_and_rejects_zero() {
        let staging = tempfile::tempdir().unwrap();
        let source = staging.path().join("game.apk");
        write_test_apk(&source, MCBE_PACKAGE, "1.26.52.3");
        let info = import_file(&source, staging.path()).unwrap();
        assert_eq!(info.version_name, "1.26.52.3");
        assert_eq!(info.version_code, 982_605_203);
        let record = fs::read(staging.path().join(PACKAGE_JSON)).unwrap();
        let record: ApkPackageInfo = serde_json::from_slice(&record).unwrap();
        assert_eq!(record.version_name, info.version_name);
        assert_eq!(record.version_code, info.version_code);

        write_test_apk(&source, MCBE_PACKAGE, "0");
        assert!(inspect_base(&source).is_err());
    }

    #[test]
    fn rejects_missing_source() {
        let missing = Path::new("does-not-exist.apk");
        let staging = std::env::temp_dir().join("copper-apk-import-missing");
        let _ = fs::remove_dir_all(&staging);
        assert!(import_file(missing, &staging).is_err());
    }

    #[test]
    fn rejects_source_outside_transaction_directory() {
        let root = std::env::temp_dir().join("copper-apk-import-boundary");
        let staging = root.join(".import").join("request");
        let source = root.join("outside.apk");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&staging).unwrap();
        fs::write(&source, b"not an apk").unwrap();
        assert!(import_file(&source, &staging).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsupported_extension() {
        let source = std::env::temp_dir().join("copper-apk-import.txt");
        fs::write(&source, b"not an apk").unwrap();
        let staging = std::env::temp_dir().join("copper-apk-import-ext");
        let _ = fs::remove_dir_all(&staging);
        assert!(import_file(&source, &staging).is_err());
        let _ = fs::remove_file(&source);
    }

    #[test]
    fn base_apk_path_uses_package_suffix() {
        let dir = Path::new("/data/versions/demo");
        assert_eq!(
            base_apk_path(dir),
            Path::new("/data/versions/demo").join("base.apk.bundle")
        );
    }
}
