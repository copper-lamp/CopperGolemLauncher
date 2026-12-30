//! Desktop instance updates. The lip workspace, not download history, owns package identity.
use crate::{
    error::KernelError,
    modules::{
        content_download::lip as catalog,
        home::{mods, HomeModule},
    },
    services::{instance_metadata as meta, lip_engine as lip},
    state::KernelContext,
};
use lip::{
    source::{PackageSource, Source},
    workspace, InstalledPackage,
};
use parking_lot::Mutex;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const CHECK_TTL: Duration = Duration::from_secs(15 * 60);
const PLAN_TTL: Duration = Duration::from_secs(10 * 60);
const IN_FLIGHT_LIMIT: usize = 4;
const ENGINE_CHECK_BUDGET: Duration = Duration::from_secs(45);

fn fail(code: &'static str) -> KernelError {
    KernelError::Conflict(code.into()).with_code("pc_mod_updates", code)
}
fn lip_failure(error: lip::LipError) -> KernelError {
    log::warn!("[pc-mods] {error}");
    match error {
        lip::LipError::WorkspaceLocked => fail("workspace_busy"),
        lip::LipError::Conflict(ref code) if code == "lip_update_loader_change" => {
            fail("loader_required")
        }
        lip::LipError::Conflict(ref code) if code == "lip_update_recovery_required" => {
            fail("recovery_required")
        }
        lip::LipError::Conflict(ref code) if code == "lip_update_stale" || code == "plan_stale" => {
            fail("plan_stale")
        }
        lip::LipError::Conflict(ref code) if code == "game_running" => fail("game_running"),
        lip::LipError::Conflict(ref code) if code.starts_with("lip_update_unowned:") => fail("ownership_conflict"),
        lip::LipError::Conflict(_) => fail("dependency_conflict"),
        _ => fail("lip_update_failed"),
    }
}

async fn check_package(
    kernel: &KernelContext,
    path: &Path,
    snap: &Snapshot,
    index: usize,
    engine: &lip::Engine,
    env: &lip::Environment,
    allow_prerelease: bool,
) -> CheckEntry {
    let package = &snap.state.packages[index];
    let mut entry = CheckEntry {
        key: key(package),
        status: "local",
        current_version: package.manifest.version.clone(),
        target_version: None,
        reason: None,
        icon: None,
        folders: vec![],
        source_id: None,
    };
    if snap.conflicts.contains(&index) {
        entry.status = "incompatible";
        entry.reason = Some("ownership_conflict");
        return entry;
    }
    let Some(id) = remote_id(package) else {
        entry.reason = Some("local_source");
        return entry;
    };
    if crate::services::loader_catalog::is_levilamina_identifier(&id) {
        return entry;
    }
    let checked = catalog::inspect_installed(
        kernel,
        &id,
        &package.variant,
        &package.manifest.version,
        &snap.game_version,
        env,
        true,
        allow_prerelease,
        snap.loader.as_deref(),
    )
    .await;
    entry.icon = checked.icon_url;
    if !package.explicit {
        entry.reason = Some("implicit_dependency");
        return entry;
    }
    use catalog::InstalledCatalogStatus::*;
    (entry.status, entry.reason) = match checked.status {
        UpdateAvailable => ("pending", None),
        UpToDate => ("current", None),
        IncompatibleGame => ("incompatible", Some("incompatible_game")),
        UnsupportedVariant => ("incompatible", Some("unsupported_variant")),
        UnknownGameCompatibility => ("pending", Some("unknown_compatibility")),
        PrereleaseOnly => ("incompatible", Some("prerelease_only")),
        NotInCatalog => ("unavailable", Some("not_in_catalog")),
        InvalidInstalledVersion => ("unavailable", Some("invalid_installed_version")),
        CatalogUnavailable | CachedOnly => ("failed", Some("catalog_unavailable")),
    };
    let deadline = tokio::time::Instant::now() + ENGINE_CHECK_BUDGET;
    for candidate in checked.candidates {
        entry.target_version = Some(candidate.version.clone());
        let request = reference(&id, &package.variant, &candidate.version);
        match tokio::time::timeout_at(
            deadline,
            engine.prepare_update(path, &[request], &lip::Sink::noop(), &lip::Cancel::new()),
        )
        .await
        {
            Ok(Ok(_)) => {
                entry.status = "available";
                entry.reason = None;
                break;
            }
            Ok(Err(lip::LipError::Conflict(ref code))) if code == "lip_update_loader_change" => {
                entry.status = "incompatible";
                entry.reason = Some("loader_required");
            }
            Ok(Err(lip::LipError::Conflict(ref code)))
                if code != "lip_update_stale" && code != "lip_update_recovery_required" =>
            {
                entry.status = "incompatible";
                entry.reason = Some("dependency_conflict");
            }
            Ok(Err(error)) => {
                log::warn!("[pc-mods] package check failed: {error}");
                entry.status = "failed";
                entry.reason = Some("catalog_unavailable");
                break;
            }
            Err(_) => {
                entry.status = "pending";
                entry.reason = Some("verification_timeout");
                break;
            }
        }
    }
    entry
}

#[derive(Serialize)]
pub struct Change {
    key: String,
    from: Option<String>,
    to: Option<String>,
    kind: &'static str,
}
#[derive(Serialize)]
pub struct Preview {
    token: String,
    changes: Vec<Change>,
    notes: Vec<String>,
}
struct Planned {
    path: PathBuf,
    snapshot: Snapshot,
    at: Instant,
    prepared: lip::PreparedUpdate,
}
static PLANS: std::sync::LazyLock<Mutex<HashMap<String, Planned>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) async fn plan(
    kernel: &KernelContext,
    name: &str,
    keys: Vec<String>,
    expected: BTreeMap<String, String>,
    allow_prerelease: bool,
) -> Result<Preview, KernelError> {
    let path = path_for(kernel, name)?;
    let snap = snapshot(&path)?;
    if keys.is_empty() || keys.len() > snap.packages.len() {
        return Err(fail("plan_stale"));
    }
    let keys: BTreeSet<_> = keys.into_iter().collect();
    let engine = engine(kernel)?;
    let env = lip::Environment::current();
    let mut refs = Vec::with_capacity(keys.len());
    for index in &snap.packages {
        let package = &snap.state.packages[*index];
        let key = key(package);
        if !keys.contains(&key) {
            continue;
        }
        if snap.conflicts.contains(index) || !package.explicit {
            return Err(fail("plan_stale"));
        }
        let Some(id) = remote_id(package) else {
            return Err(fail("local_source"));
        };
        let checked = catalog::inspect_installed(
            kernel,
            &id,
            &package.variant,
            &package.manifest.version,
            &snap.game_version,
            &env,
            true,
            allow_prerelease,
            snap.loader.as_deref(),
        )
        .await;
        let Some(candidate) = checked
            .candidates
            .into_iter()
            .find(|candidate| expected.get(&key) == Some(&candidate.version))
        else {
            return Err(fail("plan_stale"));
        };
        refs.push(reference(&id, &package.variant, &candidate.version));
    }
    if refs.len() != keys.len() {
        return Err(fail("plan_stale"));
    }
    let prepared = engine
        .prepare_update(&path, &refs, &lip::Sink::noop(), &lip::Cancel::new())
        .await
        .map_err(lip_failure)?;
    if snapshot(&path)? != snap {
        return Err(fail("plan_stale"));
    }
    let changes = prepared
        .changes()
        .iter()
        .map(|change| Change {
            key: lip::identity(&change.id, &change.variant),
            from: change.from_version.clone(),
            to: change.to_version.clone(),
            kind: match (&change.from_version, &change.to_version) {
                (None, Some(_)) => "install",
                (Some(_), None) => "remove",
                _ => "update",
            },
        })
        .collect();
    let mut notes: Vec<_> = prepared
        .disabled_folders()
        .iter()
        .map(|folder| format!("disabled:{folder}"))
        .collect();
    if prepared.has_hooks() {
        notes.push("hooks".to_owned());
    }
    let token = uuid::Uuid::new_v4().to_string();
    let mut plans = PLANS.lock();
    plans.retain(|_, v| v.at.elapsed() < PLAN_TTL);
    if plans.len() >= 32 {
        if let Some(oldest) = plans
            .iter()
            .min_by_key(|(_, p)| p.at)
            .map(|(k, _)| k.clone())
        {
            plans.remove(&oldest);
        }
    }
    plans.insert(
        token.clone(),
        Planned {
            path,
            snapshot: snap,
            at: Instant::now(),
            prepared,
        },
    );
    Ok(Preview {
        token,
        changes,
        notes,
    })
}

pub(super) async fn apply(
    kernel: &KernelContext,
    name: &str,
    token: &str,
) -> Result<(), KernelError> {
    let path = path_for(kernel, name)?;
    let planned = {
        let mut plans = PLANS.lock();
        let plan = plans
            .get(token)
            .filter(|p| p.path == path && p.at.elapsed() < PLAN_TTL);
        if plan.is_none() {
            return Err(fail("plan_stale"));
        }
        plans.remove(token).expect("token checked under lock")
    };
    let cancel = lip::Cancel::new();
    let dest = path.to_string_lossy();
    let phase = |phase| {
        kernel.events().publish(
            "pc-mods.update-phase",
            serde_json::json!({"name": name, "token": token, "phase": phase}),
        )
    };
    phase("queued");
    let _permit = kernel
        .lip_jobs()
        .acquire(
            &dest,
            || kernel.settings().get_or("download.concurrency", 3usize),
            &cancel,
            || {},
        )
        .await
        .map_err(lip_failure)?;
    if planned.at.elapsed() >= PLAN_TTL || snapshot(&path)? != planned.snapshot {
        return Err(fail("plan_stale"));
    }
    let engine = engine(kernel)?;
    phase("running");
    let sink = lip::Sink::noop().with_receipts(|target, tree, url, sha256| {
        crate::modules::content_download::write_instance_receipt(
            target,
            tree,
            Some(url.to_owned()),
            Some(sha256.to_owned()),
            None,
        );
    });
    let applied = engine
        .apply_update_guarded(&path, planned.prepared, &sink, &cancel, || {
            if HomeModule::game_running(kernel, name).unwrap_or(true) {
                return Err(lip::LipError::Conflict("game_running".into()));
            }
            if planned.at.elapsed() >= PLAN_TTL
                || path_for(kernel, name).ok().as_ref() != Some(&path)
                || snapshot(&path).ok().as_ref() != Some(&planned.snapshot)
            {
                return Err(lip::LipError::Conflict("plan_stale".into()));
            }
            Ok(())
        })
        .await;
    CHECKS.lock().remove(&path);
    if applied.is_ok() {
        kernel
            .events()
            .publish("mods.changed", serde_json::json!({ "name": name }));
    }
    applied.map_err(lip_failure).map(|_| ())
}
fn key(package: &InstalledPackage) -> String {
    lip::identity(&package.manifest.id, &package.variant).to_ascii_lowercase()
}

/// A mod folder must have exactly one owner, and its active or disabled manifest
/// must be owned by that package. Files from two packages in the same mod folder
/// are not safe to manage as one package even if only one owns the manifest.
fn ownership(state: &lip::State) -> BTreeMap<String, (BTreeSet<usize>, BTreeSet<usize>)> {
    let mut folders = BTreeMap::<_, (BTreeSet<usize>, BTreeSet<usize>)>::new();
    for (index, pkg) in state.packages.iter().enumerate() {
        for path in &pkg.files {
            let mut parts = path.split('/');
            let (Some(root), Some(folder), Some(file)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if !root.eq_ignore_ascii_case("mods") {
                continue;
            }
            let (owners, manifests) = folders.entry(folder.to_ascii_lowercase()).or_default();
            owners.insert(index);
            if parts.next().is_none()
                && ["manifest.json", "manifest.json.close"]
                    .iter()
                    .any(|v| file.eq_ignore_ascii_case(v))
            {
                manifests.insert(index);
            }
        }
    }
    folders
}

fn confirmed_owner(owners: &(BTreeSet<usize>, BTreeSet<usize>)) -> Option<usize> {
    (owners.0.len() == 1 && owners.0 == owners.1).then(|| *owners.0.first().expect("one owner"))
}

pub(crate) fn ensure_unowned(root: &Path, folder: &str) -> Result<(), KernelError> {
    if !root
        .file_name()
        .is_some_and(|p| p.eq_ignore_ascii_case("mods"))
    {
        return Ok(());
    }
    let Some(workspace) = root.parent().filter(|p| p.join(".lip").is_dir()) else {
        return Ok(());
    };
    let state = lip::read_state(workspace).map_err(|_| fail("workspace_unavailable"))?;
    if ownership(&state).contains_key(&folder.to_ascii_lowercase()) {
        return Err(fail("lip_managed_directory"));
    }
    Ok(())
}

pub(super) fn annotate(workspace: &Path, mods: &mut [mods::ModView]) {
    if workspace::has_pending(workspace) {
        return;
    }
    let Ok(state) = lip::read_state(workspace) else {
        return;
    };
    let ownership = ownership(&state);
    for view in mods {
        let Some(index) = ownership
            .get(&view.folder.to_ascii_lowercase())
            .and_then(confirmed_owner)
        else {
            continue;
        };
        let pkg = &state.packages[index];
        if let Some(id) = remote_id(pkg) {
            view.source_id = Some(format!("lip:{id}"));
        }
        view.lip_package = Some(mods::LipPackageView {
            key: key(pkg),
            id: pkg.manifest.id.clone(),
            variant: pkg.variant.clone(),
            version: pkg.manifest.version.clone(),
            explicit: pkg.explicit,
        });
    }
}

/// Only a proven repository source gets an automatic update. An archive can
/// claim any manifest id; that alone does not give permission to replace it.
fn remote_id(pkg: &InstalledPackage) -> Option<String> {
    let parsed = PackageSource::parse(&pkg.source_ref).ok()?;
    if parsed.variant != pkg.variant {
        return None;
    }
    let Source::Github { owner, repo } = parsed.source else {
        return None;
    };
    let id = format!("github.com/{owner}/{repo}");
    let valid = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    let manifest_id = pkg
        .manifest
        .id
        .strip_prefix("github.com/")
        .unwrap_or(&pkg.manifest.id);
    (valid(&owner) && valid(&repo) && manifest_id.eq_ignore_ascii_case(&format!("{owner}/{repo}")))
        .then_some(id)
}

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    game_version: String,
    loader: Option<String>,
    state: lip::State,
    packages: BTreeSet<usize>,
    conflicts: BTreeSet<usize>,
    folders: BTreeMap<String, usize>,
    manual: Vec<(String, String, String)>,
}
fn path_for(kernel: &KernelContext, name: &str) -> Result<PathBuf, KernelError> {
    let path = meta::resolve_version_dir(&kernel.versions_root(), name)?;
    meta::ensure_mod_management_allowed(&path)?;
    Ok(std::fs::canonicalize(path)?)
}
fn snapshot(path: &Path) -> Result<Snapshot, KernelError> {
    if workspace::has_pending(path) {
        return Err(fail("recovery_required"));
    }
    let meta = meta::VersionMeta::read(path).ok_or_else(|| fail("workspace_unavailable"))?;
    if meta.is_uwp() || meta.android.is_some() {
        return Err(fail("workspace_unavailable"));
    }
    let state = lip::read_state(path).map_err(|e| {
        log::warn!("[pc-mods] workspace state: {e}");
        fail("workspace_unavailable")
    })?;
    let env = lip::Environment::current();
    if state.side != env.side || state.platform != env.platform {
        return Err(fail("workspace_unavailable"));
    }
    let mut packages = BTreeSet::new();
    let mut conflicts = BTreeSet::new();
    let owners = ownership(&state);
    let mut folders = BTreeMap::new();
    let mut manual = Vec::new();
    for (folder, name, version) in mods::local_manifest_summaries(&path.join("mods"))? {
        match owners.get(&folder.to_ascii_lowercase()) {
            Some(owners) => {
                if let Some(index) = confirmed_owner(owners) {
                    packages.insert(index);
                    folders.insert(folder, index);
                } else {
                    conflicts.extend(owners.0.iter().copied());
                }
            }
            None => manual.push((folder, name, version)),
        }
    }
    let loader = state
        .packages
        .iter()
        .find(|p| crate::services::loader_catalog::is_levilamina_identifier(&p.manifest.id))
        .map(|p| p.manifest.version.clone())
        .or(meta.loader);
    Ok(Snapshot {
        game_version: meta.game_version,
        loader,
        state,
        packages,
        conflicts,
        folders,
        manual,
    })
}

#[derive(Clone, Serialize)]
pub struct CheckEntry {
    pub key: String,
    pub status: &'static str,
    pub current_version: String,
    pub target_version: Option<String>,
    pub reason: Option<&'static str>,
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
}
#[derive(Clone, Serialize)]
pub struct CheckResult {
    pub checked_at: i64,
    pub entries: Vec<CheckEntry>,
    pub status: &'static str,
    pub reason: Option<&'static str>,
}
struct Checked {
    snapshot: Snapshot,
    allow_prerelease: bool,
    at: Instant,
    result: CheckResult,
}
static CHECKS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Checked>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn engine(kernel: &KernelContext) -> Result<lip::Engine, KernelError> {
    lip::Engine::new_with_proxy(
        lip::Environment::current(),
        kernel.paths().cache_dir().join("lip"),
        kernel.github_proxy().resolver(),
    )
    .map_err(lip_failure)
}
fn reference(id: &str, variant: &str, version: &str) -> String {
    if variant.is_empty() {
        format!("{id}@{version}")
    } else {
        format!("{id}#{variant}@{version}")
    }
}
fn result(
    status: &'static str,
    entries: Vec<CheckEntry>,
    reason: Option<&'static str>,
) -> CheckResult {
    CheckResult {
        checked_at: chrono::Utc::now().timestamp_millis(),
        entries,
        status,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pkg(id: &str, variant: &str, files: &[&str]) -> InstalledPackage {
        InstalledPackage {
            manifest: lip::manifest::PackageFile {
                format: lip::FORMAT,
                id: id.into(),
                version: "1.0.0".into(),
                info: Default::default(),
                variants: Default::default(),
            },
            variant: variant.into(),
            explicit: true,
            source_ref: reference(id, variant, "1.0.0"),
            commit: None,
            files: files.iter().map(|file| (*file).into()).collect(),
        }
    }

    #[test]
    fn sibling_folders_share_a_package_but_mixed_owners_do_not() {
        let mut state = lip::State::empty("client", "win-x64");
        state.packages.push(pkg(
            "github.com/test/one",
            "client",
            &[
                "mods/Alpha/manifest.json",
                "mods/Alpha/old.dll",
                "mods/Beta/manifest.json.close",
                "mods/Gamma/manifest.json",
                "mods/Delta/data/manifest.json",
            ],
        ));
        state
            .packages
            .push(pkg("github.com/test/two", "", &["mods/gamma/two.dll"]));
        let map = ownership(&state);
        assert_eq!(map.get("alpha").and_then(confirmed_owner), Some(0));
        assert_eq!(map.get("beta").and_then(confirmed_owner), Some(0));
        assert_eq!(map.get("gamma").and_then(confirmed_owner), None);
        assert_eq!(map.get("delta").and_then(confirmed_owner), None);
    }

    #[test]
    fn remote_source_and_variant_must_match_receipt() {
        let mut p = pkg("github.com/Owner/Repo", "", &[]);
        assert_eq!(remote_id(&p).as_deref(), Some("github.com/Owner/Repo"));
        assert_eq!(
            reference(&remote_id(&p).unwrap(), &p.variant, "1.1.0"),
            "github.com/Owner/Repo@1.1.0"
        );
        p.source_ref = "github.com/Other/Repo".into();
        assert!(remote_id(&p).is_none());
        p.source_ref = "github.com/Owner/Repo#client".into();
        assert!(remote_id(&p).is_none());
        p.source_ref = "https://example.org/mod.zip".into();
        assert!(remote_id(&p).is_none());
    }
}
pub(super) async fn check(
    kernel: &KernelContext,
    name: &str,
    force: bool,
    allow_prerelease: bool,
) -> Result<CheckResult, KernelError> {
    let path = path_for(kernel, name)?;
    let snap = match snapshot(&path) {
        Ok(snap) => snap,
        Err(_) if workspace::has_pending(&path) => {
            return Ok(result("blocked", vec![], Some("recovery_required")))
        }
        Err(_) => return Ok(result("blocked", vec![], Some("workspace_unavailable"))),
    };
    if !force {
        if let Some(cached) = CHECKS.lock().get(&path).filter(|cached| {
            cached.at.elapsed() < CHECK_TTL
                && cached.snapshot == snap
                && cached.allow_prerelease == allow_prerelease
        }) {
            return Ok(cached.result.clone());
        }
    }
    let engine = engine(kernel)?;
    let env = lip::Environment::current();
    let indices: Vec<_> = snap.packages.union(&snap.conflicts).copied().collect();
    let packages = async {
        let mut entries = Vec::with_capacity(indices.len());
        for chunk in indices.chunks(IN_FLIGHT_LIMIT) {
            let mut checks = Vec::with_capacity(chunk.len());
            for &index in chunk {
                checks.push(check_package(
                    kernel,
                    &path,
                    &snap,
                    index,
                    &engine,
                    &env,
                    allow_prerelease,
                ));
            }
            entries.extend(futures_util::future::join_all(checks).await);
        }
        entries
    };
    let (mut entries, suggestions) = tokio::join!(packages, check_manual(kernel, &snap, &env));
    entries.extend(suggestions);
    if snapshot(&path).is_ok_and(|latest| latest == snap) {
        let failures = entries.iter().filter(|e| e.status == "failed").count();
        let status = if failures == 0 {
            "ok"
        } else if failures == entries.len() {
            "unavailable"
        } else {
            "partial"
        };
        let result = result(status, entries, None);
        if status == "ok" {
            let mut cache = CHECKS.lock();
            cache.retain(|_, v| v.at.elapsed() < CHECK_TTL);
            cache.insert(
                path,
                Checked {
                    snapshot: snap,
                    allow_prerelease,
                    at: Instant::now(),
                    result: result.clone(),
                },
            );
        } else {
            CHECKS.lock().remove(&path);
        }
        Ok(result)
    } else {
        CHECKS.lock().remove(&path);
        Ok(result("blocked", vec![], Some("plan_stale")))
    }
}

async fn check_manual(
    kernel: &KernelContext,
    snap: &Snapshot,
    env: &lip::Environment,
) -> Vec<CheckEntry> {
    if snap.manual.is_empty() {
        return Vec::new();
    }
    let names: Vec<_> = snap
        .manual
        .iter()
        .map(|(_, name, _)| name.clone())
        .collect();
    let mut suggestions = catalog::suggest_installed_sources(kernel, &names, false).await;
    if suggestions.is_empty() {
        suggestions = catalog::suggest_installed_sources(kernel, &names, true).await;
    }
    let mut matches = Vec::new();
    for (folder, name, version) in &snap.manual {
        if let Some(id) = suggestions.get(name) {
            matches.push((folder, version, id));
        }
    }
    let mut entries = Vec::with_capacity(matches.len());
    for chunk in matches.chunks(IN_FLIGHT_LIMIT) {
        let mut checks = Vec::with_capacity(chunk.len());
        for &(folder, version, id) in chunk {
            checks.push(async move {
                let id = id.strip_prefix("lip:").unwrap_or(id);
                let checked = catalog::inspect_installed(
                    kernel,
                    id,
                    "",
                    version,
                    &snap.game_version,
                    env,
                    true,
                    false,
                    snap.loader.as_deref(),
                )
                .await;
                CheckEntry {
                    key: format!("local:{}", folder.to_ascii_lowercase()),
                    status: "local",
                    current_version: version.clone(),
                    target_version: None,
                    reason: Some("manual_source_suggestion"),
                    icon: checked.icon_url,
                    folders: vec![folder.clone()],
                    source_id: Some(format!("lip:{id}")),
                }
            });
        }
        entries.extend(futures_util::future::join_all(checks).await);
    }
    entries
}
