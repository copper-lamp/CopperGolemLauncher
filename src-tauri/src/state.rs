//! 内核上下文：内核全部能力（服务 + 中介）的统一持有者。
//!
//! 模块在 `init / start / stop` 阶段获得 `&KernelContext`，经访问器按需取用能力；
//! 命令层通过 Tauri 管理的同一个上下文向前端暴露能力。上下文不持有业务状态，
//! 仅做聚合，因此可安全共享。

use std::sync::{Arc, OnceLock};

use crate::platform::Backends;
use crate::registry::events::EventBus;
use crate::registry::intents::IntentRegistry;
use crate::registry::modules::ModuleRegistry;
use crate::registry::module_storage::ModuleStorage;
use crate::registry::sandbox::ModuleSandbox;
use crate::services::account::AccountService;
use crate::services::database::DatabaseService;
use crate::services::download::DownloadService;
use crate::services::game_install_state::GameInstallState;
use crate::services::github_proxy::GithubProxyService;
use crate::services::i18n::I18nService;
use crate::services::lip_jobs::LipJobs;
use crate::services::llm::LlmConfigService;
use crate::services::paths::Paths;
use crate::services::playtime::PlaytimeService;
use crate::services::registry::RegistryService;
use crate::services::settings::SettingsService;
use crate::services::theme::ThemeService;
use crate::services::tips::TipsService;
use crate::services::translation::{TranslationError, TranslationService};
use crate::services::updater::UpdaterService;
use crate::services::window::MainWindow;

/// 内核上下文。
///
/// 全部字段都是 `Arc` / `Handle`：克隆只增加引用计数，供后台任务持有一份。
#[derive(Clone)]
pub struct KernelContext {
    runtime: tokio::runtime::Handle,
    paths: Arc<Paths>,
    db: Arc<DatabaseService>,
    /// 平台后端（凭证存储等，随平台装配）。
    backends: Arc<Backends>,
    settings: Arc<SettingsService>,
    i18n: Arc<I18nService>,
    theme: Arc<ThemeService>,
    tips: Arc<OnceLock<Arc<TipsService>>>,
    /// GitHub 统一加速：更新检查 / 元数据 / 文档 / LIP / 下载队列共用。
    github_proxy: Arc<GithubProxyService>,
    /// 游玩时长采集：会话级 UTC 毫秒记录（开始页「游玩足迹 / 陪伴时间」的数据源）。
    playtime: Arc<PlaytimeService>,

    download: Arc<DownloadService>,
    game_install: Arc<GameInstallState>,
    lip_jobs: Arc<LipJobs>,
        account: Arc<AccountService>,
        window: Arc<MainWindow>,
    /// LLM 配置首次使用时装配，所有 KernelContext 副本共享。
    llm: Arc<OnceLock<Arc<LlmConfigService>>>,
    translation: Arc<OnceLock<Arc<TranslationService>>>,
    translation_init: Arc<parking_lot::Mutex<()>>,
    updater: Arc<UpdaterService>,
    events: Arc<EventBus>,
    intents: Arc<IntentRegistry>,
    modules: Arc<ModuleRegistry>,
    sandbox: Arc<ModuleSandbox>,
    module_storage: Arc<ModuleStorage>,
    /// 元数据客户端首次访问时构造；内核上下文的克隆共享同一实例。
    registry: Arc<OnceLock<RegistryService>>,
}

impl KernelContext {
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::type_complexity)]
    pub fn new(
        runtime: tokio::runtime::Handle,
        paths: Arc<Paths>,
        db: Arc<DatabaseService>,
        backends: Arc<Backends>,
        settings: Arc<SettingsService>,
        i18n: Arc<I18nService>,
        theme: Arc<ThemeService>,
        github_proxy: Arc<GithubProxyService>,
        playtime: Arc<PlaytimeService>,
        download: Arc<DownloadService>,
        account: Arc<AccountService>,
        window: Arc<MainWindow>,
        updater: Arc<UpdaterService>,
        events: Arc<EventBus>,
        intents: Arc<IntentRegistry>,
        modules: Arc<ModuleRegistry>,
        sandbox: Arc<ModuleSandbox>,
    ) -> Self {
        let module_storage = Arc::new(ModuleStorage::new(paths.data_dir()));
        Self {
            runtime,
            paths,
            db,
            backends,
            settings,
            i18n,
            theme,
            tips: Arc::default(),
            github_proxy,
            playtime,
            download,
            game_install: Arc::default(),
            lip_jobs: Arc::default(),
            account,
            window,
            llm: Arc::default(),
            translation: Arc::default(),
            translation_init: Arc::default(),
            updater,
            events,
            intents,
            modules,
            sandbox,
            module_storage,
            registry: Arc::default(),
        }
    }

    /// tokio 运行时句柄（模块派生异步任务用）。
    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    pub fn paths(&self) -> &Arc<Paths> {
        &self.paths
    }

    /// 当前游戏（版本）根目录（按设置动态解析）。
    pub fn versions_root(&self) -> std::path::PathBuf {
        self.paths.versions_root(&self.settings)
    }

    pub fn db(&self) -> &Arc<DatabaseService> {
        &self.db
    }

    /// 平台后端（凭证存储等，随平台装配）。
    pub fn backends(&self) -> &Arc<Backends> {
        &self.backends
    }

    pub fn settings(&self) -> &Arc<SettingsService> {
        &self.settings
    }

    pub fn i18n(&self) -> &Arc<I18nService> {
        &self.i18n
    }

    pub fn theme(&self) -> &Arc<ThemeService> {
        &self.theme
    }

    /// 加载提示（内核通用能力，模块经命令层取用）。
    pub fn tips(&self) -> &Arc<TipsService> {
        self.tips.get_or_init(|| Arc::new(TipsService::new(self.i18n.clone())))
    }

    /// GitHub 统一加速服务（代理候选链 / 测速 / 地区默认）。
    pub fn github_proxy(&self) -> &Arc<GithubProxyService> {
        &self.github_proxy
    }

    /// 游玩时长采集（开始页「游玩足迹 / 陪伴时间」小组件的唯一数据源）。
    pub fn playtime(&self) -> &Arc<PlaytimeService> {
        &self.playtime
    }

    pub(crate) fn game_install(&self) -> &Arc<GameInstallState> {
        &self.game_install
    }

    pub(crate) fn lip_jobs(&self) -> &LipJobs {
        &self.lip_jobs
    }

    pub fn download(&self) -> &Arc<DownloadService> {
        &self.download
    }

    pub fn account(&self) -> &Arc<AccountService> {
        &self.account
    }

    /// 主窗口句柄登记（WAM 交互式授权的窗口作用域来源）。
    pub fn window(&self) -> &Arc<MainWindow> {
        &self.window
    }

    /// LLM 配置（内核内任何 AI 相关服务的单一访问器）。
    pub fn llm(&self) -> &Arc<LlmConfigService> {
        self.llm.get_or_init(|| {
            Arc::new(LlmConfigService::new(
                Arc::clone(&self.settings),
                crate::platform::as_secret(&self.backends),
            ))
        })
    }

    pub(crate) fn initialized_translation(&self) -> Option<&Arc<TranslationService>> {
        self.translation.get()
    }

    pub(crate) fn translation(&self) -> Result<&Arc<TranslationService>, TranslationError> {
        if let Some(service) = self.translation.get() {
            return Ok(service);
        }
        let _init = self.translation_init.lock();
        if let Some(service) = self.translation.get() {
            return Ok(service);
        }
        let service = TranslationService::new(
            Arc::clone(&self.db),
            Arc::clone(&self.settings),
            crate::platform::as_secret(&self.backends),
        ).map_err(|error| {
            log::warn!("[translation] Could not initialize service: {error}");
            TranslationError::from(error)
        })?;
        Ok(self.translation.get_or_init(|| Arc::new(service)))
    }

    pub fn updater(&self) -> &Arc<UpdaterService> {
        &self.updater
    }

    pub fn events(&self) -> &Arc<EventBus> {
        &self.events
    }

    pub fn intents(&self) -> &Arc<IntentRegistry> {
        &self.intents
    }

    pub fn modules(&self) -> &Arc<ModuleRegistry> {
        &self.modules
    }

    /// 模块沙箱：附加模块的能力授权与越权拦截（内置模块不经此路径）。
    pub fn sandbox(&self) -> &Arc<ModuleSandbox> {
        &self.sandbox
    }

    pub fn module_storage(&self) -> &Arc<ModuleStorage> {
        &self.module_storage
    }

    /// 元数据客户端（`cgl-libs`：索引 / 分片 / 三级校验 / 防降级锚点）。
    pub fn registry(&self) -> &RegistryService {
        self.registry.get_or_init(|| {
            RegistryService::new(self.settings.clone(), &self.paths, self.github_proxy.clone())
        })
    }
}
