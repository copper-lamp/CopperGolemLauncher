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

#[cfg(target_os = "android")]
struct AndroidStorageMaintenance;

#[cfg(target_os = "android")]
struct AndroidStorageWriter(parking_lot::Mutex<Option<std::fs::File>>);

#[cfg(target_os = "android")]
fn run_android_copy(internal: &std::path::Path) -> Result<crate::services::android_migration::MigrationStatus, crate::error::KernelError> {
    let _writer = storage::android_writer_lock(internal, true)?;
    let external = storage::android_external_root(internal);
    crate::services::android_migration::run_maintenance(&internal.join("files"), external.as_deref())
}

#[cfg(target_os = "android")]
fn isolated_storage(app: &tauri::AppHandle) -> bool {
    #[cfg(debug_assertions)]
    if crate::dev_module_deploy::root(app).is_some() { return true; }
    let _ = app;
    std::env::var_os("COPPER_DATA_DIR").is_some()
}

#[cfg(target_os = "android")]
pub fn prepare_android_storage(app: &mut tauri::App) -> Result<bool, crate::error::KernelError> {
    use tauri::Manager;
    if isolated_storage(app.handle()) { return Ok(false); }
    let internal = app.path().app_data_dir().map_err(|e| crate::error::KernelError::Config(e.to_string()))?;
    let legacy = internal.join("files");
    let result = (|| {
        if crate::services::android_migration::maintenance_pending(&legacy)? {
            app.manage(AndroidStorageMaintenance);
            let dir = internal.clone();
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(error) = run_android_copy(&dir) {
                    log::warn!("[android-migration] automatic start: {error}");
                }
            });
            return Ok(true);
        }
        let exclusive = crate::services::android_migration::needs_exclusive_boot(&legacy)?;
        let writer = storage::android_writer_lock(&internal, exclusive)?;
        // Closing and reopening the app can race the maintenance process. Recheck
        // the journal while holding the fence; never open a sealed source for writes.
        if !exclusive && crate::services::android_migration::needs_exclusive_boot(&legacy)? {
            return Err(crate::error::KernelError::Config("存储已封存，请重新打开启动器完成切换".into()));
        }
        if crate::services::android_migration::maintenance_pending(&legacy)? {
            app.manage(AndroidStorageMaintenance);
            return Ok(true);
        }
        app.manage(AndroidStorageWriter(parking_lot::Mutex::new(Some(writer))));
        Ok(false)
    })();
    match result {
        Ok(maintenance) => Ok(maintenance),
        Err(error) => {
            let error: crate::error::KernelError = error;
            log::error!("[boot] Android storage admission failed: {error}");
            app.manage(AndroidStorageRecovery(error.to_string()));
            Ok(true)
        }
    }
}

#[cfg(target_os = "android")]
pub fn mark_android_storage_ready(app: &tauri::AppHandle, kernel: &KernelContext) {
    use std::os::fd::AsRawFd;
    use tauri::Manager;
    let Ok(internal) = app.path().app_data_dir() else { return; };
    if !kernel.versions_root().starts_with(internal.join("files/data")) {
        if let Err(error) = crate::services::android_migration::mark_boot_success(&internal.join("files"), kernel.paths().launcher_root()) {
            log::error!("[android-migration] automatic cleanup: {error}");
        }
    } else if kernel.paths().launcher_root() != &internal.join("files") {
        log::warn!("[android-migration] keeping source referenced by the configured instance path");
    }
    if let Some(writer) = app.try_state::<AndroidStorageWriter>() {
        if let Some(lock) = writer.0.lock().as_ref() {
            // SAFETY: the descriptor remains open while the mutex guard is held.
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_SH) } != 0 {
                log::error!("[storage] Could not downgrade Android storage lock");
            }
        }
    }
}

#[tauri::command]
pub async fn android_storage_migration(app: tauri::AppHandle, action: String) -> CommandResult<Value> {
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, action);
        Ok(serde_json::json!({ "phase": "unavailable" }))
    }
    #[cfg(target_os = "android")]
    {
        use tauri::Manager;
        use crate::services::android_migration as migration;
        use crate::error::KernelError;
        if isolated_storage(&app) { return Ok(serde_json::json!({ "phase": "unavailable" })); }
        if let Some(recovery) = app.try_state::<AndroidStorageRecovery>() {
            return Ok(serde_json::json!({ "phase": "recovery", "startupBlocked": true, "error": recovery.0 }));
        }
        let maintenance = app.try_state::<AndroidStorageMaintenance>().is_some();
        let internal = app.path().app_data_dir().map_err(|e| super::into_command_error(KernelError::Config(e.to_string())))?;
        let legacy = internal.join("files");
        let external = storage::android_external_root(&internal);
        let active = if maintenance { legacy.clone() } else if let Some(kernel) = app.try_state::<KernelContext>() {
            let versions = kernel.versions_root();
            let resolved_versions = versions.canonicalize().unwrap_or_else(|_| versions.clone());
            let source = legacy.join("data");
            let resolved_source = source.canonicalize().unwrap_or_else(|_| source.clone());
            if matches!(action.as_str(), "start" | "resume")
                && (versions.starts_with(source) || resolved_versions.starts_with(resolved_source))
                && (versions != *kernel.paths().versions_dir()
                    || std::env::var_os("COPPER_VERSIONS_DIR").is_some()
                    || ["game.directory", "game.root"].iter().any(|key| kernel.settings().get::<String>(key).is_some_and(|value| !value.trim().is_empty()))) {
                return Err(super::into_command_error(KernelError::Config("自定义实例路径仍指向旧目录，请先恢复默认实例路径后再迁移".into())));
            }
            kernel.paths().launcher_root().clone()
        } else { return Ok(serde_json::json!({ "phase": "unavailable" })); };
        tauri::async_runtime::spawn_blocking(move || -> Result<Value, KernelError> {
            let status = if maintenance && action == "resume" {
                let writer = storage::android_writer_lock(&internal, true)?;
                let status = migration::action(&legacy, external.as_deref(), &active, "resume")?;
                let (legacy, external) = (legacy.clone(), external.clone());
                tauri::async_runtime::spawn_blocking(move || {
                    let _writer = writer;
                    if let Err(error) = migration::run_maintenance(&legacy, external.as_deref()) {
                        log::warn!("[android-migration] continue: {error}");
                    }
                });
                status
            } else {
                migration::action(&legacy, external.as_deref(), &active, &action)?
            };
            let mut value = serde_json::to_value(status)?;
            value["maintenance"] = Value::Bool(maintenance);
            Ok(value)
        }).await.map_err(|e| super::into_command_error(KernelError::Config(e.to_string())))?
            .map_err(super::into_command_error)
    }
}

#[tauri::command]
pub fn storage_status(kernel: State<'_, KernelContext>) -> CommandResult<Value> {
    storage::status(kernel.paths(), kernel.settings()).map_err(super::into_command_error)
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
