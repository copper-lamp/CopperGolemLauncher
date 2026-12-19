//! 整合包安装：游戏与加载器交给内核安装队列，装完再落整合包声明的内容。
//!
//! 新装不再自己下载、解包、装加载器。它与「游戏下载」调用同一个入口
//! （`installer::enqueue` → `run_batch` → `install_instance`），所以实例记录、
//! 下载中心进度、取消与重试都是同一套语义；本模块只负责在游戏装好后落位资源、
//! 覆盖与整合包元数据。
//!
//! 升级保持原语义：从装加载器那一步起重跑，只替换加载器与新包声明的资源。
//!
//! 进度分两段：`phase: "game"` 来自内核安装队列，`phase: "content"` 是整合包
//! 内容的进度。前端按 phase 渲染，不解析文案。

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
        content_download::pack_source,
        game_download::install_api,
    },
    services::{instance_layout as isolate, instance_metadata as meta},
    state::KernelContext,
};

use super::{apply_overrides, archive::Archive, manifest, resources};

/// 单包体积上限，与归档模块一致。
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
/// 目录安装的下载超时（大包 + 慢线路）。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);
/// 等待内核安装队列时的轮询间隔。
const WAIT_TICK: Duration = Duration::from_millis(400);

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
pub struct PrepareRequest {
    pub pack_id: String,
    pub version: String,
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
    #[serde(default)]
    pub warnings: Vec<FailedItem>,
}

/// 安装弹窗需要的预览：只用目录数据，不下载包。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackPreview {
    pub pack_id: String,
    /// 作品名（目录条目），实例默认名也取自它。
    pub name: String,
    pub version: String,
    /// 后端推荐的可用实例名（整合包名 + 重名序号）。
    pub suggested_instance: String,
}

/// 安装阶段的上报接口：下载中心的任务据此更新阶段与总进度。
pub trait InstallReporter: Send + Sync {
    /// 进入某个阶段（键见 `job` 的阶段表）。
    fn phase(&self, key: &str);
    /// 当前阶段内部进度（0~100）。
    fn percent(&self, percent: u8);
    /// 更细的阶段键（如解包、装加载器），用于下载中心显示「现在在做什么」。
    fn detail(&self, _key: &str) {}
    /// 阶段里的人类可读细节（例如「下载 12.3 MB / 45.6 MB」）。
    fn detail_text(&self, _text: &str) {}
    /// 用户是否已请求取消。
    fn cancelled(&self) -> bool {
        false
    }
}

/// 不上报任何进度：本地导入与内容补装沿用现有反馈。
pub struct SilentReporter;

impl InstallReporter for SilentReporter {
    fn phase(&self, _key: &str) {}
    fn percent(&self, _percent: u8) {}
    fn detail(&self, _key: &str) {}
    fn detail_text(&self, _text: &str) {}
}

/// 任务执行结果：完成，或用户取消。
pub enum JobOutcome {
    Done(InstallReport),
    Cancelled,
}

fn invalid(field: &str, reason: impl std::fmt::Display) -> KernelError {
    KernelError::InvalidArgument(format!("{field}: {reason}"))
}

/// 已解析的目录版本：包文件、清单与归档。
struct Resolved {
    /// 目录版本号。
    version: String,
    /// 包摘要（缓存文件名与元数据都用它）。
    sha256: String,
    /// 包体积。
    size: u64,
    manifest: manifest::Manifest,
    archive: Archive,
}

/// 下载整合包资产并校验摘要；已缓存且摘要一致时直接复用。
///
/// 进度按包体本身折算（0~100），由调用方归入「下载整合包」阶段。
async fn download(
    kernel: &KernelContext,
    url: &str,
    sha256: &str,
    expected_size: u64,
    reporter: &dyn InstallReporter,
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
            reporter.percent(100);
            return Ok(target);
        }
        let _ = std::fs::remove_file(&target);
    }

    let mut last_error = None;
    for candidate in kernel.github_proxy().candidates_for(url) {
        let response = match pack_source::fetch_package(&candidate, DOWNLOAD_TIMEOUT).await {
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
                    let fraction = (written.saturating_mul(100) / expected_size.max(1)) as u8;
                    reporter.percent(fraction.min(99));
                    reporter.detail_text(&format!(
                        "{} / {}",
                        install_api::human_bytes(written),
                        install_api::human_bytes(expected_size)
                    ));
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
        reporter.percent(100);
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

/// 解析目录版本并读清单：包声明与目录不一致就直接拒绝，绝不用目录里的值覆盖包。
async fn resolve(
    kernel: &KernelContext,
    pack_id: &str,
    version: &str,
    reporter: &dyn InstallReporter,
) -> Result<Resolved, KernelError> {
    let detail = pack_source::detail(kernel, &format!("bedrockmod:{pack_id}")).await?;
    let pack = detail.pack.ok_or_else(|| invalid("pack", "catalog entry has no versions"))?;
    let version = pack
        .versions
        .iter()
        .find(|item| item.version == version)
        .cloned()
        .ok_or_else(|| invalid("version", "the selected version is no longer available"))?;
    if version.target != "windows" {
        return Err(invalid("target", format!("unsupported runtime {:?}", version.target)));
    }

    let package = download(kernel, &version.download_url, &version.sha256, version.size, reporter).await?;
    let (size, sha256, number) = (version.size, version.sha256.clone(), version.version.clone());
    let (manifest, archive) = manifest::read(&package)?;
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
        let catalog = crate::services::loader_catalog::LoaderCatalog::load(
            &kernel.paths().cache_dir(),
            kernel.github_proxy(),
        )
        .await?;
        if !catalog
            .options_for(&manifest.game_version)
            .iter()
            .any(|candidate| candidate.version == loader.version)
        {
            return Err(invalid("/loader/version", "no compatible exact LeviLamina release"));
        }
    }

    Ok(Resolved { version: number, sha256, size, manifest, archive })
}

/// 安装弹窗的预览：只用目录数据，不下载包、不创建实例。
pub async fn preview(kernel: &KernelContext, request: &PrepareRequest) -> Result<PackPreview, KernelError> {
    if !cfg!(target_os = "windows") {
        return Err(invalid("target", "integration packs install on Windows only"));
    }
    let ctx = install_api::InstallSession::new(kernel);
    let detail = pack_source::detail(kernel, &format!("bedrockmod:{}", request.pack_id)).await?;
    let pack = detail.pack.ok_or_else(|| invalid("pack", "catalog entry has no versions"))?;
    let version = pack
        .versions
        .iter()
        .find(|item| item.version == request.version)
        .cloned()
        .ok_or_else(|| invalid("version", "the selected version is no longer available"))?;
    if version.target != "windows" {
        return Err(invalid("target", format!("unsupported runtime {:?}", version.target)));
    }
    // 先确认游戏版本能落到官方清单条目上，避免用户命名完才发现装不了。
    ctx.resolve_version(&version.game_version).await?;
    let suggested_instance = pack_instance_name(&ctx, &detail.item.name);
    Ok(PackPreview {
        pack_id: request.pack_id.clone(),
        name: detail.item.name.clone(),
        version: version.version.clone(),
        suggested_instance,
    })
}

/// 整合包实例的默认名：用整合包名，重名追加 `-2`、`-3`…
///
/// 与游戏安装的「版本号」命名不同：整合包实例代表一个作品，名字要能一眼认出是谁，
/// 而不是它绑定的游戏版本。规整与唯一性仍由内核统一判定（`check_instance_name`）。
fn pack_instance_name(ctx: &install_api::InstallSession, pack_name: &str) -> String {
    let sanitized = meta::sanitize_instance_name(pack_name);
    let base: String = if sanitized.is_empty() {
        "pack".to_owned()
    } else {
        sanitized.chars().take(56).collect()
    };
    for index in 1..=999 {
        let candidate = if index == 1 {
            base.clone()
        } else {
            format!("{base}-{index}")
        };
        let check = ctx.check_name(&candidate);
        if check.available && check.name == candidate {
            return candidate;
        }
    }
    base
}

/// 整合包任务执行体：下载整合包 → 装游戏与加载器 → 落内容 → 覆盖 → 校验。
///
/// 安装与升级共用内容阶段；升级从装加载器开始，并把新版本不再声明的旧资源移入禁用目录。
pub async fn run_job(
    kernel: &KernelContext,
    kind: &str,
    pack_id: &str,
    version: &str,
    instance: &str,
    reporter: &dyn InstallReporter,
) -> Result<JobOutcome, KernelError> {
    let result = run_job_inner(kernel, kind, pack_id, version, instance, reporter).await;
    // 任务结束（取消或失败）时一并中止内核安装批次：否则批次会继续跑成孤儿，
    // 占着安装锁让后面的任务一直排队。
    if !matches!(result, Ok(JobOutcome::Done(_))) {
        install_api::abort(kernel, instance);
    }
    result
}

async fn run_job_inner(
    kernel: &KernelContext,
    kind: &str,
    pack_id: &str,
    version: &str,
    instance: &str,
    reporter: &dyn InstallReporter,
) -> Result<JobOutcome, KernelError> {
    if !cfg!(target_os = "windows") {
        return Err(invalid("target", "integration packs install on Windows only"));
    }
    let ctx = install_api::InstallSession::new(kernel);
    if kind == super::job::KIND_UPDATE {
        return upgrade_job(kernel, &ctx, instance, version, reporter).await;
    }

    // 已装好的实例是重试入口：这时名字当然「被占用」，但它就是我们要继续的实例。
    let installed = instance_installed(&ctx, instance)?;
    if !installed {
        match ctx.instance_state(instance)? {
            // 上次中断留下的 installing 记录：标成失败后重新入队，失败记录不占名字。
            Some((state, _)) if state != "failed" && state != "installed" => {
                ctx.mark_interrupted(instance)?;
            }
            Some(_) => {}
            None => {
                let check = ctx.check_name(instance);
                if check.name != instance || !check.available {
                    return Err(invalid("instance", "choose an available portable instance name"));
                }
            }
        }
    }

    reporter.phase("pack");
    let mut resolved = resolve(kernel, pack_id, version, reporter).await?;
    if reporter.cancelled() {
        return Ok(JobOutcome::Cancelled);
    }

    let game_version_id = ctx.resolve_version(&resolved.manifest.game_version).await?;
    let loader = resolved.manifest.loader.as_ref().map(|loader| loader.version.clone());
    let dir = ctx.install_dir(instance);

    if !installed {
        reporter.phase("game");
        stage_game(&ctx, &game_version_id, instance, loader.as_deref(), reporter).await?;
        if reporter.cancelled() {
            return Ok(JobOutcome::Cancelled);
        }
    }

    let identity = ContentIdentity {
        pack_id,
        manifest_id: resolved.manifest.manifest_id(),
        version: &resolved.version,
        package_sha256: &resolved.sha256,
    };
    write_pending(&dir, identity)?;
    if reporter.cancelled() {
        return Ok(JobOutcome::Cancelled);
    }
    reporter.phase("content");
    let outcome = apply_content(
        kernel,
        &dir,
        &resolved.manifest,
        &mut resolved.archive,
        identity,
        None,
        false,
        reporter,
    )
    .await?;
    kernel.events().publish("version.installed", json!({ "name": instance }));

    Ok(JobOutcome::Done(InstallReport {
        instance: instance.to_owned(),
        pack_id: pack_id.to_owned(),
        version: resolved.version,
        installed: outcome.installed,
        warnings: outcome.warnings.into_iter().map(|warning| FailedItem { field: warning.field, reason: warning.reason }).collect(),
        failed: outcome
            .failures
            .into_iter()
            .map(|failure| FailedItem { field: failure.field, reason: failure.reason })
            .collect(),
    }))
}

/// 实例是否已经装好（游戏与加载器都在）。
fn instance_installed(ctx: &install_api::InstallSession, instance: &str) -> Result<bool, KernelError> {
    Ok(matches!(ctx.instance_state(instance)?, Some((state, _)) if state == "installed"))
}

/// 升级任务：从装加载器开始，只替换加载器与新包声明的资源。
async fn upgrade_job(
    kernel: &KernelContext,
    ctx: &install_api::InstallSession,
    instance: &str,
    version: &str,
    reporter: &dyn InstallReporter,
) -> Result<JobOutcome, KernelError> {
    let dir = ctx.install_dir(instance);
    let document = meta::VersionMeta::read(&dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    let current = document
        .bepack
        .clone()
        .ok_or_else(|| invalid("instance", "this instance is not an integration pack"))?;
    if current.pack_id.trim().is_empty() {
        return Err(invalid("pack", "imported packs cannot be updated from the catalog"));
    }

    let detail = pack_source::detail(kernel, &format!("bedrockmod:{}", current.pack_id)).await?;
    let pack = detail.pack.ok_or_else(|| invalid("pack", "catalog entry has no versions"))?;
    let wanted = if version.trim().is_empty() {
        pack.versions.first().cloned()
    } else {
        pack.versions.iter().find(|item| item.version == version).cloned()
    }
    .ok_or_else(|| invalid("version", "the requested version is no longer available"))?;
    if wanted.target != "windows" {
        return Err(invalid("target", format!("unsupported runtime {:?}", wanted.target)));
    }
    if wanted.game_version != document.game_version {
        return Err(invalid("game_version", "the new version targets a different game version; reinstall the integration pack instead"));
    }

    reporter.phase("payload");
    let mut resolved = resolve(kernel, &current.pack_id, &wanted.version, reporter).await?;
    if let Some(loader) = &resolved.manifest.loader {
        ctx.install_loader(&dir, &loader.version, instance)
            .await
            .map_err(|error| invalid("loader", error))?;
    }
    if reporter.cancelled() {
        return Ok(JobOutcome::Cancelled);
    }

    write_content_state(&dir, &current, "installing")?;
    reporter.phase("content");
    let identity = ContentIdentity {
        pack_id: &current.pack_id,
        manifest_id: resolved.manifest.manifest_id(),
        version: &resolved.version,
        package_sha256: &resolved.sha256,
    };
    let outcome = apply_content(
        kernel,
        &dir,
        &resolved.manifest,
        &mut resolved.archive,
        identity,
        Some(&current),
        true,
        reporter,
    )
    .await?;
    kernel.events().publish("version.installed", json!({ "name": instance }));

    Ok(JobOutcome::Done(InstallReport {
        instance: instance.to_owned(),
        pack_id: current.pack_id,
        version: resolved.version,
        installed: outcome.installed,
        warnings: outcome.warnings.into_iter().map(|warning| FailedItem { field: warning.field, reason: warning.reason }).collect(),
        failed: outcome
            .failures
            .into_iter()
            .map(|failure| FailedItem { field: failure.field, reason: failure.reason })
            .collect(),
    }))
}

/// 让内核安装队列装游戏与加载器，并等它结束。
///
/// 这一步就是「游戏下载」的安装入口：实例记录、进度、取消与重试全部由内核负责。
async fn stage_game(
    ctx: &install_api::InstallSession,
    version_id: &str,
    instance: &str,
    loader: Option<&str>,
    reporter: &dyn InstallReporter,
) -> Result<(), KernelError> {
    let task = ctx.enqueue(version_id, instance, loader)
        .await
        .map_err(|error| invalid("runtime", error))?;
    let mut last = u8::MAX;
    let mut last_stage: Option<String> = None;
    let mut last_text: Option<String> = None;
    let mut last_change = std::time::Instant::now();
    loop {
        // 安装流水线在网络异常时可能永不返回：其它阶段 5 分钟没有任何变化就判失败。
        // 装加载器单独交给它自己的 15 分钟超时：正常也可能跑近十分钟，不能被误杀。
        let limit = if last_stage.as_deref() == Some("download.stage.install_loader") {
            std::time::Duration::from_secs(1200)
        } else {
            std::time::Duration::from_secs(300)
        };
        if last_change.elapsed() > limit {
            return Err(invalid("runtime", "installation stopped responding"));
        }
        if reporter.cancelled() {
            return Ok(());
        }
        match ctx.instance_state(instance)? {
            Some((state, _)) if state == "installed" => {
                reporter.percent(100);
                return Ok(());
            }
            Some((state, error)) if state == "failed" => {
                return Err(invalid("runtime", error.unwrap_or_else(|| "installation failed".into())));
            }
            Some(_) => {}
            None => return Err(invalid("runtime", "installation was cancelled")),
        }
        // 优先用安装流水线的阶段快照：复用本地整包时没有下载任务，只有这里有进度。
        if let Some((stage, overall, text)) = ctx.install_progress(instance) {
            if last_stage.as_deref() != Some(stage.as_str()) {
                last_stage = Some(stage.clone());
                reporter.detail(&stage);
                last_change = std::time::Instant::now();
            }
            if let Some(text) = text {
                if last_text.as_deref() != Some(text.as_str()) {
                    last_text = Some(text.clone());
                    reporter.detail_text(&text);
                    last_change = std::time::Instant::now();
                }
            }
            let percent = (overall * 100.0).clamp(0.0, 100.0) as u8;
            if percent != last {
                last = percent;
                reporter.percent(percent);
                last_change = std::time::Instant::now();
            }
        } else if task != 0 {
            if let Some(phase) = ctx.download_progress(task) {
                let percent = (phase * 100.0).clamp(0.0, 100.0) as u8;
                if percent != last {
                    last = percent;
                    reporter.percent(percent);
                }
            }
        }
        tokio::time::sleep(WAIT_TICK).await;
    }
}

/// 整合包身份：写进实例元数据，更新与补装都靠它找回来源。
#[derive(Clone, Copy)]
pub(crate) struct ContentIdentity<'a> {
    pub pack_id: &'a str,
    pub manifest_id: &'a str,
    pub version: &'a str,
    pub package_sha256: &'a str,
}

pub(crate) struct ContentOutcome {
    pub installed: u32,
    pub failures: Vec<resources::ResourceFailure>,
    pub warnings: Vec<resources::ResourceFailure>,
}

/// 内容阶段的产物：实例元数据先标「未完成」，装完再标「已完成」。
pub(crate) fn write_pending(dir: &Path, identity: ContentIdentity<'_>) -> Result<(), KernelError> {
    let mut document = meta::VersionMeta::read(dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    document.bepack = Some(meta::BepackInstanceMeta {
        pack_id: identity.pack_id.to_owned(),
        manifest_id: identity.manifest_id.to_owned(),
        version: identity.version.to_owned(),
        package_sha256: identity.package_sha256.to_owned(),
        mode: "pack".into(),
        installed_at: meta::now_rfc3339(),
        content_state: "installing".into(),
        resources: Vec::new(),
        failed: Vec::new(),
        warnings: Vec::new(),
        disabled: Vec::new(),
    });
    meta::VersionMeta::write(dir, &document)
}

/// 落位整合包内容：资源、覆盖与元数据。
///
/// \`previous\` 是升级/补装前的记录：升级时据此把新版本不再声明的旧资源移入禁用目录。
/// \`disable_undeclared\` 为假时保留旧记录（补装），为真时执行替换语义（升级）。
pub(crate) async fn apply_content(
    kernel: &KernelContext,
    dir: &Path,
    manifest: &manifest::Manifest,
    archive: &mut Archive,
    identity: ContentIdentity<'_>,
    previous: Option<&meta::BepackInstanceMeta>,
    disable_undeclared: bool,
    reporter: &dyn InstallReporter,
) -> Result<ContentOutcome, KernelError> {
    let payload = dir.join(".bepack").join("content-payload");
    let _ = std::fs::remove_dir_all(&payload);
    std::fs::create_dir_all(&payload)?;

    reporter.percent(10);
    let total_items = manifest.resources.len().max(1);
    let on_item = |index: usize, _total: usize, done: u64, total: Option<u64>| {
        let base = 10.0 + 50.0 * (index as f64 / total_items as f64);
        let fraction = total.filter(|total| *total > 0).map(|total| done as f64 / total as f64).unwrap_or(0.0);
        let percent = (base + 50.0 / total_items as f64 * fraction.clamp(0.0, 1.0)).clamp(0.0, 60.0);
        reporter.percent(percent as u8);
        if let Some(total) = total {
            reporter.detail_text(&format!(
                "{}/{} · {} / {}",
                index + 1,
                total_items,
                install_api::human_bytes(done),
                install_api::human_bytes(total)
            ));
        }
    };
    let (prepared, mut failures, mut warnings) = resources::prepare_tolerant(manifest, archive, &payload, &on_item).await;
    reporter.percent(60);

    let document = meta::VersionMeta::read(dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    let roots = isolate::content_roots(dir, &document);
    let account = kernel.account().current();
    let xuid = account
        .as_ref()
        .and_then(|account| account.xuid.as_deref())
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
    let declared: Vec<String> = prepared
        .iter()
        .filter_map(|item| resources::target_relative(dir, &roots, xuid, item))
        .collect();

    let mut disabled = previous.map(|pack| pack.disabled.clone()).unwrap_or_default();
    if disable_undeclared {
        if let Some(previous) = previous {
            let stamp = chrono_like_stamp();
            for old in previous.resources.iter() {
                if old.path.is_empty() || declared.contains(&old.path) {
                    continue;
                }
                disable(dir, &old.path, &stamp)?;
                disabled.push(meta::BepackDisabledResource {
                    name: old.name.clone(),
                    path: old.path.clone(),
                    disabled_at: meta::now_rfc3339(),
                    reason: "new version no longer declares this resource".into(),
                });
            }
        }
    }

    let retained = previous.filter(|_| !disable_undeclared).into_iter()
        .flat_map(|pack| &pack.resources).filter(|item| item.state == "ok")
        .map(|item| item.path.clone()).collect();
    let (installed, placement_failures, placement_warnings) = resources::place_tolerant(dir, &roots, xuid, &prepared, &retained);
    failures.extend(placement_failures);
    warnings.extend(placement_warnings);
    reporter.percent(95);

    reporter.phase("overrides");
    if let Err(error) = apply_overrides(dir, manifest, archive) {
        failures.push(resources::ResourceFailure { field: "overrides".into(), reason: error.to_string() });
    }

    reporter.phase("verify");
    let mut document = meta::VersionMeta::read(dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    document.bepack = Some(meta::BepackInstanceMeta {
        pack_id: identity.pack_id.to_owned(),
        manifest_id: identity.manifest_id.to_owned(),
        version: identity.version.to_owned(),
        package_sha256: identity.package_sha256.to_owned(),
        mode: "pack".into(),
        installed_at: meta::now_rfc3339(),
        content_state: "installed".into(),
        resources: prepared
            .iter()
            .filter(|resource| installed.contains(&resource.index))
            .map(|resource| meta::BepackResourceState {
                index: resource.index as u32,
                path: resources::target_relative(dir, &roots, xuid, resource).unwrap_or_default(),
                kind: format!("{:?}", resource.kind).to_lowercase(),
                name: resource.display_name.clone(),
                state: "ok".into(),
            })
            .collect(),
        failed: failures
            .iter()
            .map(|failure| meta::BepackResourceFailure { field: failure.field.clone(), reason: failure.reason.clone() })
            .collect(),
        warnings: warnings.iter().map(|warning| meta::BepackResourceFailure { field: warning.field.clone(), reason: warning.reason.clone() }).collect(),
        disabled,
    });
    meta::VersionMeta::write(dir, &document)?;
    let _ = std::fs::remove_dir_all(&payload);
    reporter.percent(100);

    Ok(ContentOutcome { installed: installed.len() as u32, failures, warnings })
}

/// 游戏装好但内容没装完时的补装入口。
///
/// 只用实例里记录的摘要找包：目录可能已经发布了新版本，补装必须装回原来那一份；
/// 本地导入的包没有目录来源，包不在缓存时只能提示重新导入。
pub async fn retry_content(kernel: &KernelContext, instance: &str) -> Result<InstallReport, KernelError> {
    if !cfg!(target_os = "windows") {
        return Err(invalid("target", "integration packs install on Windows only"));
    }
    let dir = instance_dir(kernel, instance);
    let document = meta::VersionMeta::read(&dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    let current = document.bepack.clone().ok_or_else(|| invalid("instance", "this instance is not an integration pack"))?;
    let reporter = SilentReporter;

    let package = package_path(kernel, &current.package_sha256);
    let resolved = if package.is_file() {
        verify_digest(&package, &current.package_sha256)?;
        let (manifest, archive) = manifest::read(&package)?;
        let size = std::fs::metadata(&package).map(|meta| meta.len()).unwrap_or(0);
        Ok(Resolved {
            version: current.version.clone(),
            sha256: current.package_sha256.clone(),
            size,
            manifest,
            archive,
        })
    } else if current.pack_id.trim().is_empty() {
        Err(invalid("package", "the imported bundle is no longer cached; import the pack again"))
    } else {
        resolve(kernel, &current.pack_id, &current.version, &reporter).await
    };
    let mut resolved = resolved?;
    if resolved.sha256 != current.package_sha256 {
        return Err(invalid("package", "the catalog no longer serves the installed version"));
    }

    write_content_state(&dir, &current, "installing")?;
    let identity = ContentIdentity {
        pack_id: &current.pack_id,
        manifest_id: resolved.manifest.manifest_id(),
        version: &resolved.version,
        package_sha256: &resolved.sha256,
    };
    let outcome = apply_content(
        kernel,
        &dir,
        &resolved.manifest,
        &mut resolved.archive,
        identity,
        Some(&current),
        false,
        &reporter,
    )
    .await?;
    kernel.events().publish("version.installed", json!({ "name": instance }));

    Ok(InstallReport {
        instance: instance.to_owned(),
        pack_id: current.pack_id,
        version: resolved.version,
        installed: outcome.installed,
        warnings: outcome.warnings.into_iter().map(|warning| FailedItem { field: warning.field, reason: warning.reason }).collect(),
        failed: outcome.failures.into_iter().map(|failure| FailedItem { field: failure.field, reason: failure.reason }).collect(),
    })
}

fn package_path(kernel: &KernelContext, sha256: &str) -> PathBuf {
    kernel.paths().cache_dir().join("bepack").join("packages").join(format!("{sha256}.bepack"))
}

fn verify_digest(path: &Path, sha256: &str) -> Result<(), KernelError> {
    let mut file = std::fs::File::open(path)?;
    let mut digest = Sha256::new();
    std::io::copy(&mut file, &mut DigestWriter(&mut digest))?;
    if format!("{:x}", digest.finalize()) != sha256 {
        return Err(invalid("package", "cached package digest mismatch"));
    }
    Ok(())
}

fn write_content_state(dir: &Path, pack: &meta::BepackInstanceMeta, state: &str) -> Result<(), KernelError> {
    let mut document = meta::VersionMeta::read(dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    let mut next = pack.clone();
    next.content_state = state.to_owned();
    document.bepack = Some(next);
    meta::VersionMeta::write(dir, &document)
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
/// 本地导入的整合包没有目录来源，不检查更新。
pub async fn check_update(kernel: &KernelContext, instance: &str) -> Result<UpdateInfo, KernelError> {
    let dir = instance_dir(kernel, instance);
    let document = meta::VersionMeta::read(&dir).ok_or_else(|| invalid("instance", "instance metadata missing"))?;
    let current = document.bepack.clone().ok_or_else(|| invalid("instance", "this instance is not an integration pack"))?;
    if current.pack_id.trim().is_empty() {
        return Ok(UpdateInfo {
            instance: instance.to_owned(),
            current_version: current.version,
            latest_version: None,
            available: false,
            requires_reinstall: false,
            game_version: None,
            notes: vec!["imported".into()],
        });
    }
    let detail = pack_source::detail(kernel, &format!("bedrockmod:{}", current.pack_id)).await?;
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
    /// `installing` 表示游戏已装好、整合包内容还没装完，实例页据此提供补装。
    pub content_state: String,
    pub resources: Vec<meta::BepackResourceState>,
    pub failed: Vec<meta::BepackResourceFailure>,
    pub warnings: Vec<meta::BepackResourceFailure>,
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
        content_state: pack.content_state,
        resources: pack.resources,
        failed: pack.failed,
        warnings: pack.warnings,
        disabled: pack.disabled,
    }))
}

// ---------------------------------------------------------------- 本地导入共用入口

/// 把本地导入的包放进缓存（按摘要命名）。
///
/// 内容没装完时补装要按原摘要找回同一份包；导入后立刻删除源文件也不该让补装失效。
pub(crate) fn cache_bundle(kernel: &KernelContext, path: &Path, sha256: &str) -> Result<(), KernelError> {
    let target = package_path(kernel, sha256);
    if target.is_file() {
        return verify_digest(&target, sha256);
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = target.with_extension("part");
    std::fs::copy(path, &temporary)?;
    verify_digest(&temporary, sha256)?;
    std::fs::rename(&temporary, &target)?;
    Ok(())
}

/// 本地导入的游戏安装阶段：与目录安装共用同一个内核安装队列入口。
pub(crate) async fn stage_game_public(
    ctx: &install_api::InstallSession,
    version_id: &str,
    instance: &str,
    loader: Option<&str>,
) -> Result<(), KernelError> {
    stage_game(ctx, version_id, instance, loader, &SilentReporter).await
}

/// 本地导入的内容阶段：与目录安装共用同一份落位实现。
pub(crate) async fn install_content_public(
    kernel: &KernelContext,
    dir: &Path,
    manifest: &manifest::Manifest,
    archive: &mut Archive,
    identity: ContentIdentity<'_>,
) -> Result<(), KernelError> {
    apply_content(kernel, dir, manifest, archive, identity, None, false, &SilentReporter).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_moves_only_the_retired_resource_and_preserves_its_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let retired = "resource_packs/old";
        std::fs::create_dir_all(root.join(retired)).unwrap();
        std::fs::write(root.join(retired).join("manifest.json"), b"retired pack").unwrap();
        std::fs::write(root.join("instance-note.txt"), b"keep me").unwrap();

        disable(root, retired, "test-upgrade").unwrap();
        disable(root, retired, "test-upgrade").unwrap();

        assert!(!root.join(retired).exists());
        let disabled = root.join(".bepack/disabled/test-upgrade").join(retired).join("manifest.json");
        assert_eq!(std::fs::read(disabled).unwrap(), b"retired pack");
        assert_eq!(std::fs::read(root.join("instance-note.txt")).unwrap(), b"keep me");
    }
}
