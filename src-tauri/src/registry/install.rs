//! 附加模块安装链路：下载 → 校验 → 解包 → 原子落位 → 一致性复核。
//!
//! 对应 [cgl-libs](../../../docs/cgl-libs.md) 2.9.5「安装流程」：
//!
//! ```text
//! 校验可安装性（平台 / 内核区间 / api_version / yank）
//!   → 投递下载队列（expected_sha256=资产摘要，引擎负责校验）
//!   → 等待下载完成
//!   → 解包到 <modules_dir>/.tmp-<id>（安全校验见 registry::package）
//!   → 包内清单与远端条目 id/version/api_version 一致？（防「元数据说 A、包里是 B」）
//!   → 原子 rename 到 <modules_dir>/<id>
//! ```
//!
//! 安装完成后**不立即装载**（装载只在启动期执行一次，见 [`crate::registry::loader`]），
//! 由调用方提示用户重启——这是产品决策「重启生效」。

use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use copper_downloader::{DownloadOptions, DownloadStatus};

use crate::error::KernelError;
use crate::registry::modules::{is_valid_module_id, validate_host_schema};
use crate::registry::{native_install, package};
use crate::services::registry::model::{parse_semver, Platform};
use crate::state::KernelContext;

static MUTATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) struct MutationGuard;
impl Drop for MutationGuard { fn drop(&mut self) { MUTATING.store(false, std::sync::atomic::Ordering::Release); } }
pub(crate) fn begin_mutation() -> Result<MutationGuard, KernelError> {
    MUTATING.compare_exchange(false, true, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire)
        .map_err(|_| KernelError::Module("另一个模块安装或卸载正在进行".into()))?;
    Ok(MutationGuard)
}

/// 等待下载完成的最长时间（防止异常情况下命令永不返回）。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// 轮询下载状态的间隔。
const DOWNLOAD_POLL_INTERVAL: Duration = Duration::from_millis(300);

/// 安装结果（供命令层返回前端）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct InstallOutcome {
    pub id: String,
    pub version: String,
    /// 是否需要重启才能生效（当前恒为 true）。
    pub restart_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_sha256: Option<String>,
}

/// 安装一个远端条目。返回安装结果或明确错误。
pub async fn install_addon(kernel: &KernelContext, native: &super::native_backend::NativeBackends, id: &str) -> Result<InstallOutcome, KernelError> {
    install_remote(kernel, native, id, None, None).await
}

pub(crate) async fn install_remote(
    kernel: &KernelContext,
    native: &super::native_backend::NativeBackends,
    id: &str,
    market: Option<(&str, Option<&str>)>,
    reporter: Option<&super::market_install_job::Reporter>,
) -> Result<InstallOutcome, KernelError> {
    let id = id.trim();
    if !is_valid_module_id(id) {
        return Err(KernelError::Module(format!(
            "模块 id `{id}` 不合法：必须为两段式小写形态"
        )));
    }

    let registry = kernel.registry();

    // 确保索引已装载：首次安装前用户可能从未刷新过元数据。
    registry.load_index(false).await?;

    let (entries, _) = registry.list_modules().await?;
    let entry = entries
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| KernelError::Module(format!("元数据中不存在模块 `{id}`")))?;

    if let Some((version, _)) = market {
        if entry.version != version {
            return Err(KernelError::Conflict("市场版本已变化，请刷新后重新确认".into())
                .with_code("module", "market_version_changed"));
        }
    }
    check_remote_target(kernel, id, market, &entry.repo, cfg!(any(windows, target_os = "android")))?;

    // 1) 可安装性（平台 / 内核区间 / api_version / yank / 资产摘要）。
    let platform = Platform::current();
    let asset = platform
        .as_ref()
        .and_then(|p| entry.asset_for(p.clone()).cloned());
    if let Some(reason) = crate::services::registry::install_block_reason(
        &entry,
        asset.as_ref(),
        env!("CARGO_PKG_VERSION"),
    ) {
        return Err(KernelError::Module(format!(
            "模块 `{id}` 当前不可安装：{reason}"
        )).with_code("module", reason));
    }
    let asset = asset.ok_or_else(|| {
        KernelError::Module(format!("模块 `{id}` 无当前平台可用资产"))
    })?;

    // 2) 下载到缓存（sha256 由下载引擎校验，避免业务层重复实现）。
    let assets_dir = kernel.paths().cache_dir().join("registry").join("assets");
    std::fs::create_dir_all(&assets_dir)?;
    let download = tempfile::Builder::new().prefix("download-").tempdir_in(&assets_dir)?;
    let file_name = "module.cglm".to_owned();
    let dest = download.path().join(&file_name);
    let task_id = kernel.download().enqueue(
        &asset.url,
        &dest,
        DownloadOptions {
            resume: true,
            remove_on_cancel: true,
            expected_sha256: Some(asset.sha256.clone()),
            filename: Some(format!("{id}-{}.cglm", entry.version)),
            internal: reporter.is_some(),
            ..Default::default()
        },
    )?;
    let downloaded = async {
        if let Some(reporter) = reporter {
            reporter.downloading(&entry.resolved_display_name(), task_id)?;
        }
        await_download(kernel, task_id, reporter).await
    }.await;
    if downloaded.is_err() {
        let _ = kernel.download().cancel(task_id);
    }
    if reporter.is_some() {
        let _ = kernel.download().remove(task_id);
    }
    downloaded?;
    if let Some(reporter) = reporter {
        reporter.installing()?;
    }

    let kernel = kernel.clone();
    let native = (*native).clone();
    let id = id.to_owned();
    let market = market.map(|(version, previous)| (version.to_owned(), previous.map(str::to_owned)));
    tokio::task::spawn_blocking(move || {
        let _download = download;
        let market = market.as_ref().map(|(version, previous)| (version.as_str(), previous.as_deref()));
        let _operation = begin_mutation()?;
        let id = id.as_str();
        let kernel = &kernel;
        check_remote_target(kernel, id, market, &entry.repo, cfg!(any(windows, target_os = "android")))?;

        // 3) 解包到临时目录（任一步失败都不落位，保持「要么旧版、要么完整新版」）。
        let modules_dir = kernel.paths().modules_dir();
        let work = tempfile::Builder::new().prefix(".install-").tempdir_in(modules_dir)?;
        let tmp_dir = work.path().join("extracted");
        let snapshot = work.path().join("package.cglm");
        let digest = snapshot_package(&dest, &snapshot)?;
        if !digest.eq_ignore_ascii_case(&asset.sha256) {
            return Err(KernelError::Conflict("下载后的模块包与登记摘要不一致".into()));
        }

        let staged = (|| {
            let extracted = package::extract_package(&snapshot, &tmp_dir)?;
            validate_host_schema(&extracted.manifest)?;

            // 4) 包内清单必须与远端条目一致。
            if extracted.manifest.id != entry.id {
                return Err(KernelError::Module(format!(
                    "模块包内 id `{}` 与远端条目 `{}` 不一致，拒绝安装",
                    extracted.manifest.id, entry.id
                )));
            }
            if extracted.manifest.version != entry.version {
                return Err(KernelError::Module(format!(
                    "模块包内版本 `{}` 与远端条目 `{}` 不一致，拒绝安装",
                    extracted.manifest.version, entry.version
                )));
            }
            if extracted.manifest.api_version as i64 != entry.api_version {
                return Err(KernelError::Module(format!(
                    "模块包内 api_version {} 与远端条目 {} 不一致，拒绝安装",
                    extracted.manifest.api_version, entry.api_version
                )));
            }

            if cfg!(any(windows, target_os = "android"))
                && asset.cglm_schema_version.as_deref() != Some(extracted.manifest.schema_version.as_str())
            {
                return Err(KernelError::Module("模块包清单版本与市场资产登记不一致".into())
                    .with_code("module", "module.registry.block.cglm_schema"));
            }

            // 5) 清单语义 + 平台 / 内核区间再校验（不信任远端元数据之外的包内声明）。
            extracted.manifest.validate()?;
            if !extracted.manifest.supports_current_platform() {
                return Err(KernelError::Module(format!(
                    "模块 `{id}` 的包未声明支持当前平台"
                )));
            }
            if !extracted.manifest.accepts_launcher(env!("CARGO_PKG_VERSION")) {
                return Err(KernelError::Module(format!(
                    "模块 `{id}` 声明的内核兼容区间不覆盖当前内核 {}",
                    env!("CARGO_PKG_VERSION")
                )));
            }

            check_remote_target(kernel, id, market, &entry.repo, extracted.manifest.is_v5())?;
            if native_install::requires_receipt(&extracted.manifest) {
                native_install::install(kernel, &tmp_dir, &extracted.manifest, digest.clone(), extracted.native_executable_sha256.as_deref(), native_install::Source::Registry { repository: entry.repo.clone() }, Some(&|id| {
                    native.retire_checked(id).map_err(|error| {
                        KernelError::Module(error.message).with_code("module", error.code)
                    })
                }))?;
                if !extracted.manifest.is_v5() { detach_replaced_registration(kernel, id); }
            } else {
                validate_legacy_replacement(kernel, id)?;
                set_market_provenance(&tmp_dir, &extracted.manifest, &entry.repo)?;
                promote_legacy(&tmp_dir, modules_dir, id)?;
                detach_replaced_registration(kernel, id);
            }
            Ok::<_, KernelError>(())
        })();
        staged?;
        log::info!("[install] 模块 {id:?}@{} 安装完成，重启后生效", entry.version);
        Ok(InstallOutcome {
            id: id.to_string(),
            version: entry.version,
            restart_required: true,
            package_sha256: Some(digest),
        })
    }).await.map_err(|error| KernelError::Module(format!("模块安装执行失败：{error}")))?
}

// Written by the host into the staged installation, never accepted from a local import.
const MARKET_PROVENANCE: &str = ".copper-market-origin.json";
const MAX_MANIFEST_SIZE: u64 = 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
struct MarketOrigin {
    repository: String,
    manifest_sha256: String,
}

fn set_market_provenance(dir: &Path, manifest: &super::manifest::ModuleManifest, repository: &str) -> Result<(), KernelError> {
    let raw = native_install::read_bounded(&dir.join(package::MANIFEST_FILE), MAX_MANIFEST_SIZE)?;
    if super::manifest::ModuleManifest::parse(&raw)? != *manifest {
        return Err(KernelError::Conflict("安装暂存区的模块清单已变化".into()));
    }
    let marker = MarketOrigin { repository: repository.to_owned(), manifest_sha256: format!("{:x}", Sha256::digest(&raw)) };
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(MARKET_PROVENANCE))?;
    serde_json::to_writer(&mut file, &marker)?;
    file.sync_all()?;
    Ok(())
}

fn installed_identity(kernel: &KernelContext, id: &str) -> Result<Option<(String, Option<String>)>, KernelError> {
    let dir = kernel.paths().modules_dir().join(id);
    if !native_install::ensure_plain_dir(&dir, false)? {
        if native_install::is_managed(kernel, id)? {
            return Err(KernelError::Conflict("原生模块仍有安装回执，但安装目录缺失".into()));
        }
        return Ok(None);
    }
    let raw = native_install::read_bounded(&dir.join(package::MANIFEST_FILE), MAX_MANIFEST_SIZE)?;
    let manifest = super::manifest::ModuleManifest::parse(&raw)?;
    if manifest.id != id {
        return Err(KernelError::Conflict("已安装模块的清单标识不匹配".into()));
    }
    let repository = if manifest.is_native() || native_install::is_managed(kernel, id)? {
        native_install::install_view(kernel, id)
            .filter(|receipt| receipt.version == manifest.version && receipt.source != "local")
            .map(|receipt| receipt.source)
    } else {
        native_install::read_bounded(&dir.join(MARKET_PROVENANCE), MAX_MANIFEST_SIZE).ok()
            .and_then(|bytes| serde_json::from_slice::<MarketOrigin>(&bytes).ok())
            .filter(|origin| origin.manifest_sha256 == format!("{:x}", Sha256::digest(&raw)))
            .map(|origin| origin.repository)
    };
    Ok(Some((manifest.version, repository)))
}

pub(crate) fn market_update_allowed(kernel: &KernelContext, id: &str) -> bool {
    is_valid_module_id(id) && installed_identity(kernel, id).is_ok_and(|identity| {
        identity.is_some_and(|(version, source)| parse_semver(&version).is_some() && source.is_some())
    })
}

fn check_remote_target(kernel: &KernelContext, id: &str, market: Option<(&str, Option<&str>)>, repository: &str, can_keep_generation: bool) -> Result<(), KernelError> {
    if super::native_backend::NativeBackends::mapped_in_process(id) {
        return Err(KernelError::Module("原生后端仍在当前进程中，重启启动器后再更新".into())
            .with_code("module", "restart_required"));
    }
    validate_replacement(kernel, id, can_keep_generation)?;
    let identity = installed_identity(kernel, id)?;
    match (market, identity) {
        (Some((_, None)), None) | (None, None) => Ok(()),
        (Some((version, Some(previous))), Some((installed, Some(origin))))
            if previous == installed && origin.eq_ignore_ascii_case(repository) =>
        {
            match (parse_semver(version), parse_semver(previous)) {
                (Some(next), Some(old)) if next.cmp_precedence(&old).is_gt() => Ok(()),
                _ => Err(KernelError::Conflict("市场更新必须是更高版本".into())
                    .with_code("module", "market_not_an_upgrade")),
            }
        }
        _ => Err(KernelError::Conflict("安装状态或来源已变化，请刷新市场后确认；本地导入的模块不能通过市场替换".into())
            .with_code("module", "market_install_changed")),
    }
}

fn validate_replacement(kernel: &KernelContext, id: &str, can_retire_native: bool) -> Result<(), KernelError> {
    if kernel.modules().is_registered(id) && (kernel.modules().origin_of(id).is_builtin()
        || (kernel.modules().is_running(id) && !(can_retire_native && native_install::is_managed(kernel, id)?)))
    {
        return Err(KernelError::Module("不能替换内置或正在运行的模块，请禁用并重启后重试".into()));
    }
    Ok(())
}

fn validate_legacy_replacement(kernel: &KernelContext, id: &str) -> Result<(), KernelError> {
    if native_install::is_native_target(kernel, id)? {
        // The old install must not be silently converted to a legacy package,
        // which otherwise bypasses digest-bound native authorization.
        return Err(KernelError::Conflict("Uninstall the native module before replacing it with a legacy package".into()));
    }
    Ok(())
}

/// 轮询等待下载任务结束。
async fn await_download(
    kernel: &KernelContext, task_id: u64, reporter: Option<&super::market_install_job::Reporter>,
) -> Result<(), KernelError> {
    let started = Instant::now();
    loop {
        if started.elapsed() > DOWNLOAD_TIMEOUT {
            return Err(KernelError::Module("模块包下载超时".into()));
        }
        let Some(snapshot) = kernel.download().task(task_id) else {
            return Err(KernelError::Module("下载任务已消失".into()));
        };
        match snapshot.status {
            DownloadStatus::Done => return Ok(()),
            DownloadStatus::Failed => {
                return Err(KernelError::Module(format!(
                    "模块包下载失败：{}",
                    snapshot.error.unwrap_or_else(|| "未知原因".into())
                )));
            }
            DownloadStatus::Cancelled => {
                return Err(KernelError::Cancelled("模块包下载已取消".into()));
            }
            _ => {
                if let Some(reporter) = reporter {
                    reporter.progress(snapshot.downloaded_bytes, snapshot.total_bytes)?;
                }
                tokio::time::sleep(DOWNLOAD_POLL_INTERVAL).await;
            }
        }
    }
}

/// 安装用户选择的本地文件。摘要只绑定快照字节，不代表来源已审核。
/// 可被受控集成测试调用；生产命令不暴露 path 参数。
pub fn install_local_package(
    archive: &std::path::Path,
    modules_dir: &std::path::Path,
    validate_target: impl Fn(&str) -> Result<(), KernelError>,
) -> Result<InstallOutcome, KernelError> {
    install_local(archive, modules_dir, None, |staging, manifest, _digest, _pin| {
        validate_target(&manifest.id)?;
        if native_install::requires_receipt(manifest) {
            return Err(KernelError::InvalidArgument("Use the confirmed import dialog for managed module packages".into()));
        }
        promote_legacy(staging, modules_dir, &manifest.id)
    })
}

pub(crate) fn install_confirmed_package(
    kernel: &KernelContext,
    archive: &Path,
    digest: &str,
    replace: bool,
    retire: &dyn Fn(&str) -> Result<(), KernelError>,
) -> Result<InstallOutcome, KernelError> {
    let modules_dir = kernel.paths().modules_dir();
    install_local(archive, modules_dir, Some(digest), |staging, manifest, digest, pin| {
        let id = &manifest.id;
        if std::fs::symlink_metadata(modules_dir.join(id)).is_ok() && !replace {
            return Err(KernelError::Conflict("Explicit module replacement confirmation required".into()));
        }
        validate_replacement(kernel, id, native_install::requires_receipt(manifest))?;
        if native_install::requires_receipt(manifest) {
            native_install::install(kernel, staging, manifest, digest.to_owned(), pin, native_install::Source::Local, Some(retire))?;
            if !manifest.is_v5() { detach_replaced_registration(kernel, id); }
            Ok(())
        } else {
            validate_legacy_replacement(kernel, id)?;
            promote_legacy(staging, modules_dir, id)
        }
    })
}

#[cfg(all(debug_assertions, any(windows, target_os = "android")))]
pub(crate) fn install_development_package(
    kernel: &KernelContext,
    native: &super::native_backend::NativeBackends,
    archive: &Path,
    needs_restart: &mut Option<String>,
) -> Result<InstallOutcome, KernelError> {
    let modules_dir = kernel.paths().modules_dir();
    install_local(archive, modules_dir, None, |staging, manifest, digest, pin| {
        let id = &manifest.id;
        use super::manifest::{FRONTEND_SDK_VERSION_IN_WINDOW, FRONTEND_SDK_VERSION_V1};
        let supported_sdk = if cfg!(any(windows, target_os = "android")) { FRONTEND_SDK_VERSION_IN_WINDOW } else { FRONTEND_SDK_VERSION_V1 };
        if manifest.frontend.sdk_version != Some(supported_sdk) || manifest.backend.is_some() {
            return Err(KernelError::Module(format!("Development deployment requires a frontend SDK v{supported_sdk} package without a legacy DLL")));
        }
        if kernel.modules().is_registered(id) && kernel.modules().origin_of(id).is_builtin() {
            return Err(KernelError::Module("Cannot replace a built-in module".into()));
        }
        if native.requires_restart(id) {
            *needs_restart = Some(id.clone());
            return Err(KernelError::Module("The native module image is still mapped".into()));
        }
        if native_install::requires_receipt(manifest) {
            validate_replacement(kernel, id, true)?;
            native_install::install(kernel, staging, manifest, digest.to_owned(), pin, native_install::Source::Local, Some(&|id| {
                native.retire_checked(id).map_err(|error| KernelError::Module(error.to_string()))
            }))?;
            if !manifest.is_v5() { detach_replaced_registration(kernel, id); }
        } else {
            validate_legacy_replacement(kernel, id)?;
            if kernel.modules().is_running(id) {
                let current = kernel.modules().active_addon_manifest(kernel, id)
                    .ok_or_else(|| KernelError::Module("Cannot replace an unrecognized active module".into()))?;
                if current.backend.is_some() || current.frontend.sdk_version != Some(supported_sdk) {
                    return Err(KernelError::Module("Cannot replace an active legacy module".into()));
                }
            }
            promote_legacy(staging, modules_dir, id)?;
            kernel.modules().mark_dev_frontend_stopped(id);
            detach_replaced_registration(kernel, id);
        }
        Ok(())
    })
}

fn detach_replaced_registration(kernel: &KernelContext, id: &str) {
    kernel.modules().mark_native_stopped(id);
    if let Err(error) = kernel.modules().unregister(id) {
        log::warn!("[install] could not detach replaced module {id}: {error}");
    }
}

fn promote_legacy(staging: &Path, modules_dir: &Path, id: &str) -> Result<(), KernelError> {
    let target = modules_dir.join(id);
    if std::fs::symlink_metadata(&target).is_ok_and(|v| v.file_type().is_symlink()) {
        return Err(KernelError::Module("模块目标不能是符号链接".into()));
    }
    // A host-owned receipt is also a format boundary for legacy callers that
    // only have a modules directory (e.g. the original file-picker command).
    if let Some(data) = modules_dir.parent() {
        if native_install::is_native_target_at(data, modules_dir, id)? {
            return Err(KernelError::Conflict("Uninstall the native module before replacing it with a legacy package".into()));
        }
    }
    package::promote_extracted(staging, modules_dir, id).map(drop)
}

fn install_local(
    archive: &Path,
    modules_dir: &Path,
    expected_digest: Option<&str>,
    publish: impl FnOnce(&Path, &crate::registry::manifest::ModuleManifest, &str, Option<&str>) -> Result<(), KernelError>,
) -> Result<InstallOutcome, KernelError> {
    let _operation = begin_mutation()?;
    if !archive.extension().is_some_and(|v| v.eq_ignore_ascii_case("cglm")) {
        return Err(KernelError::Module("请选择 .cglm 模块包".into()));
    }
    std::fs::create_dir_all(modules_dir)?;
    let work = tempfile::Builder::new().prefix(".import-").tempdir_in(modules_dir)?;
    let snapshot = work.path().join("package.cglm");
    let digest = snapshot_package(archive, &snapshot)?;
    if expected_digest.is_some_and(|expected| digest != expected) {
        return Err(KernelError::Conflict("Import snapshot changed; inspect the source again".into()));
    }
    let staging = work.path().join("extracted");
    let extracted = package::extract_package(&snapshot, &staging)?;
    let m = extracted.manifest;
    validate_host_schema(&m)?;
    m.validate()?;
    if !is_valid_module_id(&m.id) || !m.supports_current_platform() || !m.accepts_launcher(env!("CARGO_PKG_VERSION")) {
        return Err(KernelError::Module("模块清单身份、平台或启动器版本不兼容".into()));
    }
    if !m.is_native() {
        match std::fs::remove_file(staging.join(MARKET_PROVENANCE)) {
            Ok(()) => {},
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(error.into()),
        }
    }
    publish(&staging, &m, &digest, extracted.native_executable_sha256.as_deref())?;
    Ok(InstallOutcome { id: m.id, version: m.version, restart_required: true, package_sha256: Some(digest) })
}

fn snapshot_package(archive: &Path, snapshot: &Path) -> Result<String, KernelError> {
    const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;
    let mut source = std::fs::File::open(archive)?;
    let metadata = source.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_ARCHIVE {
        return Err(KernelError::Module("模块包不是普通文件或超过 512 MiB".into()));
    }
    let mut destination = std::fs::OpenOptions::new().write(true).create_new(true).open(snapshot)?;
    let mut hash = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 { break; }
        total += n as u64;
        if total > MAX_ARCHIVE { return Err(KernelError::Module("模块包超过 512 MiB".into())); }
        hash.update(&buf[..n]);
        destination.write_all(&buf[..n])?;
    }
    destination.sync_all()?;
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires COPPER_TEST_CGLM generated by independent template owner"]
    fn installs_external_fixture() {
        let input = std::env::var_os("COPPER_TEST_CGLM").expect("COPPER_TEST_CGLM");
        let root = std::env::temp_dir().join(format!("copper-external-install-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let result = super::install_local_package(std::path::Path::new(&input), &root, |_| Ok(())).unwrap();
        let installed = root.join(&result.id);
        let manifest = crate::registry::manifest::ModuleManifest::parse(&std::fs::read(installed.join("module.json")).unwrap()).unwrap();
        assert_eq!(manifest.id, result.id); assert_eq!(manifest.version, result.version);
        assert!(installed.join("frontend").join(&manifest.frontend.register).is_file());
        use sha2::{Digest, Sha256};
        let expected = format!("{:x}", Sha256::digest(std::fs::read(&input).unwrap()));
        assert_eq!(result.package_sha256.as_deref(), Some(expected.as_str())); assert!(result.restart_required);
        // A fresh disk enumeration sees the promoted id, never .import/.tmp workdirs.
        let scanned: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().filter_map(|v| v.file_name().into_string().ok()).filter(|id| crate::registry::modules::is_valid_module_id(id)).collect();
        assert_eq!(scanned, vec![result.id.clone()]);
        assert!(std::fs::read_dir(&root).unwrap().flatten().all(|v| !v.file_name().to_string_lossy().starts_with('.')));
        println!("real local transaction installed {}@{}; manifest and frontend entry re-read from disk", result.id, result.version);
        std::fs::remove_dir_all(root).unwrap();
    }
}
