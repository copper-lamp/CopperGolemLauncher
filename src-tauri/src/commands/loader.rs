//! 加载器命令：状态、版本、安装/更新、卸载与中断恢复。

use tauri::State;

use crate::commands::into_command_error;
use crate::error::CommandResult;
use crate::modules::loader;
use crate::state::KernelContext;

#[tauri::command]
pub fn loader_status(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<loader::LoaderStatus> {
    loader::status(kernel.inner(), &instance).map_err(into_command_error)
}

#[tauri::command]
pub async fn loader_versions(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<loader::LoaderVersions> {
    loader::versions(kernel.inner(), &instance)
        .await
        .map_err(into_command_error)
}

#[tauri::command]
pub async fn loader_install(
    kernel: State<'_, KernelContext>,
    instance: String,
    version: Option<String>,
    package_path: Option<String>,
) -> CommandResult<loader::LoaderStatus> {
    loader::install(
        kernel.inner(),
        &instance,
        version.as_deref(),
        package_path.as_deref(),
    )
    .await
    .map_err(into_command_error)
}

#[tauri::command]
pub async fn loader_uninstall(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<loader::LoaderStatus> {
    loader::uninstall(kernel.inner(), &instance)
        .await
        .map_err(into_command_error)
}

#[tauri::command]
pub fn loader_recover(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<loader::LoaderStatus> {
    loader::recover(kernel.inner(), &instance).map_err(into_command_error)
}
