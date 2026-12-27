//! 模块命令：模块清单、启用 / 禁用、权限授权与越权留痕。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::str::FromStr;

use tauri::State;

use crate::commands::into_command_error;
use crate::error::{CommandResult, KernelError};
use crate::registry::loader::{AddonLoadReport, ModuleLoader};
use crate::registry::modules::ModuleInfo;
use crate::registry::market_install_job::{self, Job as MarketInstallJob};
use crate::registry::sandbox::{Grant, ModuleSandbox, Permission, ViolationRecord};
use crate::state::KernelContext;

/// 模块信息列表（供设置页"模块"Tab 展示）。
#[tauri::command]
pub fn modules_list(kernel: State<'_, KernelContext>) -> CommandResult<Vec<ModuleInfo>> {
    Ok(kernel.inner().modules().list(kernel.inner()))
}

/// 构造一个按需装载器：与启动期同源，供热装载/热重载使用。
fn addon_loader(kernel: &KernelContext) -> ModuleLoader {
    use crate::registry::helper_backend::HelperBackend;
    ModuleLoader::new(Arc::new(HelperBackend::new(
        Arc::clone(kernel.modules()),
        Arc::clone(kernel.intents()),
        Arc::clone(kernel.sandbox()),
        Arc::clone(kernel.events()),
        Arc::clone(kernel.module_storage()),
    )))
}

/// 热装载并启动一个附加模块（不重启应用）。
fn hot_load(kernel: &KernelContext, id: &str) -> AddonLoadReport {
    let report = addon_loader(kernel).load_addon(kernel, id);
    kernel.modules().boot_addons(kernel);
    report
}

#[cfg(all(debug_assertions, any(windows, target_os = "android")))]
pub(crate) fn hot_load_development(kernel: &KernelContext, id: &str) -> AddonLoadReport {
    let report = addon_loader(kernel).load_addon(kernel, id);
    if report.loaded {
        kernel.modules().boot_development_addon(kernel, id);
    }
    report
}

/// 热重载：先停掉运行中的会话，再按磁盘当前状态重新装载。
fn hot_reload_module(
    kernel: &KernelContext,
    native: &crate::registry::native_backend::NativeBackends,
    id: &str,
) -> Result<AddonLoadReport, KernelError> {
    native.retire_checked(id).map_err(|error| KernelError::Module(error.to_string()))?;
    kernel.modules().mark_native_stopped(id);
    Ok(hot_load(kernel, id))
}

/// 导入完成后按启用状态热装载（文件关联 / 启动参数导入使用）。
pub fn boot_module_after_install(kernel: &KernelContext, id: &str) {
    if !kernel.modules().is_enabled(kernel, id) { return; }
    let report = hot_load(kernel, id);
    if !report.loaded {
        log::warn!("[modules] 导入后热装载失败 {id}：{:?}", report.error);
    }
}

/// 手动触发一次模块热重载（安装新版本后由前端调用）。
#[tauri::command]
pub fn modules_runtime_reload(
    kernel: State<'_, KernelContext>,
    native: State<'_, crate::registry::native_backend::NativeBackends>,
    id: String,
) -> CommandResult<AddonLoadReport> {
    let _operation = crate::registry::install::begin_mutation().map_err(into_command_error)?;
    let kernel = kernel.inner();
    let report = hot_reload_module(kernel, &native, &id).map_err(into_command_error);
    kernel.events().publish("modules-changed", serde_json::json!({ "id": id }));
    report
}

/// 切换模块启用状态：附加模块即时热装载/热卸载，内置模块下次启动生效。
#[tauri::command]
pub async fn modules_set_enabled(
    _app: tauri::AppHandle,
    kernel: State<'_, KernelContext>,
    native: State<'_, crate::registry::native_backend::NativeBackends>,
    id: String,
    enabled: bool,
    native_digest: Option<String>,
    native_approval_id: Option<String>,
) -> CommandResult<()> {
    let _operation = crate::registry::install::begin_mutation().map_err(into_command_error)?;
    let kernel = kernel.inner();
    use crate::registry::native_install;
    if !(kernel.modules().is_registered(&id) && kernel.modules().origin_of(&id).is_builtin())
        && native_install::is_native_target(kernel, &id).map_err(into_command_error)?
    {
        if !enabled {
            // Prevent any new activation before waiting for the existing session.
            crate::registry::native_install::disable_for_retirement(kernel, &id).map_err(into_command_error)?;
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            {
                use tauri::Manager;
                _app.state::<crate::registry::native_backend::v5::ExtensionGenerations>().retire_module(&_app, &id).await
                    .map_err(|error| into_command_error(KernelError::Module(error.message)))?;
            }
            native.retire_checked(&id).map_err(|error| {
                into_command_error(KernelError::Module(error.to_string()))
            })?;
            kernel.modules().mark_native_stopped(&id);
        } else {
            // A backend already mapped into this process can never be replaced.
            native_install::reject_loaded_backend(&native, &id)?;
        }
        native_install::set_enabled(kernel, &id, enabled, native_digest.as_deref(), native_approval_id.as_deref())
            .map_err(into_command_error)?;
        if enabled {
            #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
            if native_install::v5_frontend_manifest(kernel, &id).is_some() {
                kernel.events().publish("modules-changed", serde_json::json!({ "id": id }));
                return Ok(());
            }
            let report = hot_load(kernel, &id);
            if !report.loaded {
                return Err(into_command_error(KernelError::Module(
                    report.error.unwrap_or_else(|| "模块热装载失败".into()),
                )));
            }
        } else {
            addon_loader(kernel).unload_addon(kernel, &id);
        }
        kernel.events().publish("modules-changed", serde_json::json!({ "id": id }));
        return Ok(());
    }
    kernel.modules().set_enabled(kernel, &id, enabled).map_err(into_command_error)
}

/// 全部已知权限项（供前端渲染权限勾选列表，避免前端硬编码枚举）。
#[tauri::command]
pub fn sandbox_permissions() -> CommandResult<Vec<String>> {
    Ok(Permission::ALL.iter().map(|p| p.as_str().to_string()).collect())
}

/// 附加模块授权概览（模块 -> 声明 / 实际生效 / 是否停用）。
#[tauri::command]
pub fn sandbox_grants(kernel: State<'_, KernelContext>) -> CommandResult<BTreeMap<String, Grant>> {
    Ok(kernel.inner().sandbox().grants())
}

/// 越权留痕（按发生顺序；前端据此提示风险）。
#[tauri::command]
pub fn sandbox_violations(kernel: State<'_, KernelContext>) -> CommandResult<Vec<ViolationRecord>> {
    Ok(kernel.inner().sandbox().violations())
}

/// 为附加模块登记授权（安装时调用）。
///
/// `declared` 为清单声明的权限；未知权限名直接报错，避免静默降级成"少授权"。
#[tauri::command]
pub fn sandbox_grant(
    kernel: State<'_, KernelContext>,
    id: String,
    declared: Vec<String>,
) -> CommandResult<()> {
    let mut set = std::collections::HashSet::new();
    for name in &declared {
        set.insert(Permission::from_str(name).map_err(into_command_error)?);
    }
    let dir = ModuleSandbox::module_dir(kernel.inner().paths(), &id).map_err(into_command_error)?;
    kernel.inner().sandbox().grant(&id, set, dir);
    log::info!("module `{id}` granted {} permissions", declared.len());
    Ok(())
}

/// 由用户收紧某模块的实际权限（不能超出清单声明）。
#[tauri::command]
pub fn sandbox_revoke_permission(
    kernel: State<'_, KernelContext>,
    id: String,
    permission: String,
) -> CommandResult<()> {
    let perm = Permission::from_str(&permission).map_err(into_command_error)?;
    kernel
        .inner()
        .sandbox()
        .revoke_permission(&id, perm)
        .map_err(into_command_error)
}

/// 安装附加模块：下载 → sha256 → 解包 → 原子落位（见 `registry::install`）。
///
/// 安装完成后**不立即装载**（装载只在启动期执行一次），返回 `restart_required`，
/// 由前端提示用户重启——这是「重启生效」的产品决策。
///
/// 本命令是 async 且会等待下载完成（可能数十秒），前端应以加载态呈现。
#[tauri::command]
pub async fn modules_install(
    kernel: State<'_, KernelContext>,
    native: State<'_, crate::registry::native_backend::NativeBackends>,
    id: String,
) -> CommandResult<crate::registry::install::InstallOutcome> {
    // Upgrading a module whose backend already ran in-process would leave the old
    // image mapped, so the new version could not be started.
    crate::registry::native_install::reject_loaded_backend(&native, &id)?;
    crate::registry::install::install_addon(kernel.inner(), &native, &id)
        .await
        .map_err(into_command_error)
}

/// Submit a specific marketplace version; an update pins the previously installed version.
#[tauri::command]
pub fn modules_market_install_start(
    kernel: State<'_, KernelContext>,
    native: State<'_, crate::registry::native_backend::NativeBackends>,
    id: String,
    version: String,
    update_from: Option<String>,
) -> CommandResult<MarketInstallJob> {
    market_install_job::submit(kernel.inner(), &native, &id, &version, update_from.as_deref()).map_err(into_command_error)
}

#[tauri::command]
pub fn modules_market_install_jobs(kernel: State<'_, KernelContext>) -> CommandResult<Vec<MarketInstallJob>> {
    market_install_job::list(kernel.inner()).map_err(into_command_error)
}

#[tauri::command]
pub fn modules_market_install_cancel(kernel: State<'_, KernelContext>, id: i64) -> CommandResult<()> {
    market_install_job::cancel(kernel.inner(), id).map_err(into_command_error)
}

#[tauri::command]
pub fn modules_market_install_retry(kernel: State<'_, KernelContext>, native: State<'_, crate::registry::native_backend::NativeBackends>, id: i64) -> CommandResult<MarketInstallJob> {
    market_install_job::retry(kernel.inner(), &native, id).map_err(into_command_error)
}

#[tauri::command]
pub fn modules_market_install_remove(kernel: State<'_, KernelContext>, id: i64) -> CommandResult<()> {
    market_install_job::remove(kernel.inner(), id).map_err(into_command_error)
}

#[tauri::command]
pub fn modules_market_install_clear(kernel: State<'_, KernelContext>) -> CommandResult<u64> {
    market_install_job::clear(kernel.inner()).map_err(into_command_error)
}

/// 本地导入仅接受原生文件选择结果；调用方不能传入任意路径。
#[tauri::command]
pub async fn modules_import_local(app: tauri::AppHandle, kernel: State<'_, KernelContext>, native: State<'_, crate::registry::native_backend::NativeBackends>) -> CommandResult<Option<crate::registry::install::InstallOutcome>> {
    #[cfg(target_os = "android")]
    {
        // Android 只回 `content://`，`into_path()` 必然失败。这里改为打开系统选择器：
        // 结果由 SAF 收件箱进入既有导入票据链路（`imports_pending` → `imports_commit`），
        // 本命令因此没有可返回的安装回执。
        let _ = (&kernel, &native);
        use tauri_plugin_opener::OpenerExt;
        app.opener().open_url("coppergolem://import-resource", None::<&str>)
            .map_err(|_| into_command_error(KernelError::InvalidArgument("无法打开安卓文件选择器".into())))?;
        return Ok(None);
    }
    #[cfg(not(target_os = "android"))]
    {
    use tauri_plugin_dialog::DialogExt;
    let selected = app.dialog().file().add_filter("Copper module", &["cglm"]).blocking_pick_file();
    let Some(selected) = selected else { return Ok(None) };
    let selected = selected.into_path().map_err(|e| into_command_error(KernelError::Module(format!("无法读取所选模块包: {e}"))))?;
    let outcome = crate::registry::install::install_local_package(&selected, kernel.paths().modules_dir(), |id| {
        if kernel.modules().is_registered(id) && kernel.modules().origin_of(id).is_builtin() {
            return Err(KernelError::Module("不能替换内置模块".into()));
        }
        // 已安装的附加模块可以直接替换：先停掉运行中的会话并注销，
        // 安装完成后由下面热装载新版本，不需要用户重启应用。
        if kernel.modules().is_running(id) {
            native.retire_blocking(id);
            kernel.modules().mark_native_stopped(id);
            let _ = kernel.modules().unregister(id);
        }
        Ok(())
    }).map_err(into_command_error)?;
    let report = hot_load(kernel.inner(), &outcome.id);
    if !report.loaded {
        log::warn!("[modules] 导入后热装载失败 {}：{:?}", outcome.id, report.error);
    }
    kernel.events().publish("modules-changed", serde_json::json!({ "id": outcome.id }));
    Ok(Some(outcome))
    }
}

/// 附加模块前端入口清单（供前端 Shell 运行期装配）。
///
/// 返回已注册、运行且入口有效的附加模块。
#[tauri::command]
pub fn modules_frontends(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Vec<crate::registry::frontend::AddonFrontendView>> {
    Ok(crate::registry::frontend::list_frontends(kernel.inner()))
}

#[derive(serde::Serialize)]
pub struct FrontendCapabilityError {
    code: &'static str,
    message: String,
}

/// 受信任的宿主桥为 SDK 模块转发经过内核授权的能力调用。
#[tauri::command]
pub fn module_frontend_capability(
    kernel: State<'_, KernelContext>,
    module_id: String,
    capability: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, FrontendCapabilityError> {
    crate::registry::capability::dispatch_frontend(kernel.inner(), &module_id, &capability, params)
        .map_err(|err| FrontendCapabilityError {
            code: err.code,
            message: err.message,
        })
}

/// 向指定模块分发一条后端命令（附加模块的能力通道）。
///
/// 前端统一经此调用附加模块的后端逻辑：内核按 `module_id` 找到已装载模块并转发
/// 到其 `Module::invoke`。内置模块不走此路径（其命令在静态命令表中）。
#[tauri::command]
pub fn module_invoke(
    kernel: State<'_, KernelContext>,
    module_id: String,
    command: String,
    args: Option<serde_json::Value>,
) -> CommandResult<serde_json::Value> {
    kernel
        .inner()
        .modules()
        .invoke(
            &module_id,
            &command,
            args.unwrap_or(serde_json::Value::Null),
        )
        .map_err(into_command_error)
}

/// 注销模块（卸载时调用）：清除授权与留痕。
#[tauri::command]
pub fn sandbox_revoke(kernel: State<'_, KernelContext>, id: String) -> CommandResult<()> {
    if id.trim().is_empty() {
        return Err(into_command_error(KernelError::InvalidArgument(
            "模块 id 不能为空".into(),
        )));
    }
    kernel.inner().sandbox().revoke(&id);
    Ok(())
}

/// 已解包的附加模块列表（`modules_dir()` 下扫描结果）。
///
/// 与 `modules_list` 的分工：后者是**注册表**视角（已装载的模块，含内置），
/// 本命令是**磁盘**视角（已安装但未必已装载的附加模块）。前端把两者按 `id`
/// 左外连接，即可区分"已安装未启用/未装载"与"已装载"。
#[tauri::command]
pub fn modules_installed_addons(kernel: State<'_, KernelContext>) -> CommandResult<Vec<ModuleInfo>> {
    Ok(kernel.inner().modules().list_installed_addons(kernel.inner()))
}

/// 卸载附加模块：校验 → 清沙箱授权 → 删目录 → 注销注册表状态。
///
/// 顺序是刻意的，两点都必须成立：
/// 1. **全部前置校验先做完、再动任何状态**。卸载是破坏性且不可逆的操作，
///    若先撤权再发现"目录不存在"，就留下了一致性被破坏、却没有真正卸载的中间态。
/// 2. **撤权在删文件之前**。反过来的话，删除与撤权之间会留下一个短暂窗口，
///    模块仍持有文件系统授权而目录已经消失（或被替换），可能被利用。
///
/// 拒绝的三种情况，均为明确错误而不是静默成功：
/// 1. `id` 非法（含路径穿越形态）；
/// 2. 内置模块（`origin == Builtin`）—— 随内核编译，物理上就不存在可删的目录；
/// 3. 模块正在运行 —— 运行中的模块必须先停止，否则会留下无法回收的幽灵模块。
#[tauri::command]
pub async fn modules_uninstall(
    _app: tauri::AppHandle,
    kernel: State<'_, KernelContext>,
    native: State<'_, crate::registry::native_backend::NativeBackends>,
    id: String,
) -> CommandResult<()> {
    let _operation = crate::registry::install::begin_mutation().map_err(into_command_error)?;
    let kernel = kernel.inner();
    let id = id.trim().to_string();

    if id.is_empty() {
        return Err(into_command_error(KernelError::InvalidArgument(
            "模块 id 不能为空".into(),
        )));
    }

    // 内置模块拒绝卸载：这是不可逆操作的第一道闸。
    //
    // 判定必须同时看"来源为内置"与"确实已注册"：`origin_of` 对**未登记**的 id
    // 保守地返回 `Addon`，若只看来源，一个拼错的 id 会被当作附加模块继续往下走。
    if kernel.modules().is_registered(&id) && kernel.modules().origin_of(&id).is_builtin() {
        return Err(into_command_error(KernelError::Module(format!(
            "模块 `{id}` 为内核内置模块，无法卸载"
        ))));
    }

    // 运行中的模块拒绝卸载（与 unregister 的口径一致，提前给出更准确的文案）。
    let is_native = crate::registry::native_install::is_native_target(kernel, &id)
        .map_err(into_command_error)?;
    if is_native {
        // An in-process backend stays mapped: removing the files would leave the
        // old image resident and a later install could not be loaded.
        crate::registry::native_install::reject_loaded_backend(&native, &id)?;
    } else if kernel.modules().is_running(&id) {
        return Err(into_command_error(KernelError::Module(format!(
            "模块 `{id}` 正在运行，请先停止后再卸载"
        ))));
    }

    // 先做纯校验（id 合法性 + 目录存在 + 落点未越界），**不产生任何副作用**。
    // 校验通过后才进入有副作用的三步，避免"校验失败但状态已改了一半"。
    let module_dir = resolve_uninstall_target(kernel.paths().modules_dir(), &id)
        .map_err(into_command_error)?;

    if is_native {
        crate::registry::native_install::disable_for_retirement(kernel, &id).map_err(into_command_error)?;
        #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
        {
            use tauri::Manager;
            _app.state::<crate::registry::native_backend::v5::ExtensionGenerations>().retire_module(&_app, &id).await
                .map_err(|error| into_command_error(KernelError::Module(error.message)))?;
        }
        native.retire_checked(&id).map_err(|error| {
            into_command_error(KernelError::Module(error.to_string()))
        })?;
        kernel.modules().mark_native_stopped(&id);
        kernel.sandbox().revoke(&id);
        crate::registry::native_install::uninstall(kernel, &id).map_err(into_command_error)?;
        kernel.modules().unregister(&id).map_err(into_command_error)?;
        kernel.events().publish("modules-changed", serde_json::json!({ "id": id }));
        return Ok(());
    }

    // 撤权：清掉附加模块的授权档位与越权留痕。
    kernel.sandbox().revoke(&id);

    // 删目录。
    std::fs::remove_dir_all(&module_dir).map_err(|e| {
        into_command_error(KernelError::Module(format!(
            "删除模块 `{id}` 目录失败: {e}"
        )))
    })?;

    // 最后清注册表状态（states / errors / origins）。
    let removed = kernel.modules().unregister(&id).map_err(into_command_error)?;

    log::info!("module `{id}` uninstalled (registry entry removed: {removed})");
    Ok(())
}

/// 卸载目标的**只读**校验：返回通过全部安全检查的规范化目录。
///
/// 单独抽出来是为了让"校验"与"破坏"在代码结构上分离——校验失败时调用方尚未
/// 产生任何副作用（未撤权、未删文件）。
fn resolve_uninstall_target(
    modules_dir: &std::path::Path,
    id: &str,
) -> Result<std::path::PathBuf, KernelError> {
    // 复用注册表侧的落点校验（id 形态 + 路径规范化 + 组件级前缀比较）。
    let dir = crate::registry::modules::resolve_addon_dir(modules_dir, id)?;

    if !dir.is_dir() {
        return Err(KernelError::Module(format!(
            "模块 `{id}` 的安装目录不存在，无需卸载"
        )));
    }

    // 复核真实路径：符号链接解析后仍须落在 modules_dir 内。
    let real_root = std::fs::canonicalize(modules_dir)
        .map_err(|e| KernelError::Module(format!("解析模块根目录失败: {e}")))?;
    let real_dir = std::fs::canonicalize(&dir)
        .map_err(|e| KernelError::Module(format!("解析模块目录失败: {e}")))?;
    if real_dir == real_root || !real_dir.starts_with(&real_root) {
        return Err(KernelError::Module(format!(
            "模块 `{id}` 的目录指向模块目录之外，拒绝删除"
        )));
    }

    Ok(dir)
}
