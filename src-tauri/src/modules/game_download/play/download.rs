//! Download Minecraft's base APK and splits from Play.
//!
//! Behaviour that matters to users:
//! - downloads resume from `.part` files and re-verify any completed file;
//! - each file is checked against Play's SHA-256 (preferred) or SHA-1 before it
//!   is promoted from `.part`, so a truncated/HTML error page never becomes an
//!   installable APK;
//! - progress is broadcast as `play.download` events, one task per version code.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha1::Digest as _;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::error::KernelError;
use crate::state::KernelContext;

use super::client::{AppDetails, DeliveryFile, PlayClient, PlayError, PlayErrorKind};
use super::session;

const MANIFEST: &str = "download.json";
const MANIFEST_TMP: &str = "download.json.tmp";
const MINECRAFT_PACKAGE: &str = "com.mojang.minecraftpe";

static CANCELLED: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();

fn cancelled_set() -> &'static Mutex<HashSet<u64>> {
    CANCELLED.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn cancel(version_code: u64) {
    if let Ok(mut cancelled) = cancelled_set().lock() {
        cancelled.insert(version_code);
    }
}

fn was_cancelled(version_code: u64) -> bool {
    cancelled_set()
        .lock()
        .map(|cancelled| cancelled.contains(&version_code))
        .unwrap_or(false)
}

fn clear_cancelled(version_code: u64) {
    if let Ok(mut cancelled) = cancelled_set().lock() {
        cancelled.remove(&version_code);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedVersion {
    pub version_code: u64,
    pub version_name: String,
    pub size: u64,
    pub downloaded_at: i64,
    /// File names inside the download directory, base first.
    pub files: Vec<String>,
}

pub fn downloads_root(kernel: &KernelContext) -> PathBuf {
    kernel.paths().data_dir().join("downloads").join("play")
}

pub fn download_dir(kernel: &KernelContext, version_code: u64) -> PathBuf {
    downloads_root(kernel).join(format!("{MINECRAFT_PACKAGE}-{version_code}"))
}

/// A finished download only counts when its manifest parses and every listed
/// file still exists.
pub fn downloaded(kernel: &KernelContext, version_code: u64) -> Option<DownloadedVersion> {
    let dir = download_dir(kernel, version_code);
    let raw = std::fs::read(dir.join(MANIFEST)).ok()?;
    let record: DownloadedVersion = serde_json::from_slice(&raw).ok()?;
    if record.files.is_empty() || record.files.iter().any(|name| !dir.join(name).is_file()) {
        return None;
    }
    Some(record)
}

pub fn list_downloaded(kernel: &KernelContext) -> Vec<DownloadedVersion> {
    let root = downloads_root(kernel);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let prefix = format!("{MINECRAFT_PACKAGE}-");
    let mut versions = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&prefix) {
            continue;
        }
        let Ok(version_code) = name[prefix.len()..].parse::<u64>() else {
            continue;
        };
        if let Some(record) = downloaded(kernel, version_code) {
            versions.push(record);
        }
    }
    versions.sort_by(|a, b| b.version_code.cmp(&a.version_code));
    versions
}

pub fn delete(kernel: &KernelContext, version_code: u64) -> Result<(), KernelError> {
    let dir = download_dir(kernel, version_code);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

/// Download `details.version_code` into the Play download directory.
pub async fn download_version(
    kernel: &KernelContext,
    details: &AppDetails,
) -> Result<DownloadedVersion, PlayError> {
    let version_code = details.version_code;
    clear_cancelled(version_code);
    publish(kernel, details, "resolving", 0, 0, None);

    let mut account = session::load(kernel)
        .map_err(|error| PlayError::new(PlayErrorKind::Unauthorized, error.to_string()))?
        .ok_or_else(|| PlayError::new(PlayErrorKind::Unauthorized, "尚未登录 Google 账号"))?;
    let device = super::host::device_profile()?;
    let client = PlayClient::new(device)?;
    client
        .ensure_session(&mut account)
        .await
        .map_err(|error| {
            publish(kernel, details, "failed", 0, 0, Some(&error));
            error
        })?;
    let delivery = client
        .delivery(&mut account, version_code, details.offer_type)
        .await
        .map_err(|error| {
            publish(kernel, details, "failed", 0, 0, Some(&error));
            error
        })?;
    // Persist refreshed tokens/check-in before the long download; a crash must
    // not leave a rotated token only in memory.
    let _ = session::save(kernel, &account);

    if was_cancelled(version_code) {
        publish(kernel, details, "cancelled", 0, 0, None);
        return Err(PlayError::new(PlayErrorKind::Cancelled, "下载已取消"));
    }

    let dir = download_dir(kernel, version_code);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    let total: u64 = delivery.files.iter().map(|file| file.size).sum();
    let mut done = 0u64;
    let mut names = Vec::with_capacity(delivery.files.len());
    let cookie = delivery.cookie_header();
    let mut throttle = ProgressThrottle::new();

    for file in &delivery.files {
        if was_cancelled(version_code) {
            publish(kernel, details, "cancelled", done, total, None);
            return Err(PlayError::new(PlayErrorKind::Cancelled, "下载已取消"));
        }
        let name = file_name(&file.name);
        names.push(name.clone());
        let target = dir.join(&name);
        let before = done;
        download_file(
            kernel,
            details,
            &client,
            file,
            &target,
            &cookie,
            &mut done,
            total,
            &mut throttle,
            version_code,
        )
        .await?;
        if was_cancelled(version_code) {
            publish(kernel, details, "cancelled", done, total, None);
            return Err(PlayError::new(PlayErrorKind::Cancelled, "下载已取消"));
        }
        log::debug!(
            "[play] {} 完成，本次新增 {} 字节",
            name,
            done.saturating_sub(before)
        );
    }

    publish(kernel, details, "verifying", total, total, None);
    let record = DownloadedVersion {
        version_code,
        version_name: details.version_name.clone(),
        size: total,
        downloaded_at: session::now_millis(),
        files: names,
    };
    remove_stray_files(&dir, &record.files);
    write_manifest(&dir, &record)
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    publish(kernel, details, "done", total, total, None);
    Ok(record)
}

/// Base APK + splits packaged as an `.apks` bundle for the shared importer.
pub fn assemble_apks(
    kernel: &KernelContext,
    record: &DownloadedVersion,
    target: &Path,
) -> Result<(), KernelError> {
    let dir = download_dir(kernel, record.version_code);
    let file = std::fs::File::create(target)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);
    for name in &record.files {
        let entry_name = if name.starts_with("split_") {
            name.clone()
        } else {
            "base.apk".to_string()
        };
        zip.start_file(entry_name, options)
            .map_err(|error| KernelError::Io(std::io::Error::other(error)))?;
        let mut source = std::fs::File::open(dir.join(name))?;
        std::io::copy(&mut source, &mut zip)?;
    }
    zip.finish()
        .map_err(|error| KernelError::Io(std::io::Error::other(error)))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_file(
    kernel: &KernelContext,
    details: &AppDetails,
    client: &PlayClient,
    file: &DeliveryFile,
    target: &Path,
    cookie: &str,
    done: &mut u64,
    total: u64,
    throttle: &mut ProgressThrottle,
    version_code: u64,
) -> Result<(), PlayError> {
    if target.is_file() && file.size > 0 && target.metadata().map(|meta| meta.len()).unwrap_or(0) == file.size {
        if hash_matches(target, file).await {
            *done += file.size;
            publish(kernel, details, "downloading", *done, total, None);
            return Ok(());
        }
        let _ = std::fs::remove_file(target);
    }

    let part = target.with_extension(format!(
        "{}.part",
        target.extension().and_then(|value| value.to_str()).unwrap_or("apk")
    ));
    let mut offset = part.metadata().map(|meta| meta.len()).unwrap_or(0);
    if file.size > 0 && offset > file.size {
        let _ = std::fs::remove_file(&part);
        offset = 0;
    }

    let mut request = client.http().get(&file.url);
    if !cookie.is_empty() {
        request = request.header("Cookie", cookie);
    }
    if offset > 0 {
        request = request.header("Range", format!("bytes={offset}-"));
    }
    let mut response = request
        .send()
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    let status = response.status();
    if offset > 0 && status.as_u16() != 206 {
        // Server ignored the range: restart this file from zero.
        offset = 0;
    }
    if !status.is_success() {
        return Err(PlayError::new(
            PlayErrorKind::Network,
            format!("下载 {} 失败：HTTP {}", file.name, status.as_u16()),
        ));
    }

    let mut out = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .open(&part)
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    if offset == 0 {
        out.set_len(0)
            .await
            .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    }
    out.seek(std::io::SeekFrom::Start(offset))
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    *done += offset;

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?
    {
        if was_cancelled(version_code) {
            drop(out);
            return Err(PlayError::new(PlayErrorKind::Cancelled, "下载已取消"));
        }
        out.write_all(&chunk)
            .await
            .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
        *done += chunk.len() as u64;
        if throttle.should_emit() {
            publish(kernel, details, "downloading", *done, total, None);
        }
    }
    out.flush()
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    drop(out);

    let length = part.metadata().map(|meta| meta.len()).unwrap_or(0);
    if file.size > 0 && length != file.size {
        return Err(PlayError::new(
            PlayErrorKind::Network,
            format!("{} 下载不完整（{length}/{} 字节）", file.name, file.size),
        ));
    }
    if !hash_matches(&part, file).await {
        let _ = std::fs::remove_file(&part);
        return Err(PlayError::new(
            PlayErrorKind::Network,
            format!("{} 校验失败，请重试", file.name),
        ));
    }
    tokio::fs::rename(&part, target)
        .await
        .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
    publish(kernel, details, "downloading", *done, total, None);
    Ok(())
}

async fn hash_matches(path: &Path, file: &DeliveryFile) -> bool {
    if let Some(expected) = file.sha256.as_ref().filter(|value| !value.is_empty()) {
        return match digest_hex(path, true).await {
            Ok(actual) => actual.eq_ignore_ascii_case(expected),
            Err(_) => false,
        };
    }
    if let Some(expected) = file.sha1.as_ref().filter(|value| !value.is_empty()) {
        return match digest_hex(path, false).await {
            Ok(actual) => actual.eq_ignore_ascii_case(expected),
            Err(_) => false,
        };
    }
    true
}

/// Hex digest of a file; `sha256` selects the algorithm.
async fn digest_hex(path: &Path, sha256: bool) -> Result<String, std::io::Error> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut buffer = vec![0u8; 256 * 1024];
    let mut sha1 = sha1::Sha1::new();
    let mut sha256_hasher = sha2::Sha256::new();
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        sha1.update(&buffer[..read]);
        sha256_hasher.update(&buffer[..read]);
    }
    let bytes: Vec<u8> = if sha256 {
        sha256_hasher.finalize().to_vec()
    } else {
        sha1.finalize().to_vec()
    };
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn file_name(split: &str) -> String {
    if split.is_empty() || split == "base" {
        return "base.apk".into();
    }
    let safe: String = split
        .chars()
        .map(|value| {
            if value.is_ascii_alphanumeric() || matches!(value, '.' | '_' | '-') {
                value
            } else {
                '_'
            }
        })
        .collect();
    format!("split_{safe}.apk")
}

fn remove_stray_files(dir: &Path, keep: &[String]) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".part") || (name.ends_with(".apk") && !keep.contains(&name)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

async fn write_manifest(dir: &Path, record: &DownloadedVersion) -> Result<(), std::io::Error> {
    let raw = serde_json::to_vec_pretty(record)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let tmp = dir.join(MANIFEST_TMP);
    tokio::fs::write(&tmp, raw).await?;
    tokio::fs::rename(&tmp, dir.join(MANIFEST)).await?;
    Ok(())
}

fn publish(
    kernel: &KernelContext,
    details: &AppDetails,
    state: &str,
    done: u64,
    total: u64,
    error: Option<&PlayError>,
) {
    kernel.events().publish(
        "play.download",
        serde_json::json!({
            "versionCode": details.version_code,
            "versionName": details.version_name,
            "state": state,
            "bytesDone": done,
            "bytesTotal": total,
            "error": error.map(|e| crate::error::errtips::redact_message(&e.message)),
            "errorCode": error.map(PlayError::code),
        }),
    );
}

struct ProgressThrottle {
    last: Instant,
}

impl ProgressThrottle {
    fn new() -> Self {
        Self {
            last: Instant::now(),
        }
    }

    fn should_emit(&mut self) -> bool {
        if self.last.elapsed() >= Duration::from_millis(500) {
            self.last = Instant::now();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_names_are_sanitized() {
        assert_eq!(file_name("base"), "base.apk");
        assert_eq!(file_name("config.arm64_v8a"), "split_config.arm64_v8a.apk");
        assert_eq!(file_name("../evil"), "split_.._evil.apk");
    }

    #[test]
    fn cancel_flag_roundtrips() {
        cancel(42);
        assert!(was_cancelled(42));
        clear_cancelled(42);
        assert!(!was_cancelled(42));
    }
}
