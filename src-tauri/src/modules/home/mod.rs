//! 开始页模块（`home`）：启动游戏、版本清单管理、版本设置、内容管理。
//!
//! 联动（经内核中介）：
//! - 声明意图 `expose.version`（向其他模块提供版本列表）、`launch.game`（触发启动游戏）；
//! - 订阅事件 `version.installed` / `version.removed`（安装 / 删除后前端据此刷新清单）；
//! - 发布事件 `version.removed`（删除版本时广播）、`game.launched`（启动成功后广播）。

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::KernelError;
use crate::registry::events::Subscription;
use crate::registry::intents::IntentHandler;
use crate::registry::modules::Module;
use crate::services::lip_install;
use crate::services::loader_catalog;
use crate::state::KernelContext;

pub mod content;
#[cfg(windows)]
pub(crate) mod compat_directory;
#[cfg(windows)]
mod compat_launch;
use crate::services::instance_compatibility as compatibility;
/// 默认模式列表区：跨实例的世界与外部服务器扫描。
pub mod dashboard;
/// 账户—profile 一致性检查（启动前诊断，防止静默恢复别人的账户）。
pub mod account_check;
/// 第三方客户端库：导入、存储、选择与注入编排。
pub mod client;
pub mod client_catalog;
pub mod client_compatibility;
/// 注入编排：hook DLL 落位 + 导入表改写 + 原始文件备份与还原。
pub mod inject;
/// 挂起启动 + 远程线程注入：游戏 exe 不改一个字节。
///
/// 纯 Windows（`WriteProcessMemory` / `CreateRemoteThread`），非 Windows 目标
/// 不编译。
#[cfg(windows)]
pub mod injector;
#[cfg(all(windows, target_arch = "x86_64"))]
mod managed_transport;
/// 实例隔离与版本硬规则的唯一事实源（数据目录布局、编辑器门槛）。
use crate::services::instance_layout as isolate;
/// 登录态导入：把本机已登录的 Microsoft 帐户痕迹写进新实例 profile。
///
/// 空 profile 上游戏自身的交互式登录在当前环境走不通（零网络请求、永远
/// 「登录中」），所以新建实例必须是「第一次启动就已登录」。
pub mod login_state;
/// 实例登录态继承：只从一手来源取，绝不搬运路径绑定文件。
///
/// 官方 Store 数据可以整份 options.txt 继承；同版本根的其它实例只合并三行
/// 登录键，且带继承标记的复制品不再作为来源。`.ent`、`premium_cache`、
/// `XblProfileCache`、`minecraftpe` 缓存一律不搬。
pub mod inherit;
pub mod launch;
use crate::services::instance_metadata as meta;
pub mod mods;
/// 启动后监控：确认成功、区分失败原因、观察生命周期。
pub mod monitor;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod game_sessions;
/// 预加载清单生成（`copper-preload.json`）。
pub mod preload;
/// 窗口：游戏窗口呈现判定 + 启动器窗口行为。
pub mod window;
/// UWP 实例启动：松散注册 → 包数据目录重定向 → 系统激活。
pub mod uwp_launch;

use meta::VersionMeta;

/// 模块唯一标识。
pub const MODULE_ID: &str = "home";

pub use crate::services::instance_query::VersionView;
use crate::services::instance_query::{self, to_view};

/// 版本设置部分更新（仅覆盖提供的字段）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct VersionMetaUpdate {
    pub enable_isolation: Option<bool>,
    pub enable_editor_mode: Option<bool>,
    pub enable_console: Option<bool>,
    pub use_copper_account: Option<bool>,
    pub show_mod_panel: Option<bool>,
    pub reset_mod_panel: Option<bool>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub group: Option<String>,
    /// 实例模式切换。
    pub mode: Option<String>,
    /// 客户端库记录 id；空串表示清除。
    pub client_id: Option<String>,
    /// 旧版客户端 DLL 路径；空串表示清除（已弃用）。
    pub client_dll: Option<String>,
    pub launch_args: Option<String>,
    pub env_vars: Option<String>,
}

/// 版本设置中「打开目录」快捷方式的目标目录种类。
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenDirKind {
    /// 版本目录（`<versions>/<name>`）。
    Version,
    /// 模组目录（`<版本目录>/mods`）。
    Mods,
    /// 存档目录（玩家数据目录下的 `minecraftWorlds`）。
    Worlds,
    /// 已存在的真实截图目录。
    Screenshots,
}

/// 解析「打开目录」快捷方式的目标路径，`create` 为真时确保目录存在。
pub fn resolve_open_dir(
    kernel: &KernelContext,
    name: &str,
    kind: OpenDirKind,
    create: bool,
) -> Result<std::path::PathBuf, KernelError> {
    match kind {
        OpenDirKind::Version => {
            #[cfg(windows)]
            if compat_directory::is_id(name) {
                return Ok(compat_directory::resolve(kernel, name)?.path);
            }
            let dir = meta::resolve_version_dir(&kernel.versions_root(), name)?;
            if !dir.is_dir() {
                return Err(KernelError::InvalidArgument(format!("版本 `{name}` 不存在")));
            }
            Ok(dir)
        }
        OpenDirKind::Mods => mods::mods_dir(kernel, name, create),
        OpenDirKind::Worlds => content::worlds_dir(kernel, name, create),
        OpenDirKind::Screenshots => content::existing_screenshots_dir(kernel, name),
    }
}

/// 开始页模块实例。
pub struct HomeModule {
    /// 事件订阅句柄（stop 时退订）。
    subs: Mutex<Vec<Subscription>>,
}

impl Default for HomeModule {
    fn default() -> Self {
        Self::new()
    }
}

impl HomeModule {
    pub fn new() -> Self {
        Self {
            subs: Mutex::new(Vec::new()),
        }
    }

    pub fn list_versions(kernel: &KernelContext) -> Vec<VersionView> {
        let versions = instance_query::list_versions(&kernel.versions_root());
        #[cfg(windows)]
        return versions.into_iter().chain(compat_directory::list(kernel)).collect();
        #[cfg(not(windows))]
        versions
    }

    pub fn get_version(kernel: &KernelContext, name: &str) -> Result<VersionView, KernelError> {
        #[cfg(windows)]
        if compat_directory::is_id(name) {
            return Ok(compat_directory::resolve(kernel, name)?.view);
        }
        instance_query::get_version(&kernel.versions_root(), name)
    }

    /// 获取该游戏版本支持的 LeviLamina 版本。
    pub async fn levilamina_options(kernel: &KernelContext, name: &str) -> Result<Vec<loader_catalog::LoaderOption>, KernelError> {
        let dir = meta::resolve_version_dir(&kernel.versions_root(), name)?;
        let meta = VersionMeta::read(&dir).ok_or_else(|| KernelError::InvalidArgument(format!("版本 {} 不存在", name)))?;
        if meta.is_uwp() { return Err(KernelError::InvalidArgument("uwp_loader_unsupported".into())); }
        if compatibility::is_bound(&dir) { return Err(KernelError::InvalidArgument("compat_mode_unsupported".into())); }
        if launch::is_process_running_at_path(&launch::game_exe_path(&dir)) { return Err(KernelError::InvalidArgument("game_running".into())); }
        let catalog = loader_catalog::LoaderCatalog::load(&kernel.paths().cache_dir(), kernel.github_proxy()).await?;
        Ok(catalog.options_for(&meta.game_version))
    }

    /// 使用内置 LIP 引擎安装或更新 LeviLamina。
    pub async fn install_levilamina(kernel: &KernelContext, name: &str, version: &str) -> Result<VersionView, KernelError> {
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        let mut meta = VersionMeta::read(&dir).ok_or_else(|| KernelError::InvalidArgument(format!("版本 {} 不存在", name)))?;
        if meta.is_uwp() { return Err(KernelError::InvalidArgument("uwp_loader_unsupported".into())); }
        if compatibility::is_bound(&dir) { return Err(KernelError::InvalidArgument("compat_mode_unsupported".into())); }
        if launch::is_process_running_at_path(&launch::game_exe_path(&dir)) { return Err(KernelError::InvalidArgument("game_running".into())); }
        let selected = version.trim();
        if selected.is_empty() { return Err(KernelError::InvalidArgument("loader_version_required".into())); }
        let catalog = loader_catalog::LoaderCatalog::load(&kernel.paths().cache_dir(), kernel.github_proxy()).await?;
        if !catalog.options_for(&meta.game_version).iter().any(|option| option.version == selected) {
            return Err(KernelError::InvalidArgument("loader_version_incompatible".into()));
        }
        let engine = crate::services::lip_engine::Engine::new_with_proxy(
            crate::services::lip_engine::Environment::current(),
            kernel.paths().cache_dir().join("lip"),
            kernel.github_proxy().resolver(),
        )
        .map_err(|e| KernelError::InvalidArgument(format!("LIP: {}", e)))?;
        let sink = crate::services::lip_engine::Sink::new({
            let events = kernel.events().clone();
            let instance = name.to_owned();
            move |event| {
                let (stage, progress, detail) = match event {
                    crate::services::lip_engine::LipEvent::Stage(stage) => (stage.to_string(), None, None),
                    crate::services::lip_engine::LipEvent::Progress { item, percent } => ("download.stage.lip_installing".to_string(), percent, Some(item)),
                    crate::services::lip_engine::LipEvent::Log(text) => ("download.stage.lip_installing".to_string(), None, Some(text)),
                };
                events.publish("home.levilamina.progress", serde_json::json!({"name":instance,"stage":stage,"progress":progress,"detail":detail}));
            }
        });
        let cancel = crate::services::lip_engine::Cancel::new();
        let outcome = lip_install::install_resolved(&engine, loader_catalog::LEVILAMINA_CLIENT_PACKAGE_REF, selected, &dir, true, Some(&sink), &cancel).await;
        if !outcome.success { return Err(KernelError::InvalidArgument(outcome.stderr)); }
        meta.loader = Some(selected.to_owned());
        meta.mode = Some("levi".to_string());
        isolate::enforce_isolation(&mut meta);
        VersionMeta::write(&dir, &meta)?;
        Ok(to_view(&root, meta))
    }

    /// 部分更新版本设置。
    pub fn save_meta(
        kernel: &KernelContext,
        name: &str,
        update: &VersionMetaUpdate,
    ) -> Result<VersionView, KernelError> {
        #[cfg(windows)]
        if compat_directory::is_id(name) {
            compat_directory::resolve(kernel, name)?.save(update)?;
            return Self::get_version(kernel, name);
        }
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        let mut meta = VersionMeta::read(&dir)
            .ok_or_else(|| KernelError::InvalidArgument(format!("版本 `{name}` 不存在")))?;
        if compatibility::is_bound(&dir) {
            let VersionMetaUpdate { use_copper_account: Some(enabled), enable_isolation: None, enable_editor_mode: None, enable_console: None,
                show_mod_panel: None, reset_mod_panel: None, notes: None, tags: None, group: None, mode: None, client_id: None, client_dll: None, launch_args: None, env_vars: None } = update
            else { return Err(KernelError::InvalidArgument("compat_mode_unsupported".into())); };
            if !meta.supports_copper_account() {
                return Err(KernelError::InvalidArgument("copper_account_unsupported".into()));
            }
            meta.use_copper_account = Some(*enabled);
            VersionMeta::write(&dir, &meta)?;
            return Ok(to_view(&root, meta));
        }
        let valid_label = |label: &str| label.len() <= 128 && !label.chars().any(char::is_control);
        if update.notes.as_ref().is_some_and(|notes| notes.len() > 8192 || notes.contains('\0'))
            || update.group.as_ref().is_some_and(|group| !valid_label(group))
            || update.tags.as_ref().is_some_and(|tags| tags.len() > 64 || tags.iter().any(|tag| tag.trim().is_empty() || !valid_label(tag)))
        {
            return Err(KernelError::InvalidArgument("Invalid instance notes, tags or group".into()));
        }
        if let Some(value) = &update.notes { meta.notes.clone_from(value); }
        if let Some(value) = &update.tags { meta.tags.clone_from(value); }
        if let Some(value) = &update.group { meta.group.clone_from(value); }
        if let Some(v) = update.enable_editor_mode {
            meta.enable_editor_mode = v;
        }
        if let Some(v) = update.enable_console {
            meta.enable_console = v;
        }
        if let Some(v) = update.use_copper_account {
            if !meta.supports_copper_account() {
                return Err(KernelError::InvalidArgument("copper_account_unsupported".into()));
            }
            meta.use_copper_account = Some(v);
        }
        if let Some(v) = &update.launch_args {
            meta.launch_args = v.clone();
        }
        if update.show_mod_panel.is_some() || update.reset_mod_panel == Some(true) {
            let android = meta.android.as_mut().ok_or_else(|| KernelError::InvalidArgument("android_mod_panel_unsupported".into()))?;
            android.update_mod_panel(update.show_mod_panel, update.reset_mod_panel == Some(true));
        }
        if let Some(v) = &update.env_vars {
            meta.env_vars = v.clone();
        }
        if let Some(v) = &update.mode {
            if !matches!(v.as_str(), "original" | "levi" | "client") {
                return Err(KernelError::InvalidArgument(format!("未知实例模式 `{v}`")));
            }
            meta.mode = Some(v.clone());
            // 切出客户端模式时清掉旧选择，避免下次切回来悄悄注入上次的客户端。
            if v != "client" {
                meta.client_id = None;
                meta.client_dll = None;
            }
        }
        if let Some(v) = &update.client_id {
            let trimmed = v.trim();
            meta.client_id = (!trimmed.is_empty()).then(|| trimmed.to_string());
        }
        if let Some(v) = &update.client_dll {
            let trimmed = v.trim();
            meta.client_dll = (!trimmed.is_empty()).then(|| trimmed.to_string());
        }
        // 隔离强制开启：无论元数据里写的是什么，落盘的都是 true。
        isolate::enforce_isolation(&mut meta);
        VersionMeta::write(&dir, &meta)?;
        Ok(to_view(&root, meta))
    }

    /// 重命名版本（目录 + 元数据）。
    pub fn rename_version(
        kernel: &KernelContext,
        old_name: &str,
        new_name: &str,
    ) -> Result<VersionView, KernelError> {
        let root = kernel.versions_root();
        let old_dir = meta::resolve_version_dir(&root, old_name)?;
        if compatibility::is_automatic(&old_dir){return Err(KernelError::InvalidArgument("compat_mode_unsupported".into()));}
        let new_name = new_name.trim();
        if new_name.is_empty() {
            return Err(KernelError::InvalidArgument("版本名不能为空".into()));
        }
        if !new_name.eq_ignore_ascii_case(old_name) {
            meta::validate_version_name(&root, new_name)?;
        }
        if launch::is_process_running_at_path(&launch::game_exe_path(&old_dir)) { return Err(KernelError::InvalidArgument("compat_game_running".into())); }
        let new_dir = root.join(new_name);
        if new_dir.exists() && new_dir != old_dir {
            return Err(KernelError::InvalidArgument("同名版本已存在".into()));
        }
        let mut meta = VersionMeta::read(&old_dir)
            .ok_or_else(|| KernelError::InvalidArgument(format!("版本 `{old_name}` 不存在")))?;
        let _package_operation = if old_dir != new_dir && meta.is_uwp() {
            let guard = uwp_launch::package_operation()?;
            uwp_launch::cleanup(&old_dir, &meta)?;
            Some(guard)
        } else { None };
        if old_dir != new_dir {
            std::fs::rename(&old_dir, &new_dir)?;
        }
        meta.name = new_name.to_string();
        VersionMeta::write(&new_dir, &meta)?;
        Ok(to_view(&root, meta))
    }

    /// 删除版本（游戏运行中拒绝；成功后广播 `version.removed`）。
    ///
    /// UWP 实例在删目录**之前**必须先注销包并断开数据目录连接点：
    /// 注册记录指向的就是这个目录，目录没了而注册还在，此后该包族的任何
    /// 注册 / 激活都会以 0x80073CFB 一类错误收场（见 `home::uwp_launch::cleanup`）。
    pub fn delete_version(kernel: &KernelContext, name: &str) -> Result<(), KernelError> {
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        if !dir.exists() {
            return Err(KernelError::InvalidArgument(format!("版本 `{name}` 不存在")));
        }
        if compatibility::is_automatic(&dir){return Err(KernelError::InvalidArgument("compat_mode_unsupported".into()));}
        let exe = launch::game_exe_path(&dir);
        if launch::is_process_running_at_path(&exe) {
            return Err(KernelError::InvalidArgument("游戏运行中，无法删除".into()));
        }
        let _package_operation = if let Some(meta) = VersionMeta::read(&dir).filter(|meta| meta.is_uwp()) {
            let guard = uwp_launch::package_operation()?;
            uwp_launch::cleanup(&dir, &meta)?;
            Some(guard)
        } else { None };
        if compatibility::is_bound(&dir) { compatibility::detach(&dir)?; } else { std::fs::remove_dir_all(&dir)?; }
        kernel
            .events()
            .publish("version.removed", serde_json::json!({ "name": name }));
        Ok(())
    }

    /// 启动游戏（前端入口；意图 `launch.game` 也走此逻辑）。
    pub fn launch(
        kernel: &KernelContext,
        name: &str,
    ) -> Result<launch::LaunchOutcome, KernelError> {
        #[cfg(windows)]
        if let Some(start) = Self::prepare_direct_launch(kernel, name, Vec::new())? { return start(); }
        launch::launch_game(&launch::LaunchCtx::from_kernel(kernel), name, true)
    }

    #[cfg(windows)]
    pub(crate) fn prepare_direct_launch(kernel: &KernelContext, name: &str, args: Vec<String>) -> Result<Option<impl FnOnce() -> Result<launch::LaunchOutcome, KernelError> + Send>, KernelError> {
        if !compat_directory::is_id(name) { return Ok(None); }
        launch::validate_extra_args(&args)?;
        let mut instance = compat_directory::resolve(kernel, name)?;
        instance.args.extend(args);
        let ctx = launch::LaunchCtx::from_kernel(kernel);
        Ok(Some(move || compat_launch::start(&ctx, instance)))
    }

    /// 该版本的游戏进程是否在运行（开始页按钮形态的依据）。
    pub fn game_running(kernel: &KernelContext, name: &str) -> Result<bool, KernelError> {
        #[cfg(windows)]
        if compat_directory::is_id(name) {
            let dir = compat_directory::resolve(kernel, name)?.path;
            return Ok(launch::is_process_running_at_path(&dir.join(launch::GAME_EXE)));
        }
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        let exe = launch::game_exe_path(&dir);
        let running = launch::is_process_running_at_path(&exe);
        if running {
            #[cfg(all(windows, target_arch = "x86_64"))]
            if game_sessions::tracked(&dir) { return Ok(true); }
            monitor::observe_running(kernel.events(), kernel.runtime(), name, dir, exe);
        }
        Ok(running)
    }

    /// 结束该版本运行中的游戏进程，返回结束的进程数。
    pub fn kill_game(kernel: &KernelContext, name: &str) -> Result<usize, KernelError> {
        #[cfg(windows)]
        if compat_directory::is_id(name) {
            let dir = compat_directory::resolve(kernel, name)?.path;
            return launch::terminate_process_at_path(&dir.join(launch::GAME_EXE));
        }
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            if let Some(result) = game_sessions::stop_tracked(&dir) { return result; }
            if !crate::services::instance_compatibility::is_bound(&dir)
                && meta::VersionMeta::read(&dir).is_some_and(|m| !m.is_uwp() && m.android.is_none())
            {
                return if launch::is_process_running_at_path(&launch::game_exe_path(&dir)) {
                    Err(KernelError::InvalidArgument("session_not_controllable".into()))
                } else { Ok(0) };
            }
        }
        launch::terminate_process_at_path(&launch::game_exe_path(&dir))
    }

    /// 启动文件状态（hook 是否落位、导入是否生效、原始备份是否存在）。
    pub fn launch_file_state(kernel: &KernelContext, name: &str) -> Result<inject::LaunchFileState, KernelError> {
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        let meta = VersionMeta::read(&dir)
            .ok_or_else(|| KernelError::InvalidArgument(format!("版本 `{name}` 不存在")))?;
        Ok(inject::launch_file_state(
            &dir,
            &launch::game_exe_path(&dir),
            &meta,
        ))
    }

    /// 还原未注入的原始启动文件。
    pub fn restore_launch_file(kernel: &KernelContext, name: &str) -> Result<(), KernelError> {
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        let exe = launch::game_exe_path(&dir);
        if launch::is_process_running_at_path(&exe) {
            return Err(KernelError::InvalidArgument("游戏运行中，无法还原启动文件".into()));
        }
        if compatibility::is_bound(&dir) { return Err(KernelError::InvalidArgument("compat_mode_unsupported".into())); }
        inject::restore_original(&exe)
    }

    /// 删除原始启动文件备份（释放磁盘）。
    pub fn delete_launch_backup(kernel: &KernelContext, name: &str) -> Result<(), KernelError> {
        let root = kernel.versions_root();
        let dir = meta::resolve_version_dir(&root, name)?;
        if compatibility::is_bound(&dir) { return Err(KernelError::InvalidArgument("compat_mode_unsupported".into())); }
        inject::delete_backup(&launch::game_exe_path(&dir))
    }

    /// 预加载清单探测摘要（版本设置页展示「将要加载什么」）。
    pub fn preload_summary(kernel: &KernelContext, name: &str) -> Result<preload::PreloadSummary, KernelError> {
        let dir = meta::resolve_version_dir(&kernel.versions_root(), name)?;
        Ok(preload::detect_at(&dir))
    }
}

impl Module for HomeModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    /// 内置模块无独立版本事实源，跟随内核 crate 版本发布（见 cgl-libs.md 3.5 G2）。
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn init(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        // 客户端库 schema：与开始页模块同作用域，卸载版本不牵动客户端记录。
        kernel
            .db()
            .migrate_scope("module:home", client::MIGRATIONS)?;

        // i18n：注册模块语言包（数据源在前端目录，后端 include_str 同源）。
        kernel.i18n().register_module_pack(
            "home",
            "zh-CN",
            serde_json::from_str(include_str!(
                "../../../../frontend/src/modules/home/locales/zh-CN.json"
            ))?,
        )?;
        kernel.i18n().register_module_pack(
            "home",
            "en-US",
            serde_json::from_str(include_str!(
                "../../../../frontend/src/modules/home/locales/en-US.json"
            ))?,
        )?;

        // 意图：expose.version —— 向其他模块提供版本列表。
        let paths = kernel.paths().clone();
        let settings = kernel.settings().clone();
        let expose_handler: IntentHandler = Arc::new(move |_payload| {
            let metas = meta::scan_versions(&paths.versions_root(&settings));
            let list: Vec<Value> = metas
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "name": m.name,
                        "game_version": m.game_version,
                        "type": m.version_type,
                        "registered": m.registered,
                    })
                })
                .collect();
            Ok(Value::Array(list))
        });
        kernel.intents().declare("expose.version", MODULE_ID, expose_handler)?;

        // 意图：launch.game —— 供其他模块触发启动游戏。
        let ctx = launch::LaunchCtx::from_kernel(kernel);
        let launch_handler: IntentHandler = Arc::new(move |payload| {
            let name = payload
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| KernelError::InvalidArgument("缺少版本名".into()))?;
            launch::launch_game(&ctx, name, true)?;
            Ok(serde_json::json!({ "ok": true }))
        });
        kernel.intents().declare("launch.game", MODULE_ID, launch_handler)?;

        // 订阅：版本安装 / 删除事件（游戏下载模块发布）。清单实时扫描，
        // 前端监听同名事件即可自动刷新；此处订阅验证链路并留扩展点。
        let sub_a = kernel.events().subscribe("version.installed", |name, payload| {
            log::info!("[home] event {name}: {payload}");
        });
        let sub_b = kernel.events().subscribe("version.removed", |name, payload| {
            log::info!("[home] event {name}: {payload}");
        });
        // 游戏目录变更 → 广播版本清单变更，前端各版本页据此重扫。
        let events = kernel.events().clone();
        let sub_c = kernel.events().subscribe("settings.changed", move |_name, payload| {
            if let Some(v) = payload.get("game.directory") {
                events.publish(
                    "versions.changed",
                    serde_json::json!({ "gameDirectory": v }),
                );
            }
            #[cfg(windows)]
            if payload.get("game.compat_levi_directory").is_some() || payload.get("game.compat_bb_directory").is_some() {
                events.publish("versions.changed", serde_json::json!({}));
            }
        });
        *self.subs.lock().unwrap() = vec![sub_a, sub_b, sub_c];
        Ok(())
    }

    fn start(&self, _kernel: &KernelContext) -> Result<(), KernelError> {
        Ok(())
    }

    fn stop(&self, kernel: &KernelContext) -> Result<(), KernelError> {
        for sub in self.subs.lock().unwrap().drain(..) {
            kernel.events().unsubscribe(sub);
        }
        kernel.intents().withdraw(MODULE_ID);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_meta_mutates_only_given_fields() {
        let update = VersionMetaUpdate {
            launch_args: Some("-x".into()),
            ..Default::default()
        };
        let mut meta = VersionMeta {
            name: "t".into(),
            enable_editor_mode: true,
            ..Default::default()
        };
        if let Some(v) = &update.launch_args {
            meta.launch_args = v.clone();
        }
        assert_eq!(meta.launch_args, "-x");
        // 未提供的字段保持不变
        assert!(meta.enable_editor_mode);
        assert!(!meta.enable_console);
    }

    /// 隔离强制开启：即便元数据里是 false，落盘前也必须被归一为 true。
    #[test]
    fn saving_meta_forces_isolation_on() {
        let mut meta = VersionMeta {
            name: "t".into(),
            enable_isolation: false,
            ..Default::default()
        };
        assert!(isolate::enforce_isolation(&mut meta));
        assert!(meta.enable_isolation);
    }

    /// 视图恒报隔离开启，且带上加载器与编辑器门槛。
    #[test]
    fn view_reports_isolation_loader_and_editor_support() {
        let view = to_view(
            std::path::Path::new("D:/v"),
            VersionMeta {
                name: "t".into(),
                game_version: "1.21.40.10".into(),
                version_type: "release".into(),
                enable_isolation: false,
                loader: Some("0.16.2".into()),
                ..Default::default()
            },
        );
        // 元数据写的是 false，对外仍然是 true
        assert!(view.enable_isolation);
        assert_eq!(view.loader.as_deref(), Some("0.16.2"));
        // 1.21.40 低于正式版编辑器门槛 1.21.50
        assert!(!view.editor_supported);

        let preview = to_view(
            std::path::Path::new("D:/v"),
            VersionMeta {
                name: "t".into(),
                game_version: "1.19.80.20".into(),
                version_type: "preview".into(),
                ..Default::default()
            },
        );
        assert!(preview.editor_supported);
    }
}
