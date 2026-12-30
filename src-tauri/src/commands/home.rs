//! 开始页模块命令：版本清单 / 设置 / 启动 / 内容管理 / 模组管理。
//!
//! 所有命令经内核上下文访问 home 模块业务逻辑，错误统一映射为 `CommandError`。

use tauri::State;

use crate::commands::into_command_error;
use crate::error::{CommandResult, KernelError};
use crate::modules::home::client;
use crate::modules::home::client_catalog;
use crate::modules::home::content;
use crate::modules::home::dashboard;
use crate::modules::home::launch::LaunchOutcome;
use crate::modules::home::mods;
use crate::modules::home::{OpenDirKind, VersionMetaUpdate, VersionView};
use crate::services::instance_metadata as meta;
use crate::services::playtime::{CompanionInfo, PlaySession};
use crate::services::telemetry::{try_report_kernel, ErrorCode, Stage};
use crate::state::KernelContext;

use super::mod_market;

/// 版本清单。
#[tauri::command]
pub fn home_versions_list(kernel: State<'_, KernelContext>) -> CommandResult<Vec<VersionView>> {
    Ok(crate::modules::home::HomeModule::list_versions(kernel.inner()))
}

/// 查询当前游戏版本可用的 LeviLamina 版本。
#[tauri::command]
pub async fn home_levilamina_options(kernel: State<'_ , KernelContext>, name: String) -> CommandResult<Vec<crate::services::loader_catalog::LoaderOption>> {
    crate::modules::home::HomeModule::levilamina_options(kernel.inner(), &name).await.map_err(into_command_error)
}

/// 安装或更新 LeviLamina，并返回更新后的实例视图。
#[tauri::command]
pub async fn home_levilamina_install(kernel: State<'_ , KernelContext>, name: String, version: String) -> CommandResult<VersionView> {
    crate::modules::home::HomeModule::install_levilamina(kernel.inner(), &name, &version).await.map_err(into_command_error)
}

/// 当前解析的版本根目录（供前端显示实际游戏目录）。
#[tauri::command]
pub fn home_versions_root(kernel: State<'_, KernelContext>) -> CommandResult<String> {
    Ok(kernel
        .inner()
        .versions_root()
        .to_string_lossy()
        .into_owned())
}

/// 单个版本信息。
#[tauri::command]
pub fn home_version_get(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<VersionView> {
    crate::modules::home::HomeModule::get_version(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 部分更新版本设置（渲染龙 / 世界编辑器 / 启动参数等）。
#[tauri::command]
pub fn home_version_save_meta(
    kernel: State<'_, KernelContext>,
    name: String,
    update: VersionMetaUpdate,
) -> CommandResult<VersionView> {
    crate::modules::home::HomeModule::save_meta(kernel.inner(), &name, &update)
        .map_err(into_command_error)
}

/// 重命名版本。
#[tauri::command]
pub fn home_version_rename(
    kernel: State<'_, KernelContext>,
    old_name: String,
    new_name: String,
) -> CommandResult<VersionView> {
    crate::modules::home::HomeModule::rename_version(kernel.inner(), &old_name, &new_name)
        .map_err(into_command_error)
}

/// 删除版本（成功后广播 `version.removed`）。
#[tauri::command]
pub fn home_version_delete(kernel: State<'_, KernelContext>, name: String) -> CommandResult<()> {
    crate::modules::home::HomeModule::delete_version(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 启动游戏（成功后后台确认进程并广播 `game.launched` / `game.exited`）。
#[tauri::command]
pub async fn home_launch(kernel: State<'_, KernelContext>, name: String, login: Option<LaunchLogin>) -> CommandResult<LaunchOutcome> {
    #[cfg(windows)]
    if crate::modules::home::compat_directory::is_id(&name) && matches!(&login, Some(LaunchLogin::Managed { .. })) {
        return Err(into_command_error(KernelError::InvalidArgument("managed_session_disabled_or_unsupported".into())));
    }
    #[cfg(windows)]
    if let Some(start) = crate::modules::home::HomeModule::prepare_direct_launch(kernel.inner(), &name, Vec::new())
        .map_err(|error| launch_failure_at(Stage::DirectLaunch, error))?
    {
        return tauri::async_runtime::spawn_blocking(start).await
            .map_err(|e| into_command_error(KernelError::Module(e.to_string())))?
            .map_err(|error| launch_failure_at(Stage::DirectLaunch, error));
    }
    let ctx=crate::modules::home::launch::LaunchCtx::from_kernel(kernel.inner());
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    if matches!(&login, Some(LaunchLogin::Managed { .. })) {
        return Err(launch_failure(KernelError::InvalidArgument("managed_session_disabled_or_unsupported".into())));
    }
    tauri::async_runtime::spawn_blocking(move || crate::modules::home::launch::launch_game_request(&ctx, &name, true, None, Vec::new(),
        #[cfg(all(windows, target_arch = "x86_64"))] login,
    )).await.map_err(|e| into_command_error(KernelError::Module(e.to_string())))?.map_err(launch_failure)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub type LaunchLogin = crate::modules::home::game_sessions::Login;
#[cfg(not(all(windows, target_arch = "x86_64")))]
#[derive(serde::Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum LaunchLogin { System {}, Managed { account_id: String } }

fn launch_failure(error: KernelError) -> crate::error::CommandError {
    launch_failure_at(Stage::GameLaunch, error)
}

fn launch_failure_at(stage: Stage, error: KernelError) -> crate::error::CommandError {
    let code = match &error {
        KernelError::Cancelled(_) | KernelError::InvalidArgument(_) | KernelError::Conflict(_) => {
            return into_command_error(error);
        }
        KernelError::Io(_) => ErrorCode::GameLaunchIo,
        KernelError::Http(_) => ErrorCode::GameLaunchNetwork,
        _ => ErrorCode::GameLaunchFailed,
    };
    try_report_kernel(code, stage, &error);
    into_command_error(error)
}

/// 通过隔离启动链路快速进入服务器（仅 Windows GDK）。
#[tauri::command]
pub async fn home_connect_server(
    kernel: State<'_, KernelContext>,
    instance: String,
    address: String,
    port: u16,
) -> CommandResult<LaunchOutcome> {
    #[cfg(target_os = "windows")]
    {
        let target = crate::platform::launch::quick_play::quick_play_server_target(&address, port)
            .map_err(into_command_error)?;
        let ctx = crate::modules::home::launch::LaunchCtx::from_kernel(kernel.inner());
        return tauri::async_runtime::spawn_blocking(move || {
            crate::modules::home::launch::launch_game_with_quick_play(
                &ctx,
                &instance,
                true,
                Some(crate::modules::home::launch::QuickPlayTarget::Multiplayer(target)),
            )
        })
        .await
        .map_err(|e| into_command_error(KernelError::Module(e.to_string())))?
        .map_err(launch_failure);
    }
    #[cfg(target_os = "android")]
    {
        let target = crate::platform::launch::quick_play::quick_play_server_target(&address, port)
            .map_err(into_command_error)?;
        let ctx = crate::modules::home::launch::LaunchCtx::from_kernel(kernel.inner());
        return tauri::async_runtime::spawn_blocking(move || {
            crate::modules::home::launch::launch_game_with_quick_play(
                &ctx,
                &instance,
                true,
                Some(crate::modules::home::launch::QuickPlayTarget::Multiplayer(target)),
            )
        })
        .await
        .map_err(|e| into_command_error(KernelError::Module(e.to_string())))?
        .map_err(launch_failure);
    }
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    {
        let _ = (kernel, instance, address, port);
        Err(into_command_error(KernelError::InvalidArgument("当前平台不支持隔离快速进入服务器".into())))
    }
}

/// 通过隔离启动链路快速进入本地世界（Windows GDK 与 Android）。
#[tauri::command]
pub async fn home_launch_world(
    kernel: State<'_, KernelContext>,
    instance: String,
    world: String,
) -> CommandResult<LaunchOutcome> {
    #[cfg(target_os = "windows")]
    {
        let ctx = crate::modules::home::launch::LaunchCtx::from_kernel(kernel.inner());
        return tauri::async_runtime::spawn_blocking(move || {
            crate::modules::home::launch::launch_game_with_quick_play(
                &ctx,
                &instance,
                true,
                Some(crate::modules::home::launch::QuickPlayTarget::Singleplayer(world)),
            )
        })
        .await
        .map_err(|e| into_command_error(KernelError::Module(e.to_string())))?
        .map_err(launch_failure);
    }
    #[cfg(target_os = "android")]
    {
        let ctx = crate::modules::home::launch::LaunchCtx::from_kernel(kernel.inner());
        return tauri::async_runtime::spawn_blocking(move || {
            crate::modules::home::launch::launch_game_with_quick_play(
                &ctx,
                &instance,
                true,
                Some(crate::modules::home::launch::QuickPlayTarget::Singleplayer(world)),
            )
        })
        .await
        .map_err(|e| into_command_error(KernelError::Module(e.to_string())))?
        .map_err(launch_failure);
    }
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    {
        let _ = (kernel, instance, world);
        Err(into_command_error(KernelError::InvalidArgument("当前平台不支持隔离快速进入世界".into())))
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[tauri::command]
pub async fn game_session_launch(kernel: State<'_, KernelContext>, instance_id: String, login: crate::modules::home::game_sessions::Login) -> CommandResult<String> {
    let kernel = kernel.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let name = crate::registry::instance_source::managed_instance_name(&kernel, &instance_id)
            .map_err(|_| KernelError::InvalidArgument("instance_unavailable".into()))?;
        let ctx = crate::modules::home::launch::LaunchCtx::from_kernel(&kernel);
        crate::platform::launch::launch_session(&ctx, &name, &instance_id, login)
    }).await.map_err(|e| into_command_error(KernelError::Module(e.to_string())))?.map_err(launch_failure)
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[tauri::command]
pub async fn game_session_list(kernel: State<'_, KernelContext>) -> CommandResult<Vec<crate::modules::home::game_sessions::Snapshot>> {
    let kernel = kernel.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        use crate::modules::home::game_sessions;
        game_sessions::recover(&kernel);
        game_sessions::snapshots()
    }).await.map_err(|e| into_command_error(KernelError::Module(e.to_string())))
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[tauri::command]
pub fn game_session_stop(session_id: String, confirm_force: bool) -> CommandResult<()> {
    if !confirm_force { return Err(into_command_error(KernelError::InvalidArgument("force_confirmation_required".into()))); }
    crate::modules::home::game_sessions::stop(&session_id).map_err(into_command_error)
}

/// 该版本的游戏进程是否在运行（开始页「启动 / 退出」按钮形态的依据）。
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub fn home_game_running(kernel: State<'_, KernelContext>, name: String) -> CommandResult<bool> {
    crate::modules::home::HomeModule::game_running(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 结束该版本运行中的游戏进程，返回结束的进程数。
///
/// 不在此处广播 `game.exited`：状态只由进程监控广播，前端因此永远以
/// 真实进程状态为准，不会出现「按钮显示已退出但游戏还在跑」。
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub fn home_game_kill(kernel: State<'_, KernelContext>, name: String) -> CommandResult<usize> {
    crate::modules::home::HomeModule::kill_game(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 启动文件状态：hook DLL 是否落位、导入表是否已改写、原始备份是否存在。
#[tauri::command]
pub fn home_launch_file_state(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<crate::modules::home::inject::LaunchFileState> {
    crate::modules::home::HomeModule::launch_file_state(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 还原为未注入的原始启动文件。
#[tauri::command]
pub fn home_launch_file_restore(kernel: State<'_, KernelContext>, name: String) -> CommandResult<()> {
    crate::modules::home::HomeModule::restore_launch_file(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 删除原始启动文件备份。
#[tauri::command]
pub fn home_launch_backup_delete(kernel: State<'_, KernelContext>, name: String) -> CommandResult<()> {
    crate::modules::home::HomeModule::delete_launch_backup(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 预加载清单探测摘要（将要注入哪些原生 DLL）。
#[tauri::command]
pub fn home_preload_summary(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<crate::modules::home::preload::PreloadSummary> {
    crate::modules::home::HomeModule::preload_summary(kernel.inner(), &name)
        .map_err(into_command_error)
}

/// 保存版本图标（`data:image/png;base64,...`，前端已裁剪 256×256）。
#[tauri::command]
pub fn home_logo_set(
    kernel: State<'_, KernelContext>,
    name: String,
    data_url: String,
) -> CommandResult<()> {
    let dir = meta::resolve_version_dir(&kernel.inner().versions_root(), &name).map_err(into_command_error)?;
    meta::save_logo(&dir, &data_url).map_err(into_command_error)
}

/// 移除版本图标。
#[tauri::command]
pub fn home_logo_remove(kernel: State<'_, KernelContext>, name: String) -> CommandResult<()> {
    let dir = meta::resolve_version_dir(&kernel.inner().versions_root(), &name).map_err(into_command_error)?;
    meta::remove_logo(&dir).map_err(into_command_error)
}

/// 开始页默认模式：跨实例扫描本地世界与外部服务器。
#[tauri::command]
pub async fn home_dashboard_entries(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Vec<dashboard::DashboardEntry>> {
    let kernel = kernel.inner().clone();
    tauri::async_runtime::spawn_blocking(move || dashboard::entries(&kernel))
        .await
        .map_err(|error| into_command_error(KernelError::Module(error.to_string())))
}

/// 版本已加入资源清单。
#[tauri::command]
pub fn home_content_list(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<Vec<content::ContentItem>> {
    content::list_content(kernel.inner(), &name).map_err(into_command_error)
}

/// 启用 / 禁用内容条目。
#[tauri::command]
pub fn home_content_set_enabled(
    kernel: State<'_, KernelContext>,
    name: String,
    item_id: String,
    enabled: bool,
) -> CommandResult<()> {
    content::set_content_enabled(kernel.inner(), &name, &item_id, enabled)
        .map_err(into_command_error)
}

/// Export the selected resource through the native save picker.
#[tauri::command]
pub async fn home_content_export(
    app: tauri::AppHandle,
    kernel: State<'_, KernelContext>,
    name: String,
    item_id: String,
) -> CommandResult<bool> {
    content::export_content(&app, kernel.inner(), &name, &item_id)
        .await
        .map_err(into_command_error)
}

/// 删除内容条目。
#[tauri::command]
pub fn home_content_remove(
    kernel: State<'_, KernelContext>,
    name: String,
    item_id: String,
) -> CommandResult<()> {
    content::remove_content(kernel.inner(), &name, &item_id).map_err(into_command_error)
}

/// 读取内容条目预览图（data URL，没有图标时为 None）。
#[tauri::command]
pub fn home_content_preview(
    kernel: State<'_, KernelContext>,
    name: String,
    item_id: String,
) -> CommandResult<Option<String>> {
    content::content_preview(kernel.inner(), &name, &item_id).map_err(into_command_error)
}

/// 在文件管理器中定位内容条目。
#[tauri::command]
pub fn home_content_open_folder(
    kernel: State<'_, KernelContext>,
    name: String,
    item_id: String,
) -> CommandResult<String> {
    content::open_content_folder(kernel.inner(), &name, &item_id).map_err(into_command_error)
}

// ---------------------------------------------------------------- 客户端库（开始页模块内部）

/// 本地客户端列表（开始页模块 · 实例「管理客户端」页使用）。
#[tauri::command]
pub fn home_clients_list(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Vec<client::ClientView>> {
    client::ensure_supported().map_err(into_command_error)?;
    client::list(kernel.paths(), kernel.db()).map_err(into_command_error)
}

/// 查询官方客户端目录。目录只提供官方资产元数据，兼容性由 DLL 导入校验后确定。
#[tauri::command]
pub async fn home_client_catalog(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Vec<client_catalog::ClientCatalogEntry>> {
    client_catalog::list(&kernel.paths().data_dir(), kernel.github_proxy())
        .await
        .map_err(into_command_error)
}

/// 下载并导入官方客户端 DLL，复用本地导入器的 PE、大小和哈希校验。
#[tauri::command]
pub async fn home_client_install(
    kernel: State<'_, KernelContext>,
    id: String,
    name: Option<String>,
) -> CommandResult<client::ClientView> {
    client_catalog::install(
        kernel.paths(),
        kernel.db(),
        kernel.events(),
        kernel.github_proxy(),
        &id,
        name.as_deref(),
    )
    .await
    .map_err(into_command_error)
}

/// 导入客户端 DLL（落启动器数据目录 + 写库）。
#[tauri::command]
pub fn home_client_import(
    kernel: State<'_, KernelContext>,
    source_path: String,
    name: String,
) -> CommandResult<client::ClientView> {
    client::ensure_supported().map_err(into_command_error)?;
    client::import(
        kernel.paths(),
        kernel.db(),
        kernel.events(),
        &source_path,
        &name,
    )
    .map_err(into_command_error)
}

/// 删除客户端（记录 + 文件），并清掉实例里对它的引用。
#[tauri::command]
pub fn home_client_delete(kernel: State<'_, KernelContext>, id: String) -> CommandResult<()> {
    client::ensure_supported().map_err(into_command_error)?;
    client::remove(kernel.paths(), kernel.db(), kernel.events(), &id)
        .map_err(into_command_error)?;
    clear_client_references(&kernel.versions_root(), &id);
    Ok(())
}

/// 调整某个客户端的注入延迟（毫秒），返回更新后的记录。
///
/// 延迟按客户端保存：同一个 DLL 在不同实例里的初始化节奏一致，按实例存只会
/// 让用户以为「换个实例设置就丢了」。
#[tauri::command]
pub fn home_client_set_inject_delay(
    kernel: State<'_, KernelContext>,
    id: String,
    delay_ms: u64,
) -> CommandResult<client::ClientView> {
    client::ensure_supported().map_err(into_command_error)?;
    client::set_inject_delay(kernel.paths(), kernel.db(), kernel.events(), &id, delay_ms)
        .map_err(into_command_error)
}

/// 客户端删除后，把各实例里指向它的 client_id 清掉，避免留下悬空引用。
fn clear_client_references(versions_root: &std::path::Path, client_id: &str) {
    for mut version in meta::scan_versions(versions_root) {
        if version.client_id.as_deref() != Some(client_id) {
            continue;
        }
        version.client_id = None;
        version.client_dll = None;
        let dir = versions_root.join(&version.name);
        if let Err(error) = meta::VersionMeta::write(&dir, &version) {
            log::warn!(
                "[home/client] 清除实例 '{}' 的客户端引用失败: {error}",
                version.name
            );
        }
    }
}

/// 重新注入当前实例的客户端（仅客户端模式 + 游戏运行期间可用）。
///
/// 命令只投递任务，结果经 client.inject_result 事件回传：远程线程最长等 60s，
/// 不能让按钮卡在那里。
#[tauri::command]
pub fn home_client_reinject(kernel: State<'_, KernelContext>, name: String) -> CommandResult<()> {
    client::ensure_supported().map_err(into_command_error)?;
    let versions_root = kernel.versions_root();
    let dir = meta::resolve_version_dir(&versions_root, &name).map_err(into_command_error)?;
    let version = meta::VersionMeta::read(&dir)
        .ok_or_else(|| KernelError::InvalidArgument(format!("版本「{name}」不存在")))
        .map_err(into_command_error)?;
    client::reinject(
        kernel.paths(),
        kernel.db(),
        kernel.events().clone(),
        &name,
        &versions_root,
        version.mode.as_deref(),
        version.client_id.as_deref(),
    )
    .map_err(into_command_error)
}

/// 可更新的模组：只有来自内容目录、且目录里有更新版本的模组会出现在结果里。
///
/// 手动导入的 ZIP / DLL 没有来源信息，永远不会被判定为"可更新"。
#[tauri::command]
pub async fn home_mods_updates(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<Vec<mod_market::ModUpdateView>> {
    mod_market::check_updates(kernel.inner(), &name)
        .await
        .map_err(into_command_error)
}

#[cfg(windows)]
#[tauri::command]
pub async fn home_pc_mods_updates(kernel: State<'_, KernelContext>, name: String, force: bool, allow_prerelease: Option<bool>)
    -> CommandResult<super::pc_mod_updates::CheckResult> {
    super::pc_mod_updates::check(kernel.inner(), &name, force, allow_prerelease.unwrap_or(false)).await.map_err(into_command_error)
}

#[cfg(windows)]
#[tauri::command]
pub async fn home_pc_mods_plan(kernel: State<'_, KernelContext>, name: String, keys: Vec<String>,
    expected: std::collections::BTreeMap<String, String>, allow_prerelease: Option<bool>)
    -> CommandResult<super::pc_mod_updates::Preview> {
    super::pc_mod_updates::plan(kernel.inner(), &name, keys, expected, allow_prerelease.unwrap_or(false)).await.map_err(into_command_error)
}

#[cfg(windows)]
#[tauri::command]
pub async fn home_pc_mods_apply(kernel: State<'_, KernelContext>, name: String, token: String) -> CommandResult<()> {
    super::pc_mod_updates::apply(kernel.inner(), &name, &token).await.map_err(into_command_error)
}

// ---------------------------------------------------------------- 模组管理

/// 模组清单（附带缺少清单被跳过的目录数）。
#[tauri::command]
pub fn home_mods_list(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<mods::ModListResult> {
    mod_market::list_mods(kernel.inner(), &name).map_err(into_command_error)
}

/// List Android preload-native modules only.
#[tauri::command]
pub fn android_native_modules_list(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<mods::ModListResult> {
    mods::list_android_native_modules(kernel.inner(), &name).map_err(into_command_error)
}

#[tauri::command]
pub fn android_native_modules_set_enabled(
    kernel: State<'_, KernelContext>,
    name: String,
    folder: String,
    enabled: bool,
) -> CommandResult<()> {
    mods::set_android_native_module_enabled(kernel.inner(), &name, &folder, enabled).map_err(into_command_error)
}

#[tauri::command]
pub fn android_native_modules_remove(
    kernel: State<'_, KernelContext>,
    name: String,
    folder: String,
) -> CommandResult<()> {
    mods::remove_android_native_module(kernel.inner(), &name, &folder).map_err(into_command_error)
}

/// 从 ZIP 导入模组（重名且 `overwrite` 为假时返回 `conflict`）。
#[tauri::command]
pub fn home_mods_import_zip(
    kernel: State<'_, KernelContext>,
    name: String,
    source_path: String,
    overwrite: bool,
) -> CommandResult<mods::ModView> {
    mods::import_zip(kernel.inner(), &name, &source_path, overwrite).map_err(into_command_error)
}

/// 从单个 DLL 导入模组（自动生成清单）。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn home_mods_import_dll(
    kernel: State<'_, KernelContext>,
    name: String,
    source_path: String,
    mod_name: String,
    mod_type: String,
    version: String,
    overwrite: bool,
) -> CommandResult<mods::ModView> {
    mods::import_dll(
        kernel.inner(),
        &name,
        &source_path,
        &mod_name,
        &mod_type,
        &version,
        overwrite,
    )
    .map_err(into_command_error)
}

/// 启用 / 停用模组。
#[tauri::command]
pub fn home_mods_set_enabled(
    kernel: State<'_, KernelContext>,
    name: String,
    folder: String,
    enabled: bool,
) -> CommandResult<()> {
    mods::set_mod_enabled(kernel.inner(), &name, &folder, enabled).map_err(into_command_error)
}

/// 删除模组。
#[tauri::command]
pub fn home_mods_remove(
    kernel: State<'_, KernelContext>,
    name: String,
    folder: String,
) -> CommandResult<()> {
    mods::remove_mod(kernel.inner(), &name, &folder).map_err(into_command_error)
}

/// 批量启用 / 停用模组（多选面板用），返回实际处理的数量。
#[tauri::command]
pub fn home_mods_set_enabled_many(
    kernel: State<'_, KernelContext>,
    name: String,
    folders: Vec<String>,
    enabled: bool,
) -> CommandResult<usize> {
    mods::set_mods_enabled(kernel.inner(), &name, &folders, enabled).map_err(into_command_error)
}

/// 批量删除模组（多选面板用），返回实际删除的数量。
#[tauri::command]
pub fn home_mods_remove_many(
    kernel: State<'_, KernelContext>,
    name: String,
    folders: Vec<String>,
) -> CommandResult<usize> {
    mods::remove_mods(kernel.inner(), &name, &folders).map_err(into_command_error)
}

/// 应用更新：把选中的模组按目录最新版本重新投递到下载队列，返回投递任务数。
#[tauri::command]
pub async fn home_mods_apply_updates(
    kernel: State<'_, KernelContext>,
    name: String,
    folders: Vec<String>,
) -> CommandResult<usize> {
    mod_market::apply_updates(kernel.inner(), &name, &folders)
        .await
        .map_err(into_command_error)
}

/// 编辑模组清单。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn home_mods_save_manifest(
    kernel: State<'_, KernelContext>,
    name: String,
    folder: String,
    mod_name: String,
    entry: String,
    version: String,
    mod_type: String,
    author: String,
) -> CommandResult<mods::ModView> {
    mods::save_mod_manifest(
        kernel.inner(),
        &name,
        &folder,
        &mod_name,
        &entry,
        &version,
        &mod_type,
        &author,
    )
    .map_err(into_command_error)
}

/// 在系统文件管理器中打开模组目录（目录不存在则创建）。
#[tauri::command]
pub fn home_mods_open_folder(
    kernel: State<'_, KernelContext>,
    name: String,
) -> CommandResult<String> {
    let dir = mods::mods_dir(kernel.inner(), &name, true).map_err(into_command_error)?;
    tauri_plugin_opener::open_path(&dir, None::<&str>)
        .map_err(|e| KernelError::InvalidArgument(format!("打开目录失败: {e}")))
        .map_err(into_command_error)?;
    Ok(dir.to_string_lossy().into_owned())
}

/// 在系统文件管理器中打开版本相关目录（版本目录 / 模组目录 / 存档目录），
/// 返回目录绝对路径。目录不存在则创建。
#[tauri::command]
pub fn home_version_open_dir(
    kernel: State<'_, KernelContext>,
    name: String,
    kind: OpenDirKind,
) -> CommandResult<String> {
    let dir = crate::modules::home::resolve_open_dir(kernel.inner(), &name, kind, true)
        .map_err(into_command_error)?;
    tauri_plugin_opener::open_path(&dir, None::<&str>)
        .map_err(|e| KernelError::InvalidArgument(format!("打开目录失败: {e}")))
        .map_err(into_command_error)?;
    Ok(dir.to_string_lossy().into_owned())
}

/// 与 `[from_ms, to_ms)` 相交的已结算游玩会话，按开始时间升序。
///
/// 只返回已结算会话；前端在收到退出通知后重新查询。时区切分在前端做，
/// 内核只认 UTC 毫秒（契约第二节）。
#[tauri::command]
pub fn home_playtime_sessions(
    kernel: State<'_, KernelContext>,
    from_ms: i64,
    to_ms: i64,
) -> CommandResult<Vec<PlaySession>> {
    // 半开区间要求下界不晚于上界；相等表示空区间，按空结果处理。
    if from_ms > to_ms {
        return Err(into_command_error(KernelError::InvalidArgument(format!(
            "游玩时长查询区间无效：from_ms={from_ms} 晚于 to_ms={to_ms}"
        ))));
    }
    if from_ms == to_ms {
        return Ok(Vec::new());
    }
    Ok(kernel.playtime().sessions(from_ms, to_ms))
}

/// 陪伴起点（内核首次初始化游玩时长服务时写入的 UTC 毫秒）。
#[tauri::command]
pub fn home_playtime_companion(kernel: State<'_, KernelContext>) -> CommandResult<CompanionInfo> {
    Ok(kernel.playtime().companion())
}
