//! 目录整合包安装：从官方目录解析版本，下载校验后复用本地安装事务。
//!
//! 与本地导入的区别只有两点：包来自目录的固定资产地址，且资源失败按"逐项"
//! 处理（整包安装不因一个第三方外链失效而判定失败）。实例提交、路径安全与
//! 覆盖应用全部复用 [`super`] 里已有的实现。

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    error::KernelError,
    modules::{
        content_download::bepack_market,
        game_download::installer,
        home::{isolate, meta},
    },
    state::KernelContext,
};

use super::{apply_overrides, manifest, resources};

/// 安装/升级进度事件名。前端按阶段渲染，不解析文案。
pub const PROGRESS_EVENT: &str = "bepack.install-progress";
/// 单包体积上限，与归档模块一致。
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
/// 目录安装的下载超时（大包 + 慢线路）。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallRequest {
    /// 目录中的包 id（不带 `bedrockmod:` 前缀）。
    pub pack_id: String,
    /// 目录中的版本号。
    pub version: String,
    /// 目标实例名（用户输入，已规整）。
    pub instance: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedItem {
    pub field: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    pub instance: String,
    pub pack_id: String,
    pub version: String,
    /// 成功落位的资源数。
    pub installed: u32,
    /// 未成功的项；为空表示完全成功。
    pub failed: Vec<FailedItem>,
}

struct Progress<'a> {
    kernel: &'a KernelContext,
    instance: &'a str,
    pack_id: &'a str,
}

impl Progress<'_> {
    fn emit(&self, stage: &str, percent: u8, detail: Option<String>, done: u64, total: u64) {
        self.kernel.events().publish(
            PROGRESS_EVENT,
            json!({
                "instance": self.instance,
                "packId": self.pack_id,
                "stage": stage,
                "stageDetail": detail,
                "percent": percent,
                "done": done,
                "total": total,
            }),
        );
    }
}

fn invalid(field: &str, reason: impl std::fmt::Display) -> KernelError {
    KernelError::InvalidArgument(format!("{field}: {reason}"))
}

/// 下载整合包资产并校验摘要；已缓存且摘要一致时直接复用。
async fn download(
    kernel: &KernelContext,
    url: &str,
    sha256: &str,
    expected_size: u64,
    progress: &Progress<'_>,
) -> Result<PathBuf, KernelError> {
    if expected_size > MAX_PACKAGE {
        return Err(invalid("package", "package exceeds the size limit"));
    }
    let dir = kernel.paths().cache_dir().join("bepack").join("packages");
    std::fs::create_dir_all(&dir)?;
    let target = dir.join(format!("{sha256}.bepack"));
    if target.is_file() {
        let mut file = std::fs::File::open(&target)?;
        let mut digest = Sha256::new();
        std::io::copy(&mut file, &mut DigestWriter(&mut digest))?;
        if format!("{:x}", digest.finalize()) == sha256 {
            progress.emit("package", 20, Some("cached".into()), expected_size, expected_size);
            return Ok(target);
        }
        let _ = std::fs::remove_file(&target);
    }

    let client = crate::modules::content_download::http::client();
    let mut last_error = None;
    for candidate in kernel.github_proxy().candidates_for(url) {
        let response = match client.get(&candidate).timeout(DOWNLOAD_TIMEOUT).send().await {
            Ok(response) => response,
            Err(error) => {
                last_error = Some(error.to_string());
                continue;
            }
        };
        if !response.status().is_success() {
            last_error = Some(format!("HTTP {}", response.status()));
            continue;
        }
        if response.content_length().is_some_and(|len| len > MAX_PACKAGE) {
            return Err(invalid("package", "package exceeds the size limit"));
        }
        let temporary = dir.join(format!("{sha256}.part"));
        let mut file = std::fs::File::create(&temporary)?;
        let mut digest = Sha256::new();
        let mut written = 0_u64;
        let mut body = response;
        loop {
            match body.chunk().await {
                Ok(Some(chunk)) => {
                    written = written.saturating_add(chunk.len() as u64);
                    if written > MAX_PACKAGE {
                        let _ = std::fs::remove_file(&temporary);
                        return Err(invalid("package", "package exceeds the size limit"));
                    }
                    std::io::Write::write_all(&mut file, &chunk)?;
                    digest.update(&chunk);
                    progress.emit("package", 12 + (written.saturating_mul(8) / expected_size.max(1)) as u8, None, written, expected_size);
                }
                Ok(None) => break,
                Err(error) => {
                    last_error = Some(error.to_string());
                    let _ = std::fs::remove_file(&temporary);
                    return Err(invalid("package", error));
                }
            }
        }
        drop(file);
        if format!("{:x}", digest.finalize()) != sha256 {
            let _ = std::fs::remove_file(&temporary);
            return Err(invalid("package", "download digest mismatch"));
        }
        std::fs::rename(&temporary, &target)?;
        progress.emit("package", 20, None, written, expected_size);
        return Ok(target);
    }
    Err(invalid("package", last_error.unwrap_or_else(|| "no reachable download route".into())))
}

/// 把写入器伪装成 `io::Write` 以便直接喂给哈希器。
struct DigestWriter<'a>(&'a mut Sha256);

impl std::io::Write for DigestWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.update(buffer);
        Ok(buffer.len())
    }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}

/// 目录整合包安装。失败项写进 `failed`，不改变"实例已创建"这一事实。
pub async fn install(kernel: &KernelContext, request: &InstallRequest) -> Result<InstallReport, KernelError> {
    if !cfg!(target_os = "windows") {
        return Err(invalid("target", "integration packs install on Windows only"));
    }
    let ctx = installer::Ctx::from_kernel(kernel);
    let check = installer::check_instance_name(&ctx, &request.instance);
    if request.instance != check.name || !check.available {
        return Err(invalid("instance", "choose an available portable instance name"));
    }

    let progress = Progress { kernel, instance: &request.instance, pack_id: &request.pack_id };
    progress.emit("prepare", 1, None, 0, 0);

    let detail = bepack_market::detail(kernel, &format!("bedrockmod:{}", request.pack_id)).await?;
    let pack = detail.pack.ok_or_else(|| invalid("pack", "catalog entry has no versions"))?;
    let version = pack
        .versions
        .iter()
        .find(|version| version.version == request.version)
        .ok_or_else(|| invalid("version", "the selected version is no longer available"))?
        .clone();
    if version.target != "windows" {
        return Err(invalid("target", format!("unsupported runtime {:?}", version.target)));
    }

    let package = download(kernel, &version.download_url, &version.sha256, version.size, &progress).await?;
    progress.emit("package", 22, None, version.size, version.size);

    let (manifest, mut archive) = manifest::read(&package)?;
    if manifest.target() != "windows" {
        return Err(invalid("target", format!("unsupported runtime {:?}", manifest.target())));
    }
    if manifest.game_version != version.game_version {
        return Err(invalid("game_version", "package declares a different game version than the catalog"));
    }
    match (manifest.loader.as_ref(), version.loader.as_ref()) {
        (Some(loader), Some(label)) if label.ends_with(loader.version.as_str()) => {}
        (None, None) => {}
        _ => return Err(invalid("loader", "package loader differs from the catalog")),
    }
    if let Some(loader) = &manifest.loader {
        let catalog = crate::modules::content_download::loader_catalog::LoaderCatalog::load(
            &kernel.paths().cache_dir(),
            kernel.github_proxy(),
        )
        .await?;
        if !catalog.options_for(&manifest.game_version).iter().any(|candidate| candidate.version == loader.version) {
            return Err(invalid("/loader/version", "no compatible exact LeviLamina release"));
        }
    }

    let versions = kernel.versions_root();
    std::fs::create_dir_all(&versions)?;
    let version_path = versions.canonicalize()?;
    let parent = version_path.join(".bepack");
    std::fs::create_dir_all(&parent)?;
    let transaction = tempfile::Builder::new().prefix("install-").tempdir_in(&parent)?;
    let stage = transaction.path().join("instance");
    let payload = transaction.path().join("resources");
    std::fs::create_dir(&payload)?;

    progress.emit("runtime", 30, None, 0, 0);
    installer::stage_bepack_runtime(
        &ctx,
        transaction.path(),
        &stage,
        &check.name,
        &manifest.game_version,
        manifest.loader.as_ref().map(|loader| loader.version.as_str()),
    )
    .await
    .map_err(|error| invalid("runtime", error))?;

    progress.emit("remote", 55, None, 0, manifest.resources.len() as u64);
    let (prepared, mut failures) = resources::prepare_tolerant(&manifest, &mut archive, &payload).await;

    let meta_doc = meta::VersionMeta::read(&stage).ok_or_else(|| invalid("runtime", "missing instance metadata"))?;
    let roots = isolate::content_roots(&stage, &meta_doc);
    let account = kernel.account().current();
    let xuid = account
        .as_ref()
        .and_then(|account| account.xuid.as_deref())
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));

    progress.emit("bundled", 70, None, prepared.len() as u64, manifest.resources.len() as u64);
    failures.extend(resources::place_tolerant(&stage, &roots, xuid, &prepared));

    progress.emit("overrides", 80, None, 0, 0);
    if let Err(error) = apply_overrides(&stage, &manifest, &mut archive) {
        failures.push(resources::ResourceFailure { field: "overrides".into(), reason: error.to_string() });
    }

    progress.emit("verify", 88, None, 0, 0);
    let installed = prepared.len() as u32;
    let mut document = meta::VersionMeta::read(&stage).ok_or_else(|| invalid("runtime", "missing instance metadata"))?;
    document.bepack = Some(meta::BepackInstanceMeta {
        pack_id: request.pack_id.clone(),
        manifest_id: manifest.manifest_id().to_owned(),
        version: version.version.clone(),
        package_sha256: version.sha256.clone(),
        mode: "pack".into(),
        installed_at: meta::now_rfc3339(),
        resources: prepared
            .iter()
            .enumerate()
            .map(|(index, resource)| meta::BepackResourceState {
                index: index as u32,
                path: resources::target_relative(&stage, &roots, xuid, resource).unwrap_or_default(),
                kind: format!("{:?}", resource.kind).to_lowercase(),
                name: resource.name.clone(),
                state: "ok".into(),
            })
            .collect(),
        failed: failures
            .iter()
            .map(|failure| meta::BepackResourceFailure { field: failure.field.clone(), reason: failure.reason.clone() })
            .collect(),
        disabled: Vec::new(),
    });
    meta::VersionMeta::write(&stage, &document)?;

    let lock = installer::install_lock();
    let _guard = lock.lock().await;
    if kernel.versions_root().canonicalize()? != version_path || !installer::check_instance_name(&ctx, &check.name).available {
        return Err(invalid("commit", "instance name or versions directory changed"));
    }
    let destination = version_path.join(&check.name);
    match std::fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err(invalid("commit", "instance already exists")),
    }
    std::fs::rename(&stage, &destination)?;
    progress.emit("done", 100, None, installed as u64, manifest.resources.len() as u64);
    kernel.events().publish("version.installed", json!({ "name": check.name }));

    Ok(InstallReport {
        instance: check.name,
        pack_id: request.pack_id.clone(),
        version: version.version,
        installed,
        failed: failures
            .into_iter()
            .map(|failure| FailedItem { field: failure.field, reason: failure.reason })
            .collect(),
    })
}

// ---------------------------------------------------------------- 升级

/// 整合包更新检查结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub instance: String,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub available: bool,
    /// 新版本要求不同的游戏版本：不能原地升级，只能重装。
    pub requires_reinstall: bool,
    pub game_version: Option<String>,
    pub notes: Vec<String>,
}

fn instance_dir(kernel: &KernelContext, instance: &str) -> PathBuf {
    kernel.versions_root().join(instance)
}

/// 检查是否有更新。
///
/// 只比较版本与游戏版本：资源增删需要下载新包才能确定，放在 [`upgrade`] 里报告。
pub async fn check_update(kernel: &KernelContext, instance: &str) -> Result<UpdateInfo, KernelError> {
    let dir = instance_dir(kernel, instance);
    let document = meta::VersionMeta::read(&dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    let current = document.bepack.clone().ok_or_else(|| invalid("instance", "this instance is not an integration pack"))?;
    let detail = bepack_market::detail(kernel, &format!("bedrockmod:{}", current.pack_id)).await?;
    let pack = detail.pack.ok_or_else(|| invalid("pack", "catalog entry has no versions"))?;
    let latest = pack.versions.first();
    let latest_version = latest.map(|version| version.version.clone());
    let requires_reinstall = latest.is_some_and(|version| version.game_version != document.game_version);
    let available = latest_version.as_deref().is_some_and(|version| version != current.version);
    Ok(UpdateInfo {
        instance: instance.to_owned(),
        current_version: current.version,
        latest_version,
        available: available && !requires_reinstall,
        requires_reinstall: available && requires_reinstall,
        game_version: latest.map(|version| version.game_version.clone()),
        notes: Vec::new(),
    })
}

/// 把旧资源移入实例内的禁用目录（不删除），返回相对路径。
fn disable(root: &Path, relative: &str, stamp: &str) -> Result<(), KernelError> {
    if relative.is_empty() {
        return Ok(());
    }
    let source = root.join(relative);
    if !source.exists() {
        return Ok(());
    }
    let target = root.join(".bepack").join("disabled").join(stamp).join(relative);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if target.exists() {
        let _ = std::fs::remove_dir_all(&target);
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&source, &target)?;
    Ok(())
}

/// 原地升级：只替换加载器与新包声明的资源，其余文件不动。
///
/// 不再声明的旧资源移入 `.bepack/disabled/<时间戳>/` 并写进元数据，供实例页展示。
pub async fn upgrade(kernel: &KernelContext, instance: &str, version: Option<String>) -> Result<InstallReport, KernelError> {
    if !cfg!(target_os = "windows") {
        return Err(invalid("target", "integration packs install on Windows only"));
    }
    let dir = instance_dir(kernel, instance);
    let mut document = meta::VersionMeta::read(&dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    let current = document.bepack.clone().ok_or_else(|| invalid("instance", "this instance is not an integration pack"))?;
    let progress = Progress { kernel, instance, pack_id: &current.pack_id };
    progress.emit("prepare", 1, None, 0, 0);

    let detail = bepack_market::detail(kernel, &format!("bedrockmod:{}", current.pack_id)).await?;
    let pack = detail.pack.ok_or_else(|| invalid("pack", "catalog entry has no versions"))?;
    let version = match version {
        Some(wanted) => pack.versions.iter().find(|item| item.version == wanted).cloned(),
        None => pack.versions.first().cloned(),
    }
    .ok_or_else(|| invalid("version", "the requested version is no longer available"))?;
    if version.target != "windows" {
        return Err(invalid("target", format!("unsupported runtime {:?}", version.target)));
    }
    if version.game_version != document.game_version {
        return Err(invalid("game_version", "the new version targets a different game version; reinstall the integration pack instead"));
    }

    let package = download(kernel, &version.download_url, &version.sha256, version.size, &progress).await?;
    progress.emit("package", 22, None, version.size, version.size);
    let (manifest, mut archive) = manifest::read(&package)?;
    if manifest.target() != "windows" {
        return Err(invalid("target", format!("unsupported runtime {:?}", manifest.target())));
    }

    let ctx = installer::Ctx::from_kernel(kernel);
    if let Some(loader) = &manifest.loader {
        progress.emit("runtime", 32, None, 0, 0);
        installer::install_bepack_loader(&ctx, &dir, &loader.version)
            .await
            .map_err(|error| invalid("loader", error))?;
    }

    let payload = dir.join(".bepack").join("upgrade-payload");
    let _ = std::fs::remove_dir_all(&payload);
    std::fs::create_dir_all(&payload)?;
    progress.emit("remote", 50, None, 0, manifest.resources.len() as u64);
    let (prepared, mut failures) = resources::prepare_tolerant(&manifest, &mut archive, &payload).await;
    let roots = isolate::content_roots(&dir, &document);
    let account = kernel.account().current();
    let xuid = account
        .as_ref()
        .and_then(|account| account.xuid.as_deref())
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
    let stamp = chrono_like_stamp();

    let declared: Vec<String> = prepared
        .iter()
        .filter_map(|item| resources::target_relative(&dir, &roots, xuid, item))
        .collect();
    progress.emit("bundled", 70, None, prepared.len() as u64, manifest.resources.len() as u64);
    for relative in &declared {
        disable(&dir, relative, &stamp)?;
    }
    failures.extend(resources::place_tolerant(&dir, &roots, xuid, &prepared));

    progress.emit("overrides", 82, None, 0, 0);
    if let Err(error) = apply_overrides(&dir, &manifest, &mut archive) {
        failures.push(resources::ResourceFailure { field: "overrides".into(), reason: error.to_string() });
    }

    progress.emit("verify", 90, None, 0, 0);
    let mut disabled = current.disabled.clone();
    for old in current.resources.iter() {
        if old.path.is_empty() || declared.contains(&old.path) {
            continue;
        }
        disable(&dir, &old.path, &stamp)?;
        disabled.push(meta::BepackDisabledResource {
            name: old.name.clone(),
            path: old.path.clone(),
            disabled_at: meta::now_rfc3339(),
            reason: "new version no longer declares this resource".into(),
        });
    }
    let _ = std::fs::remove_dir_all(&payload);

    document.bepack = Some(meta::BepackInstanceMeta {
        pack_id: current.pack_id.clone(),
        manifest_id: manifest.manifest_id().to_owned(),
        version: version.version.clone(),
        package_sha256: version.sha256.clone(),
        mode: "pack".into(),
        installed_at: meta::now_rfc3339(),
        resources: prepared
            .iter()
            .enumerate()
            .map(|(index, resource)| meta::BepackResourceState {
                index: index as u32,
                path: resources::target_relative(&dir, &roots, xuid, resource).unwrap_or_default(),
                kind: format!("{:?}", resource.kind).to_lowercase(),
                name: resource.name.clone(),
                state: "ok".into(),
            })
            .collect(),
        failed: failures
            .iter()
            .map(|failure| meta::BepackResourceFailure { field: failure.field.clone(), reason: failure.reason.clone() })
            .collect(),
        disabled,
    });
    meta::VersionMeta::write(&dir, &document)?;
    progress.emit("done", 100, None, prepared.len() as u64, manifest.resources.len() as u64);

    Ok(InstallReport {
        instance: instance.to_owned(),
        pack_id: current.pack_id,
        version: version.version,
        installed: prepared.len() as u32,
        failed: failures.into_iter().map(|failure| FailedItem { field: failure.field, reason: failure.reason }).collect(),
    })
}

/// 简短时间戳（禁用目录名用，避免引入日期库）。
fn chrono_like_stamp() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    format!("{now}")
}
/// 实例的整合包状态（实例页展示用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancePackSummary {
    pub instance: String,
    pub pack_id: String,
    pub version: String,
    pub manifest_id: String,
    pub installed_at: String,
    pub package_sha256: String,
    pub game_version: String,
    pub loader: Option<String>,
    pub resources: Vec<meta::BepackResourceState>,
    pub failed: Vec<meta::BepackResourceFailure>,
    pub disabled: Vec<meta::BepackDisabledResource>,
}

/// 读取实例的整合包状态；非整合包实例返回 `None`。
pub fn instance_status(kernel: &KernelContext, instance: &str) -> Result<Option<InstancePackSummary>, KernelError> {
    let dir = instance_dir(kernel, instance);
    let Some(document) = meta::VersionMeta::read(&dir) else {
        return Ok(None);
    };
    let Some(pack) = document.bepack.clone() else {
        return Ok(None);
    };
    Ok(Some(InstancePackSummary {
        instance: instance.to_owned(),
        pack_id: pack.pack_id,
        version: pack.version,
        manifest_id: pack.manifest_id,
        installed_at: pack.installed_at,
        package_sha256: pack.package_sha256,
        game_version: document.game_version,
        loader: document.loader,
        resources: pack.resources,
        failed: pack.failed,
        disabled: pack.disabled,
    }))
}