//! 已有实例的启动后端。这里只选择宿主，不选择安装或下载实现。

use std::path::Path;
use std::sync::Arc;

use crate::error::KernelError;
use crate::registry::events::EventBus;
use crate::services::paths::Paths;
use crate::services::playtime::PlaytimeService;
use crate::services::settings::SettingsService;
use crate::services::instance_metadata::VersionMeta;

#[cfg(target_os = "android")]
mod android;
#[cfg(windows)]
mod windows;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use windows::{bedd, bound_managed_payload, launch_session};
pub(crate) mod quick_play;

/// 启动所需的内核能力集（意图处理器等 `'static` 场景捕获用）。
#[derive(Clone)]
pub struct LaunchCtx {
    pub paths: Arc<Paths>,
    pub settings: Arc<SettingsService>,
    pub db: Arc<crate::services::database::DatabaseService>,
    pub runtime: tokio::runtime::Handle,
    pub events: Arc<EventBus>,
    /// 启动器当前账户（用于 profile 一致性检查；测试可为 None）。
    pub account: Option<Arc<crate::services::account::AccountService>>,
    /// 游玩时长采集（Windows 由进程监控调用，安卓在宿主交接成功后登记）。
    ///
    /// 与 `account` 一样允许为 None：独立探针用例没有内核上下文，也不需要往
    /// 真实用户的数据文件里写记录。生产链路恒为 Some。
    pub playtime: Option<Arc<PlaytimeService>>,
    /// 启动器主窗口句柄（窗口行为用；0 = 尚未就绪）。
    pub hwnd: isize,
}

#[derive(Debug, Clone)]
pub enum QuickPlayTarget {
    Singleplayer(String),
    Multiplayer(String),
}

/// 调用方已校验实例名并读出元数据；后端决定能否在本平台启动该实例。
pub(crate) struct LaunchRequest<'a> {
    pub(crate) ctx: &'a LaunchCtx,
    pub(crate) name: &'a str,
    pub(crate) dir: &'a Path,
    pub(crate) meta: VersionMeta,
    pub(crate) check_running: bool,
    pub(crate) quick_play: Option<QuickPlayTarget>,
    pub(crate) extra_args: Vec<String>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) login: Option<crate::modules::home::game_sessions::Login>,
}

pub(crate) trait LaunchBackend: Sync {
    /// 成功表示已交接给游戏进程或平台宿主，不表示游戏已运行。
    fn launch(&self, request: LaunchRequest<'_>) -> Result<(), KernelError>;
}

/// 后端无状态，按目标平台选择一次实现，无需变更内核上下文或对外命令。
pub(crate) fn current() -> &'static dyn LaunchBackend {
    #[cfg(windows)]
    {
        &windows::WindowsLauncher
    }
    #[cfg(target_os = "android")]
    {
        &android::AndroidLauncher
    }
    #[cfg(not(any(windows, target_os = "android")))]
    {
        &UnsupportedLauncher
    }
}

#[cfg(not(any(windows, target_os = "android")))]
struct UnsupportedLauncher;

#[cfg(not(any(windows, target_os = "android")))]
impl LaunchBackend for UnsupportedLauncher {
    fn launch(&self, _request: LaunchRequest<'_>) -> Result<(), KernelError> {
        Err(KernelError::InvalidArgument(format!(
            "当前平台（{}）不支持启动游戏实例",
            std::env::consts::OS
        )))
    }
}
