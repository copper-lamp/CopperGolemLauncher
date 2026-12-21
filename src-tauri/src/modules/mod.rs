//! 内置模块后端挂载点：静态编译进内核的模块在此注册。
//!
//! 当前内置模块：`home`（开始页）、`content-download`（内容下载）、`game-download`（游戏下载）。
//! 模块契约见 [`crate::registry::modules::Module`]。

pub mod bepack;
pub mod content_download;
pub mod game_download;
pub mod home;
pub mod loader;

use std::sync::Arc;

use crate::{registry::modules::ModuleRegistry, state::KernelContext};

/// Register built-ins in their established startup order.
pub(crate) fn register_builtins(registry: &ModuleRegistry) {
    registry.register(Arc::new(home::HomeModule::default()));
    registry.register(Arc::new(content_download::ContentDownloadModule::default()));
    registry.register(Arc::new(game_download::GameDownloadModule::default()));
}

/// Preserve unfinished install jobs after the kernel has been registered with the host.
pub(crate) fn recover_jobs(kernel: &KernelContext) {
    if let Err(error) = crate::registry::market_install_job::recover(kernel) {
        log::warn!("[market-install] Could not recover installation jobs: {error}");
    }
    if let Err(error) = bepack::job::recover(kernel) {
        log::warn!("[bepack] 上次未完成的安装任务标记失败: {error}");
    }
    if let Err(error) = loader::job::recover(kernel) {
        log::warn!("[loader] 上次未完成的加载器任务标记失败: {error}");
    }
}
