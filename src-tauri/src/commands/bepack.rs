//! 整合包（BePack V2 目录来源）命令。
//!
//! 安装与升级都是「提交任务」：命令只做轻校验、插行、派生后台执行，立刻返回任务快照。
//! 下载中心按事件流展示，失败项不改变任务本身的语义。

use tauri::State;

use crate::commands::into_command_error;
use crate::error::CommandResult;
use crate::modules::bepack::job::{self, InstallJob, SubmitRequest};
use crate::modules::bepack::market::{self, InstallReport, InstancePackSummary, PackPreview, PrepareRequest, UpdateInfo};
use crate::state::KernelContext;

/// 安装弹窗的预览：只用目录数据，不下载包、不创建实例。
#[tauri::command]
pub async fn bepack_pack_preview(
    kernel: State<'_, KernelContext>,
    request: PrepareRequest,
) -> CommandResult<PackPreview> {
    market::preview(kernel.inner(), &request).await.map_err(into_command_error)
}

/// 提交整合包安装任务。
#[tauri::command]
pub async fn bepack_pack_submit(
    kernel: State<'_, KernelContext>,
    request: SubmitRequest,
) -> CommandResult<InstallJob> {
    job::submit(kernel.inner(), &request).await.map_err(into_command_error)
}

/// 全部安装任务（下载中心初始列表）。
#[tauri::command]
pub fn bepack_jobs(kernel: State<'_, KernelContext>) -> CommandResult<Vec<InstallJob>> {
    job::list(kernel.inner()).map_err(into_command_error)
}

/// 取消一条安装任务。
#[tauri::command]
pub fn bepack_job_cancel(kernel: State<'_, KernelContext>, id: i64) -> CommandResult<()> {
    job::cancel(kernel.inner(), id).map_err(into_command_error)
}

/// 从失败处重试。
#[tauri::command]
pub fn bepack_job_retry(kernel: State<'_, KernelContext>, id: i64) -> CommandResult<InstallJob> {
    job::retry(kernel.inner(), id).map_err(into_command_error)
}

/// 删除一条已结束的任务记录。
#[tauri::command]
pub fn bepack_job_remove(kernel: State<'_, KernelContext>, id: i64) -> CommandResult<()> {
    job::remove(kernel.inner(), id).map_err(into_command_error)
}

/// 检查整合包实例是否有更新。
#[tauri::command]
pub async fn bepack_check_update(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<UpdateInfo> {
    market::check_update(kernel.inner(), &instance).await.map_err(into_command_error)
}

/// 读取实例的整合包状态；非整合包实例返回 null。
#[tauri::command]
pub async fn bepack_instance(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<Option<InstancePackSummary>> {
    market::instance_status(kernel.inner(), &instance).map_err(into_command_error)
}

/// 补装：游戏已装好、整合包内容没装完时重跑内容阶段。
#[tauri::command]
pub async fn bepack_content_retry(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<InstallReport> {
    market::retry_content(kernel.inner(), &instance).await.map_err(into_command_error)
}
