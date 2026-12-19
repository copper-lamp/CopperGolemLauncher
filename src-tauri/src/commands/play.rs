//! Google Play 正版下载命令。
//!
//! 仅 Android 可用；桌面端调用返回明确的「不支持」而不是空数据，避免前端
//! 误判为「账号未购买」。

use tauri::State;

use crate::commands::into_command_error;
use crate::error::CommandResult;
use crate::services::android_package as apk;
use crate::modules::game_download::play::{self, AppDetails, DownloadedVersion};
use crate::modules::game_download::play::session::PlayAccountStatus;
use crate::state::KernelContext;

#[tauri::command]
pub fn play_account_status(kernel: State<'_, KernelContext>) -> CommandResult<PlayAccountStatus> {
    play::status(kernel.inner()).map_err(into_command_error)
}

/// Public build catalog; unlike `play_details` it does not need a Google account.
#[tauri::command]
pub async fn play_version_catalog(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Vec<play::catalog::CatalogVersion>> {
    play::catalog::fetch(kernel.inner())
        .await
        .map_err(into_command_error)
}

#[tauri::command]
pub async fn play_sign_in(kernel: State<'_, KernelContext>) -> CommandResult<PlayAccountStatus> {
    play::sign_in(kernel.inner())
        .await
        .map_err(into_command_error)
}

#[tauri::command]
pub fn play_sign_out(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    play::sign_out(kernel.inner()).map_err(into_command_error)
}

#[tauri::command]
pub async fn play_details(kernel: State<'_, KernelContext>) -> CommandResult<AppDetails> {
    play::details(kernel.inner()).await.map_err(into_command_error)
}

/// 已下载的 Play 版本（本地事实源，不依赖网络）。
#[tauri::command]
pub fn play_downloaded(kernel: State<'_, KernelContext>) -> CommandResult<Vec<DownloadedVersion>> {
    Ok(play::list_downloaded(kernel.inner()))
}

/// 开始/继续下载。命令在下载完成后返回；进度走 `play-download` 事件。
#[tauri::command]
pub async fn play_download(
    kernel: State<'_, KernelContext>,
    details: AppDetails,
) -> CommandResult<DownloadedVersion> {
    play::download(kernel.inner(), &details)
        .await
        .map_err(into_command_error)
}

/// Download a build picked from the public catalog.
///
/// Catalog rows do not carry Play listing fields; Minecraft is delivered under
/// the paid offer (`offerType = 1`), matching the catalog's build identity.
#[tauri::command]
pub async fn play_download_version(
    kernel: State<'_, KernelContext>,
    version_code: u64,
    version_name: String,
) -> CommandResult<DownloadedVersion> {
    let details = AppDetails {
        package_name: apk::MCBE_PACKAGE.to_string(),
        title: "Minecraft".into(),
        version_code,
        version_name,
        download_size: 0,
        updated_on: String::new(),
        offer_type: 1,
    };
    play::download(kernel.inner(), &details)
        .await
        .map_err(into_command_error)
}

#[tauri::command]
pub fn play_cancel_download(version_code: u64) -> CommandResult<()> {
    play::download::cancel(version_code);
    Ok(())
}

#[tauri::command]
pub fn play_delete_download(
    kernel: State<'_, KernelContext>,
    version_code: u64,
) -> CommandResult<()> {
    play::delete_download(kernel.inner(), version_code).map_err(into_command_error)
}

/// 把已下载的版本导入为新实例（复用 APK 事务：`.apks` → staging → rename）。
#[tauri::command]
pub async fn play_install(
    kernel: State<'_, KernelContext>,
    version_code: u64,
    name: String,
) -> CommandResult<apk::ApkImportResult> {
    play::install(kernel.inner(), version_code, &name).map_err(into_command_error)
}

/// 当前会话的账号快照（只读，不含令牌）。
#[tauri::command]
pub fn play_account_snapshot(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Option<PlayAccountSummary>> {
    let account = play::session::load(kernel.inner())
        .map_err(into_command_error)?
        .map(|account| PlayAccountSummary {
            email: account.email,
            gsf_id: account.gsf_id,
        });
    Ok(account)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayAccountSummary {
    pub email: String,
    pub gsf_id: String,
}
