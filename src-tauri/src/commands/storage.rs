//! Storage configuration is staged for restart, before the live database opens.
//!
//! 占用统计全部走后台扫描：命令层只读内存快照或拉起线程，绝不在 IPC 线程上扫盘。

use serde_json::Value;
use tauri::State;

use crate::services::storage::StorageRequest;
use crate::services::storage_scan::{self, ScanSnapshot};
use crate::services::storage_usage::CleanReport;
use crate::{error::CommandResult, services::storage, state::KernelContext};

#[cfg(target_os = "android")]
pub struct AndroidStorageRecovery(pub String);

/// Read-only Android startup state; available even if the kernel could not open storage.
#[tauri::command]
pub fn android_storage_status(app: tauri::AppHandle) -> Value {
    #[cfg(target_os = "android")]
    {
        use tauri::Manager;
        if let Some(error) = app.try_state::<AndroidStorageRecovery>() {
            return serde_json::json!({"mode": "recovery", "error": error.0});
        }
        if let (Some(kernel), Ok(internal)) = (app.try_state::<KernelContext>(), app.path().app_data_dir()) {
            let root = kernel.paths().launcher_root();
            if root == &internal.join("files") { return serde_json::json!({"mode": "legacy"}); }
            if storage::android_external_root(&internal).as_ref() == Some(root) {
                return serde_json::json!({"mode": "external"});
            }
        }
    }
    let _ = app;
    serde_json::json!({"mode": "unavailable"})
}

#[tauri::command]
pub fn storage_status(kernel: State<'_, KernelContext>) -> CommandResult<Value> {
    storage::status(kernel.paths(), kernel.settings()).map_err(super::into_command_error)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageDirectory {
    Copper,
    Levilauncher,
    Bedrockboot,
}

#[tauri::command]
pub fn storage_open_directory(
    kernel: State<'_, KernelContext>,
    directory: StorageDirectory,
) -> CommandResult<()> {
    use crate::error::KernelError;

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let path = match directory {
            StorageDirectory::Copper => kernel.versions_root(),
            #[cfg(windows)]
            StorageDirectory::Levilauncher | StorageDirectory::Bedrockboot => {
                let key = match directory {
                    StorageDirectory::Levilauncher => "game.compat_levi_directory",
                    _ => "game.compat_bb_directory",
                };
                let value = kernel.settings().get_or::<String>(key, String::new());
                std::path::PathBuf::from(value.trim())
            }
            #[cfg(not(windows))]
            _ => return Err(super::into_command_error(KernelError::InvalidArgument("This storage directory is not available".into()))),
        };
        if !path.is_absolute() || !path.is_dir() {
            return Err(super::into_command_error(KernelError::InvalidArgument(
                format!("Directory does not exist: {}", path.display()),
            )));
        }
        return tauri_plugin_opener::open_path(path, None::<&str>)
            .map_err(|error| super::into_command_error(KernelError::Module(error.to_string())));
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (kernel, directory);
        Err(super::into_command_error(KernelError::InvalidArgument("Opening storage directories is not supported on this platform".into())))
    }
}

#[tauri::command]
pub fn storage_preview(
    kernel: State<'_, KernelContext>,
    request: StorageRequest,
) -> CommandResult<Value> {
    storage::preview(kernel.paths(), kernel.settings(), &request).map_err(super::into_command_error)
}

#[tauri::command]
pub fn storage_apply(
    kernel: State<'_, KernelContext>,
    request: StorageRequest,
) -> CommandResult<Value> {
    storage::apply(kernel.paths(), kernel.settings(), &request).map_err(super::into_command_error)
}

#[tauri::command]
pub fn storage_cancel(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    storage::cancel(kernel.paths()).map_err(super::into_command_error)
}

/// 读占用快照：零重 IO，界面一进来就能画。
#[tauri::command(async)]
pub fn storage_usage_snapshot(kernel: State<'_, KernelContext>) -> CommandResult<ScanSnapshot> {
    Ok(storage_scan::snapshot(kernel.paths(), kernel.settings()))
}

/// 启动后台扫描，立刻返回启动瞬间的快照。
#[tauri::command(async)]
pub fn storage_scan_start(
    kernel: State<'_, KernelContext>,
    force: Option<bool>,
) -> CommandResult<ScanSnapshot> {
    Ok(storage_scan::start(
        std::sync::Arc::clone(kernel.paths()),
        std::sync::Arc::clone(kernel.settings()),
        std::sync::Arc::clone(kernel.db()),
        std::sync::Arc::clone(kernel.events()),
        force.unwrap_or(false),
    ))
}

/// 取消后台扫描，返回是否已停下。
#[tauri::command(async)]
pub fn storage_scan_cancel() -> CommandResult<bool> {
    Ok(storage_scan::cancel_and_wait(std::time::Duration::from_secs(2)))
}

/// 按分类清理；先停扫描再删，释放字节数由清理本身累加。
#[tauri::command(async)]
pub fn storage_clean(
    kernel: State<'_, KernelContext>,
    categories: Vec<String>,
) -> CommandResult<CleanReport> {
    storage_scan::clean(
        kernel.paths(),
        kernel.settings(),
        kernel.db(),
        kernel.events(),
        &categories,
    )
    .map_err(super::into_command_error)
}
