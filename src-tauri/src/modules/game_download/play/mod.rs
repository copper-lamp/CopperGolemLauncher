//! Google Play 正版 Minecraft 下载域。
//!
//! 分层：
//! - [`host`]：只做 Android 设备描述与登录页启动；
//! - [`client`]：Play 协议（登录、checkin、details、delivery）；
//! - [`download`]：断点续传、校验与下载记录；
//! - 本模块：登录结果信箱、状态聚合与 APK 事务安装。
//!
//! 前端复用 PC 下载页的版式，不另做一套商店界面；这里只负责把「已购版本」
//! 变成本地实例。

pub mod catalog;
pub mod client;
pub mod device;
pub mod download;
pub mod host;
pub mod proto;
pub mod session;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::modules::game_download::import;
use crate::services::android_package as apk;
use crate::state::KernelContext;

pub use client::{AppDetails, PlayClient, PlayError, PlayErrorKind};
pub use download::DownloadedVersion;

use session::PlayAccountStatus;

/// Mailbox written by the Android sign-in Activity.
const SIGN_IN_RESULT: &str = "play_sign_in_result.json";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(180);


/// Map protocol failures onto the kernel error surface.
///
/// The stable code is carried separately from diagnostics that may be redacted.
pub fn map_error(error: PlayError) -> KernelError {
    let code = error.code();
    let cause = match error.kind {
        PlayErrorKind::Cancelled => KernelError::Cancelled(error.message),
        PlayErrorKind::NotPurchased
        | PlayErrorKind::NotAvailable
        | PlayErrorKind::Unauthorized
        | PlayErrorKind::Unsupported => KernelError::InvalidArgument(error.message),
        _ => KernelError::Module(error.message),
    };
    cause.with_code("play", code)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignInResult {
    #[serde(default)]
    request_id: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    error: String,
}

fn mailbox_path(kernel: &KernelContext) -> PathBuf {
    kernel.paths().android_bridge_dir().join(SIGN_IN_RESULT)
}

pub fn status(kernel: &KernelContext) -> Result<PlayAccountStatus, KernelError> {
    session::status(kernel)
}

pub fn sign_out(kernel: &KernelContext) -> Result<(), KernelError> {
    session::clear(kernel)?;
    kernel.events().publish(
        "play.account.changed",
        serde_json::json!({ "signedIn": false, "email": null }),
    );
    Ok(())
}

/// Open the Google sign-in page and wait for the oauth token to come back.
pub async fn sign_in(kernel: &KernelContext) -> Result<PlayAccountStatus, KernelError> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let mailbox = mailbox_path(kernel);
    if let Some(parent) = mailbox.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A stale result would be mistaken for this attempt.
    let _ = std::fs::remove_file(&mailbox);

    host::start_sign_in(&request_id).map_err(map_error)?;

    let deadline = Instant::now() + SIGN_IN_TIMEOUT;
    loop {
        if Instant::now() >= deadline {
            let _ = std::fs::remove_file(&mailbox);
            return Err(KernelError::Module("登录超时，请重试".into())
                .with_code("play", "play_sign_in_timeout"));
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        let Ok(raw) = tokio::fs::read(&mailbox).await else {
            continue;
        };
        // The host writes temp-then-rename; a partially written file simply
        // fails to parse and is retried on the next tick.
        let Ok(result) = serde_json::from_slice::<SignInResult>(&raw) else {
            continue;
        };
        if result.request_id != request_id {
            continue;
        }
        let _ = std::fs::remove_file(&mailbox);
        if !result.error.is_empty() {
            return Err(KernelError::InvalidArgument(result.error)
                .with_code("play", "play_sign_in_failed"));
        }
        if result.token.is_empty() {
            return Err(KernelError::InvalidArgument("没有取得 Google 授权令牌".into())
                .with_code("play", "play_sign_in_failed"));
        }

        let device = host::device_profile().map_err(map_error)?;
        let client = PlayClient::new(device).map_err(map_error)?;
        let account = client
            .sign_in(&result.email, &result.token)
            .await
            .map_err(map_error)?;
        session::save(kernel, &account)?;
        kernel.events().publish(
            "play.account.changed",
            serde_json::json!({ "signedIn": true, "email": account.email }),
        );
        return status(kernel);
    }
}

/// Read Minecraft's current listing for the signed-in account.
pub async fn details(kernel: &KernelContext) -> Result<AppDetails, KernelError> {
    let mut account = session::load(kernel)?
        .ok_or_else(|| KernelError::InvalidArgument("请先登录 Google 账号".into())
            .with_code("play", "play_unauthorized"))?;
    let device = host::device_profile().map_err(map_error)?;
    let client = PlayClient::new(device).map_err(map_error)?;
    client
        .ensure_session(&mut account)
        .await
        .map_err(map_error)?;
    let details = client.details(&mut account).await.map_err(map_error)?;
    // Refresh/check-in values are only useful if persisted.
    session::save(kernel, &account)?;
    Ok(details)
}

pub async fn download(kernel: &KernelContext, details: &AppDetails) -> Result<DownloadedVersion, KernelError> {
    download::download_version(kernel, details)
        .await
        .map_err(map_error)
}

pub fn list_downloaded(kernel: &KernelContext) -> Vec<DownloadedVersion> {
    download::list_downloaded(kernel)
}

pub fn delete_download(kernel: &KernelContext, version_code: u64) -> Result<(), KernelError> {
    download::delete(kernel, version_code)
}

/// Turn a finished Play download into an instance through the shared APK
/// transaction (same layout and self-check as a manual import).
pub fn install(
    kernel: &KernelContext,
    version_code: u64,
    name: &str,
) -> Result<apk::ApkImportResult, KernelError> {
    let _guard = kernel.game_install().play.try_lock()
        .map_err(|_| KernelError::Conflict("已有一次实例导入正在进行".into()))?;
    let record = download::downloaded(kernel, version_code)
        .ok_or_else(|| KernelError::InvalidArgument("下载尚未完成".into())
            .with_code("play", "play_download_missing"))?;
    let root = kernel.versions_root();
    let transaction = root.join(".import").join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&transaction)?;
    let source = transaction.join("game.apks");
    if let Err(error) = download::assemble_apks(kernel, &record, &source) {
        let _ = std::fs::remove_dir_all(&transaction);
        return Err(error);
    }
    let result = import::finalize_import(
        &root,
        name,
        &transaction,
        &source,
        || {},
        &|_, _, _| {},
        &|| false,
    )?;
    kernel.events().publish(
        "version.installed",
        serde_json::json!({ "name": result.instance_name, "platform": "android" }),
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_stay_machine_readable() {
        let error = PlayError::new(PlayErrorKind::NotPurchased, "尚未购买");
        let mapped = crate::error::CommandError::from_kernel(&map_error(error));
        assert_eq!(mapped.kind, "invalid_argument");
        assert_eq!(mapped.context.code, "play_not_purchased");
        assert_eq!(mapped.context.source, "play");
    }

    #[test]
    fn error_code_survives_redaction_and_cancel_kind_is_preserved() {
        let network = PlayError::new(PlayErrorKind::Network, "request failed for https://example.invalid/private");
        let mapped = crate::error::CommandError::from_kernel(&map_error(network));
        assert_eq!(mapped.context.code, "play_network");
        assert!(!mapped.message.contains("example.invalid"));
        let cancel = PlayError::new(PlayErrorKind::Cancelled, "下载已取消");
        let mapped = crate::error::CommandError::from_kernel(&map_error(cancel));
        assert_eq!(mapped.kind, "cancelled");
        assert_eq!(mapped.context.code, "play_cancelled");
    }

    #[test]
    fn sign_in_result_parses_host_payload() {
        let raw = br#"{"requestId":"abc","email":"user@example.com","token":"t","error":""}"#;
        let result: SignInResult = serde_json::from_slice(raw).expect("parse");
        assert_eq!(result.request_id, "abc");
        assert_eq!(result.email, "user@example.com");
        assert_eq!(result.token, "t");
    }
}
