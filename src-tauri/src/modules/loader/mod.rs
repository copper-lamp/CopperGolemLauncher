//! 实例级加载器（LeviLamina 客户端 workspace）管理。
//!
//! 分层边界：
//! - 协议与事务在 [`crate::modules::lip`]：清单解析、依赖求解、下载、journal 安装/卸载；
//! - 本模块只负责「实例」语义：平台环境、版本可用性、状态查询、启动前恢复与事件。
//!
//! 平台差异：
//! - 桌面沿用 [`crate::modules::lip::Environment::current`]（win-x64 / osx-* / linux-*）；
//! - Android 固定 `client` + `android-arm64`，与宿主 ABI 一致。
//!
//! 上游当前没有 Android 构建时，远程版本列表必须为空并给出原因；本地包仍可安装，
//! 但同样要经过清单里的平台匹配校验，不能把桌面二进制当成 Android 加载器放进实例。

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::KernelError;
use crate::modules::home::meta::{resolve_version_dir, VersionMeta};
use crate::modules::lip::source::{GitRef, PackageSource};
use crate::modules::lip::{self, Cancel, Environment, LipError, Sink};
use crate::state::KernelContext;

pub mod job;

/// LeviLamina 的 lip 包引用基址（安装时最后拼 `@<version>`）。
pub const LEVILAMINA_PACKAGE_REF: &str = "github.com/LiteLDev/LeviLamina#client";
/// LeviLamina 在 state.json 里的规范化身份（owner/repo 小写）。
pub const LEVILAMINA_IDENTITY: &str = "liteldev/levilamina";

/// 加载器状态（实例页直接渲染）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoaderStatus {
    pub instance: String,
    pub workspace: String,
    pub platform: String,
    pub installed: bool,
    pub version: Option<String>,
    /// 有未完成的 journal：启动前必须恢复。
    pub pending_recovery: bool,
    /// 远程安装是否可用（无对应平台构建时为 false，但仍然允许本地包）。
    pub remote_install_available: bool,
    /// 本地包安装始终可用；平台不匹配时由安装流程给出明确错误。
    pub local_install_available: bool,
    /// 阻止安装/启动的原因（code + detail）。
    pub blockers: Vec<LoaderBlocker>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoaderBlocker {
    pub code: String,
    pub detail: String,
}

/// 一个可选加载器版本。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoaderVersionOption {
    pub version: String,
    pub compatible: bool,
}

/// 版本查询结果；`reason` 非空表示当前没有可选版本。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoaderVersions {
    pub instance: String,
    pub game_version: String,
    pub platform: String,
    pub versions: Vec<LoaderVersionOption>,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

/// 当前平台对应的 lip 环境。
pub fn environment() -> Environment {
    Environment::current()
}

fn instance_dir(kernel: &KernelContext, instance: &str) -> Result<PathBuf, KernelError> {
    let dir = resolve_version_dir(&kernel.versions_root(), instance)?;
    if !dir.is_dir() {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{instance}` 不存在"
        )));
    }
    if VersionMeta::read(&dir).is_none() {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{instance}` 缺少 version.json"
        )));
    }
    Ok(dir)
}

/// 实例对应的游戏版本号：Android 用 APK 的 versionName，桌面用元数据。
fn instance_game_version(dir: &Path) -> Option<String> {
    let meta = VersionMeta::read(dir)?;
    meta.android
        .map(|android| android.version_name)
        .filter(|value| !value.trim().is_empty())
        .or_else(|| Some(meta.game_version).filter(|value| !value.trim().is_empty()))
}

fn is_levilamina(package: &lip::InstalledPackage) -> bool {
    package.manifest.id.eq_ignore_ascii_case(LEVILAMINA_IDENTITY)
        || package
            .manifest
            .id
            .eq_ignore_ascii_case("github.com/liteldev/levilamina")
}

fn engine(kernel: &KernelContext) -> Result<lip::Engine, KernelError> {
    lip::Engine::new_with_proxy(
        environment(),
        kernel.paths().cache_dir().join("lip"),
        kernel.github_proxy().resolver(),
    )
    .map_err(|error| KernelError::Module(format!("初始化加载器引擎失败：{error}")))
}

fn map_lip(error: LipError) -> KernelError {
    match error {
        LipError::WorkspaceLocked => {
            KernelError::Conflict("loader_workspace_busy: 实例加载器正被其它操作占用".into())
        }
        LipError::InvalidWorkspace => {
            KernelError::InvalidArgument("loader_workspace_invalid: 实例目录不可用".into())
        }
        LipError::Cancelled => KernelError::Cancelled("加载器操作已取消".into()),
        LipError::Unsupported(message) => KernelError::InvalidArgument(message),
        other => KernelError::Module(format!("loader: {other}")),
    }
}

fn current_version(state: &lip::State) -> Option<String> {
    state
        .packages
        .iter()
        .find(|package| is_levilamina(package))
        .map(|package| package.manifest.version.clone())
}

/// 读取状态，不做网络访问。
pub fn status(kernel: &KernelContext, instance: &str) -> Result<LoaderStatus, KernelError> {
    let dir = instance_dir(kernel, instance)?;
    let state = lip::read_state(&dir).map_err(map_lip)?;
    let version = current_version(&state);
    let pending_recovery = lip::workspace::has_pending(&dir);
    let mut blockers = Vec::new();
    if crate::modules::home::compatibility::is_bound(&dir) {
        blockers.push(LoaderBlocker {
            code: "compat_mode_unsupported".into(),
            detail: "兼容绑定实例不支持加载器管理".into(),
        });
    }
    if pending_recovery {
        blockers.push(LoaderBlocker {
            code: "pending_recovery".into(),
            detail: "上次安装/卸载未完成，需要先恢复".into(),
        });
    }
    Ok(LoaderStatus {
        instance: instance.to_string(),
        workspace: dir.to_string_lossy().to_string(),
        platform: environment().platform,
        installed: version.is_some(),
        version,
        pending_recovery,
        // 远程可用性由 `versions` 的探测结果告诉前端；这里不替它下结论。
        remote_install_available: blockers.is_empty(),
        local_install_available: blockers.is_empty(),
        blockers,
    })
}

/// 查询可用加载器版本。
///
/// Android：探测上游最新清单是否含 `client` + `android-arm64` 条目。上游当前
/// 只有 `win-x64` 时返回空列表 + `no_android_build`，绝不伪造「可安装」。
/// 桌面：沿用版本库（与游戏下载页的加载器下拉同源）。
pub async fn versions(
    kernel: &KernelContext,
    instance: &str,
) -> Result<LoaderVersions, KernelError> {
    let dir = instance_dir(kernel, instance)?;
    let game_version = instance_game_version(&dir).unwrap_or_default();
    let env = environment();
    #[cfg(not(target_os = "android"))]
    {
        let catalog = crate::modules::content_download::loader_catalog::LoaderCatalog::load(
            kernel.paths().cache_dir(),
            kernel.github_proxy(),
        )
        .await;
        return Ok(match catalog {
            Ok(catalog) => LoaderVersions {
                instance: instance.to_string(),
                game_version: game_version.clone(),
                platform: env.platform,
                versions: catalog
                    .options_for(&game_version)
                    .into_iter()
                    .map(|option| LoaderVersionOption {
                        version: option.version,
                        compatible: option.compatible,
                    })
                    .collect(),
                reason: None,
                detail: None,
            },
            Err(error) => LoaderVersions {
                instance: instance.to_string(),
                game_version,
                platform: env.platform,
                versions: Vec::new(),
                reason: Some("catalog_unavailable".into()),
                detail: Some(error.to_string()),
            },
        });
    }
    #[cfg(target_os = "android")]
    {
        let engine = engine(kernel)?;
        let cancel = Cancel::new();
        let source = PackageSource::parse(LEVILAMINA_PACKAGE_REF).map_err(map_lip)?;
        let mut probe = source.clone();
        probe.reference = Some(GitRef::Latest);
        let (tags, probe_result) = tokio::join!(
            engine.remote.versions(&source, &cancel),
            engine.remote.fetch_package(&probe, &env, &cancel, None)
        );
        let available = matches!(
            &probe_result,
            Ok(package) if package.file.entry(&source.variant, &env).is_some()
        );
        if !available {
            return Ok(LoaderVersions {
                instance: instance.to_string(),
                game_version,
                platform: env.platform,
                versions: Vec::new(),
                reason: Some("no_android_build".into()),
                detail: Some(
                    "上游 LeviLamina 当前没有 Android 构建；可安装本地构建的客户端包"
                        .into(),
                ),
            });
        }
        let mut list = match tags {
            Ok(tags) => tags,
            Err(error) => {
                return Ok(LoaderVersions {
                    instance: instance.to_string(),
                    game_version,
                    platform: env.platform,
                    versions: Vec::new(),
                    reason: Some("catalog_unavailable".into()),
                    detail: Some(error.to_string()),
                });
            }
        };
        list.sort_by(|a, b| b.cmp(a));
        Ok(LoaderVersions {
            instance: instance.to_string(),
            game_version,
            platform: env.platform,
            versions: list
                .into_iter()
                .map(|version| LoaderVersionOption {
                    version: version.to_string(),
                    compatible: true,
                })
                .collect(),
            reason: None,
            detail: None,
        })
    }
}

/// 安装/更新加载器。
///
/// `package_path` 非空时安装本地包（`.zip` / 目录），否则按 GitHub 版本安装；
/// 两者都要求清单里存在当前平台的 `client` 条目。
///
/// 这是同步入口（调用方等待安装结束）。版本管理卡片走 [`job`] 投递到下载中心，
/// 复用 [`install_with_sink`] 的同一套安装逻辑。
pub async fn install(
    kernel: &KernelContext,
    instance: &str,
    version: Option<&str>,
    package_path: Option<&str>,
) -> Result<LoaderStatus, KernelError> {
    let cancel = Cancel::new();
    let sink = progress_sink(kernel, instance);
    install_with_sink(kernel, instance, version, package_path, false, &cancel, &sink).await
}

/// 可注入进度与取消标记的安装入口。
///
/// `force=true` 时即使目标版本已经安装也会重新下载并覆盖（用于「重装」）；
/// 否则已安装的同一版本会被引擎判为无需变更。
pub async fn install_with_sink(
    kernel: &KernelContext,
    instance: &str,
    version: Option<&str>,
    package_path: Option<&str>,
    force: bool,
    cancel: &Cancel,
    sink: &Sink,
) -> Result<LoaderStatus, KernelError> {
    let dir = instance_dir(kernel, instance)?;
    if crate::modules::home::compatibility::is_bound(&dir) {
        return Err(KernelError::InvalidArgument("compat_mode_unsupported".into()));
    }
    let Some(meta) = VersionMeta::read(&dir) else {
        return Err(KernelError::InvalidArgument("instance_meta_missing".into()));
    };
    if meta.is_uwp() {
        return Err(KernelError::InvalidArgument("uwp_loader_unsupported".into()));
    }
    if crate::modules::home::launch::is_process_running_at_path(
        &crate::modules::home::launch::game_exe_path(&dir),
    ) {
        return Err(KernelError::InvalidArgument("game_running".into()));
    }
    lip::workspace::recover_pending(&dir).map_err(map_lip)?;

    let env = environment();
    let engine = engine(kernel)?;
    let source = PackageSource::parse(LEVILAMINA_PACKAGE_REF).map_err(map_lip)?;

    let request = match package_path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.is_absolute() || !path.exists() {
                return Err(KernelError::InvalidArgument(
                    "loader_package_invalid: 本地包路径不存在或不是绝对路径".into(),
                ));
            }
            #[cfg(target_os = "android")]
            {
                let allowed = path.starts_with(kernel.paths().data_dir())
                    || path.starts_with(kernel.paths().cache_dir());
                if !allowed {
                    return Err(KernelError::InvalidArgument(
                        "loader_package_invalid: Android 只能安装应用私有目录内的包".into(),
                    ));
                }
            }
            let mut local = PackageSource::parse(&path.to_string_lossy()).map_err(map_lip)?;
            local.variant = source.variant.clone();
            // Local packages must carry the same platform entry as remote ones.
            let package = engine
                .remote
                .fetch_package(&local, &env, cancel, None)
                .await
                .map_err(map_lip)?;
            if package.file.entry(&local.variant, &env).is_none() {
                return Err(KernelError::InvalidArgument(format!(
                    "loader_package_platform_unsupported: 包内没有 {} 条目",
                    env.platform
                )));
            }
            format!("{}#{}", path.to_string_lossy(), local.variant)
        }
        None => {
            let selected = version.map(str::trim).filter(|value| !value.is_empty());
            if let Some(selected) = selected {
                let mut probe = source.clone();
                probe.reference = Some(GitRef::Version(
                    semver::Version::parse(selected.trim_start_matches('v')).map_err(|_| {
                        KernelError::InvalidArgument("loader_version_invalid".into())
                    })?,
                ));
                let package = engine
                    .remote
                    .fetch_package(&probe, &env, cancel, None)
                    .await
                    .map_err(map_lip)?;
                if package.file.entry(&probe.variant, &env).is_none() {
                    return Err(KernelError::InvalidArgument(format!(
                        "loader_platform_unsupported: 版本 {selected} 没有 {} 构建",
                        env.platform
                    )));
                }
                format!("{LEVILAMINA_PACKAGE_REF}@{selected}")
            } else {
                let mut probe = source.clone();
                probe.reference = Some(GitRef::Latest);
                let package = engine
                    .remote
                    .fetch_package(&probe, &env, cancel, None)
                    .await
                    .map_err(map_lip)?;
                if package.file.entry(&probe.variant, &env).is_none() {
                    return Err(KernelError::InvalidArgument(
                        "no_android_build: 上游没有适用于当前平台的构建".into(),
                    ));
                }
                LEVILAMINA_PACKAGE_REF.to_string()
            }
        }
    };

    let state = engine
        .install(&dir, &[request], force, true, sink, cancel)
        .await
        .map_err(map_lip)?;
    let installed = current_version(&state);
    update_meta_loader(&dir, installed.as_deref())?;
    kernel.events().publish(
        "loader.changed",
        serde_json::json!({
            "instance": instance,
            "installed": installed.is_some(),
            "version": installed,
        }),
    );
    status(kernel, instance)
}

/// 卸载加载器（同时移除它的依赖闭包）。
pub async fn uninstall(
    kernel: &KernelContext,
    instance: &str,
) -> Result<LoaderStatus, KernelError> {
    let dir = instance_dir(kernel, instance)?;
    if crate::modules::home::compatibility::is_bound(&dir) {
        return Err(KernelError::InvalidArgument("compat_mode_unsupported".into()));
    }
    lip::workspace::recover_pending(&dir).map_err(map_lip)?;

    let state = lip::read_state(&dir).map_err(map_lip)?;
    let refs: Vec<String> = state
        .packages
        .iter()
        .filter(|package| package.explicit && is_levilamina(package))
        .map(|package| package.source_ref.clone())
        .collect();
    if refs.is_empty() {
        return status(kernel, instance);
    }
    let engine = engine(kernel)?;
    let sink = progress_sink(kernel, instance);
    let cancel = Cancel::new();
    let state = engine
        .uninstall(&dir, &refs, false, &sink, &cancel)
        .await
        .map_err(map_lip)?;
    let installed = current_version(&state);
    update_meta_loader(&dir, installed.as_deref())?;
    kernel.events().publish(
        "loader.changed",
        serde_json::json!({
            "instance": instance,
            "installed": installed.is_some(),
            "version": installed,
        }),
    );
    status(kernel, instance)
}

/// 显式恢复一次中断的安装/卸载。
pub fn recover(kernel: &KernelContext, instance: &str) -> Result<LoaderStatus, KernelError> {
    let dir = instance_dir(kernel, instance)?;
    lip::workspace::recover_pending(&dir).map_err(map_lip)?;
    status(kernel, instance)
}

/// 启动前恢复：未完成的 journal 不处理会让游戏加载到一半的文件。
///
/// 失败必须阻止启动：这时的 `mods/` 可能是半套文件，继续只会得到更难诊断的崩溃。
pub fn recover_before_launch(dir: &Path) -> Result<(), KernelError> {
    if !lip::workspace::has_pending(dir) {
        return Ok(());
    }
    lip::workspace::recover_pending(dir).map_err(map_lip)?;
    log::info!("[loader] 实例 `{}` 已恢复中断的加载器操作", dir.display());
    Ok(())
}

fn update_meta_loader(dir: &Path, version: Option<&str>) -> Result<(), KernelError> {
    let Some(mut meta) = VersionMeta::read(dir) else {
        return Ok(());
    };
    let changed = meta.loader.as_deref() != version;
    meta.loader = version.map(str::to_string);
    if changed {
        VersionMeta::write(dir, &meta)?;
    }
    Ok(())
}

fn progress_sink(kernel: &KernelContext, instance: &str) -> Sink {
    let events = kernel.events().clone();
    let instance = instance.to_string();
    Sink::new(move |event| {
        let (stage, percent, item) = match event {
            lip::LipEvent::Stage(stage) => (stage.to_string(), None, None),
            lip::LipEvent::Progress { item, percent } => {
                ("installing".to_string(), percent, Some(item))
            }
            lip::LipEvent::Log(text) => ("log".to_string(), None, Some(text)),
        };
        events.publish(
            "loader.progress",
            serde_json::json!({
                "instance": instance,
                "stage": stage,
                "percent": percent,
                "item": item,
            }),
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_matches_host_abi() {
        let env = environment();
        assert_eq!(env.side, "client");
        if cfg!(target_os = "android") {
            assert_eq!(env.platform, "android-arm64");
        } else if cfg!(target_os = "windows") {
            assert!(env.platform.starts_with("win-"));
        }
    }

    #[test]
    fn levilamina_identity_is_case_insensitive() {
        let mut package = lip::InstalledPackage {
            manifest: lip::manifest::PackageFile {
                format: 4,
                id: "LiteLDev/LeviLamina".into(),
                version: "26.51.9".into(),
                info: Default::default(),
                variants: Default::default(),
            },
            variant: "client".into(),
            explicit: true,
            source_ref: "github.com/LiteLDev/LeviLamina#client".into(),
            commit: None,
            files: Vec::new(),
        };
        assert!(is_levilamina(&package));
        package.manifest.id = "github.com/liteldev/levilamina".into();
        assert!(is_levilamina(&package));
        package.manifest.id = "github.com/example/other".into();
        assert!(!is_levilamina(&package));
    }
}
