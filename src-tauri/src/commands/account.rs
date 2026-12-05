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
    Ok(kernel.account().list())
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
    kernel
        .account()
        .remove(&account_id)
        .map_err(into_command_error)
}

/// 发起设备码登录：返回授权信息（前端展示链接与用户码），后台自动轮询。
///
/// **不会自动打开浏览器**。前端先展示登录弹窗，由用户选择验证方式并点击
/// 「打开授权页」后才调用 `account_open_login_page`。
#[tauri::command]
pub async fn account_begin_login(
    kernel: State<'_, KernelContext>,
) -> CommandResult<DeviceCodeInfo> {
    kernel
        .account()
        .begin_login()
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
    kernel.account().logout().map_err(into_command_error)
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
