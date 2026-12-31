// 铜内核入口：装配全部内核服务与中介，注册命令并启动 Tauri 应用。
//
// 内置模块开发阶段（开始页已接入）：部分内核公共 API（db / i18n.t /
// paths.data_dir / 模块生命周期 stop / shutdown 等）仍待后续模块（游戏下载、
// 内容下载、账户、更新）消费，暂允许 dead_code；全部内置模块落地后应移除
// 本声明并让编译器帮助收敛死代码。

#![allow(dead_code)]

mod commands;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod agent_cli;
#[cfg(all(debug_assertions, any(windows, target_os = "android")))]
mod dev_module_deploy;
pub mod pe;
pub mod error;
mod modules;
pub mod platform;
pub mod registry;
pub mod services;
pub mod state;

use std::path::Path;
use std::sync::Arc;

use tauri::Manager;

/// 内核日志后端：标准输出 +（可选）文件落盘。
///
/// 不用 `tauri-plugin-log`：它在启动时必须先创建 `app_log_dir`，受限环境下会
/// 因该目录不可写而直接中断应用启动。可观测性不该成为启动失败的原因。
///
/// 这里自己做两层：
/// - stdout：`tauri dev` 下即时可见；
/// - 文件：让"事后复盘"成为可能。此前只有 stdout，终端一关现场就没了，
///   排查只能靠反复重编重跑。
///
/// 文件句柄在路径体系就绪后才挂上（[`attach_file_sink`]）：日志目录的解析规则
/// 由 `Paths` 统一持有，此处另起一套平台探测只会制造第二套真相。挂载失败只
/// 降级为"仅 stdout"并留一条警告，不中断启动。
struct KernelLogger {
    /// 落盘句柄；`None` 表示仅输出到 stdout（尚未挂载或挂载失败）。
    sink: parking_lot::Mutex<Option<std::fs::File>>,
    /// 进程启动时刻，用于给日志行标注相对时间。
    ///
    /// 不自造日期格式化（那要额外引入时间库）：绝对时间可由日志文件的 mtime
    /// 还原，行内只有相对偏移，足以对齐同一次启动内事件的先后顺序。
    started: std::time::Instant,
}

/// 单次运行的日志文件大小上限；超过即轮转为 `kernel.log.prev`，避免无限增长。
const LOG_ROTATE_BYTES: u64 = 8 * 1024 * 1024;

/// 全局日志器实例（`log::set_logger` 要求 `'static` 引用）。
static LOGGER: std::sync::OnceLock<KernelLogger> = std::sync::OnceLock::new();

impl log::Log for KernelLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = format!(
            "[+{:>8.3}s][{}][{}] {}",
            self.started.elapsed().as_secs_f32(),
            record.level(),
            record.target(),
            record.args()
        );
        println!("{line}");
        // Android：stdout 不进 logcat，必须另走 android.util.Log（见 platform::logging）。
        // 放在 println 之后、文件之前：logcat 是唯一「永远可达」的出口，
        // 优先级高于可能尚未挂载的文件句柄。
        #[cfg(target_os = "android")]
        platform::logging::write(record.level(), record.target(), &line);
        if let Some(file) = self.sink.lock().as_mut() {
            use std::io::Write;
            // 不做缓冲：崩溃现场正是最需要日志的时刻，缓冲会把它一起丢掉。
            let _ = writeln!(file, "{line}");
        }
    }

    fn flush(&self) {
        use std::io::Write;
        if let Some(file) = self.sink.lock().as_mut() {
            let _ = file.flush();
        }
    }
}

/// 安装全局日志后端（幂等：重复调用只生效一次）。
///
/// 此处只装 stdout 部分；文件部分由 [`attach_file_sink`] 在路径就绪后补挂。
/// Android 上同时把 `platform::logging` 接进 `log` 门面（见 `KernelLogger::log`）。
fn init_logging() {
    let logger = LOGGER.get_or_init(|| KernelLogger {
        sink: parking_lot::Mutex::new(None),
        started: std::time::Instant::now(),
    });
    let _ = log::set_logger(logger).map(|()| log::set_max_level(log::LevelFilter::Info));
    // Android：立刻写一条自检日志，把「后端没接上」与「后端接上了但后续无日志」分开。
    // 真机排查时若连这条都看不到，说明问题在 logcat 过滤条件，而不是内核没输出。
    #[cfg(target_os = "android")]
    platform::logging::probe();
    // panic 必须在任何业务代码之前被接管：真机上 `setup()` 未跑完且无任何输出的
    // 现场，就是靠这条钩子才能定位（见 install_panic_hook 的说明）。
    install_panic_hook();
}

/// 让 panic 现场进入日志。
///
/// 背景（真机实测）：Android 上出现过「`setup()` 没走到 `app.manage(kernel)`，
/// 所有命令以 `state not managed` 失败，但一条输出都没有」的现场。Rust 的 panic
/// 默认只写 stderr，而 Android 上 stderr 不进 logcat、文件日志那时也还没挂上，
/// 于是最需要的信息恰好丢失。
///
/// 这里把 panic 统一走 `log::error!`：它同时进 stdout、logcat 与（若已挂载的）文件。
/// `RUST_BACKTRACE=1` 时附带回溯——Android 上默认不设该变量，故只在显式开启时抓。
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "非字符串 panic 负载".to_string());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "未知位置".to_string());
        log::error!("[kernel] PANIC @ {location}: {message}");
        if std::env::var("RUST_BACKTRACE").is_ok_and(|v| v != "0") {
            let backtrace = std::backtrace::Backtrace::force_capture();
            log::error!("[kernel] PANIC backtrace:\n{backtrace}");
        }
    }));
}

/// 挂载文件日志（须在目录就绪后调用，即 `Paths::prepare` 之后）。
///
/// 失败只降级为"仅 stdout"，绝不中断启动。
fn attach_file_sink(logs_dir: &Path) {
    let Some(logger) = LOGGER.get() else {
        log::warn!("[kernel] 日志后端尚未初始化，跳过文件落盘");
        return;
    };
    match open_log_file(logs_dir) {
        Ok(file) => *logger.sink.lock() = Some(file),
        Err(e) => log::warn!(
            "[kernel] 日志无法落盘，本次运行仅输出到 stdout ({}): {e}",
            logs_dir.display()
        ),
    }
}

/// 打开（必要时创建）日志文件；超过上限先把旧文件轮转为 `kernel.log.prev`。
fn open_log_file(logs_dir: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(logs_dir)?;
    let path = logs_dir.join("kernel.log");
    let oversized = std::fs::metadata(&path)
        .map(|m| m.len() > LOG_ROTATE_BYTES)
        .unwrap_or(false);
    if oversized {
        std::fs::rename(&path, logs_dir.join("kernel.log.prev"))?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(&path)
}

use error::KernelError;
use registry::events::EventBus;
use registry::helper_backend::HelperBackend;
use registry::intents::IntentRegistry;
use registry::loader::ModuleLoader;
use registry::modules::ModuleRegistry;
use registry::sandbox::ModuleSandbox;
use services::account::AccountService;
use services::database::{CORE_MIGRATIONS, DatabaseService};
use services::download::DownloadService;
use services::github_proxy::GithubProxyService;
use services::i18n::I18nService;
use services::paths::Paths;
use services::playtime::PlaytimeService;
use services::settings::{defaults as settings_defaults, SettingsService};
use services::theme::ThemeService;
use services::updater::UpdaterService;
use state::KernelContext;

/// 默认同时下载数；实际取值以设置 `download.concurrency` 为准（1~5）。
const DEFAULT_CONCURRENCY: usize = 3;

#[cfg(windows)]
static STARTUP_WINDOW_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
fn show_startup_window(window: tauri::WebviewWindow) -> Result<(), String> {
    #[cfg(windows)]
    if window.label() == "main" && !STARTUP_WINDOW_SHOWN.load(std::sync::atomic::Ordering::Acquire) {
        window.show().map_err(|error| error.to_string())?;
        STARTUP_WINDOW_SHOWN.store(true, std::sync::atomic::Ordering::Release);
    }
    #[cfg(not(windows))]
    let _ = window;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--cglm-wasm-worker")) {
        let result = registry::wasm::stdio_worker();
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }
    let boot = std::time::Instant::now();
    let boot_wall = services::telemetry::wall_now();
    init_logging();
    let builder = tauri::Builder::default();
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
        if agent_cli::is_cli(&argv) {
            agent_cli::dispatch(app, &argv);
            return;
        }
        let base = std::path::PathBuf::from(cwd);
        if let Some(imports) = app.try_state::<commands::imports::ImportCoordinator>() {
            imports.receive(argv.into_iter().skip(1).map(|arg| { let path = std::path::PathBuf::from(arg); if path.is_absolute() { path } else { base.join(path) } }));
        }
        #[cfg(windows)]
        if !STARTUP_WINDOW_SHOWN.load(std::sync::atomic::Ordering::Acquire) { return; }
        if let Some(window) = app.get_webview_window("main") { let _ = window.show(); let _ = window.set_focus(); }
    }));
    builder
        .manage(commands::wallpaper::WallpaperState::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // 附加模块前端产物经自定义协议暴露（Windows/安卓映射为 http://cglmod.localhost）。
        .register_uri_scheme_protocol(registry::frontend::SCHEME, |app, request| {
            registry::frontend::serve_asset(&app, request)
        })
        .setup(move |app| {
            let runtime = tauri::async_runtime::handle().inner().clone();

            // 启动早期注入系统代理到环境变量，使只读 env 的下游（下载引擎等）一并走代理。
            services::http_client::inject_system_proxy_env();

            // 路径体系 + 数据库（含内核自身 schema 迁移）。
            // 根目录由宿主（Tauri）提供：桌面端为标准应用数据目录，安卓端为应用
            // 私有 `filesDir`。显式传入而非依赖 `directories` 探测，避免安卓无
            // XDG 目录导致启动中断（见 docs/平台适配.md 3.1 风险 2）。
            //
            // `prepare` 会建目录并做写探针：目录"存在但不可写"是此前最难定位的
            // 一类启动失败（裸 `os error 5`，不带路径），现在会带着目录名报出。
            log::info!("[boot] resolving storage root");
            let opened = (|| -> Result<_, KernelError> {
                let mut resolved = Paths::resolve(app.handle())
                    .map_err(|e| KernelError::startup("解析数据目录", e))?;
                resolved.prepare().map_err(|e| KernelError::startup("准备数据目录", e))?;
                log::info!("[boot] storage root selected: {}", resolved.launcher_root().display());
                attach_file_sink(resolved.logs_dir());
                let paths = Arc::new(resolved);
                let db = Arc::new(DatabaseService::open(paths.db_file()).map_err(|e| {
                    KernelError::startup(format!("打开数据库 {}", paths.db_file().display()), e)
                })?);
                db.migrate_scope("core", CORE_MIGRATIONS)
                    .map_err(|e| KernelError::startup("执行内核 schema 迁移", e))?;
                Ok((paths, db))
            })();
            let (paths, db) = match opened {
                Ok(opened) => opened,
                #[cfg(target_os = "android")]
                Err(error) => {
                    log::error!("[boot] Android storage recovery required: {error}");
                    app.manage(commands::storage::AndroidStorageRecovery(error.to_string()));
                    return Ok(());
                }
                #[cfg(not(target_os = "android"))]
                Err(error) => return Err(error.into()),
            };
            log::info!("[boot] launcher database ready");

            // 平台后端：按当前平台装配（凭证存储等），供各服务注入。
            let backends = Arc::new(platform::Backends::assemble());

            // 中介：事件总线（绑定前端桥接）与意图注册表。
            let events = Arc::new(EventBus::new());
            events.bind_app(app.handle().clone());

            // 能力服务。
            let settings = Arc::new(
                SettingsService::new(db.clone(), events.clone(), settings_defaults())
                    .map_err(|e| KernelError::startup("装载设置服务", e))?,
            );
            services::telemetry::start(paths.data_dir().to_path_buf(), boot, boot_wall, settings.telemetry_policy(boot));
            // GitHub 统一加速：所有 GitHub 流量的候选链、测速与地区默认都由它决定。
            let github_proxy = Arc::new(GithubProxyService::new(
                settings.clone(),
                events.clone(),
                &paths,
            ));
            // 只在首次启动按地区写默认值；用户改过之后不再覆盖。
            github_proxy.initialize_region_default();
            let i18n = Arc::new(
                I18nService::new(settings.clone())
                    .map_err(|e| KernelError::startup("装载 i18n 服务", e))?,
            );
            let theme = Arc::new(ThemeService::new(settings.clone()));
            let download = Arc::new(DownloadService::new(
                settings.get_or("download.concurrency", DEFAULT_CONCURRENCY),
                runtime.clone(),
                paths.clone(),
                db.clone(),
                events.clone(),
                github_proxy.clone(),
            ));
            let account =
                Arc::new(AccountService::new(
                    db.clone(),
                    events.clone(),
                    platform::as_secret(&backends),
                    runtime.clone(),
                    paths.clone(),
                ));
            let updater = Arc::new(UpdaterService::new(
                settings.clone(),
                download.clone(),
                paths.clone(),
                events.clone(),
                github_proxy.clone(),
            ));

            // 主窗口句柄登记：WAM 交互式授权需要真实窗口作为界面归属目标。
            // 命令层与后台安装链读同一份，避免各自去猜窗口。
            // `hwnd()` 只在 Windows 上存在，其它平台（Android/Linux/macOS）没有
            // 窗口作用域的 WAM，句柄保持 0 表示不可用。
            let window = Arc::new(services::window::MainWindow::new());
            #[cfg(windows)]
            if let Some(main) = app.get_webview_window("main") {
                match main.hwnd() {
                    Ok(hwnd) => {
                        if !window.set(hwnd.0 as isize) {
                            log::warn!("[core] 主窗口句柄不可用，交互式商店授权将不可用");
                        }
                    }
                    Err(error) => {
                        log::warn!("[core] 主窗口句柄不可用，交互式商店授权将不可用：{error}")
                    }
                }
            }

            let intents = Arc::new(IntentRegistry::new());
            let modules = Arc::new(ModuleRegistry::new());
            // 装载后端要用注册表构造能力派发器；KernelContext 会另行接管一份引用。
            let modules_for_addons = Arc::clone(&modules);
            // 附加模块沙箱：权限判定与越权留痕（内置模块不经此路径）。
            let sandbox = Arc::new(ModuleSandbox::new());
            // 意图注册表接入沙箱：附加模块声明 / 发起意图需持有 `intents` 权限。
            intents.bind_sandbox(sandbox.clone());

            // 游玩时长：数据文件落在内核数据目录的 `playtime.json`。
            //
            // 恢复放在这里而不是第一次采集时：上一次进程被杀留下的 pending 必须
            // 在任何 begin 之前按「截到心跳」的规则结算，否则第一次启动新游戏时
            // 旧会话会被当成「重新开始前结算」，而那句话的前提也是同一条规则。
            // 位置选在 KernelContext 构造之前、模块 boot 之前，此时还没有任何
            // 采集者能拿到服务，不存在与恢复竞争的窗口。
            let playtime = Arc::new(PlaytimeService::new(paths.data_dir()));
            playtime.recover();

            let kernel = KernelContext::new(
                runtime,
                paths,
                db,
                backends,
                settings,
                i18n,
                theme,
                github_proxy,
                playtime,
                download,
                account,
                window,
                updater,
                events,
                intents,
                modules,
                sandbox,
            );

            modules::register_builtins(kernel.modules());

            // DLL 扩展保留 helper 隔离；纯前端扩展由装载器直接注册。
            let loader = ModuleLoader::new(Arc::new(HelperBackend::new(
                Arc::clone(&modules_for_addons),
                Arc::clone(kernel.intents()),
                Arc::clone(kernel.sandbox()),
                Arc::clone(kernel.events()),
                Arc::clone(kernel.module_storage()),
            )));
            let reports = loader.load_installed(&kernel);
            let loaded = reports.iter().filter(|r| r.loaded).count();
            if !reports.is_empty() {
                log::info!(
                    "[kernel] 附加模块装载完成（后端 {}）：成功 {loaded} / 共 {}",
                    loader.backend_name(),
                    reports.len()
                );
            }

            // 内置能力先就绪；第三方初始化不占用 Tauri setup/IPC 注册线程。
            kernel.modules().boot_builtins(&kernel);

            // 启动期更新检查：延迟发起、全程后台、失败静默（不阻塞启动）。
            // 先克隆一份 `Arc`：`manage` 会取走 `kernel` 本体，而这一步要在
            // `manage` 之后发起，确保此时状态已注册、事件总线已绑定前端。
            let updater_for_boot = Arc::clone(kernel.updater());
            let imports = commands::imports::ImportCoordinator::default();
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let cli_args = std::env::args_os().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>();
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if !agent_cli::is_cli(&cli_args) {
                imports.receive(std::env::args_os().skip(1).map(std::path::PathBuf::from));
            }
            app.manage(imports);
            app.manage(registry::native_backend::NativeBackends::default());
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            app.manage(registry::native_backend::v5::ExtensionGenerations::default());
            app.manage(registry::native_grants::NativeGrants::new(
                kernel.paths().data_dir().join("host"),
                kernel.paths().modules_dir().to_path_buf(),
            ));
            #[cfg(target_os = "android")]
            if std::env::var_os("COPPER_DATA_DIR").is_none() {
                #[cfg(debug_assertions)]
                let record_root = dev_module_deploy::root(app.handle()).is_none();
                #[cfg(not(debug_assertions))]
                let record_root = true;
                if record_root {
                    if let Err(error) = services::storage::publish_android_active_root(kernel.paths()) {
                        log::error!("[boot] Could not publish Android storage root: {error}");
                        app.manage(commands::storage::AndroidStorageRecovery(error.to_string()));
                        return Ok(());
                    }
                }
            }
            app.manage(kernel);
            modules::recover_jobs(app.state::<KernelContext>().inner());
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if agent_cli::is_cli(&cli_args) { agent_cli::dispatch(app.handle(), &cli_args); }
            log::info!("[kernel] 内置模块与 IPC 状态已就绪；附加模块将后台启动");
            #[cfg(all(debug_assertions, any(windows, target_os = "android")))]
            let boot_from_dev_inbox = dev_module_deploy::root(app.handle())
                .filter(|root| root == app.state::<KernelContext>().paths().launcher_root())
                .is_some_and(|root| match dev_module_deploy::start(app.handle().clone(), root) {
                    Ok(()) => true,
                    Err(error) => {
                        log::error!("[dev-module] could not start deployment inbox: {error}");
                        false
                    }
                });
            #[cfg(not(all(debug_assertions, any(windows, target_os = "android"))))]
            let boot_from_dev_inbox = false;
            if !boot_from_dev_inbox {
                let app_for_addons = app.handle().clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let kernel = app_for_addons.state::<KernelContext>();
                    kernel.modules().boot_addons(kernel.inner());
                    log::info!("[kernel] 附加模块后台启动阶段已完成");
                });
            }
            updater_for_boot.spawn_background_check();

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            show_startup_window,
            commands::kernel::kernel_info,
            commands::kernel::paths_snapshot,
            commands::storage::storage_status,
            commands::storage::storage_open_directory,
            commands::storage::android_storage_status,
            commands::logs::read_launcher_log,
            commands::storage::storage_preview,
            commands::storage::storage_apply,
            commands::storage::storage_cancel,
            commands::storage::storage_usage_snapshot,
            commands::storage::storage_scan_start,
            commands::storage::storage_scan_cancel,
            commands::storage::storage_clean,
            commands::levi_preferences::levi_preferences_read,
            commands::levi_preferences::levi_preferences_select_versions,
            commands::kernel::debug_log,
            commands::imports::imports_pick,
            commands::imports::imports_pending,
            commands::imports::imports_drop,
            commands::imports::imports_cancel,
            commands::bepack::bepack_pack_preview,
            commands::bepack::bepack_pack_submit,
            commands::bepack::bepack_jobs,
            commands::bepack::bepack_job_cancel,
            commands::bepack::bepack_job_retry,
            commands::bepack::bepack_job_remove,
            commands::bepack::bepack_content_retry,
            commands::bepack::bepack_check_update,
            commands::bepack::bepack_instance,
            commands::imports::imports_commit,
            commands::game_dependencies::game_dependencies_probe,
            commands::game_dependencies::game_dependencies_install,
            commands::settings::settings_module_register,
            commands::settings::settings_module_unregister,
            commands::settings::settings_module_get,
            commands::settings::settings_module_set,
            commands::settings::settings_all,
            commands::settings::settings_get,
            commands::settings::settings_set,
            commands::settings::settings_set_many,
            commands::wallpaper::wallpaper_status,
            commands::wallpaper::wallpaper_choose,
            commands::wallpaper::wallpaper_import,
            commands::wallpaper::wallpaper_open,
            commands::wallpaper::wallpaper_clear,
            commands::wallpaper::wallpaper_next,
            commands::translation::translation_routing,
            commands::translation::translation_providers,
            commands::translation::translation_config,
            commands::translation::translation_save_config,
            commands::translation::translation_translate,
            commands::translation::translation_cancel,
            commands::translation::translation_clear_cache,
            commands::translation::translation_test,
            commands::llm::llm_list_models,
            commands::llm::llm_add_model,
            commands::llm::llm_update_model,
            commands::llm::llm_remove_model,
            commands::llm::llm_set_api_key,
            commands::llm::llm_clear_api_key,
            commands::i18n::i18n_catalog,
            commands::i18n::i18n_supported_locales,
            commands::i18n::i18n_current_locale,
            commands::i18n::i18n_set_locale,
            commands::theme::theme_snapshot,
            commands::theme::theme_set_mode,
            commands::theme::theme_set_accent,
            commands::tips::tips_next,
            commands::tips::tips_keys,
            commands::github_proxy::github_proxy_snapshot,
            commands::github_proxy::github_proxy_set_enabled,
            commands::github_proxy::github_proxy_set_mode,
            commands::github_proxy::github_proxy_set_selected,
            commands::github_proxy::github_proxy_add_custom,
            commands::github_proxy::github_proxy_remove_custom,
            commands::github_proxy::github_proxy_probe,
            commands::github_proxy::github_proxy_cancel_probe,
            commands::download::download_enqueue,
            commands::download::download_tasks,
            commands::download::download_task,
            commands::download::download_pause,
            commands::download::download_resume,
            commands::download::download_cancel,
            commands::download::download_retry,
            commands::download::download_remove,
            commands::download::download_clear_history,
            commands::download::download_reveal,
            commands::download::download_pause_all,
            commands::download::download_resume_all,
            commands::download::download_concurrency,
            commands::download::download_set_concurrency,
            commands::account::account_current,
            commands::account::account_list,
            commands::account::account_select,
            commands::account::account_remove,
            #[cfg(windows)]
            commands::account::account_windows_system_probe,
            #[cfg(windows)]
            commands::account::account_windows_xbox_selection,
            #[cfg(windows)]
            commands::account::account_windows_avatar_preview,
            #[cfg(windows)]
            commands::account::account_windows_select_xbox,
            #[cfg(windows)]
            commands::account::account_windows_store_status,
            #[cfg(windows)]
            commands::account::account_windows_retry_store,
            commands::account::account_begin_login,
            commands::account::account_begin_web_login,
            commands::account::account_open_login_page,
            commands::account::account_cancel_login,
            commands::account::account_wam_sign_in,
            commands::account::account_logout,
            commands::account::account_refresh,
            commands::account::account_credentials,
        commands::account::account_refresh_avatar,
            commands::updater::updater_check,
            commands::updater::updater_download,
            commands::updater::updater_cancel,
            commands::updater::updater_install,
            commands::updater::updater_status,
            commands::modules::modules_list,
            commands::modules::modules_set_enabled,
            commands::modules::modules_runtime_reload,
            // 模块隔离：权限授权与越权留痕
            commands::modules::sandbox_permissions,
            commands::modules::sandbox_grants,
            commands::modules::sandbox_violations,
            commands::modules::sandbox_grant,
            commands::modules::sandbox_revoke_permission,
            commands::modules::sandbox_revoke,
            // 附加模块：已解包目录扫描与卸载（安装后仍需重启装载，见 cgl-libs.md 3.5 G5）
            commands::modules::modules_installed_addons,
            commands::modules::modules_uninstall,
            // 附加模块：安装链路 + 前端入口清单 + 后端命令分发
            commands::modules::modules_install,
            commands::modules::modules_market_install_start,
            commands::modules::modules_market_install_jobs,
            commands::modules::modules_market_install_cancel,
            commands::modules::modules_market_install_retry,
            commands::modules::modules_market_install_remove,
            commands::modules::modules_market_install_clear,
            commands::modules::modules_import_local,
            commands::modules::modules_frontends,
            commands::modules::module_frontend_capability,
            commands::native_backend::module_native_activate,
            commands::native_backend::module_native_call,
            commands::native_backend::module_native_cancel,
            commands::native_backend::module_native_deactivate,
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            commands::native_backend::module_v5_prepare,
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            commands::native_backend::module_v5_publish,
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            commands::native_backend::module_v5_dispose,
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            commands::native_backend::module_v5_call,
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            commands::native_backend::module_v5_cancel,
            commands::native_grants::native_select_scope,
            commands::native_grants::native_list_workspaces,
            commands::native_grants::native_revoke_scope,
            commands::native_grants::native_open_browser,
            commands::native_grants::native_credential_status,
            commands::native_grants::native_set_credential,
            commands::native_grants::native_delete_credential,
            commands::modules::module_invoke,
            commands::intents::intents_request,
            commands::intents::intents_declared,
            // 元数据（cgl-libs）：索引状态 / 刷新 / 远端模块列表
            commands::registry::registry_status,
            commands::registry::registry_refresh,
            commands::registry::registry_modules,
            // 内容下载模块（content-download）
            commands::content_download::content_download_list,
            commands::content_download::content_download_tags,
            commands::content_download::content_download_detail,
            commands::content_download::content_download_file_stats,
            commands::content_download::content_download_readme,
            commands::content_download::content_download_repository_document,
            commands::content_download::content_download_game_versions,
            commands::content_download::content_download_arke_status,
            commands::content_download::content_download_plan,
            commands::content_download::content_download_download,
            commands::content_download::content_download_records,
            commands::content_download::content_download_record_remove,
            commands::content_download::content_download_records_clear,
            commands::content_download::content_download_lip_env,
            commands::content_download::content_download_lip_install,
            commands::content_download::content_download_lip_cancel,
            // 开始页模块（home）
            commands::home::home_versions_list,
            commands::home::home_versions_root,
            commands::home::home_version_get,
            commands::home::home_levilamina_options,
            commands::home::home_levilamina_install,
            commands::home::home_version_save_meta,
            commands::home::home_version_rename,
            commands::home::home_version_delete,
            commands::home::home_launch,
            commands::home::home_connect_server,
            commands::home::home_launch_world,
            #[cfg(all(windows, target_arch = "x86_64"))]
            commands::home::game_session_launch,
            #[cfg(all(windows, target_arch = "x86_64"))]
            commands::home::game_session_list,
            #[cfg(all(windows, target_arch = "x86_64"))]
            commands::home::game_session_stop,
            #[cfg(not(target_os = "android"))]
            commands::home::home_game_running,
            #[cfg(not(target_os = "android"))]
            commands::home::home_game_kill,
            commands::home::home_launch_file_state,
            commands::home::home_launch_file_restore,
            commands::home::home_launch_backup_delete,
            commands::home::home_preload_summary,
            commands::home::home_logo_set,
            commands::home::home_logo_remove,
            commands::home::home_content_list,
            commands::home::home_dashboard_entries,
            commands::home::home_content_set_enabled,
            commands::home::home_content_remove,
            commands::home::home_content_export,
            commands::home::home_content_preview,
            commands::home::home_content_open_folder,
            commands::home::android_native_modules_list,
            commands::home::android_native_modules_set_enabled,
            commands::home::android_native_modules_remove,
            commands::home::home_mods_list,
            #[cfg(windows)]
            commands::home::home_pc_mods_updates,
            #[cfg(windows)]
            commands::home::home_pc_mods_plan,
            #[cfg(windows)]
            commands::home::home_pc_mods_apply,
            commands::home::home_mods_updates,
            commands::home::home_mods_import_zip,
            commands::home::home_mods_import_dll,
            commands::home::home_mods_set_enabled,
            commands::home::home_mods_remove,
            commands::home::home_mods_set_enabled_many,
            commands::home::home_mods_remove_many,
            commands::home::home_mods_apply_updates,
            commands::home::home_mods_save_manifest,
            commands::home::home_mods_open_folder,
            commands::home::home_version_open_dir,
            commands::home::home_clients_list,
            commands::home::home_client_catalog,
            commands::home::home_client_install,
            commands::home::home_client_import,
            commands::home::home_client_delete,
            commands::home::home_client_set_inject_delay,
            commands::home::home_client_reinject,
            // 开始页小组件：游玩时长与陪伴时间（数据源 PlaytimeService）
            commands::home::home_playtime_sessions,
            commands::home::home_playtime_companion,
            // 游戏下载模块（game-download）
            commands::game_download::game_download_manifest,
            commands::game_download::game_download_loaders,
            commands::game_download::game_download_instance_suggest,
            commands::game_download::game_download_instance_check,
            commands::game_download::game_download_install,
            commands::game_download::game_download_retry,
            commands::game_download::game_download_retry_version,
            commands::game_download::game_download_resume_pending,
            commands::game_download::game_download_cancel,
            commands::game_download::game_download_task_bindings,
            commands::game_download::game_download_import_apk,
            commands::game_download::game_download_backup_instance,
            commands::game_download::game_download_import_progress,
            commands::game_download::game_download_cancel_apk_import,
            commands::game_download::game_download_prepare_apk_import,
            commands::game_download::game_download_discard_apk_import,
            // 安卓游戏宿主（所有平台注册，桌面端返回 None）
            commands::game_download::android_game_take_exit,
            commands::game_download::android_apk_pick_result,
            commands::game_download::android_apk_pick_progress,
            commands::game_download::android_apk_cancel_pick,
            // 实例加载器（LeviLamina 客户端 workspace）
            commands::loader::loader_status,
            commands::loader::loader_versions,
            commands::loader::loader_install,
            commands::loader::loader_uninstall,
            commands::loader::loader_recover,
            commands::loader::loader_jobs,
            commands::loader::loader_job_submit,
            commands::loader::loader_job_cancel,
            commands::loader::loader_job_retry,
            commands::loader::loader_job_remove,
            commands::loader::loader_job_clear,
            // Google Play 正版下载（Android）
            commands::play::play_account_status,
            commands::play::play_version_catalog,
            commands::play::play_sign_in,
            commands::play::play_sign_out,
            commands::play::play_details,
            commands::play::play_downloaded,
            commands::play::play_download,
            commands::play::play_download_version,
            commands::play::play_cancel_download,
            commands::play::play_delete_download,
            commands::play::play_install,
            commands::play::play_account_snapshot,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                services::telemetry::stop();
                #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
                if let Some(generations) = app.try_state::<registry::native_backend::v5::ExtensionGenerations>() {
                    generations.shutdown(app);
                }
                if let Some(native) = app.try_state::<registry::native_backend::NativeBackends>() {
                    native.shutdown();
                }
                if let Some(kernel) = app.try_state::<KernelContext>() {
                    kernel.modules().shutdown(kernel.inner());
                }
            }
        });
}
