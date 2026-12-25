//! UWP 实例启动：松散注册 → 包数据目录重定向 → 系统激活。
//!
//! 与 GDK 实例的启动链路（挂起启动 + 远程线程注入 hook DLL）**完全分开**：
//!
//! | | GDK | UWP |
//! |---|---|---|
//! | 拉起方式 | `CreateProcessW(CREATE_SUSPENDED)` + 注入 | `IApplicationActivationManager::ActivateApplication` |
//! | 隔离实现 | hook DLL 重定向 `%APPDATA%` / `%TEMP%` | 包状态子目录做成指向实例目录的连接点 |
//! | 前提 | 实例目录里有可执行文件 | 系统里已松散注册该包（注册状态是全局的，同一时刻只指向一个实例） |
//! | 加载器 | LeviLamina 可注入 | 不支持（见 `uwp_deploy` 模块注释第 2 条） |
//!
//! # 为什么每次启动都要重新注册 / 重定向
//!
//! 包注册是**包族级**的全局状态：同一包族在系统里只能有一个注册，它指向哪个目录，
//! 激活就从哪个目录拉起。用户切换实例、或系统在别处（商店安装）动过这个包族之后，
//! 记录都会变。因此这两步放在**启动前每次执行**，而且都是幂等的：
//!
//! - 注册：已经指向本实例时 `RegisterPackageByUriAsync` 是空操作（`uwp_deploy::register`
//!   带 `ForceUpdateFromAnyVersion`，结束时回读校验指向）；
//! - 重定向：连接点已经指对时零写入（`uwp_deploy::redirect_data_dirs` 幂等）。
//!
//! # 前置条件与失败文案
//!
//! 松散注册要求系统开启**开发者模式**（`0x80073CFF`）；依赖框架缺失会报
//! `0x80073CF3`。这两类失败必须原样透传成可读原因——用户能据此去改系统设置，
//! 而一句「启动失败」永远引导不到那里。

use std::path::Path;

use crate::platform::uwp::package::PackageManifest;

use crate::error::KernelError;
use crate::platform::uwp::deploy as uwp_deploy;

use super::isolate;
use crate::services::instance_metadata::{UwpVersionMeta, VersionMeta};

// 同一启动器进程内，启动、删除和重命名不能交错修改系统包状态。
static PACKAGE_OPERATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn package_operation() -> Result<std::sync::MutexGuard<'static, ()>, KernelError> {
    PACKAGE_OPERATION
        .try_lock()
        .map_err(|_| KernelError::Config("正在处理另一个 UWP 实例，请等操作完成后重试。".into()))
}

fn package_error(name: &str, stage: &str, error: impl std::fmt::Display) -> KernelError {
    let detail = error.to_string();
    let next = if detail.contains("0x80073CFF") || detail.contains("0x80073D2C") {
        "打开 Windows 设置，搜索「开发人员模式」，将其开启后回到铜傀儡再次点击启动。"
    } else if detail.contains("0x80073CF3")
        && detail.contains("Microsoft.Services.Store.Engagement")
    {
        "Windows 缺少此游戏版本需要的 Microsoft Store Engagement 框架。先打开 Microsoft Store → 库 → 获取更新，再回到铜傀儡重试。如果仍然提示缺少该框架，请参考微软官方说明获取 Microsoft.Services.Store.Engagement： https://learn.microsoft.com/zh-cn/windows/uwp/monetize/microsoft-store-services-sdk 。不需要卸载游戏、删除存档或手动注销 Minecraft。"
    } else if detail.contains("0x80073CF3") {
        "Windows 报告依赖或包冲突。请先在 Microsoft Store 的「库」中获取更新，再回到铜傀儡点击启动；若仍失败，请附上下方系统错误。"
    } else if detail.contains("0x80073D02") {
        "请保存并正常退出正在运行的 Minecraft，然后回到铜傀儡再次点击启动。"
    } else {
        "可回到实例页重试；若仍失败，请附上下方系统错误。"
    };
    KernelError::Config(format!(
        "实例「{name}」{stage}失败。{next} 系统详情：{detail}"
    ))
}

/// 启动前的完整准备：注册包 → 重定向数据目录，返回游戏进程 pid。
///
/// 返回 pid 之后由调用方（`launch::launch_game`）交给监控任务；本函数不做任何
/// 「等窗口」的判定，那属于监控的职责。
pub fn start(name: &str, dir: &Path, meta: &VersionMeta) -> Result<u32, KernelError> {
    let identity = meta.uwp_identity().ok_or_else(|| {
        KernelError::InvalidArgument(format!(
            "实例 `{name}` 缺少 UWP 包身份信息（version.json 的 uwp 字段），请重新安装"
        ))
    })?;

    let _operation = package_operation()?;
    let manifest = PackageManifest::read_dir(dir)
        .and_then(|m| {
            m.validate()?;
            Ok(m)
        })
        .map_err(|error| package_error(name, "校验安装", error))?;
    if !manifest
        .identity_name
        .eq_ignore_ascii_case(&identity.identity_name)
        || !manifest
            .family_name()
            .eq_ignore_ascii_case(&identity.family_name)
        || manifest.application_id != identity.application_id
        || (!identity.package_version.is_empty()
            && manifest.package_version != identity.package_version)
        || !dir.join(&manifest.executable).is_file()
    {
        return Err(KernelError::Config(format!(
            "实例「{name}」的 UWP 游戏文件与安装记录不符，请重新安装。"
        )));
    }
    let registered = uwp_deploy::query(&identity.identity_name)
        .map_err(|error| package_error(name, "查询注册", error))?;
    ensure_game_closed(dir)?;
    let managed_previous = registered.as_ref().filter(|package| {
        let previous = &package.install_location;
        package.development_mode
            && !previous.as_os_str().is_empty()
            && previous
                .parent()
                .zip(dir.parent())
                .is_some_and(|(a, b)| same_path(a, b))
            && VersionMeta::read(previous).is_some_and(|meta| {
                meta.is_uwp()
                    && meta.uwp_identity().is_some_and(|old| {
                        old.family_name.eq_ignore_ascii_case(&identity.family_name)
                    })
            })
    });
    if let Some(previous) = managed_previous {
        ensure_game_closed(&previous.install_location)?;
    }
    let registered = uwp_deploy::register(dir, managed_previous)
        .map_err(|error| package_error(name, "注册 UWP 游戏", error))?;
    log::info!(
        "[home/uwp] 实例 {name} 已注册：{} ({})",
        registered.full_name,
        registered.install_location.display()
    );

    // 2) 数据隔离：把包状态下的游戏数据子目录指向实例目录（幂等）。
    let data_dir = isolate::data_dir(dir, meta);
    isolate::ensure_skeleton(dir, meta)?;
    let report =
        uwp_deploy::redirect_data_dirs(&identity.family_name, &data_dir).map_err(|error| {
            KernelError::Config(format!("实例 `{name}` 的 UWP 数据目录隔离失败: {error}"))
        })?;
    if !report.moved_aside.is_empty() {
        log::warn!(
            "[home/uwp] 实例 `{name}` 接管包数据时让位了 {} 个已有目录（用户数据未删除）: {:?}",
            report.moved_aside.len(),
            report.moved_aside
        );
    }
    log::info!(
        "[home/uwp] 实例 `{name}` 数据目录：{}（重定向 {} 项）",
        data_dir.display(),
        report.redirected.len()
    );

    // 3) 系统激活：走包身份，和商店安装的启动方式完全一致。
    let aumid = identity.app_user_model_id();
    let pid = uwp_deploy::activate(&aumid).map_err(|error| {
        KernelError::Config(format!("实例 `{name}` 激活失败（{aumid}）: {error}"))
    })?;
    #[cfg(windows)]
    let expected_exe = dir.join(&manifest.executable);
    #[cfg(windows)]
    if crate::platform::game_process::find_pid_at_path(&expected_exe) != Some(pid) {
        return Err(KernelError::Config(format!(
            "实例「{name}」未启动到所选版本。请退出游戏后再点启动；若仍失败，请提交启动器日志。"
        )));
    }
    log::info!("[home/uwp] 实例 `{name}` 已激活，pid={pid}");
    Ok(pid)
}

fn ensure_game_closed(dir: &Path) -> Result<(), KernelError> {
    if ["Minecraft.Windows.exe", "Minecraft.Win10.DX11.exe"]
        .iter()
        .any(|exe| crate::platform::game_process::is_process_running_at_path(&dir.join(exe)))
    {
        return Err(KernelError::InvalidArgument(
            "Minecraft UWP 游戏仍在运行。请保存并退出游戏，然后重试；铜傀儡不会强制关闭游戏。"
                .into(),
        ));
    }
    Ok(())
}

/// 调用方持有包操作锁，直到删除或重命名结束。
pub(super) fn cleanup(dir: &Path, meta: &VersionMeta) -> Result<(), KernelError> {
    ensure_game_closed(dir)?;
    let identity = meta.uwp_identity().ok_or_else(|| {
        KernelError::Config("实例缺少 UWP 包身份，无法确认可安全删除或重命名。".into())
    })?;
    uwp_deploy::unregister(dir).map_err(|error| package_error(&meta.name, "清理注册", error))?;
    uwp_deploy::clear_data_redirect(&identity.family_name, &isolate::data_dir(dir, meta))
        .map_err(|error| package_error(&meta.name, "断开数据连接", error))?;
    Ok(())
}

/// 该实例对应的 UWP 包当前是否注册在别处（供设置页/诊断用）。
pub fn registered_elsewhere(identity: &UwpVersionMeta, dir: &Path) -> Result<bool, KernelError> {
    let registered = uwp_deploy::query(&identity.identity_name)
        .map_err(|error| KernelError::Config(format!("查询 UWP 包注册状态失败: {error}")))?;
    Ok(match registered {
        Some(package) => !same_path(&package.install_location, dir),
        None => false,
    })
}

fn same_path(left: &Path, right: &Path) -> bool {
    let normalize = |path: &Path| {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        resolved
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    normalize(left) == normalize(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_identity_is_rejected_before_any_system_call() {
        // 元数据缺 UWP 身份时必须**在触碰系统之前**失败：没有身份就无从激活，
        // 先去注册只会把一个必然失败的包注册进系统。
        let dir = std::path::Path::new("D:/v/demo");
        let meta = VersionMeta {
            name: "demo".into(),
            version_type: "release".into(),
            package_type: Some("uwp".into()),
            ..Default::default()
        };
        let error = start("demo", dir, &meta).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("UWP 包身份"),
            "错误应点名缺失的身份信息: {text}"
        );
    }
}
