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

// ---------------------------------------------------------------- 下载中心任务

#[tauri::command]
pub fn loader_jobs(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Vec<loader::job::LoaderJob>> {
    loader::job::list(kernel.inner()).map_err(into_command_error)
}

#[tauri::command]
pub async fn loader_job_submit(
    kernel: State<'_, KernelContext>,
    instance: String,
    version: String,
    force: Option<bool>,
) -> CommandResult<loader::job::LoaderJob> {
    loader::job::submit(kernel.inner(), &instance, &version, force.unwrap_or(false))
        .await
        .map_err(into_command_error)
}

#[tauri::command]
pub fn loader_job_cancel(kernel: State<'_, KernelContext>, id: i64) -> CommandResult<()> {
    loader::job::cancel(kernel.inner(), id).map_err(into_command_error)
}

#[tauri::command]
pub fn loader_job_retry(
    kernel: State<'_, KernelContext>,
    id: i64,
) -> CommandResult<loader::job::LoaderJob> {
    loader::job::retry(kernel.inner(), id).map_err(into_command_error)
}

#[tauri::command]
pub fn loader_job_remove(kernel: State<'_, KernelContext>, id: i64) -> CommandResult<()> {
    loader::job::remove(kernel.inner(), id).map_err(into_command_error)
}

#[tauri::command]
pub fn loader_job_clear(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    loader::job::clear(kernel.inner()).map_err(into_command_error)
}

