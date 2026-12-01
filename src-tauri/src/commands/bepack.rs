//! 整合包（BePack V2 目录来源）命令。
//!
//! 安装是长任务，但命令本身在一个 invoke 内完成：进度经
//! `bepack.install-progress` 事件流式回传，最终结果作为返回值。
//! 失败项不改变 `Ok` 语义——实例已经创建，失败清单交给前端展示。

use tauri::State;

use crate::commands::into_command_error;
use crate::error::CommandResult;
use crate::modules::bepack::market::{self, InstallReport, InstallRequest, InstancePackSummary, UpdateInfo};
use crate::state::KernelContext;

/// 从官方目录安装整合包到新实例。
#[tauri::command]
pub async fn bepack_install(
    kernel: State<'_, KernelContext>,
    request: InstallRequest,
) -> CommandResult<InstallReport> {
    market::install(kernel.inner(), &request).await.map_err(into_command_error)
}

/// 检查整合包实例是否有更新。
#[tauri::command]
pub async fn bepack_check_update(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<UpdateInfo> {
    market::check_update(kernel.inner(), &instance).await.map_err(into_command_error)
}

/// 原地升级整合包实例：只替换加载器与新包声明的资源。
#[tauri::command]
pub async fn bepack_upgrade(
    kernel: State<'_, KernelContext>,
    instance: String,
    version: Option<String>,
) -> CommandResult<InstallReport> {
    market::upgrade(kernel.inner(), &instance, version).await.map_err(into_command_error)
}

/// 读取实例的整合包状态；非整合包实例返回 `null`。
#[tauri::command]
pub async fn bepack_instance(
    kernel: State<'_, KernelContext>,
    instance: String,
) -> CommandResult<Option<InstancePackSummary>> {
    market::instance_status(kernel.inner(), &instance).map_err(into_command_error)
}
