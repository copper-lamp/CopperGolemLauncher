//! 账户命令：当前账户、发起登录、退出登录、刷新令牌、取启动凭证。

use serde_json::Value;
use tauri::{AppHandle, State};
#[cfg(windows)]
use tauri::Manager;

use crate::commands::into_command_error;
use crate::error::{CommandResult, KernelError};
use crate::services::account::{AccountInfo, DeviceCodeInfo, WebLoginInfo};
use crate::state::KernelContext;

/// 承载系统账户界面的主窗口标签；只有取句柄的 Windows 路径用得到。
#[cfg(windows)]
const MAIN_WINDOW: &str = "main";

/// 当前启动账户。
#[tauri::command]
pub fn account_current(kernel: State<'_, KernelContext>) -> CommandResult<Option<AccountInfo>> {
    Ok(kernel.account().current())
}

/// 全部已登录账户（当前启动账户排在最前）。
#[tauri::command]
pub fn account_list(kernel: State<'_, KernelContext>) -> CommandResult<Vec<AccountInfo>> {
    kernel.account().list_checked().map_err(into_command_error)
}

/// 切换当前启动账户。
#[tauri::command]
pub fn account_select(
    kernel: State<'_, KernelContext>,
    account_id: String,
) -> CommandResult<AccountInfo> {
    kernel
        .account()
        .select(&account_id)
        .map_err(into_command_error)
}

/// 删除一个账户（凭证、数据库行与 XAL 目录一起清除）。
#[tauri::command]
pub fn account_remove(
    kernel: State<'_, KernelContext>,
    account_id: String,
) -> CommandResult<()> {
    kernel.account().remove(&account_id).map_err(into_command_error)?;
    #[cfg(windows)]
    if kernel.settings().get::<String>("windows.xbox.selection").as_deref() == Some(account_id.as_str()) {
        kernel.settings().set("windows.xbox.selection", &Option::<String>::None).map_err(into_command_error)?;
    }
    Ok(())
}

#[cfg(windows)]
#[tauri::command]
pub async fn account_windows_system_probe() -> CommandResult<crate::services::system_xbox_account::SystemXboxAccount> {
    tauri::async_runtime::spawn_blocking(crate::services::system_xbox_account::probe).await
        .map_err(|_| into_command_error(KernelError::Account("读取系统 Xbox 账号失败，请重试".into())))
}

#[cfg(windows)]
#[tauri::command]
pub async fn account_windows_avatar_preview(url: String) -> Option<String> {
    use base64::Engine as _;
    use crate::services::system_xbox_account::valid_avatar_url;
    const MAX_BYTES: usize = 256 * 1024;
    let url = valid_avatar_url(&url)?;
    static CLIENT: std::sync::OnceLock<Option<reqwest::Client>> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 3 || valid_avatar_url(attempt.url().as_str()).is_none() {
                attempt.stop()
            } else { attempt.follow() }
        })).build().ok()).as_ref()?;
    let mut response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    if response.content_length().is_some_and(|len| len > MAX_BYTES as u64) { return None; }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BYTES - bytes.len() { return None; }
        bytes.extend_from_slice(&chunk);
    }
    let mime = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::WebP => "image/webp",
        image::ImageFormat::Gif => "image/gif",
        _ => return None,
    };
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

#[cfg(windows)]
#[tauri::command]
pub fn account_windows_xbox_selection(kernel: State<'_, KernelContext>) -> Option<String> {
    kernel.settings().get("windows.xbox.selection")
}

#[cfg(windows)]
#[tauri::command]
pub fn account_windows_select_xbox(kernel: State<'_, KernelContext>, account_id: Option<String>) -> CommandResult<()> {
    if let Some(id) = account_id.as_deref() {
        if !kernel.account().list_checked().map_err(into_command_error)?.iter().any(|row| row.id == id) {
            return Err(into_command_error(KernelError::Account("Xbox 账户不存在，请刷新列表后重试".into())));
        }
    }
    kernel.settings().set("windows.xbox.selection", &account_id).map_err(into_command_error)
}

#[cfg(windows)]
#[tauri::command]
pub(crate) fn account_windows_store_status(kernel: State<'_, KernelContext>) -> Option<crate::services::account::StoreInstallStatus> {
    store_status_with_disk(kernel.inner())
}

#[cfg(windows)]
fn store_status_with_disk(kernel: &KernelContext) -> Option<crate::services::account::StoreInstallStatus> {
    let ctx = crate::modules::game_download::installer::Ctx::from_kernel(kernel);
    let dir = ctx.store_key_dir();
    let release = crate::services::store_key_cache::has_channel_key(&dir, "release");
    let preview = crate::services::store_key_cache::has_channel_key(&dir, "preview");
    let online = kernel.account().store_install_status();
    if online.is_none() && !release && !preview { return None; }
    let login_required = online.is_none();
    let mut status = online.unwrap_or_default();
    status.login_required = login_required;
    if release { status.release = Some("authorized"); }
    if preview { status.preview = Some("authorized"); }
    Some(status)
}

#[cfg(windows)]
#[derive(serde::Serialize)]
pub(crate) struct StoreRetryView {
    status: Option<crate::services::account::StoreInstallStatus>,
    issues: Vec<StoreRetryIssue>,
}

#[cfg(windows)]
#[derive(serde::Serialize)]
struct StoreRetryIssue {
    channel: Option<&'static str>,
    reason: &'static str,
}

#[cfg(windows)]
#[tauri::command]
pub(crate) async fn account_windows_retry_store(kernel: State<'_, KernelContext>) -> CommandResult<StoreRetryView> {
    Ok(retry_store(kernel.inner()).await)
}

#[cfg(windows)]
async fn retry_store(kernel: &KernelContext) -> StoreRetryView {
    use crate::services::{native_install::{self, NativeInstallError, StoreInstallRequest}, store_entitlement::{LicenseType, StoreEntitlementError}};
    static RETRY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let service = kernel.account();
    let current = |reason| StoreRetryView {
        status: store_status_with_disk(kernel),
        issues: vec![StoreRetryIssue { channel: None, reason }],
    };
    let Ok(_guard) = RETRY.try_lock() else { return current("busy"); };
    let Some(account) = service.current() else { return current("interaction"); };
    let (Some(xuid), Some(wam)) = (&account.xuid, &account.wam_account_id) else { return current("interaction"); };
    let Some(saved) = store_status_with_disk(kernel) else { return current("interaction"); };
    let targets = [
        ("release", saved.release, ("9NBLGGH2JHXJ", "Microsoft.MinecraftUWP_8wekyb3d8bbwe")),
        ("preview", saved.preview, ("9P5X4QVLC2XR", "Microsoft.MinecraftWindowsBeta_8wekyb3d8bbwe")),
    ];
    let requested: Vec<_> = targets.into_iter().filter(|(_, state, _)| *state != Some("authorized")).collect();
    if requested.is_empty() { return StoreRetryView { status: Some(saved), issues: Vec::new() }; }
    let ctx = crate::modules::game_download::installer::Ctx::from_kernel(kernel);
    let request = StoreInstallRequest::new(xuid, "US", ctx.cache_home().join("store-device"))
        .with_wam_account_id(wam)
        .with_owner_window(kernel.window().get());
    let client = match crate::services::http_client::client_builder(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none()).user_agent("XboxLm-PC/Microsoft.GamingServices").build() {
        Ok(client) => client,
        Err(_) => return current("transient"),
    };
    let products: Vec<_> = requested.iter().map(|(_, _, product)| *product).collect();
    let results = native_install::retry_store_channels(&client, &request, &products).await;
    if !service.current().is_some_and(|row| row.id == account.id && row.wam_account_id == account.wam_account_id && row.xuid == account.xuid) {
        return current("account_changed");
    }
    let results = match results {
        Ok(results) => results,
        Err(NativeInstallError::DeviceCache(error)) => { log::warn!("[store-retry] existing device unavailable: {error}"); return current("device_unavailable"); },
        Err(NativeInstallError::Entitlement(StoreEntitlementError::InteractionRequired | StoreEntitlementError::AccountChanged))
        => return current("interaction"),
        Err(NativeInstallError::Auth(error)) => { log::warn!("[store-retry] WAM ticket unavailable: {error}"); return current("interaction"); },
        Err(error) => { log::warn!("[store-retry] shared authorization failed: {error}"); return current("transient"); },
    };
    let mut issues = Vec::new();
    for ((channel, _, _), result) in requested.into_iter().zip(results) {
        let status = match result {
            Ok(LicenseType::Full) => "authorized",
            Ok(LicenseType::Trial) => "trial",
            Err(NativeInstallError::Entitlement(StoreEntitlementError::ServiceRefused { code: 501, .. })) => "device_full",
            Err(NativeInstallError::Entitlement(StoreEntitlementError::ServiceRefused { .. })) => "denied",
            Err(NativeInstallError::Entitlement(StoreEntitlementError::MalformedCatalogResponse | StoreEntitlementError::CatalogProductMismatch | StoreEntitlementError::NoSupportedPackage | StoreEntitlementError::CatalogResponseTooLarge)) => { issues.push(StoreRetryIssue { channel: Some(channel), reason: "catalog_failed" }); continue; }
            Err(NativeInstallError::Entitlement(StoreEntitlementError::MalformedLicenseResponse | StoreEntitlementError::LicenseRecordTooLarge)) => { issues.push(StoreRetryIssue { channel: Some(channel), reason: "license_invalid" }); continue; }
            Err(_) => { issues.push(StoreRetryIssue { channel: Some(channel), reason: "transient" }); continue; }
        };
        service.observe_store_install(&account, channel, status);
    }
    StoreRetryView { status: store_status_with_disk(kernel), issues }
}

/// 发起设备码登录：返回授权信息（前端展示链接与用户码），后台自动轮询。
///
/// **不会自动打开浏览器**。前端先展示登录弹窗，由用户选择验证方式并点击
/// 「打开授权页」后才调用 `account_open_login_page`。
#[tauri::command]
pub async fn account_begin_login(
    kernel: State<'_, KernelContext>,
    account_id: Option<String>,
) -> CommandResult<DeviceCodeInfo> {
    kernel
        .account()
        .begin_login(account_id.as_deref())
        .await
        .map_err(into_command_error)
}

/// 发起内置授权码登录：生成 state 与授权链接，并打开应用内 WebView。
///
/// 只有 Android 提供该路径；桌面端继续使用 WAM。
#[tauri::command]
pub async fn account_begin_web_login(
    kernel: State<'_, KernelContext>,
) -> CommandResult<WebLoginInfo> {
    #[cfg(not(target_os = "android"))]
    {
        let _ = &kernel;
        Err(into_command_error(KernelError::Account(
            "当前平台不支持内置登录，请使用系统浏览器".into(),
        )))
    }
    #[cfg(target_os = "android")]
    {
        let result_path = kernel
            .paths()
            .data_dir()
            .join(crate::platform::android::AUTH_WEB_RESULT_FILE);
        let info = kernel
            .account()
            .begin_web_login(result_path.clone())
            .map_err(into_command_error)?;
        let result_file = result_path.to_string_lossy().to_string();
        if let Err(error) = crate::platform::android::open_auth_web(
            &info.authorize_url,
            &info.redirect_uri,
            &result_file,
        ) {
            // 页面打不开就不保留 pending，避免用户卡在无法完成的流程里。
            let _ = kernel.account().cancel_login();
            return Err(into_command_error(error));
        }
        Ok(info)
    }
}

/// 重新打开当前登录流程的授权页。
///
/// `in_app` 为 true 时跳过 Custom Tabs 与系统浏览器，直接使用应用内 WebView；
/// 用于系统浏览器被禁用或用户明确要求留在启动器内的场景。
#[tauri::command]
pub fn account_open_login_page(
    app: AppHandle,
    kernel: State<'_, KernelContext>,
    in_app: bool,
) -> CommandResult<()> {
    let url = kernel
        .account()
        .pending_auth_uri()
        .ok_or_else(|| into_command_error(KernelError::Account("没有进行中的登录流程".into())))?;

    #[cfg(target_os = "android")]
    {
        let _ = &app;
        crate::platform::android::open_auth_url(&url, in_app).map_err(into_command_error)?;
    }
    #[cfg(not(target_os = "android"))]
    {
        use tauri_plugin_opener::OpenerExt;
        let _ = in_app;
        app.opener().open_url(url.as_str(), None::<&str>).map_err(|error| {
            into_command_error(KernelError::Account(format!("打开授权页失败: {error}")))
        })?;
    }
    Ok(())
}

/// 取消当前设备码登录：后台轮询会在下一个检查点退出。
#[tauri::command]
pub fn account_cancel_login(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    kernel.account().cancel_login().map_err(into_command_error)
}

/// Microsoft 账户授权（WAM）：把系统账户界面归属到主窗口，返回选定账户身份。
///
/// 窗口句柄是硬性前置——WAM 的桌面端授权界面必须有所属窗口，因此这里不接受前端
/// 传入句柄，一律由内核取主窗口，避免前端传进来一个不属于本进程的句柄。
#[tauri::command]
pub async fn account_wam_sign_in(
    app: AppHandle,
    kernel: State<'_, KernelContext>,
) -> CommandResult<AccountInfo> {
    let hwnd = main_window_hwnd(&app).map_err(into_command_error)?;
    kernel
        .account()
        .begin_wam_sign_in(hwnd)
        .await
        .map_err(into_command_error)
}

/// 取主窗口句柄；窗口尚未就绪时给出可操作的原因，而不是把 0 交给 WAM。
///
/// `WebviewWindow::hwnd` 只在 Windows 上存在，WAM 本身也是 Windows 独占能力，
/// 所以其它平台在这里直接拒绝，避免把「无句柄」当成可交互授权的前提。
#[cfg(windows)]
fn main_window_hwnd(app: &AppHandle) -> Result<isize, crate::error::KernelError> {
    let window = app.get_webview_window(MAIN_WINDOW).ok_or_else(|| {
        crate::error::KernelError::Account("主窗口尚未就绪，无法呈现账户授权界面".into())
    })?;
    let hwnd = window.hwnd().map_err(|e| {
        crate::error::KernelError::Account(format!("无法获取主窗口句柄: {e}"))
    })?;
    Ok(hwnd.0 as isize)
}

/// 非 Windows 平台没有窗口作用域的 WAM，交互式授权显式不支持。
#[cfg(not(windows))]
fn main_window_hwnd(_app: &AppHandle) -> Result<isize, crate::error::KernelError> {
    Err(crate::error::KernelError::Account(
        "当前平台不支持 Microsoft 账户授权（WAM），请使用设备码登录".into(),
    ))
}

/// 退出登录（清除密钥环与数据库记录）。
#[tauri::command]
pub fn account_logout(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    kernel.account().logout().map_err(into_command_error)?;
    #[cfg(windows)]
    if let Some(id) = kernel.settings().get::<String>("windows.xbox.selection") {
        if !kernel.account().list().iter().any(|row| row.id == id) {
            kernel.settings().set("windows.xbox.selection", &Option::<String>::None).map_err(into_command_error)?;
        }
    }
    Ok(())
}

/// 刷新当前账户令牌。
#[tauri::command]
pub async fn account_refresh(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    kernel.account().refresh().await.map_err(into_command_error)
}

/// 补齐账户头像（老账户行没有头像时补取一次）。
///
/// 取不到不算错误：返回 `null` 让前端继续用首字母兜底，不要把一次图片请求
/// 变成挡住界面的失败。
#[tauri::command]
pub async fn account_refresh_avatar(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Option<String>> {
    kernel
        .account()
        .ensure_avatar()
        .await
        .map_err(into_command_error)
}

/// 取当前账户的 MSA + XSTS 凭证（自动刷新，供启动游戏使用）。
#[tauri::command]
pub async fn account_credentials(kernel: State<'_, KernelContext>) -> CommandResult<Value> {
    kernel.account().credentials().await.map_err(into_command_error)
}
