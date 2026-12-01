//! 整合包（BePack V2 目录来源）命令。
//!
//! 安装是长任务，但命令本身在一个 invoke 内完成：进度经
//! `bepack.install-progress` 事件流式回传，最终结果作为返回值。
//! 失败项不改变 `Ok` 语义——实例已经创建，失败清单交给前端展示。

use tauri::State;

use crate::commands::into_command_error;
use crate::error::CommandResult;
use crate::modules::bepack::market::{self, InstallReport, InstallRequest};
use crate::state::KernelContext;

/// 从官方目录安装整合包到新实例。
#[tauri::command]
pub async fn bepack_install(
    kernel: State<'_, KernelContext>,
    request: InstallRequest,
) -> CommandResult<InstallReport> {
    market::install(kernel.inner(), &request).await.map_err(into_command_error)
}
