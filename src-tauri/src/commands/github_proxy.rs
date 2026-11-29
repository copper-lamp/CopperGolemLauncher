//! GitHub 统一加速命令：设置页读取快照、切换开关 / 模式、选择节点、维护自定义前缀、
//! 启动测速与取消。
//!
//! 测速是后台任务：命令立即返回，进度通过 github-proxy-probe 事件逐条推送；
//! 前端只在事件桥不可用时用快照轮询兜底。这样即使全部探测都超时（约 40 秒），
//! 也不会把命令通道占满。

use tauri::State;

use crate::error::{CommandError, CommandResult};
use crate::services::github_proxy::GithubProxySnapshot;
use crate::state::KernelContext;

/// 当前代理配置与测速结果快照。
#[tauri::command]
pub fn github_proxy_snapshot(kernel: State<'_, KernelContext>) -> CommandResult<GithubProxySnapshot> {
    Ok(kernel.github_proxy().snapshot())
}

/// 总开关。关闭后所有 GitHub 流量恢复直连。
#[tauri::command]
pub fn github_proxy_set_enabled(
    kernel: State<'_, KernelContext>,
    enabled: bool,
) -> CommandResult<GithubProxySnapshot> {
    kernel
        .github_proxy()
        .set_enabled(enabled)
        .map_err(|error| CommandError::from_kernel(&error))?;
    Ok(kernel.github_proxy().snapshot())
}

/// 选路模式：auto（自动按能力选最快）/ manual（固定节点）。
#[tauri::command]
pub fn github_proxy_set_mode(
    kernel: State<'_, KernelContext>,
    mode: String,
) -> CommandResult<GithubProxySnapshot> {
    kernel
        .github_proxy()
        .set_mode(&mode)
        .map_err(|error| CommandError::from_kernel(&error))?;
    Ok(kernel.github_proxy().snapshot())
}

/// 手动模式固定节点。
#[tauri::command]
pub fn github_proxy_set_selected(
    kernel: State<'_, KernelContext>,
    id: String,
) -> CommandResult<GithubProxySnapshot> {
    kernel
        .github_proxy()
        .set_selected(&id)
        .map_err(|error| CommandError::from_kernel(&error))?;
    Ok(kernel.github_proxy().snapshot())
}

/// 新增自定义节点前缀，返回保存后的自定义列表。
#[tauri::command]
pub fn github_proxy_add_custom(
    kernel: State<'_, KernelContext>,
    prefix: String,
) -> CommandResult<Vec<String>> {
    kernel
        .github_proxy()
        .add_custom(&prefix)
        .map_err(|error| CommandError::from_kernel(&error))
}

/// 删除自定义节点前缀，返回保存后的自定义列表。
#[tauri::command]
pub fn github_proxy_remove_custom(
    kernel: State<'_, KernelContext>,
    prefix: String,
) -> CommandResult<Vec<String>> {
    kernel
        .github_proxy()
        .remove_custom(&prefix)
        .map_err(|error| CommandError::from_kernel(&error))
}

/// 启动测速。force=false 且缓存新鲜时直接返回。
///
/// 立即返回：真正的探测在 runtime 上后台执行，结果走 github-proxy-probe 事件。
#[tauri::command]
pub fn github_proxy_probe(
    kernel: State<'_, KernelContext>,
    force: Option<bool>,
) -> CommandResult<()> {
    let proxy = kernel.github_proxy().clone();
    let force = force.unwrap_or(false);
    kernel.runtime().spawn(async move {
        if let Err(error) = proxy.probe(force).await {
            log::warn!("[github-proxy] 测速未启动: {error}");
        }
    });
    Ok(())
}

/// 取消正在进行的测速。未在测速时是空操作。
#[tauri::command]
pub fn github_proxy_cancel_probe(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    kernel.github_proxy().cancel_probe();
    Ok(())
}
