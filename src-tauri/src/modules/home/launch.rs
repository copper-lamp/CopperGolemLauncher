//! 启动已有实例：校验实例路径，调用平台后端，并共享 Windows 进程查询与生命周期监控。

use std::path::PathBuf;
#[cfg(all(test, windows))]
use std::sync::Arc;

use serde::Serialize;

use crate::error::KernelError;
use crate::platform::launch::{self as platform_launch, LaunchRequest};
pub use crate::platform::game_process::{find_pid_at_path, is_process_running_at_path, terminate_process_at_path, GAME_EXE};
pub use crate::platform::launch::{LaunchCtx, QuickPlayTarget};
#[cfg(all(test, windows))]
use crate::registry::events::EventBus;
use crate::services::paths::Paths;
use crate::services::settings::SettingsService;
use crate::state::KernelContext;

use crate::services::instance_metadata::{resolve_version_dir, VersionMeta};

impl LaunchCtx {
    /// 从内核上下文提取（克隆内部 Arc，可安全跨 'static 捕获）。
    pub fn from_kernel(kernel: &KernelContext) -> Self {
        Self {
            paths: kernel.paths().clone(),
            settings: kernel.settings().clone(),
            db: kernel.db().clone(),
            runtime: kernel.runtime().clone(),
            events: kernel.events().clone(),
            account: Some(kernel.account().clone()),
            playtime: Some(kernel.playtime().clone()),
            hwnd: kernel.window().get(),
        }
    }
}

/// 启动结果（供前端反馈）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchOutcome {
    /// 已向游戏进程或平台宿主交接启动请求；不表示游戏已运行。
    Spawned,
}

/// 校验启动名并解析版本目录（复用 meta 的防逃逸逻辑）。
fn resolve_launch_dir(paths: &Paths, settings: &SettingsService, name: &str) -> Result<PathBuf, KernelError> {
    resolve_version_dir(&paths.versions_root(settings), name)
}

/// 解析命令行参数字符串（支持引号包裹的空白）。
#[cfg(any(windows, test))]
pub(crate) fn parse_launch_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    for c in input.chars() {
        match c {
            '"' => in_quote = !in_quote,
            c if c.is_whitespace() => {
                if in_quote {
                    current.push(c);
                } else if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// 合并环境变量：后者覆盖同名项，且不保留重复键。
///
/// Windows 的环境块以 NUL 分隔的 KEY=VALUE 列表表示，同名键重复会让取值
/// 依赖实现细节；这里显式收敛成「一个键只留最后一次写入」。
#[cfg(any(windows, test))]
pub(crate) fn merge_env(base: Vec<(String, String)>, overlay: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut merged = base;
    for (key, value) in overlay {
        merged.retain(|(existing, _)| existing != &key);
        merged.push((key, value));
    }
    merged
}

/// 用户可设置的环境变量：拒绝 COPPER_HOOK_* 交接键。
#[cfg(any(windows, test))]
pub(crate) fn user_env(input: &str) -> Vec<(String, String)> {
    parse_env_vars(input)
        .into_iter()
        .filter(|(key, _)| !key.starts_with("COPPER_HOOK_"))
        .collect()
}

/// 解析环境变量文本（每行 `KEY=VALUE`）。
#[cfg(any(windows, test))]
fn parse_env_vars(input: &str) -> Vec<(String, String)> {
    input
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let (k, v) = line.split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

/// 启动游戏。Windows 在 `check_running` 为 true 时拒绝重复启动，兼容绑定始终检查。
/// Android 把请求交给宿主，不用桌面进程查询。
pub fn launch_game(
    ctx: &LaunchCtx,
    name: &str,
    check_running: bool,
) -> Result<LaunchOutcome, KernelError> {
    launch_game_with_quick_play(ctx, name, check_running, None)
}

pub fn launch_game_with_quick_play(
    ctx: &LaunchCtx,
    name: &str,
    check_running: bool,
    quick_play: Option<QuickPlayTarget>,
) -> Result<LaunchOutcome, KernelError> {
    launch_game_with_options(ctx, name, check_running, quick_play, Vec::new())
}

pub(crate) fn launch_game_with_options(
    ctx: &LaunchCtx,
    name: &str,
    check_running: bool,
    quick_play: Option<QuickPlayTarget>,
    extra_args: Vec<String>,
) -> Result<LaunchOutcome, KernelError> {
    launch_game_request(ctx, name, check_running, quick_play, extra_args,
        #[cfg(all(windows, target_arch = "x86_64"))] None,
    )
}

pub(crate) fn launch_game_request(
    ctx: &LaunchCtx, name: &str, check_running: bool, quick_play: Option<QuickPlayTarget>, extra_args: Vec<String>,
    #[cfg(all(windows, target_arch = "x86_64"))] login: Option<super::game_sessions::Login>,
) -> Result<LaunchOutcome, KernelError> {
    validate_extra_args(&extra_args)?;
    let dir = resolve_launch_dir(&ctx.paths, &ctx.settings, name)?;
    // A managed lip update and game process creation must not overlap. External
    // launches cannot participate in this lock; the update also checks the real process.
    #[cfg(windows)]
    let _lip_lock = if dir.join(".lip").is_dir() && !crate::services::instance_metadata::is_bound(&dir) {
        use crate::services::lip_engine as lip;
        lip::workspace::recover_pending(&dir).map_err(crate::services::loader_recovery::map_lip)?;
        Some(lip::acquire_workspace_lock(&dir).map_err(crate::services::loader_recovery::map_lip)?)
    } else { None };
    let meta = VersionMeta::read(&dir)
        .ok_or_else(|| KernelError::InvalidArgument(format!("版本 `{name}` 元数据缺失")))?;
    platform_launch::current().launch(LaunchRequest {
        ctx,
        name,
        dir: &dir,
        meta,
        check_running,
        quick_play,
        extra_args,
        #[cfg(all(windows, target_arch = "x86_64"))]
        login,
    })?;
    Ok(LaunchOutcome::Spawned)
}

/// Windows 外部兼容绑定编排；底层来源校验和注入仍委托原有实现。
#[cfg(windows)]
pub(crate) fn launch_compatibility(
    ctx: &LaunchCtx, name: &str, dir: &std::path::Path, meta: &VersionMeta,
    #[cfg(target_arch = "x86_64")] login: Option<super::game_sessions::Login>,
) -> Result<String, KernelError> {
    let automatic=super::compatibility::is_automatic(dir);
    if !automatic && (meta.is_uwp() || meta.mode.as_deref()!=Some("original") || meta.loader.is_some() || meta.client_id.is_some() || meta.enable_console || meta.enable_editor_mode) { return Err(KernelError::InvalidArgument("compat_mode_unsupported".into())); }
    static BOUND_LAUNCH:std::sync::Mutex<()>=std::sync::Mutex::new(());
    let _guard=BOUND_LAUNCH.lock().map_err(|_|KernelError::Module("compat_launch_lock".into()))?;
    let spec=super::compatibility::resolve(dir)?;
    if is_process_running_at_path(&spec.executable){return Err(KernelError::InvalidArgument("compat_game_running".into()));}
    #[cfg(not(target_arch = "x86_64"))]
    let instance_dir = dir;
    #[cfg(target_arch = "x86_64")]
    let lease = super::game_sessions::Lease::reserve_bound(name, dir, &spec.shared.data)?;
    #[cfg(target_arch = "x86_64")]
    let payload = crate::platform::launch::bound_managed_payload(ctx, meta, login)?;
    let private_control=super::compatibility::control_dir(dir);let dir=private_control.as_path();
    let private_meta=VersionMeta::read(dir).ok_or_else(||KernelError::InvalidArgument("compat_binding_invalid".into()))?;
    super::inject::ensure_hook_dll(dir)?;
    let global_env=ctx.settings.get_or::<String>("launch.env_vars",String::new());
    let mut env=merge_env(user_env(&global_env),user_env(&private_meta.env_vars)); env=merge_env(env,hook_env(dir,&private_meta)); env.retain(|(k,_)|k!="COPPER_HOOK_LOAD_PRELOADER");
    for (key,value) in [("COPPER_HOOK_ROOT",spec.source_root.clone()),("COPPER_HOOK_DATA_DIR",spec.shared.data.clone()),("COPPER_HOOK_TEMP",spec.shared.temp.clone()),("COPPER_HOOK_WINRT_ROOT",spec.source_root.clone()),("COPPER_HOOK_LOG_ROOT",dir.to_path_buf())] {env.retain(|(k,_)|k!=key);env.push((key.into(),value.to_string_lossy().into_owned()));}
    let ready=dir.join(format!("hook-ready-{}",uuid::Uuid::new_v4()));
    env.push(("COPPER_HOOK_READY_FILE".into(),ready.to_string_lossy().into_owned()));
    env.push(("COPPER_HOOK_HOST_EXE".into(),spec.executable.to_string_lossy().into_owned()));
    let dll = super::inject::hook_dll_path(dir);
    #[cfg(target_arch = "x86_64")]
    let (pid, handle) = if let Some(payload) = payload {
        lease.mark_managed();
        let result = super::injector::launch_with_managed_injection(
            &spec.executable, &spec.source_root, &[], &env, &dll, false, &payload,
        )?;
        lease.mark_bridge_ready();
        result
    } else {
        super::injector::launch_with_injection(&spec.executable, &spec.source_root, &[], &env, &dll, false)?
    };
    #[cfg(not(target_arch = "x86_64"))]
    let (pid, _handle) = super::injector::launch_with_injection(
        &spec.executable, &spec.source_root, &[], &env, &dll, false,
    )?;
    // Source leases deny ordinary replacement during this process; another launcher has no cooperative lock contract.
    #[cfg(not(target_arch = "x86_64"))]
    let monitored_exe = spec.executable.clone();
    let source_leases = spec.leases;
    ctx.runtime.spawn(async move {let _leases=source_leases;while super::monitor::is_process_alive(pid){tokio::time::sleep(std::time::Duration::from_secs(1)).await;}});
    #[cfg(target_arch = "x86_64")]
    { Ok(super::game_sessions::monitor_game(ctx, name, pid, handle, lease)) }
    #[cfg(not(target_arch = "x86_64"))]
    { monitor_after_launch(ctx, name, instance_dir.to_path_buf(), monitored_exe, pid); Ok(String::new()) }
}

pub use crate::services::instance_access::game_exe_path;

/// 组装启动参数。
///
/// 编辑器模式走 `-Editor true`，但**先过版本门槛**：门槛以下硬塞 `-Editor`
/// 只会让游戏启动失败（正式版 1.21.50 / 预览版 1.19.80.20 起才有编辑器）。
#[cfg(windows)]
pub(crate) fn launch_args(meta: &VersionMeta, name: &str) -> Vec<String> {
    let editor = meta.enable_editor_mode
        && super::isolate::supports_editor_mode(&meta.game_version, &meta.version_type);
    if meta.enable_editor_mode && !editor {
        log::warn!(
            "[home/launch] 版本 `{name}`（{} {}）不支持编辑器模式，已忽略该开关",
            meta.version_type,
            meta.game_version
        );
        return parse_launch_args(&meta.launch_args);
    }
    if editor {
        return vec!["-Editor".into(), "true".into()];
    }
    parse_launch_args(&meta.launch_args)
}

/// GDK 启动前的实例准备：隔离标记、骨架目录、预加载清单。
#[cfg(windows)]
pub(crate) fn prepare_instance(
    name: &str,
    dir: &std::path::Path,
    meta: &mut VersionMeta,
) -> Result<(), KernelError> {
    // 隔离强制：无论元数据写的是什么，本次启动都按隔离实例处理。
    if super::isolate::enforce_isolation(meta) {
        // 自愈写盘失败不阻断启动：隔离本身不依赖这个字段。
        if let Err(error) = VersionMeta::write(dir, meta) {
            log::warn!("[home/launch] 归一隔离标记失败（不影响启动）: {error}");
        }
    }
    super::isolate::ensure_skeleton(dir, meta)?;

    // 预加载清单：探测原生模块 → 写清单 → 注入侧按清单加载。
    match super::preload::write_manifest_at(dir) {
        Ok(summary) => {
            if summary.entry_count > 0 {
                log::info!(
                    "[home/launch] 版本 `{name}` 预加载清单：{} 项（加载器 {:?}）",
                    summary.entry_count,
                    summary.loader_name
                );
            }
        }
        Err(error) => log::warn!("[home/preload] 生成清单失败（不影响启动）: {error}"),
    }

    Ok(())
}


/// 将 JSON 文件通过临时文件原子替换写入。
#[cfg(windows)]
pub(crate) fn write_json_atomic(path: &std::path::Path, value: &impl serde::Serialize) -> Result<(), KernelError> {
    let bytes = serde_json::to_vec(value)?;
    let temporary = path.with_extension(format!("{}.pending", uuid::Uuid::new_v4()));
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

/// 交接给注入侧的环境变量。
///
/// **数据根目录由启动器显式下发**（`COPPER_HOOK_DATA_DIR`）：注入侧不再自己
/// 推导目录规则，两侧共用 `isolate` 的同一份结论，避免 LeviLauncher 那种
/// 「Go 侧与 C++ 侧对 1.26+ 判断相反」的分叉。
///
/// Windows 启动后端将这些变量交给既有的进程启动机制。
#[cfg(any(windows, test))]
pub(crate) fn hook_env(dir: &std::path::Path, meta: &VersionMeta) -> Vec<(String, String)> {
    use copper_core_hook::contract as contract;
    let data_dir = super::isolate::data_dir(dir, meta);
    let mut env = vec![
        (contract::ENV_DATA_DIR.to_string(), data_dir.to_string_lossy().into_owned()),
        (contract::ENV_ROOT.to_string(), dir.to_string_lossy().into_owned()),
        (
            contract::ENV_CHANNEL.to_string(),
            if super::isolate::is_preview(meta) {
                "preview"
            } else {
                "release"
            }
            .to_string(),
        ),
        (
            contract::ENV_PRELOAD.to_string(),
            super::inject::manifest_path(dir)
                .to_string_lossy()
                .into_owned(),
        ),
        // %TEMP% 的目标同样由启动器算好：注入侧不再重算版本规则。
        (
            contract::ENV_TEMP.to_string(),
            super::isolate::temp_dir(dir, meta)
                .to_string_lossy()
                .into_owned(),
        ),
    ];
    // 装了 LeviLamina 客户端文件的实例：exe 保持原版（安装后已还原），
    // 由 hook 在远程注入后加载 PreLoader/LeviLamina。
    if dir.join("PreLoader.dll").is_file() {
        env.push(("COPPER_HOOK_LOAD_PRELOADER".to_string(), "1".to_string()));
    }
    env
}

/// Windows 启动交接成功后安排后台监控（含不注入的 UWP）。
#[cfg(windows)]
pub(crate) fn monitor_after_launch(ctx: &LaunchCtx, name: &str, dir: PathBuf, exe: PathBuf, launch_pid: u32) {
    let settings = ctx.settings.clone();
    let hwnd = ctx.hwnd;
    let after_launch_raw = settings.get_or::<String>("launch.after_launch", "keep".to_string());
    let after_game_exit_raw =
        settings.get_or::<String>("launch.after_game_exit", "keep".to_string());
    let on_launched: Option<Box<dyn FnOnce() + Send>> = {
        let action = super::window::AfterLaunch::parse(&after_launch_raw);
        Some(Box::new(move || {
            if let Err(error) = super::window::apply_launcher_action(hwnd, action) {
                log::warn!("[home/launch] 应用启动后窗口行为失败: {error}");
            }
        }))
    };
    let on_finished: Box<dyn FnOnce(super::monitor::ExitReason) + Send> = Box::new(move |reason| {
        let action = super::window::AfterGameExit::parse(&after_game_exit_raw);
        if let Err(error) = super::window::apply_exit_action(hwnd, action) {
            log::warn!("[home/launch] 应用游戏退出后窗口行为失败: {error}");
        }
        log::info!("[home/monitor] 会话结束：{reason:?}");
    });
    super::monitor::spawn_after_launch(
        &ctx.events,
        &ctx.runtime,
        name,
        dir,
        exe,
        launch_pid,
        ctx.playtime.clone(),
        on_launched,
        on_finished,
    );
}


/// 纠正版本元数据：标记为「未注册」。
///
/// 协议唤起这条路已经移除（见 [`launch_game`] 的说明），但用户的版本目录里
/// 仍可能留着从 LeviLauncher 迁过来的 `registered: true`。留着它会让 UI 显示
/// 「已注册」，而我们既不注册也不唤起 —— 那是一个纯骗人的字段，因此在启动时
/// 顺手自愈。写失败只记日志：元数据纠正不该让启动失败。
fn demote_registered(dir: &std::path::Path) {
    let Some(mut meta) = VersionMeta::read(dir) else {
        return;
    };
    if !meta.registered {
        return;
    }
    meta.registered = false;
    if let Err(error) = VersionMeta::write(dir, &meta) {
        log::warn!("[home/launch] 纠正 registered 标记失败: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_handles_quotes() {
        assert_eq!(parse_launch_args(""), Vec::<String>::new());
        assert_eq!(parse_launch_args("-a -b"), vec!["-a", "-b"]);
        assert_eq!(parse_launch_args("-a \"b c\" -d"), vec!["-a", "b c", "-d"]);
    }

    /// 同名变量后写覆盖先写，且不留下重复键（环境块不允许同键多值）。
    #[test]
    fn merge_env_prefers_last_write() {
        let merged = merge_env(
            parse_env_vars("A=1\nB=2"),
            parse_env_vars("B=3\nC=4"),
        );
        assert_eq!(
            merged,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "3".to_string()),
                ("C".to_string(), "4".to_string())
            ]
        );
    }

    /// 用户环境变量不得抢占注入交接协议（COPPER_HOOK_*）。
    #[test]
    fn user_env_rejects_handover_keys() {
        let env = user_env("COPPER_HOOK_ROOT=X\nNORMAL=1");
        assert_eq!(env, vec![("NORMAL".to_string(), "1".to_string())]);
    }

    #[test]
    fn parse_env_lines() {
        assert_eq!(parse_env_vars(""), Vec::<(String, String)>::new());
        assert_eq!(
            parse_env_vars("A=1\n\nB = x y\n"),
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "x y".to_string())
            ]
        );
        // 无 '=' 的行被忽略
        assert_eq!(parse_env_vars("JUST_TEXT"), Vec::<(String, String)>::new());
    }

    /// 没有匹配进程时「结束游戏」是成功的空操作（幂等），不是错误。
    #[cfg(windows)]
    #[test]
    fn terminate_missing_process_is_noop() {
        let missing = std::env::temp_dir().join("copper_no_such_game_dir_9d3f/Minecraft.Windows.exe");
        assert_eq!(terminate_process_at_path(&missing).unwrap(), 0);
        assert!(!is_process_running_at_path(&missing));
    }

    /// 未注册的临时目录不得被判定为已注册（否则会去唤起别人的游戏）。
    #[cfg(windows)]
    #[test]
    fn temp_dir_is_not_registered() {
        assert!(!crate::modules::home::inject::imports_hook_dll(
            &std::env::temp_dir().join("x.exe")
        ));
    }

    /// 通用 hook 交接变量必须齐备；客户端清单变量只在客户端模式额外追加。
    #[test]
    fn hook_env_carries_the_full_handover() {
        use copper_core_hook::contract as contract;
        let dir = std::path::Path::new("D:/v/demo");
        let meta = VersionMeta {
            version_type: "release".into(),
            ..Default::default()
        };
        let env = hook_env(dir, &meta);
        let get = |key: &str| {
            env.iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        // 路径按原样透传（Windows 上反斜杠是常态，但这里不依赖具体形态）
        assert_eq!(get(contract::ENV_ROOT), dir.to_string_lossy());
        assert_eq!(
            get(contract::ENV_DATA_DIR),
            super::super::isolate::data_dir(dir, &meta)
                .to_string_lossy()
        );
        assert_eq!(get(contract::ENV_CHANNEL), "release");
        assert!(get(contract::ENV_PRELOAD).ends_with("copper-preload.json"));
        // 默认 game_version 为空 → 解析不出 1.26+ → 按旧布局落在数据目录
        assert_eq!(
            get(contract::ENV_TEMP),
            super::super::isolate::data_dir(dir, &meta).to_string_lossy()
        );
        assert_eq!(env.len(), 5, "默认交接变量数量固定，多了会让交接内容漂移");
        assert!(!env.iter().any(|(key, _)| key == contract::ENV_CLIENTS));
        assert!(!env.iter().any(|(key, _)| key == contract::ENV_CLIENT_STATUS));
    }

    /// 纠正 `registered` 幂等，且只动这一个字段。
    #[test]
    fn demote_registered_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("copper_demote_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let meta = VersionMeta {
            name: "demo".into(),
            registered: true,
            ..Default::default()
        };
        VersionMeta::write(&dir, &meta).unwrap();

        demote_registered(&dir);
        let after = VersionMeta::read(&dir).unwrap();
        assert!(!after.registered);
        assert_eq!(after.name, "demo");

        // 再调一次不报错，也不改动其它字段
        demote_registered(&dir);
        assert!(!VersionMeta::read(&dir).unwrap().registered);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 编辑器门槛以下的实例不得硬塞 `-Editor`（那只会让游戏启动失败）。
    #[test]
    fn editor_switch_is_ignored_below_threshold() {
        assert!(!super::super::isolate::supports_editor_mode(
            "1.21.40.10",
            "release"
        ));
        assert!(super::super::isolate::supports_editor_mode(
            "1.21.50.0",
            "release"
        ));
    }

    /// 实机验收：真的把游戏拉起来、真的注入 hook DLL。
    ///
    /// 隔离能不能用，最终只能这样验 —— 单测覆盖不到「加载器会不会拒绝这份 DLL」，
    /// 覆盖不到「游戏会不会照着重定向后的目录写数据」。
    ///
    /// 默认 `#[ignore]`：它会真的启动游戏（本机需已安装实例、且会消耗显存）。
    /// 跑法：
    ///
    /// ```powershell
    /// $env:COPPER_LIVE_LAUNCH = "D:\...\versions\1.26.52.03"
    /// $env:COPPER_LIVE_WATCH_SECS = "90"
    /// cargo test -p copper-core --lib launch::tests::live_launch_isolates -- --ignored --nocapture
    /// ```
    #[cfg(windows)]
    #[test]
    #[ignore = "会真的启动游戏；需 COPPER_LIVE_LAUNCH 指向实例目录"]
    fn live_launch_isolates() {
        let Ok(version_dir) = std::env::var("COPPER_LIVE_LAUNCH") else {
            panic!("必须设置 COPPER_LIVE_LAUNCH 为实例目录");
        };
        let version_dir = std::path::PathBuf::from(version_dir);
        let name = version_dir
            .file_name()
            .expect("实例目录必须有名字")
            .to_string_lossy()
            .into_owned();
        let watch_secs: u64 = std::env::var("COPPER_LIVE_WATCH_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);

        // 让 `Paths::versions_root` 指向这个实例的父目录：测试要跑的就是真实启动链路。
        let root = version_dir
            .parent()
            .expect("实例目录必须有父目录")
            .to_path_buf();
        std::env::set_var("COPPER_VERSIONS_DIR", &root);
        let scratch = std::env::temp_dir().join(format!("copper_live_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&scratch);
        let paths = Arc::new(Paths::with_root(scratch.clone()));
        let db = Arc::new(
            crate::services::database::DatabaseService::open(&scratch.join("live.db"))
                .expect("打开测试数据库"),
        );
        db.migrate_scope(
            "core",
            crate::services::database::CORE_MIGRATIONS,
        )
        .expect("迁移 core schema");
        let events = Arc::new(EventBus::new());
        let settings = Arc::new(
            SettingsService::new(db.clone(), events.clone(), Default::default())
                .expect("创建设置服务"),
        );
        let runtime = tokio::runtime::Runtime::new().expect("创建 tokio 运行时");
        let ctx = LaunchCtx {
            paths,
            settings,
            db,
            runtime: runtime.handle().clone(),
            events,
            account: None,
            playtime: None,
            hwnd: 0,
        };

        let log = version_dir.join(copper_core_hook::contract::HOOK_LOG_FILE_NAME);
        let _ = std::fs::remove_file(&log);
        let meta = VersionMeta::read(&version_dir).expect("读取实例元数据");
        let data_dir = crate::services::instance_layout::data_dir(&version_dir, &meta);
        let system_dir = std::env::var_os("APPDATA")
            .map(std::path::PathBuf::from)
            .map(|root| {
                root.join(if crate::services::instance_layout::is_preview(&meta) {
                    copper_core_hook::contract::PREVIEW_DATA_DIR
                } else {
                    copper_core_hook::contract::RELEASE_DATA_DIR
                })
            })
            .unwrap_or_default();

        // 可选快速进入：实机探针用，验证 Bedrock 的激活 URI 是否真的落到世界/服务器。
        // 例：COPPER_LIVE_QUICK_PLAY_WORLD="Lucky_Skyblock_V5.16_ft_XylaBun"
        //     COPPER_LIVE_QUICK_PLAY_SERVER="127.0.0.1:19132"
        let quick_play = match (
            std::env::var("COPPER_LIVE_QUICK_PLAY_WORLD"),
            std::env::var("COPPER_LIVE_QUICK_PLAY_SERVER"),
        ) {
            (Ok(world), _) if !world.trim().is_empty() => {
                Some(QuickPlayTarget::Singleplayer(world))
            }
            (_, Ok(server)) if !server.trim().is_empty() => {
                Some(QuickPlayTarget::Multiplayer(server))
            }
            _ => None,
        };
        if let Some(target) = quick_play.as_ref() {
            println!("[live] 快速进入目标 = {target:?}");
        }
        launch_game_with_quick_play(&ctx, &name, true, quick_play)
            .expect("启动链路必须成功（注入失败会在这里显式报错）");
        let exe = game_exe_path(&version_dir);
        let pid = find_pid_at_path(&exe).unwrap_or(0);
        println!("[live] 游戏 pid = {pid}");
        std::thread::sleep(std::time::Duration::from_secs(8));
        println!(
            "[live] 8s 后存活={} 仍在运行={}",
            pid != 0 && crate::modules::home::monitor::is_process_alive(pid),
            is_process_running_at_path(&exe)
        );

        let count_files = |dir: &std::path::Path| -> usize {
            walk(dir).count()
        };
        let instance_before = count_files(&data_dir);
        let system_before = count_files(&system_dir);

        // 等 hook 日志出现：注入侧的 worker 线程写第一行「注入侧就绪」即证明
        // DLL 已经进了游戏进程并跑到了工作线程（这一步过不去，后面全都不成立）。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(watch_secs);
        let mut ready = false;
        while std::time::Instant::now() < deadline {
            if log.is_file()
                && std::fs::read_to_string(&log)
                    .unwrap_or_default()
                    .contains("注入侧就绪")
            {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        println!(
            "[live] ---- {} ----\n{text}\n--------------------",
            log.display()
        );
        assert!(ready, "注入侧没有就绪：hook DLL 未进入游戏进程，或 DllMain 未跑完");

        // 隔离成不成立看这一行：替换数为 0 就等于没有 hook。
        let replaced: usize = text
            .lines()
            .find(|line| line.contains("个导入槽"))
            .and_then(|line| {
                line.split("替换 ")
                    .nth(1)
                    .and_then(|rest| rest.split(' ').next())
                    .and_then(|n| n.parse().ok())
            })
            .expect("日志里没有 hook 安装结论：安装报告没有落盘");
        assert!(replaced > 0, "目录重定向一个导入槽都没命中：隔离不会生效");

        // 让游戏真正跑一会儿，让它自己走到调用目录 API 的那一步。
        let settle: u64 = std::env::var("COPPER_LIVE_SETTLE_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        std::thread::sleep(std::time::Duration::from_secs(settle));
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        println!("[live] ---- 稳态 {} ----\n{text}\n--------------------", log.display());

        // 这才是隔离生效的直接证据：不是「槽换掉了」，而是**游戏进程自己的调用**
        // 经过了重定向函数、并拿到了实例目录。
        //
        // 注意：未登录 Xbox 的机器上，游戏会停在登录/授权界面，**根本不会走到**
        // 解析数据目录那一段代码 —— 那样三个 API 一次都不会被调用。所以这里是
        // 「调到了就必须被重定向」，而不是「必须被调用」：前者任何机器上都成立，
        // 后者只在已登录的机器上成立。
        let mut redirected_any = false;
        for api in [
            "SHGetKnownFolderPath(RoamingAppData)",
            "GetTempPathA",
            "GetTempPathW",
        ] {
            let marker = format!("游戏首次调用 {api}");
            if text.contains(&marker) {
                redirected_any = true;
                println!("[live] {marker} -> 已重定向");
            } else {
                println!("[live] {marker} -> 本次未观察到（游戏未进入目录解析阶段）");
            }
        }
        // 一旦观察到调用，就必须每一条都被重定向到实例目录，不能有漏网的。
        for line in text.lines().filter(|line| line.contains("游戏调用了 ")) {
            assert!(
                line.contains("未重定向") && line.contains("FOLDERID"),
                "出现了预期之外的重定向结果：{line}"
            );
        }
        if !redirected_any {
            println!(
                "[live] 注意：本次未观察到游戏调用目录 API（未登录 Xbox 时游戏停在授权界面）。\
                 注入、hook 安装与预加载清单执行均已验证；数据落点需在已登录的机器上复验。"
            );
        }

        let instance_after = count_files(&data_dir);
        let system_after = count_files(&system_dir);
        println!(
            "[live] 实例数据文件数 {} -> {}\n[live] 系统 %APPDATA% 文件数 {} -> {}",
            instance_before,
            instance_after,
            system_before,
            system_after
        );
        for path in walk(&data_dir).take(40) {
            println!("[live]   实例: {}", path.display());
        }
        // 系统漫游目录必须一个文件都不多：那才是「没隔离」的样子。
        // （游戏没登录时两边都不长数据，所以这里只能断言「没多」，不能断言「多了」。）
        assert_eq!(
            system_after, system_before,
            "系统 {} 有了新增：隔离漏了",
            system_dir.display()
        );

        // 实机探针：保持进程存活，供外部截图 / 读命令行取证；默认 0 表示立即收尾。
        let hold_secs: u64 = std::env::var("COPPER_LIVE_HOLD_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if hold_secs > 0 {
            println!("[live] 保持运行 {hold_secs}s 供外部取证（pid = {pid}）");
            std::thread::sleep(std::time::Duration::from_secs(hold_secs));
        }

        // 收尾：把游戏停掉，别把用户的机器留在「游戏还在跑」的状态。
        terminate_process_at_path(&exe).expect("结束测试启动的游戏");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// 递归枚举目录下的全部条目（实机测试用来数「游戏写了多少文件」）。
    #[cfg(windows)]
    fn walk(dir: &std::path::Path) -> impl Iterator<Item = std::path::PathBuf> + '_ {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|entry| {
                let path = entry.path();
                let children = if path.is_dir() {
                    Box::new(walk(&path).collect::<Vec<_>>())
                } else {
                    Box::new(Vec::new())
                };
                std::iter::once(path).chain(children.into_iter())
            })
    }
}

pub(super) fn validate_extra_args(args: &[String]) -> Result<(), KernelError> {
    if args.len() > 64 || args.iter().any(|arg| arg.len() > 4096 || arg.contains('\0')) {
        return Err(KernelError::InvalidArgument("Invalid one-time game arguments".into()));
    }
    Ok(())
}
