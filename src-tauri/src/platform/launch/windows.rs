//! Windows 实例启动：保留 GDK、UWP 和外部兼容绑定三条真实链路。

use std::path::Path;

use crate::error::KernelError;
use crate::modules::home::{self, injector};
use crate::modules::home::launch::{
    game_exe_path, hook_env, is_process_running_at_path, launch_args, launch_compatibility,
    merge_env, monitor_after_launch, parse_launch_args, prepare_instance, user_env,
    write_json_atomic, GAME_EXE,
};
use crate::services::{instance_layout as isolate, instance_metadata::VersionMeta};

use super::{LaunchBackend, LaunchCtx, LaunchRequest, QuickPlayTarget, quick_play::quick_play_arg};

pub(super) struct WindowsLauncher;

impl LaunchBackend for WindowsLauncher {
    fn launch(&self, request: LaunchRequest<'_>) -> Result<(), KernelError> {
        let LaunchRequest {
            ctx,
            name,
            dir,
            mut meta,
            check_running,
            quick_play,
            extra_args,
        } = request;
        if meta.android.is_some() {
            return Err(KernelError::InvalidArgument(
                "当前平台不支持启动 Android 游戏实例".into(),
            ));
        }
        if crate::services::instance_compatibility::is_bound(dir) {
            if quick_play.is_some() || !extra_args.is_empty() {
                return Err(KernelError::InvalidArgument(
                    "兼容绑定实例不支持快速进入参数".into(),
                ));
            }
            return launch_compatibility(ctx, name, dir, &meta);
        }
        let exe = game_exe_path(dir);
        if !exe.is_file() {
            return Err(KernelError::InvalidArgument(format!(
                "版本 `{name}` 缺少 {}",
                exe.file_name()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| GAME_EXE.to_string())
            )));
        }
        if check_running && is_process_running_at_path(&exe) {
            return Err(KernelError::InvalidArgument("游戏已在运行".into()));
        }

        // UWP 实例：注册 → 数据目录重定向 → 系统激活。这条路**不注入 hook DLL**，
        // 也不切控制台子系统：包必须纯 AppContainer 注册（全信任清单会让游戏启动即崩），
        // 隔离由包状态子目录的连接点承担（见 `home::uwp_launch`）。
        if meta.is_uwp() {
            if quick_play.is_some() || !extra_args.is_empty() {
                return Err(KernelError::InvalidArgument(
                    "UWP 实例没有快速进入参数通道，请切换到 GDK 实例".into(),
                ));
            }
            if meta.mode.as_deref() == Some("client") {
                return Err(KernelError::InvalidArgument(
                    "客户端模式不支持 UWP 实例；请切换到 GDK 实例或关闭客户端模式".into(),
                ));
            }
            // 隔离标记归一 + 骨架目录：与 GDK 用同一套数据目录规则，只是内容根布局不同。
            if isolate::enforce_isolation(&mut meta) {
                if let Err(error) = VersionMeta::write(dir, &meta) {
                    log::warn!("[home/launch] 归一隔离标记失败（不影响启动）: {error}");
                }
            }
            let pid = home::uwp_launch::start(name, dir, &meta)?;
            monitor_after_launch(ctx, name, dir.to_path_buf(), exe, pid);
            return Ok(());
        }
        launch_gdk(ctx, name, dir, &exe, meta, quick_play, extra_args).map(|_| ())
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn launch_session(ctx: &LaunchCtx, name: &str, expected_id: &str) -> Result<String, KernelError> {
    let root = ctx.paths.versions_root(&ctx.settings);
    let dir = crate::services::instance_metadata::resolve_version_dir(&root, name)?;
    let meta = VersionMeta::read(&dir).ok_or_else(|| KernelError::InvalidArgument("instance_unavailable".into()))?;
    if meta.is_uwp() || meta.android.is_some() || crate::services::instance_compatibility::is_bound(&dir)
        || crate::registry::instance_source::instance_id(&dir.canonicalize()?)? != expected_id {
        return Err(KernelError::InvalidArgument("unsupported_gdk_instance".into()));
    }
    let exe = game_exe_path(&dir);
    if !exe.is_file() || is_process_running_at_path(&exe) {
        return Err(KernelError::InvalidArgument("instance_unavailable".into()));
    }
    launch_gdk(ctx, name, &dir, &exe, meta, None, Vec::new())
}

// The existing injector accepts command-line fragments. Escape only the new
// argv values so legacy user-configured fragments retain their semantics.
fn quote_cli_arg(arg: &str) -> String {
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        let count = if ch == '"' { backslashes * 2 + 1 } else { backslashes };
        quoted.extend(std::iter::repeat_n('\\', count));
        backslashes = 0;
        quoted.push(ch);
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

fn launch_gdk(
    ctx: &LaunchCtx,
    name: &str,
    dir: &Path,
    exe: &Path,
    mut meta: VersionMeta,
    quick_play: Option<QuickPlayTarget>,
    extra_args: Vec<String>,
) -> Result<String, KernelError> {
    #[cfg(target_arch = "x86_64")]
    let lease = home::game_sessions::Lease::reserve(name, dir, &meta)?;
    // 0) prepare：骨架目录 + 预加载清单。
    prepare_instance(name, dir, &mut meta)?;

    // 0.7) 客户端注入计划：关闭客户端模式时为 None；启用但客户端文件缺失 / 摘要
    //      不符时在这里就拒绝启动，而不是等游戏跑起来才发现注入不了。
    let client_plan = home::client::launch_plan(
        ctx.paths.as_ref(),
        ctx.db.as_ref(),
        meta.mode.as_deref(),
        meta.client_id.as_deref(),
    )?;

    // 0.5) 账户—profile 一致性：游戏用 profile 的三键静默恢复 Xbox 会话。
    //      如果 profile 属于另一个账户，当前 WAM 会话里没有它，游戏会 0 TCP
    //      停在「正在登录」。先诊断；不一致就隔离登录痕迹，并跳过继承。
    let data_dir = isolate::data_dir(dir, &meta);
    let active = ctx.account.as_ref().and_then(|account| account.current());
    let active_xuid = active.as_ref().and_then(|info| info.xuid.as_deref());
    let diagnosis = home::account_check::diagnose(
        &data_dir,
        active_xuid,
        active.as_ref().map(|info| info.gamertag.as_str()),
    );
    log::info!("[home/account] {}", diagnosis.describe());
    if diagnosis.mismatch {
        // 不自动删除用户数据：profile 可能是用户在游戏里刚刚登录出来的。
        // 只跳过继承并提示；真正需要重置时由用户显式操作。
        log::warn!(
            "[home/launch] 版本 {} 的 profile 属于另一个账户；本次跳过继承。若游戏停在登录中，请删除该 profile 后重新登录",
            name
        );
        ctx.events.publish(
            "account.profile_mismatch",
            serde_json::json!({
                "name": name,
                "active_xuid": diagnosis.active_xuid,
                "profile_xuid": diagnosis.profile_xuid,
                "backup": null,
            }),
        );
    } else {
        // 0.6) 数据继承：目标没有完整登录态时，只从一手来源取。
        let versions_root = dir.parent().unwrap_or(dir).to_path_buf();
        match home::inherit::inherit_if_needed(dir, &meta, &versions_root) {
            Ok(Some(report)) => log::info!(
                "[home/launch] 版本 {} 已继承登录数据：{} 个文件 / {} 字节（来源 {}）",
                name,
                report.files,
                report.bytes,
                report.source.display()
            ),
            Ok(None) => log::debug!("[home/launch] 版本 {} 无需继承登录数据", name),
            Err(error) => log::warn!(
                "[home/launch] 版本 {} 继承登录数据失败（不阻断启动）: {error}",
                name
            ),
        }
    }

    // 1) 远程注入准备：恢复原版 exe（若有干净备份），只落 hook DLL，不改 exe。
    //
    //    改 exe 导入表会让 Authenticode 失效；Windows 会把这种“签名被改”的
    //    exe 当不可信程序，降成 Low 或直接拦掉，Xbox 的本机 RPC 随之卡死。
    //    这里保留原版签名，进程正常完整性启动，hook 由 CreateProcess 挂起后
    //    LoadLibraryW 注入，仍在游戏主线程运行前完成目录重定向。
    let (dll_written, restored) = home::inject::prepare_remote(dir, exe)?;
    if restored {
        log::info!("[home/launch] 版本 `{name}` 已从备份恢复原版 exe");
    }
    if dll_written {
        log::info!("[home/launch] 版本 `{name}` 已写入 hook DLL（不改 exe）");
    }
    let dll = home::inject::hook_dll_path(dir);

    // 2) 启动参数与环境：全局默认 → 实例覆盖 → 交接变量覆盖。
    //
    //    全局项来自设置页（launch.args / launch.env_vars），实例自己的值后写，
    //    因此同名变量以实例为准；COPPER_HOOK_* 是内核与注入侧的交接协议，
    //    任何用户输入都不得抢占，否则隔离会静默失效。
    let global_args = ctx
        .settings
        .get_or::<String>("launch.args", String::new());
    let global_env = ctx
        .settings
        .get_or::<String>("launch.env_vars", String::new());
    let mut args = parse_launch_args(&global_args);
    args.extend(launch_args(&meta, name));
    if let Some(target) = quick_play {
        args.push(quick_play_arg(&target)?);
    }
    args.extend(extra_args.iter().map(|arg| quote_cli_arg(arg)));
    let mut env = user_env(&global_env);
    env = merge_env(env, user_env(&meta.env_vars));
    env = merge_env(env, hook_env(dir, &meta));
    // 客户端清单 = 用户选择的客户端 + 模块通过 game.inject.register 显式登记的 DLL。
    // 模组保存在模块安装目录，清单只记录绝对路径，不复制进实例；启动器不扫描模块目录。
    let bundled = home::client::registered_module_clients(ctx.paths.as_ref(), ctx.settings.as_ref());
    let manifest = home::client::build_manifest(client_plan.as_ref(), &bundled)?;
    let status_path = if manifest.clients.is_empty() {
        None
    } else {
        let manifest_path = dir.join(copper_core_hook::contract::CLIENT_MANIFEST_FILE_NAME);
        write_json_atomic(&manifest_path, &manifest)?;
        let status_path = dir.join(format!("copper-client-status-{}.json", uuid::Uuid::new_v4()));
        env.retain(|(key, _)| {
            key != copper_core_hook::contract::ENV_CLIENTS
                && key != copper_core_hook::contract::ENV_CLIENT_STATUS
        });
        env.push((
            copper_core_hook::contract::ENV_CLIENTS.to_string(),
            manifest_path.to_string_lossy().into_owned(),
        ));
        env.push((
            copper_core_hook::contract::ENV_CLIENT_STATUS.to_string(),
            status_path.to_string_lossy().into_owned(),
        ));
        Some(status_path)
    };

    // hook DLL starts before the game main thread; it consumes the client manifest asynchronously.
    let console = meta.enable_console;
    log::info!("[home/launch] 版本 `{name}` 启动并由 hook 管理客户端加载（console={console}）");
    let (pid, handle) = injector::launch_with_injection(exe, dir, &args, &env, &dll, console)?;

    if let (Some(plan), Some(status_path)) = (client_plan, status_path) {
        let client = plan.client;
        let instance = name.to_string();
        std::thread::spawn({
            let events = ctx.events.clone();
            move || home::client::watch_status(events.as_ref(), &instance, &client, status_path)
        });
    }

    #[cfg(target_arch = "x86_64")]
    { Ok(home::game_sessions::monitor_game(ctx, name, pid, handle, lease)) }
    #[cfg(not(target_arch = "x86_64"))]
    {
        drop(handle);
        home::launch::monitor_after_launch(ctx, name, dir.to_path_buf(), exe.to_path_buf(), pid);
        Ok(String::new())
    }
}
