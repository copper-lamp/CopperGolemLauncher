//! 游戏进程的宿主查询与控制；不负责准备实例或监控启动生命周期。

use std::path::PathBuf;

use crate::error::KernelError;
use crate::services::instance_metadata::VersionMeta;

/// Windows GDK 游戏主程序文件名。
pub const GAME_EXE: &str = "Minecraft.Windows.exe";

/// 按路径查找运行中的游戏进程 pid（取第一个）。
///
/// 监控按实例映像路径反查实际游戏进程，确认窗口是否已呈现。
#[cfg(windows)]
pub fn find_pid_at_path(exe_path: &std::path::Path) -> Option<u32> {
    pids_at_path(exe_path).first().copied()
}

/// 非 Windows 平台没有进程枚举，恒为「查不到」。
#[cfg(not(windows))]
pub fn find_pid_at_path(_exe_path: &std::path::Path) -> Option<u32> {
    None
}

/// 检测某路径下是否有游戏进程在运行（Windows 进程枚举，路径归一化比对）。
#[cfg(windows)]
pub fn is_process_running_at_path(exe_path: &std::path::Path) -> bool {
    !pids_at_path(exe_path).is_empty()
}

/// 枚举「映像路径等于 `exe_path`」的游戏进程 pid。
///
/// 按**完整路径**比对而非仅进程名：多版本共存时进程名恒为 `Minecraft.Windows.exe`，
/// 只有路径能把某个实例的进程区分出来。运行检测与结束游戏共用这一份实现，
/// 避免两条链路对「哪个进程属于这个版本」的判断出现分歧。
#[cfg(windows)]
fn pids_at_path(exe_path: &std::path::Path) -> Vec<u32> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };

    let target = normalize_path(exe_path);
    if target.is_empty() {
        return Vec::new();
    }
    let mut pids = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut has_entry = Process32FirstW(snapshot, &mut entry).is_ok();
        while has_entry {
            let exe_name = windows::core::PWSTR(entry.szExeFile.as_ptr() as *mut u16);
            let name = exe_name.to_string().unwrap_or_default();
            if is_game_exe_name(&name) {
                if let Ok(handle) =
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                        false,
                        entry.th32ProcessID,
                    )
                {
                    let mut buf = [0u16; 1024];
                    let mut size = buf.len() as u32;
                    let ok = QueryFullProcessImageNameW(
                        handle,
                        PROCESS_NAME_WIN32,
                        windows::core::PWSTR(buf.as_mut_ptr()),
                        &mut size,
                    )
                    .is_ok();
                    // 已退出的进程可能仍有打开的句柄；映像可查询不代表进程还活着。
                    let running = ok && WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
                    let _ = CloseHandle(handle);
                    if running {
                        let path = String::from_utf16_lossy(&buf[..size as usize]);
                        if normalize_path(std::path::Path::new(&path)) == target {
                            pids.push(entry.th32ProcessID);
                        }
                    }
                }
            }
            has_entry = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    pids
}

/// 非 Windows 平台没有 Windows 映像路径查询，Android 运行状态由宿主管理。
#[cfg(not(windows))]
pub fn is_process_running_at_path(_exe_path: &std::path::Path) -> bool {
    false
}

/// 强制结束该版本目录下运行的游戏进程，返回结束的进程数。
///
/// 语义是「结束进程」而非「请求退出」：Minecraft 没有可用的退出 IPC，
/// 只能终止。进程消失后由 `monitor_after_launch` 的观察循环广播 `game.exited`，
/// 前端按钮因此不需要在命令返回时自行改状态（避免与真实进程状态脱节）。
#[cfg(windows)]
pub fn terminate_process_at_path(exe_path: &std::path::Path) -> Result<usize, KernelError> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, TerminateProcess, PROCESS_TERMINATE,
    };

    let pids = pids_at_path(exe_path);
    if pids.is_empty() {
        return Ok(0);
    }
    let mut killed = 0usize;
    let mut last_error: Option<String> = None;
    for pid in pids {
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
                last_error = Some(format!("进程 {pid} 拒绝访问"));
                continue;
            };
            let ok = TerminateProcess(handle, 1).is_ok();
            let _ = CloseHandle(handle);
            if ok {
                killed += 1;
            } else {
                last_error = Some(format!("进程 {pid} 结束失败"));
            }
        }
    }
    if killed == 0 {
        return Err(KernelError::InvalidArgument(
            last_error.unwrap_or_else(|| "结束游戏失败".into()),
        ));
    }
    Ok(killed)
}

/// 非 Windows 平台（含 Android）：宿主不由本进程托管，不提供强制结束。
#[cfg(not(windows))]
pub fn terminate_process_at_path(_exe_path: &std::path::Path) -> Result<usize, KernelError> {
    Err(KernelError::InvalidArgument(
        "当前平台不支持强制结束游戏".into(),
    ))
}

/// 路径归一化（小写 + 清理 + 去 UNC 前缀），用于进程路径比对。
#[cfg(windows)]
fn normalize_path(p: &std::path::Path) -> String {
    let mut s = p
        .canonicalize()
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_lowercase();
    for prefix in ["\\\\?\\", "\\??\\"] {
        while let Some(stripped) = s.strip_prefix(prefix) {
            s = stripped.to_string();
        }
    }
    s
}

/// 启动器自有实例的游戏主程序；外部绑定必须由调用方单独解析。
///
/// UWP 实例以包清单里的 `Application/@Executable` 为准：0.x 时代的主程序名是
/// `Minecraft.Win10.DX11.exe`，而 GDK 一律是 `Minecraft.Windows.exe`。清单读不出来时
/// 退回 GDK 的默认名（此时启动会以「缺少主程序」明确失败，而不是猜一个不存在的路径）。
///
/// 这里自己读 `version.json` 而不是要求调用方传元数据：进程枚举（`monitor`）、
/// 结束游戏、删除实例三处都要用同一个判定，签名统一才不会出现「某条链路按 GDK 名字
/// 找进程，于是永远找不到」的分叉。
pub(crate) fn owned_game_exe_path(version_dir: &std::path::Path) -> PathBuf {
    if let Some(meta) = VersionMeta::read(version_dir) {
        if meta.is_uwp() {
            if let Ok(manifest) =
                crate::platform::uwp::package::PackageManifest::read_dir(version_dir)
            {
                if let Some(file) = manifest
                    .executable
                    .replace('\\', "/")
                    .rsplit('/')
                    .next()
                    .map(str::to_string)
                {
                    if !file.is_empty() {
                        return version_dir.join(file);
                    }
                }
            }
        }
    }
    version_dir.join(GAME_EXE)
}

/// 游戏主程序的进程名是否属于本启动器识别的游戏。
///
/// 两个名字都要认：UWP 老版本用 `Minecraft.Win10.DX11.exe`，新版本与 GDK 用
/// `Minecraft.Windows.exe`。注入侧的宿主白名单也是这两个名字。
#[cfg(windows)]
fn is_game_exe_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(GAME_EXE) || name.eq_ignore_ascii_case("Minecraft.Win10.DX11.exe") || (name.starts_with("Minecraft.Copper.") && name.ends_with(".exe") && uuid::Uuid::parse_str(&name[17..name.len()-4]).is_ok())
}

