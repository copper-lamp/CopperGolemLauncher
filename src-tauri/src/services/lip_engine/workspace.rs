//! 工作区事务：journal、原子 state 提交、文件放置、hooks、卸载与崩溃恢复。
//!
//! 对齐 protocol/lip-install.md 与 lip.journal.md：每条变更先写 journal 再执行；
//! 失败或取消按 journal 逆序撤销；成功先写 Commit 记录，再改名 state.json。

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::archive::{self, ArchiveView};
use super::manifest::{Asset, PackageFile, Place};
use super::remote::RemoteClient;
use super::resolve::{InstallItem, Plan};
use super::source::Source;
use super::{identity, Cancel, Environment, InstalledPackage, LipError, Sink, State};

const JOURNAL: &str = ".lip/journal";
const STATE_FILE: &str = ".lip/state.json";
const STATE_TMP: &str = ".lip/state.json.tmp";
const BACKUP_DIR: &str = ".lip/backup";

/// Whether the workspace has an unfinished install/uninstall journal.
///
/// Callers use this to surface "pending recovery" in the UI without taking the
/// workspace lock or touching any file.
pub fn has_pending(workspace: &Path) -> bool {
    workspace.join(JOURNAL).is_file()
}

/// Replay or roll back an interrupted operation.
///
/// Returns `true` when a journal existed and was processed. Taking the
/// workspace lock here means a concurrent install/uninstall surfaces as
/// [`LipError::WorkspaceLocked`] instead of corrupting both operations.
pub fn recover_pending(workspace: &Path) -> Result<bool, LipError> {
    if !workspace.is_dir() {
        return Err(LipError::InvalidWorkspace);
    }
    if !has_pending(workspace) {
        return Ok(false);
    }
    let _lock = super::acquire_workspace_lock(workspace)?;
    Journal::recover(workspace)?;
    Ok(true)
}

/// 把「已下载字节 / 总字节」换算成包内进度（下载段占 90%）。
fn byte_reporter<'a>(report: &'a (dyn Fn(f64, &str) + Sync)) -> impl Fn(u64, Option<u64>) + Send + Sync + 'a {
    move |done, total| {
        let fraction = total
            .filter(|total| *total > 0)
            .map(|total| done as f64 / total as f64)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        report(fraction * 0.9, &format!("下载 {}", bytes_label(done, total)));
    }
}

fn bytes_label(done: u64, total: Option<u64>) -> String {
    let mb = |value: u64| value as f64 / (1024.0 * 1024.0);
    match total {
        Some(total) if total > 0 => format!("{:.1}/{:.1} MB", mb(done), mb(total)),
        _ => format!("{:.1} MB", mb(done)),
    }
}

/// 资产来源：已解包/已下载的档案，或仓库文件树（self 资产按需取 blob）。
///
/// 原版 lip 的 GitTreeSource 就是这样工作的：只列举文件树，等到真正放置某个文件
/// 时才按 object id 取 blob，而不是整仓下载 zip。
enum AssetSource<'a> {
    /// `root` 是包内容在档案中的根目录（相对路径，空串表示档案根）。
    ///
    /// lip.toml 规范里 place 的 src 就是「档案中的路径」：zip / mcmod 资产的根永远是 zip 根，
    /// 不能因为所有条目恰好在同一个顶层目录下就剥掉它（Lamium 这类只含 `Lamium/` 的 release zip
    /// 会因此只剩一个 `.dll`）。只有 self 资产在清单位于外壳目录（GitHub 源码归档的
    /// `<repo>-<ref>/`）时，才以清单所在目录为根。
    Archive { view: &'a ArchiveView, root: String },
    Tree(GitTreeSource),
}

struct GitTreeSource {
    owner: String,
    repo: String,
    tree: Arc<super::git::TreeCache>,
    blobs: HashMap<String, Vec<u8>>,
}

impl<'a> AssetSource<'a> {
    fn files(&self) -> Vec<String> {
        match self {
            AssetSource::Archive { view, .. } => view.files().to_vec(),
            AssetSource::Tree(tree) => tree
                .tree
                .entries
                .iter()
                .filter(|entry| entry.mode & 0o170000 == 0o100000)
                .map(|entry| entry.path.clone())
                .collect(),
        }
    }

    fn root(&self) -> String {
        match self {
            AssetSource::Archive { root, .. } => root.clone(),
            // 文件树路径本身就以仓库根为基准，不像 zip 那样带一层仓库目录。
            AssetSource::Tree(_) => String::new(),
        }
    }

    /// 批量取还缺的 blob；档案来源无需准备。
    async fn prepare(&mut self, paths: &[String], client: &RemoteClient, cancel: &Cancel, report: &(dyn Fn(f64, &str) + Sync)) -> Result<(), LipError> {
        let AssetSource::Tree(tree) = self else {
            return Ok(());
        };
        let mut oids: Vec<String> = Vec::new();
        for path in paths {
            if let Some(entry) = tree.tree.entries.iter().find(|entry| &entry.path == path) {
                if !tree.blobs.contains_key(&entry.oid) && !oids.contains(&entry.oid) {
                    oids.push(entry.oid.clone());
                }
            }
        }
        if oids.is_empty() {
            return Ok(());
        }
        let total = oids.len();
        let mut done = 0usize;
        for batch in oids.chunks(64) {
            cancel.check()?;
            let fetched = client.git_client().fetch_blobs(&tree.owner, &tree.repo, batch, cancel).await?;
            tree.blobs.extend(fetched);
            done += batch.len();
            report(0.1 + 0.8 * (done as f64 / total as f64), "获取仓库文件");
        }
        Ok(())
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, LipError> {
        match self {
            AssetSource::Archive { view, .. } => view.read(path),
            AssetSource::Tree(tree) => tree
                .tree
                .entries
                .iter()
                .find(|entry| entry.path == path)
                .and_then(|entry| tree.blobs.get(&entry.oid).cloned())
                .ok_or_else(|| LipError::Archive(format!("cannot read {path}: blob not fetched"))),
        }
    }
}

struct Receipt {
    target: PathBuf,
    tree: String,
    url: String,
    sha256: String,
}

fn is_fixed_mod_asset(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| url.scheme() == "https"
        && url.host_str() == Some("github.com") && url.username().is_empty()
        && url.password().is_none() && url.port().is_none() && url.query().is_none()
        && url.fragment().is_none() && crate::services::github_proxy::fixed_github_release(&url))
}

pub struct Applier<'a> {
    pub workspace: &'a Path,
    pub environment: &'a Environment,
    pub client: &'a RemoteClient,
    pub sink: &'a Sink,
    pub cancel: &'a Cancel,
}

impl<'a> Applier<'a> {
    /// 应用计划并返回新的状态。调用方负责在此之前读取 state。
    pub async fn apply(&self, plan: Plan, state: &State) -> Result<State, LipError> {
        self.apply_guarded(plan, state, None, || Ok(())).await
    }

    pub(super) async fn apply_guarded(&self, plan: Plan, state: &State, disabled: Option<Vec<String>>, guard: impl FnOnce() -> Result<(), LipError>) -> Result<State, LipError> {
        let _lock = super::acquire_workspace_lock(self.workspace)?;
        Journal::recover(self.workspace)?;
        guard()?;
        if super::read_state(self.workspace)? != *state
            || disabled.as_ref().is_some_and(|expected| super::update::disabled_folders(self.workspace, &plan) != *expected)
        {
            return Err(LipError::Conflict("lip_update_stale".into()));
        }
        self.cancel.check()?;
        let result = self.apply_locked(plan, state, disabled.is_some()).await;
        if result.is_err() {
            Journal::recover(self.workspace)?;
        }
        result
    }

    async fn apply_locked(&self, plan: Plan, state: &State, updating: bool) -> Result<State, LipError> {
        // 计划整体落一条日志：出问题时能直接从 kernel.log 看清「这次到底装了什么、卸了什么」，
        // 不必从 UI 阶段文案反推。
        log::info!(
            "[lip] 应用计划 workspace={} 安装={} 卸载={} 保留={}",
            self.workspace.display(),
            plan.installs.iter().map(|item| format!("{}@{}", item.identity, item.package.file.version)).collect::<Vec<_>>().join(", "),
            plan.removals.iter().map(|package| format!("{}#{}@{}", package.manifest.id, package.variant, package.manifest.version)).collect::<Vec<_>>().join(", "),
            plan.kept.len(),
        );
        let mut journal = Journal::begin(self.workspace)?;
        if updating {
            journal.update = Some(UpdateOwnership::new(state));
        }
        for package in &plan.removals {
            let owner = identity(&package.manifest.id, &package.variant).to_ascii_lowercase();
            for path in &package.files {
                if is_mod_manifest(path) && self.workspace.join(format!("{path}.close")).is_file() {
                    journal.disabled.insert(path.to_ascii_lowercase(), owner.clone());
                }
            }
        }
        let mut owned = ownership(state);
        for package in &plan.removals {
            for path in &package.files {
                owned.remove(&path.to_ascii_lowercase());
            }
        }

        // 先卸载（更新 = 卸载 + 安装，依赖者先走）。
        for package in &plan.removals {
            self.cancel.check()?;
            let key = identity(&package.manifest.id, &package.variant);
            self.sink.stage("uninstall");
            self.sink.log(format!("卸载 {key} {}", package.manifest.version));
            self.uninstall_package(&mut journal, package, state, &owned).await?;
        }

        let mut new_packages: Vec<InstalledPackage> = plan.kept.iter().map(|item| {
            let mut package = item.package.clone();
            package.explicit = item.explicit;
            package
        }).collect();

        // 整体进度按「包」切分：第 index 个包占据 [index/total, (index+1)/total]，
        // 包内再分两段——下载占 90%，落盘解包占 10%。这样进度条只会向前走，
        // 且百分比来自真实字节数与真实文件数，不是按时间估的。
        let total_packages = plan.installs.len().max(1) as f64;
        let mut receipts = Vec::new();
        for (index, item) in plan.installs.iter().enumerate() {
            self.cancel.check()?;
            self.sink.stage("install");
            self.sink.log(format!("安装 {} {}", item.identity, item.package.file.version));
            let base = index as f64 / total_packages;
            let span = 1.0 / total_packages;
            let report = |fraction: f64, detail: &str| {
                let overall = (base + span * fraction.clamp(0.0, 1.0)) * 100.0;
                self.sink.progress(&format!("{} {detail}", item.identity), Some(overall));
            };
            let files = self.install_package(&mut journal, item, &mut owned, &report, &mut receipts).await?;
            new_packages.push(InstalledPackage {
                manifest: item.package.file.clone(),
                variant: item.variant.clone(),
                explicit: item.explicit,
                source_ref: item.source.spec(),
                commit: item.package.git_ref.clone(),
                files,
            });
        }

        let mut new_state = State {
            format: super::FORMAT,
            side: self.environment.side.clone(),
            platform: self.environment.platform.clone(),
            packages: new_packages,
        };
        new_state.packages.sort_by_key(|package| identity(&package.manifest.id, &package.variant).to_ascii_lowercase());
        new_state.validate()?;

        let staged = self.workspace.join(STATE_TMP);
        if let Some(parent) = staged.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create(&staged)?;
        file.write_all(&serde_json::to_vec_pretty(&new_state)?)?;
        file.sync_all()?;
        journal.commit()?;
        super::replace_file(&staged, &self.workspace.join(STATE_FILE))?;
        journal.finish(self.workspace)?;
        if let Some(callback) = &self.sink.1 {
            for receipt in receipts {
                if crate::registry::instance_source::installed_pack_digest(&receipt.target).as_deref() == Some(receipt.tree.as_str()) {
                    callback(&receipt.target, &receipt.tree, &receipt.url, &receipt.sha256);
                }
            }
        }
        self.sink.stage("done");
        Ok(new_state)
    }

    async fn uninstall_package(&self, journal: &mut Journal, package: &InstalledPackage, state: &State, owned: &HashMap<String, String>) -> Result<(), LipError> {
        let entry = entry_for(&package.manifest, &package.variant, self.environment);
        if let Some(entry) = &entry {
            self.run_hooks(journal, &entry.hooks.pre_uninstall, package).await?;
        }
        let preserve = entry.map(|entry| entry.preserve.clone()).unwrap_or_default();
        let key = identity(&package.manifest.id, &package.variant).to_ascii_lowercase();
        for path in &package.files {
            if let Some(update) = &journal.update {
                update.check(self.workspace, path, &key, false)?;
            }
            if matches_any(&preserve, path) {
                continue;
            }
            if owned.get(&path.to_ascii_lowercase()).map(|owner| owner != &key).unwrap_or(false) {
                continue;
            }
            journal.delete_file(self.workspace, path)?;
            if journal.disabled.contains_key(&path.to_ascii_lowercase()) {
                journal.delete_file(self.workspace, &format!("{path}.close"))?;
            }
        }
        if let Some(entry) = &entry {
            for pattern in &entry.purge {
                if journal.update.is_some() {
                    check_update_path(self.workspace, pattern)?;
                }
                for path in purge_targets(self.workspace, pattern)? {
                    if let Some(update) = &journal.update {
                        update.check(self.workspace, &path, &key, false)?;
                    }
                    if owned.get(&path.to_ascii_lowercase()).is_some() {
                        continue;
                    }
                    journal.delete_path(self.workspace, &path)?;
                }
            }
            self.run_hooks(journal, &entry.hooks.post_uninstall, package).await?;
        }
        let _ = state;
        Ok(())
    }

    async fn install_package(
        &self,
        journal: &mut Journal,
        item: &InstallItem,
        owned: &mut HashMap<String, String>,
        report: &(dyn Fn(f64, &str) + Sync),
        receipts: &mut Vec<Receipt>,
    ) -> Result<Vec<String>, LipError> {
        let key = item.identity.to_ascii_lowercase();
        self.run_hooks_files(journal, &item.entry.hooks.pre_install, item).await?;

        let mut written: Vec<String> = Vec::new();
        for asset in &item.entry.assets {
            self.cancel.check()?;
            match asset {
                Asset::SelfArchive { place } => {
                    let mut source = match item.package.archive.as_ref() {
                        Some(archive) => AssetSource::Archive { view: archive, root: super::remote::manifest_root(archive).unwrap_or_default() },
                        None => {
                            let commit = item
                                .package
                                .git_ref
                                .clone()
                                .ok_or_else(|| LipError::InvalidState(format!("{} 的 self 资产缺少提交信息", item.identity)))?;
                            let (owner, repo) = match &item.source.source {
                                Source::Github { owner, repo } => (owner.clone(), repo.clone()),
                                _ => return Err(LipError::Archive("self asset needs a git source".into())),
                            };
                            self.sink.log(format!("读取 {} 的仓库文件树", item.identity));
                            let tree = self.client.git_client().list_tree(&owner, &repo, &commit, self.cancel).await?;
                            AssetSource::Tree(GitTreeSource { owner, repo, tree, blobs: HashMap::new() })
                        }
                    };
                    written.extend(self.place_archive(journal, &mut source, place, &item.entry.preserve, &key, owned, report).await?);
                }
                Asset::Zip { urls, place } => {
                    self.sink.log(format!("下载 {} 的归档 asset", item.identity));
                    let work = tempfile::tempdir_in(self.client.cache_dir())?;
                    let temp = work.path().join("asset.zip");
                    let downloader = byte_reporter(report);
                    let url = self.client.download_zip_source(urls, &temp, self.cancel, Some(&downloader)).await?;
                    // 单资产、目标落在 mods/<name> 才记回执；`src` 通常是包内子目录
                    // （例如 `Lamium/`），摘要必须按该子树算，否则与扫描器的目录摘要不一致。
                    let receipt_target = match place.as_slice() {
                        [entry] => {
                            let dest = entry.dest.trim_end_matches('/');
                            dest.strip_prefix("mods/").filter(|name| copper_native_module_protocol::instance_source::portable_segment(name))
                                .map(|_| (self.workspace.join(dest), entry.src.trim_end_matches('/').to_owned()))
                        }
                        _ => None,
                    };
                    // 实际下载可能走代理线路；回执要记「规范地址」，否则固定的 GitHub
                    // 发行资产会因为 host 变成代理而被判定不可验证，模组就永远没有来源。
                    let canonical = urls.iter().find(|candidate| is_fixed_mod_asset(candidate)).cloned();
                    let frozen = (receipt_target.is_some() && self.sink.1.is_some()
                        && item.entry.assets.len() == 1 && canonical.is_some())
                        .then(|| crate::registry::instance_source::snapshot_archive(&temp, None)).flatten();
                    let (archive, digest) = match frozen {
                        Some((file, digest)) => (ArchiveView::from_zip_file(file)?, Some(digest)),
                        None => (ArchiveView::from_zip(&temp)?, None),
                    };
                    if let (Some((target, subtree)), Some(sha256), Some(url)) = (receipt_target, digest, canonical) {
                        let root = if subtree.is_empty() { archive.root().to_path_buf() } else { archive.root().join(&subtree) };
                        if let Some(tree) = crate::registry::instance_source::installed_pack_digest(&root) {
                            receipts.push(Receipt { target, tree, url, sha256 });
                        }
                    }
                    let mut source = AssetSource::Archive { view: &archive, root: String::new() };
                    written.extend(self.place_archive(journal, &mut source, place, &item.entry.preserve, &key, owned, report).await?);
                }
                Asset::Mcmod { urls } => {
                    self.sink.log(format!("下载 {} 的 mcmod", item.identity));
                    let work = tempfile::tempdir_in(self.client.cache_dir())?;
                    let temp = work.path().join("mcmod.zip");
                    let downloader = byte_reporter(report);
                    let url = self.client.download_zip_source(urls, &temp, self.cancel, Some(&downloader)).await?;
                    let frozen = (self.sink.1.is_some() && item.entry.assets.len() == 1 && is_fixed_mod_asset(&url))
                        .then(|| crate::registry::instance_source::snapshot_archive(&temp, None)).flatten();
                    let (archive, digest) = match frozen {
                        Some((file, digest)) => (ArchiveView::from_zip_file(file)?, Some(digest)),
                        None => (ArchiveView::from_zip(&temp)?, None),
                    };
                    let name = inspect_mcmod_name(&archive)?;
                    if let Some(sha256) = digest {
                        if let Some(tree) = crate::registry::instance_source::installed_pack_digest(archive.root()) {
                            receipts.push(Receipt { target: self.workspace.join("mods").join(&name), tree, url, sha256 });
                        }
                    }
                    if self.workspace.join("mods").is_symlink() {
                        return Err(LipError::Conflict("workspace mods is a symlink; refusing to write mods".into()));
                    }
                    let dest = format!("mods/{name}/");
                    let mut source = AssetSource::Archive { view: &archive, root: String::new() };
                    written.extend(self.place_archive(journal, &mut source, &[Place { src: String::new(), dest }], &item.entry.preserve, &key, owned, report).await?);
                }
            }
        }

        self.run_hooks_files(journal, &item.entry.hooks.post_install, item).await?;
        written.sort();
        written.dedup();
        Ok(written)
    }

    async fn place_archive(
        &self,
        journal: &mut Journal,
        source: &mut AssetSource<'_>,
        place: &[Place],
        preserve: &[String],
        owner: &str,
        owned: &mut HashMap<String, String>,
        report: &(dyn Fn(f64, &str) + Sync),
    ) -> Result<Vec<String>, LipError> {
        let mut written = Vec::new();
        let files = source.files();
        let total_files = files.len().max(1) as f64;
        let mut processed = 0usize;
        let root = source.root();
        for item in place {
            self.cancel.check()?;
            let matches = placement_matches(&files, &root, item);
            if matches.is_empty() {
                return Err(LipError::Archive(format!("asset source {:?} matched nothing", item.src)));
            }
            let needed: Vec<String> = matches.iter().map(|(path, _)| path.clone()).collect();
            source.prepare(&needed, self.client, self.cancel, report).await?;
            for (origin, dest) in matches {
                let dest = normalize(&dest);
                self.check_destination(&dest)?;
                if let Some(existing) = owned.get(&dest.to_ascii_lowercase()) {
                    if existing != owner {
                        return Err(LipError::Conflict(format!("{dest} is owned by {existing}")));
                    }
                }
                let bytes = source.read(&origin)?;
                // State tracks logical paths; the journal must record the real disabled file.
                let physical = journal.destination(self.workspace, &dest, owner)?;
                if let Some(update) = &mut journal.update {
                    update.check(self.workspace, &dest, owner, true)?;
                    if physical != dest {
                        check_update_path(self.workspace, &physical)?;
                    }
                }
                if self.workspace.join(&physical).exists() && matches_any(preserve, &dest) {
                    owned.insert(dest.to_ascii_lowercase(), owner.to_string());
                    if !written.contains(&dest) {
                        written.push(dest);
                    }
                    continue;
                }
                journal.write_file(self.workspace, &physical, &bytes)?;
                if let Some(update) = &mut journal.update {
                    update.claim(&dest, owner);
                }
                owned.insert(dest.to_ascii_lowercase(), owner.to_string());
                written.push(dest);
                processed += 1;
                // 解包进度按「已处理文件 / 归档文件总数」计算：这是真实工作量，
                // 与包大小无关（压缩率差很大的包也能匀速前进）。
                if processed % 16 == 0 {
                    report(0.9 + 0.1 * (processed as f64 / total_files).min(1.0), "解包文件");
                }
            }
        }
        Ok(written)
    }

    fn check_destination(&self, dest: &str) -> Result<(), LipError> {
        if dest.is_empty() || dest.split('/').any(|segment| segment == ".lip") {
            return Err(LipError::Conflict(format!("refusing to write reserved path {dest}")));
        }
        if dest.starts_with("/") || dest.contains("..") || dest.contains('\\') {
            return Err(LipError::Conflict(format!("unsafe package path {dest}")));
        }
        if cfg!(windows) {
            for segment in dest.split('/') {
                if segment.is_empty() || segment.contains(':') || segment.ends_with('.') || segment.ends_with(' ') {
                    return Err(LipError::Conflict(format!("path segment is not valid on Windows: {dest}")));
                }
            }
        }
        Ok(())
    }

    async fn run_hooks(&self, journal: &mut Journal, hooks: &[String], package: &InstalledPackage) -> Result<(), LipError> {
        self.run_commands(hooks, &identity(&package.manifest.id, &package.variant), journal).await
    }

    async fn run_hooks_files(&self, journal: &mut Journal, hooks: &[String], item: &InstallItem) -> Result<(), LipError> {
        self.run_commands(hooks, &item.identity, journal).await
    }

    async fn run_commands(&self, hooks: &[String], label: &str, journal: &mut Journal) -> Result<(), LipError> {
        for hook in hooks {
            self.cancel.check()?;
            self.sink.log(format!("{label}: 执行 {hook}"));
            let mut command = if cfg!(windows) {
                let mut command = tokio::process::Command::new("cmd");
                command.arg("/C").arg(hook);
                command
            } else {
                let mut command = tokio::process::Command::new("sh");
                command.arg("-c").arg(hook);
                command
            };
            command.current_dir(self.workspace).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            let child = command.spawn().map_err(|error| LipError::HookFailed(format!("{hook}: {error}")))?;
            let output = tokio::time::timeout(Duration::from_secs(900), child.wait_with_output())
                .await
                .map_err(|_| LipError::HookFailed(format!("{hook}: timeout after 900s")))?
                .map_err(|error| LipError::HookFailed(format!("{hook}: {error}")))?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            for line in stdout.lines().chain(stderr.lines()) {
                if !line.trim().is_empty() {
                    self.sink.log(line.to_string());
                }
            }
            if !output.status.success() {
                return Err(LipError::HookFailed(format!("{hook} exited with {}", output.status.code().map(|code| code.to_string()).unwrap_or_else(|| "unknown".into()))));
            }
            let _ = journal;
        }
        Ok(())
    }
}

fn entry_for<'a>(manifest: &'a PackageFile, variant: &str, environment: &Environment) -> Option<&'a super::manifest::Entry> {
    manifest
        .entry(variant, environment)
        .or_else(|| manifest.variants.get(variant).and_then(|entries| entries.iter().find(|entry| entry.side == environment.side)))
        .or_else(|| manifest.variants.values().flatten().next())
}

fn ownership(state: &State) -> HashMap<String, String> {
    let mut owned = HashMap::new();
    for package in &state.packages {
        let key = identity(&package.manifest.id, &package.variant).to_ascii_lowercase();
        for path in &package.files {
            owned.insert(path.to_ascii_lowercase(), key.clone());
        }
    }
    owned
}

fn matches_any(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|pattern| archive::glob_match(pattern, path))
}

fn purge_targets(workspace: &Path, pattern: &str) -> Result<Vec<String>, LipError> {
    let mut out = Vec::new();
    let prefix = archive::glob_static_prefix(pattern);
    let base = if prefix.is_empty() { workspace.to_path_buf() } else { workspace.join(prefix.replace('/', std::path::MAIN_SEPARATOR_STR)) };
    if !base.exists() {
        return Ok(out);
    }
    let mut stack = vec![base];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            let Some(relative) = path.strip_prefix(workspace).ok().map(|path| path.to_string_lossy().replace('\\', "/")) else { continue };
            if relative.starts_with(".lip") {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.is_dir() {
                if archive::glob_match(pattern, &format!("{relative}/")) {
                    out.push(relative);
                } else {
                    stack.push(path);
                }
            } else if archive::glob_match(pattern, &relative) {
                out.push(relative);
            }
        }
    }
    Ok(out)
}

/// 读取 mcmod 的模组名。规范要求 LeviLamina 的 manifest.json 位于档案根目录：
/// 整个档案原样解到 `mods/<name>/`，manifest 不在根上就装不出可识别的模组，必须在落盘前失败。
pub(crate) fn inspect_mcmod_name(archive: &ArchiveView) -> Result<String, LipError> {
    if !archive.contains_file("manifest.json") {
        return Err(LipError::Archive("mcmod archive has no manifest.json at its root".into()));
    }
    let bytes = archive.read("manifest.json")?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| LipError::Archive(format!("mcmod manifest.json: {error}")))?;
    let header = json.get("header").unwrap_or(&json);
    let name = header.get("name").and_then(|value| value.as_str()).unwrap_or_default();
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || name == "." || name == ".." {
        return Err(LipError::Archive("mcmod manifest.json has an invalid name".into()));
    }
    Ok(name.to_string())
}

/// 按 lip.toml 的三种 place 形式，把档案文件映射到工作区相对路径。
///
/// `files` 是档案内的原始路径，`root` 是包内容的根目录（不在根目录下的文件不参与匹配）。
/// 返回 (档案原始路径, 工作区目标路径)。所有前缀比较都按完整路径段进行，
/// `Lamium/` 不会命中 `Lamium.dll`。
fn placement_matches(files: &[String], root: &str, item: &Place) -> Vec<(String, String)> {
    let logical_files = files.iter().filter_map(|file| {
        let logical = if root.is_empty() { Some(file.as_str()) } else { file.strip_prefix(root).and_then(|rest| rest.strip_prefix('/')) };
        logical.filter(|logical| !logical.is_empty()).map(|logical| (file, logical))
    });
    let mut out = Vec::new();
    if item.src.is_empty() || item.src.ends_with('/') {
        // 目录形式：src 下的每个文件按相对 src 的路径写到 dest 下。
        let prefix = item.src.trim_end_matches('/');
        for (file, logical) in logical_files {
            let relative = if prefix.is_empty() { Some(logical) } else { logical.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('/')) };
            if let Some(relative) = relative.filter(|relative| !relative.is_empty()) {
                out.push((file.clone(), join(&item.dest, relative)));
            }
        }
    } else if item.src.contains(['*', '?', '[']) {
        // glob 形式：保留相对「首个通配符之前的固定段」的路径。
        let fixed = archive::glob_static_prefix(&item.src);
        for (file, logical) in logical_files {
            if !archive::glob_match(&item.src, logical) {
                continue;
            }
            let relative = if fixed.is_empty() { Some(logical) } else { logical.strip_prefix(fixed.as_str()).and_then(|rest| rest.strip_prefix('/')) };
            if let Some(relative) = relative.filter(|relative| !relative.is_empty()) {
                out.push((file.clone(), join(&item.dest, relative)));
            }
        }
    } else {
        // 文件形式：精确匹配一个文件。
        for (file, logical) in logical_files {
            if logical == item.src {
                out.push((file.clone(), item.dest.clone()));
            }
        }
    }
    out
}

fn join(dest: &str, relative: &str) -> String {
    if dest.is_empty() {
        relative.to_string()
    } else if dest.ends_with('/') {
        format!("{dest}{relative}")
    } else {
        format!("{dest}/{relative}")
    }
}

fn normalize(path: &str) -> String {
    path.split('/').filter(|segment| !segment.is_empty() && *segment != ".").collect::<Vec<_>>().join("/")
}

fn short_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    digest[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
enum Record {
    Begin,
    CreateDirectory { path: String },
    CreateFile { path: String },
    Backup { path: String, to: String, #[serde(default)] hidden: bool },
    DeleteDirectoryOnCommit { path: String },
    Commit,
}

pub(super) fn is_mod_manifest(path: &str) -> bool {
    let mut parts = path.split('/');
    parts.next().is_some_and(|p| p.eq_ignore_ascii_case("mods"))
        && parts.next().is_some()
        && parts.next().is_some_and(|p| p.eq_ignore_ascii_case("manifest.json"))
        && parts.next().is_none()
}

// Reject aliases before following a purge prefix or opening an archive destination.
fn check_update_path(workspace: &Path, path: &str) -> Result<(), LipError> {
    let mut current = workspace.to_path_buf();
    for segment in path.trim_end_matches('/').split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains([':', '\\'])
            || segment.ends_with(['.', ' ']) || segment.eq_ignore_ascii_case(".lip")
        {
            return Err(LipError::Conflict(format!("unsafe update path: {path}")));
        }
        current.push(segment);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        #[cfg(windows)]
        let link = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
        };
        #[cfg(not(windows))]
        let link = metadata.is_symlink();
        if link {
            return Err(LipError::Conflict(format!("update path crosses a link: {path}")));
        }
    }
    Ok(())
}

#[derive(Default)]
struct UpdateOwnership {
    files: HashMap<String, String>,
    folders: HashMap<String, String>,
}

impl UpdateOwnership {
    fn new(state: &State) -> Self {
        let mut policy = Self::default();
        for package in &state.packages {
            let owner = identity(&package.manifest.id, &package.variant).to_ascii_lowercase();
            for path in &package.files {
                policy.claim(path, &owner);
            }
        }
        policy
    }

    fn claim(&mut self, path: &str, owner: &str) {
        let key = path.to_ascii_lowercase();
        self.files.insert(key.clone(), owner.into());
        // A new asset can place its binary before its manifest; subsequent writes
        // must still see the folder created in this transaction as its own.
        let mut parts = key.split('/');
        if let (Some("mods"), Some(child), Some(_)) = (parts.next(), parts.next(), parts.next()) {
            self.folders.entry(format!("mods/{child}")).and_modify(|old| {
                if old != owner { old.clear(); } // Shared directory: fail closed.
            }).or_insert_with(|| owner.into());
        }
    }

    fn check(&self, workspace: &Path, path: &str, owner: &str, writing: bool) -> Result<(), LipError> {
        check_update_path(workspace, path)?;
        let key = path.to_ascii_lowercase();
        let mut parts = path.split('/');
        let Some(root) = parts.next().filter(|p| p.eq_ignore_ascii_case("mods")) else { return Ok(()) };
        let conflict = || LipError::Conflict(format!("lip_update_unowned: {path}"));
        let child = parts.next().ok_or_else(conflict)?;
        let folder = format!("{root}/{child}");
        let known = self.files.get(&key).is_some_and(|old| old == owner);
        if self.files.contains_key(&key) && !known {
            return Err(conflict());
        }
        let target = workspace.join(path);
        // Never schedule a directory deletion: commit would remove local data and new files.
        if target.is_dir() || (!known && (!writing || target.try_exists()?)) {
            return Err(conflict());
        }
        if parts.next().is_some() {
            let prior = self.folders.get(&folder.to_ascii_lowercase());
            if prior.is_some_and(|old| old != owner) || (prior.is_none() && workspace.join(&folder).try_exists()?) {
                return Err(conflict());
            }
        }
        Ok(())
    }
}


struct Journal {
    update: Option<UpdateOwnership>,
    disabled: HashMap<String, String>,
    file: File,
    records: Vec<Record>,
    backup_seq: u64,
}

impl Journal {
    fn begin(workspace: &Path) -> Result<Self, LipError> {
        let path = workspace.join(JOURNAL);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).write(true).truncate(true).open(&path)?;
        let mut journal = Self { file, records: Vec::new(), backup_seq: 0, disabled: HashMap::new(), update: None };
        journal.push(&Record::Begin)?;
        Ok(journal)
    }

    fn destination(&self, workspace: &Path, path: &str, owner: &str) -> Result<String, LipError> {
        if is_mod_manifest(path) {
            let closed = format!("{path}.close");
            if self.disabled.get(&path.to_ascii_lowercase()).is_some_and(|old| old == owner) {
                return Ok(closed);
            }
            if workspace.join(&closed).exists() {
                return Err(LipError::Conflict(format!("disabled manifest already exists: {closed}")));
            }
        }
        Ok(path.to_string())
    }

    fn push(&mut self, record: &Record) -> Result<(), LipError> {
        let mut line = serde_json::to_vec(record)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.flush()?;
        self.file.sync_data()?;
        self.records.push(record.clone());
        Ok(())
    }

    fn create_directory(&mut self, workspace: &Path, path: &str) -> Result<(), LipError> {
        let target = workspace.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
        if target.is_dir() {
            return Ok(());
        }
        self.push(&Record::CreateDirectory { path: path.to_string() })?;
        fs::create_dir_all(&target)?;
        Ok(())
    }

    fn write_file(&mut self, workspace: &Path, relative: &str, bytes: &[u8]) -> Result<(), LipError> {
        let safe = archive::safe_relative(relative).ok_or_else(|| LipError::Conflict(format!("unsafe path {relative}")))?;
        let target = workspace.join(&safe);
        let parent_relative = relative.rsplit_once('/').map(|(parent, _)| parent.to_string());
        if let Some(parent) = &parent_relative {
            self.create_directory(workspace, parent)?;
        }
        if target.exists() {
            self.backup(workspace, relative)?;
        }
        self.push(&Record::CreateFile { path: relative.to_string() })?;
        let mut file = File::create(&target)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }

    fn backup(&mut self, workspace: &Path, relative: &str) -> Result<(), LipError> {
        self.backup_seq += 1;
        let to = format!("{BACKUP_DIR}/{}-{}", self.backup_seq, short_hash(relative));
        let target = workspace.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        let backup_path = workspace.join(to.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = backup_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&target, &backup_path)?;
        self.push(&Record::Backup { path: relative.to_string(), to, hidden: false })
    }

    fn delete_file(&mut self, workspace: &Path, relative: &str) -> Result<(), LipError> {
        let target = workspace.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !target.exists() {
            return Ok(());
        }
        self.backup(workspace, relative)
    }

    fn delete_path(&mut self, workspace: &Path, relative: &str) -> Result<(), LipError> {
        let target = workspace.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        if target.is_dir() {
            self.push(&Record::DeleteDirectoryOnCommit { path: relative.to_string() })
        } else if target.exists() {
            self.delete_file(workspace, relative)
        } else {
            Ok(())
        }
    }

    fn commit(&mut self) -> Result<(), LipError> {
        self.push(&Record::Commit)
    }

    fn finish(self, workspace: &Path) -> Result<(), LipError> {
        finalize_commit(workspace)?;
        Ok(())
    }

    /// 启动时恢复：有 Commit 记录则完成提交，否则逆序撤销。
    fn recover(workspace: &Path) -> Result<(), LipError> {
        let path = workspace.join(JOURNAL);
        if !path.exists() {
            return Ok(());
        }
        let records = read_records(&path)?;
        if records.iter().any(|record| matches!(record, Record::Commit)) {
            finalize_commit(workspace)?;
        } else {
            undo(workspace, &records)?;
            let _ = fs::remove_file(&path);
            let _ = fs::remove_dir(workspace.join(BACKUP_DIR));
        }
        Ok(())
    }
}

fn read_records(path: &Path) -> Result<Vec<Record>, LipError> {
    let file = File::open(path)?;
    let mut records = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(record) = serde_json::from_str::<Record>(&line) {
            records.push(record);
        }
    }
    Ok(records)
}

fn undo(workspace: &Path, records: &[Record]) -> Result<(), LipError> {
    for record in records.iter().rev() {
        match record {
            Record::CreateFile { path } => {
                let target = workspace.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
                if target.is_file() {
                    let _ = fs::remove_file(target);
                }
            }
            Record::Backup { path, to, .. } => {
                let source = workspace.join(to.replace('/', std::path::MAIN_SEPARATOR_STR));
                let target = workspace.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
                if source.exists() {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    if target.exists() {
                        let _ = fs::remove_file(&target);
                    }
                    fs::rename(&source, &target)?;
                }
            }
            Record::CreateDirectory { path } => {
                let target = workspace.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
                let _ = fs::remove_dir(target);
            }
            _ => {}
        }
    }
    Ok(())
}

fn finalize_commit(workspace: &Path) -> Result<(), LipError> {
    let staged = workspace.join(STATE_TMP);
    if staged.exists() {
        super::replace_file(&staged, &workspace.join(STATE_FILE))?;
    }
    let records = read_records(&workspace.join(JOURNAL))?;
    for record in records {
        if let Record::DeleteDirectoryOnCommit { path } = record {
            let target = workspace.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
            let _ = fs::remove_dir_all(target);
        }
    }
    let backup = workspace.join(BACKUP_DIR);
    if backup.exists() {
        let _ = fs::remove_dir_all(&backup);
    }
    let _ = fs::remove_file(workspace.join(JOURNAL));
    Ok(())
}

/// 供 Engine 复用：确保 .lip 目录存在。
pub fn ensure_lip_dir(workspace: &Path) -> Result<(), LipError> {
    if !workspace.is_dir() {
        return Err(LipError::InvalidWorkspace);
    }
    fs::create_dir_all(workspace.join(".lip"))?;
    Ok(())
}

/// 工作区已安装文件索引（供 UI / 冲突检查）。
pub fn installed_files(state: &State) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for package in &state.packages {
        let key = identity(&package.manifest.id, &package.variant).to_ascii_lowercase();
        for path in &package.files {
            map.insert(path.clone(), key.clone());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_update_never_adopts_manual_mod_or_purges_local_data() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut update = UpdateOwnership::default();
        for name in ["manual", "owned"] {
            fs::create_dir_all(ws.join("mods").join(name)).unwrap();
            fs::write(ws.join(format!("mods/{name}/manifest.json")), b"old").unwrap();
            fs::write(ws.join(format!("mods/{name}/local.ini")), b"user").unwrap();
        }
        update.claim("mods/owned/manifest.json", "pkg");
        assert!(update.check(ws, "mods/owned/manifest.json", "pkg", true).is_ok());
        assert!(update.check(ws, "mods/owned/new.dll", "pkg", true).is_ok());
        assert!(update.check(ws, "mods/new/new.dll", "pkg", true).is_ok());
        update.claim("mods/new/new.dll", "pkg");
        fs::create_dir_all(ws.join("mods/new")).unwrap();
        assert!(update.check(ws, "mods/new/manifest.json", "pkg", true).is_ok());
        for path in ["mods/manual/manifest.json", "mods/manual/new.dll", "mods/owned/local.ini", "mods/owned", "mods"] {
            assert!(update.check(ws, path, "pkg", true).is_err(), "{path}");
            assert!(update.check(ws, path, "pkg", false).is_err(), "{path}");
        }
        assert!(update.check(ws, "mods/owned/new.dll", "other", true).is_err());
        assert!(update.check(ws, "data/../mods/manual", "pkg", false).is_err());
    }

    #[test]
    fn disabled_manifest_journal_restores_original_on_recovery() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let logical = "mods/child/manifest.json";
        let closed = format!("{logical}.close");
        fs::create_dir_all(ws.join("mods/child")).unwrap();
        fs::write(ws.join(&closed), b"old").unwrap();
        let mut journal = Journal::begin(ws).unwrap();
        journal.disabled.insert(logical.into(), "child".into());
        let physical = journal.destination(ws, logical, "child").unwrap();
        assert_eq!(physical, closed);
        journal.delete_file(ws, &physical).unwrap();
        journal.write_file(ws, &physical, b"new").unwrap();
        assert_eq!(fs::read(ws.join(&closed)).unwrap(), b"new");
        assert!(!ws.join(logical).exists());
        drop(journal);
        assert!(recover_pending(ws).unwrap());
        assert_eq!(fs::read(ws.join(&closed)).unwrap(), b"old");
        assert!(!ws.join(logical).exists());
    }

    /// Lamium-0.4.0-client-windows-x64.zip 的真实布局：所有条目都在 `Lamium/` 下，根目录没有文件。
    const LAMIUM: &[&str] = &[
        "Lamium/COPYING",
        "Lamium/COPYING.LESSER",
        "Lamium/Lamium.dll",
        "Lamium/licenses/fmt.txt",
        "Lamium/licenses/LeviLamina-GPL-3.0.txt",
        "Lamium/manifest.json",
        "Lamium/THIRD_PARTY_NOTICES.md",
    ];

    fn place(src: &str, dest: &str) -> Place {
        Place { src: src.into(), dest: dest.into() }
    }

    fn files(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn zip_asset_with_single_top_directory_places_every_file() {
        let matches = placement_matches(&files(LAMIUM), "", &place("Lamium/", "mods/Lamium/"));
        let dests: Vec<&str> = matches.iter().map(|(_, dest)| dest.as_str()).collect();
        assert_eq!(matches.len(), LAMIUM.len());
        assert!(dests.contains(&"mods/Lamium/Lamium.dll"));
        assert!(dests.contains(&"mods/Lamium/manifest.json"));
        assert!(dests.contains(&"mods/Lamium/licenses/fmt.txt"));
        assert!(!dests.contains(&"mods/Lamium/.dll"));
    }

    #[test]
    fn directory_placement_matches_whole_segments_only() {
        let archive = files(&["Lamium.dll", "LamiumExtra/a.txt", "Lamium/b.txt"]);
        let matches = placement_matches(&archive, "", &place("Lamium/", "mods/Lamium/"));
        assert_eq!(matches, vec![("Lamium/b.txt".to_string(), "mods/Lamium/b.txt".to_string())]);
    }

    #[test]
    fn package_root_limits_matches_and_glob_keeps_relative_paths() {
        let archive = files(&["repo-v1/lip.toml", "repo-v1/bin/a.dll", "repo-v1/bin/sub/b.dll", "outside/bin/c.dll"]);
        let directory = placement_matches(&archive, "repo-v1", &place("bin/", "tools/"));
        assert_eq!(directory.iter().map(|(_, dest)| dest.as_str()).collect::<Vec<_>>(), vec!["tools/a.dll", "tools/sub/b.dll"]);
        let glob = placement_matches(&archive, "repo-v1", &place("bin/**/*.dll", "out/"));
        assert_eq!(glob.iter().map(|(_, dest)| dest.as_str()).collect::<Vec<_>>(), vec!["out/a.dll", "out/sub/b.dll"]);
        let file = placement_matches(&archive, "repo-v1", &place("bin/a.dll", "a.dll"));
        assert_eq!(file, vec![("repo-v1/bin/a.dll".to_string(), "a.dll".to_string())]);
    }

    #[test]
    fn self_archive_root_is_manifest_directory() {
        let root = tempfile::tempdir().unwrap();
        let wrapped = root.path().join("wrapped.zip");
        write_zip(&wrapped, &[("repo-v1/tooth.json", b"{}"), ("repo-v1/bin/a.dll", b"a")]);
        assert_eq!(super::super::remote::manifest_root(&ArchiveView::from_zip(&wrapped).unwrap()).as_deref(), Some("repo-v1"));
        let flat = root.path().join("flat.zip");
        write_zip(&flat, &[("lip.toml", b""), ("bin/a.dll", b"a")]);
        assert_eq!(super::super::remote::manifest_root(&ArchiveView::from_zip(&flat).unwrap()).as_deref(), Some(""));
    }

    #[test]
    fn mcmod_manifest_must_be_at_archive_root() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested.zip");
        write_zip(&nested, &[("Lamium/manifest.json", br#"{"name":"Lamium"}"#), ("Lamium/Lamium.dll", b"dll")]);
        assert!(inspect_mcmod_name(&ArchiveView::from_zip(&nested).unwrap()).is_err());
        let flat = root.path().join("flat.zip");
        write_zip(&flat, &[("manifest.json", br#"{"name":"Lamium"}"#), ("Lamium.dll", b"dll")]);
        assert_eq!(inspect_mcmod_name(&ArchiveView::from_zip(&flat).unwrap()).unwrap(), "Lamium");
    }

    /// 端到端：真实 zip 经 Applier 落盘，模组目录里必须是完整文件而不是一个 `.dll`。
    #[tokio::test]
    async fn zip_asset_installs_complete_mod_directory() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("ws");
        let cache = root.path().join("cache");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let zip_path = root.path().join("Lamium.zip");
        let entries: Vec<(&str, &[u8])> = LAMIUM.iter().map(|name| (*name, name.as_bytes())).collect();
        write_zip(&zip_path, &entries);
        let archive = ArchiveView::from_zip(&zip_path).unwrap();

        let environment = Environment::new("client", "win-x64");
        let client = RemoteClient::new(cache, None).unwrap();
        let sink = Sink::noop();
        let cancel = Cancel::new();
        let applier = Applier { workspace: &workspace, environment: &environment, client: &client, sink: &sink, cancel: &cancel };
        let mut journal = Journal::begin(&workspace).unwrap();
        let mut owned = HashMap::new();
        let mut source = AssetSource::Archive { view: &archive, root: String::new() };
        let report = |_: f64, _: &str| {};
        let written = applier
            .place_archive(&mut journal, &mut source, &[place("Lamium/", "mods/Lamium/")], &[], "github.com/amatouhake/lamium#client", &mut owned, &report)
            .await
            .unwrap();

        assert_eq!(written.len(), LAMIUM.len());
        assert_eq!(fs::read(workspace.join("mods/Lamium/Lamium.dll")).unwrap(), b"Lamium/Lamium.dll");
        assert!(workspace.join("mods/Lamium/manifest.json").is_file());
        assert!(workspace.join("mods/Lamium/licenses/fmt.txt").is_file());
        assert!(!workspace.join("mods/Lamium/.dll").exists());
    }
}
