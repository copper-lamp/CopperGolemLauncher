//! Native SDK access to downloads owned by the calling extension.
use copper_native_module_protocol::downloads::{GetRequest, SubmitRequest, SubmitResponse, READ_CAPABILITY, SUBMIT_CAPABILITY, SUBMIT_NETWORK_CAPABILITY};
use serde_json::Value;
use tauri::{AppHandle, Manager};

use super::{native_backend::NativeError, native_grants::require_capability};
use crate::state::KernelContext;

pub(crate) fn network_download_url(raw: &str) -> Option<reqwest::Url> {
    if raw.len() > 8192 { return None; }
    let mut url = reqwest::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() { return None; }
    url.set_fragment(None);
    Some(url)
}

fn approved_url(raw: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(raw).ok()?;
    if raw.len() > 4096 { return None; }
    (url.scheme() == "https" && url.host_str() == Some("cdn.modrinth.com")
        && url.port().is_none() && url.username().is_empty() && url.password().is_none()
        && url.path().starts_with("/data/") && url.query().is_none() && url.fragment().is_none())
        .then_some(url)
}

#[cfg(test)]
#[test]
fn submit_accepts_only_direct_content_origin() {
    assert!(approved_url("https://cdn.modrinth.com/data/project/versions/version/file.jar").is_some());
    for url in [
        "http://cdn.modrinth.com/data/file",
        "https://cdn.modrinth.com.example.org/data/file",
        "https://user@cdn.modrinth.com/data/file",
        "https://cdn.modrinth.com:8443/data/file",
        "https://cdn.modrinth.com/data/file?url=other",
        "https://cdn.modrinth.com/other/file",
    ] { assert!(approved_url(url).is_none(), "unexpected download origin: {url}"); }
}

#[cfg(test)]
#[test]
fn network_download_permission_supports_non_cdn_sources() {
    for address in ["http://192.168.1.10:8080/world.zip", "https://example.org/file?token=sample", "http://localhost:8080/content"] {
        assert!(network_download_url(address).is_some());
        assert!(approved_url(address).is_none());
    }
    assert!(network_download_url("file:///world.zip").is_none());
}

pub(super) async fn submit(
    app: &AppHandle, owner: &str, caps: &[String], data: &std::path::Path, params: Value,
) -> Result<Value, NativeError> {
    let network = caps.iter().any(|capability| capability == SUBMIT_NETWORK_CAPABILITY);
    if !network { require_capability(caps, SUBMIT_CAPABILITY)?; }
    let request: SubmitRequest = serde_json::from_value(params)
        .map_err(|_| NativeError::new("invalid_arguments", "Invalid download request"))?;
    let url = if network { network_download_url(&request.url) } else { approved_url(&request.url) }
        .ok_or_else(|| NativeError::new("download_source_denied", "Download URL is outside the granted source policy"))?;
    if request.sha256.as_ref().is_some_and(|hash| hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(NativeError::new("invalid_arguments", "Invalid SHA-256 digest"));
    }
    let kernel = app.state::<KernelContext>().inner().clone();
    let (owner, data) = (owner.to_owned(), data.to_owned());
    tokio::task::spawn_blocking(move || {
        let unavailable = || NativeError::new("data_unavailable", "Cannot allocate private download storage");
        if data.canonicalize().ok().as_deref() != Some(data.as_path()) { return Err(unavailable()); }
        let dir = tempfile::Builder::new().prefix("sdk-download-").tempdir_in(&data).map_err(|_| unavailable())?;
        let name = dir.path().file_name().and_then(|name| name.to_str()).ok_or_else(unavailable)?;
        let relative_path = format!("{name}/payload");
        let id = kernel.download().enqueue_extension(&owner, url.as_str(), &dir.path().join("payload"), copper_downloader::DownloadOptions {
            expected_sha256: request.sha256.map(|hash| hash.to_ascii_lowercase()),
            no_redirect: true,
            ..Default::default()
        }).map_err(|_| NativeError::new("download_submit_failed", "Could not admit extension download"))?;
        let _ = dir.keep();
        serde_json::to_value(SubmitResponse { task_id: id.to_string(), relative_path })
            .map_err(|_| NativeError::new("host_failure", "Could not encode download receipt"))
    }).await.map_err(|_| NativeError::new("host_failure", "Download admission did not finish"))?
}

fn parse_task_id(params: Value) -> Result<u64, NativeError> {
    let invalid = || NativeError::new("invalid_arguments", "Expected a valid download task ID");
    let request: GetRequest = serde_json::from_value(params).map_err(|_| invalid())?;
    task_id(&request.task_id).ok_or_else(invalid)
}

fn task_id(raw: &str) -> Option<u64> {
    let id = raw.parse::<u64>().ok()?;
    (id > 0 && id <= i64::MAX as u64 && id.to_string() == raw).then_some(id)
}

pub(super) async fn restore_backup(app: &AppHandle, owner: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
    use copper_native_module_protocol::downloads::{RestoreBackupRequest, RESTORE_BACKUP};
    require_capability(caps, RESTORE_BACKUP)?;
    let request: RestoreBackupRequest = serde_json::from_value(params)
        .map_err(|_| NativeError::new("invalid_arguments", "Invalid backup restoration request"))?;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, owner, request);
        Err(NativeError::new("platform_unsupported", "Instance backup restoration is only available on Android"))
    }
    #[cfg(target_os = "android")]
    {
        use copper_native_module_protocol::downloads::RestoreBackupResponse;
        use crate::{modules::game_download::android_instance_backup as backup, services::instance_metadata as meta};
        let id = task_id(&request.task_id).ok_or_else(|| NativeError::new("invalid_arguments", "Expected a valid download task ID"))?;
        if !meta::is_instance_name_canonical(&request.name) {
            return Err(NativeError::new("invalid_arguments", "Invalid name for restored instance"));
        }
        let kernel = app.state::<KernelContext>().inner().clone();
        let owner = owner.to_owned();
        tokio::task::spawn_blocking(move || {
            let source = kernel.download().completed_extension_payload(&owner, id)
                .map_err(|_| NativeError::new("download_unavailable", "Completed extension download is unavailable"))?;
            let root = kernel.versions_root();
            meta::validate_version_name(&root, &request.name)
                .map_err(|_| NativeError::new("instance_name_unavailable", "Requested instance name is unavailable"))?;
            let failed = |_| NativeError::new("backup_restore_failed", "Could not prepare backup restoration");
            let staging = root.join(".import");
            std::fs::create_dir_all(&staging).map_err(failed)?;
            let tx = tempfile::Builder::new().prefix("sdk-backup-").tempdir_in(staging).map_err(failed)?;
            let restored = backup::restore_with_format(&root, &request.name, tx.path(), &source, request.format, || {}, &|_, _, _| {}, &|| false)
                .map_err(|_| NativeError::new("backup_restore_failed", "Could not restore instance backup"))?;
            kernel.events().publish("version.installed", serde_json::json!({ "name": &restored.instance_name, "platform": "android" }));
            serde_json::to_value(RestoreBackupResponse { instance_name: restored.instance_name })
                .map_err(|_| NativeError::new("host_failure", "Could not encode restored instance"))
        }).await.map_err(|_| NativeError::new("host_failure", "Backup restoration did not finish"))?
    }
}

pub(super) async fn install_content(app: &AppHandle, owner: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
    use copper_native_module_protocol::downloads::{ImportKind, InstallDownloadRequest, INSTALL_CONTENT_CAPABILITY};
    require_capability(caps, INSTALL_CONTENT_CAPABILITY)?;
    let request: InstallDownloadRequest = serde_json::from_value(params)
        .map_err(|_| NativeError::new("invalid_arguments", "Invalid content installation request"))?;
    let id = task_id(&request.task_id).ok_or_else(|| NativeError::new("invalid_arguments", "Expected a valid download task ID"))?;
    let kernel = app.state::<KernelContext>().inner().clone();
    let owner = owner.to_owned();
    tokio::task::spawn_blocking(move || {
        use crate::modules::content_download::install_target::{install_confirmed, ExtKind};
        let archive = kernel.download().completed_extension_payload(&owner, id)
            .map_err(|_| NativeError::new("download_unavailable", "Completed extension download is unavailable"))?;
        let name = super::instance_source::managed_instance_name(&kernel, &request.instance_id)?;
        let roots = crate::services::instance_access::content_roots_for_write(&kernel.versions_root(), &name)
            .map_err(|_| NativeError::new("instance_unavailable", "Instance content storage is not writable"))?;
        let kind = match request.kind {
            ImportKind::Pack => ExtKind::Pack,
            ImportKind::Addon => ExtKind::Addon,
            ImportKind::World => ExtKind::World,
            ImportKind::WorldTemplate => ExtKind::Template,
        };
        install_confirmed(&archive, kind, &roots, &format!("download-{id}"), request.replace, None)
            .map_err(|error| match error {
                crate::error::KernelError::Conflict(_) => NativeError::new("content_conflict", "Installed content already exists"),
                _ => NativeError::new("content_install_failed", "Could not install downloaded content"),
            })?;
        kernel.events().publish("imports.completed", serde_json::json!({ "instanceId": &request.instance_id, "kind": &request.kind }));
        serde_json::to_value(copper_native_module_protocol::downloads::InstallDownloadResponse { instance_id: request.instance_id })
            .map_err(|_| NativeError::new("host_failure", "Could not encode install result"))
    }).await.map_err(|_| NativeError::new("host_failure", "Content installation did not finish"))?
}

pub(super) async fn control(
    app: &AppHandle, owner: &str, caps: &[String], action: copper_native_module_protocol::downloads::Control, params: Value,
) -> Result<Value, NativeError> {
    require_capability(caps, copper_native_module_protocol::downloads::CONTROL_CAPABILITY)?;
    let id = parse_task_id(params)?;
    let kernel = app.state::<KernelContext>().inner().clone();
    let owner = owner.to_owned();
    tokio::task::spawn_blocking(move || {
        match kernel.download().control_extension_task(&owner, id, action) {
            Ok(()) => Ok(Value::Null),
            Err(crate::error::KernelError::Download(copper_downloader::DownloadError::TaskNotFound(_))) => {
                Err(NativeError::new("download_not_found", "Download task is unavailable"))
            }
            Err(_) => Err(NativeError::new("host_failure", "Could not control download task")),
        }
    }).await.map_err(|_| NativeError::new("host_failure", "Download control did not finish"))?
}

pub(super) async fn list(app: &AppHandle, owner: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
    use copper_native_module_protocol::downloads::ListRequest;
    require_capability(caps, READ_CAPABILITY)?;
    let invalid = || NativeError::new("invalid_arguments", "Expected a valid task cursor and a limit from 1 to 100");
    let request: ListRequest = serde_json::from_value(params).map_err(|_| invalid())?;
    let before = request.before_task_id.as_deref().map(|raw| task_id(raw).ok_or_else(invalid)).transpose()?;
    let limit = request.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) { return Err(invalid()); }
    let kernel = app.state::<KernelContext>().inner().clone();
    let owner = owner.to_owned();
    tokio::task::spawn_blocking(move || {
        let result = kernel.download().extension_tasks(&owner, before, limit)
            .map_err(|_| NativeError::new("host_failure", "Could not list download tasks"))?;
        serde_json::to_value(result).map_err(|_| NativeError::new("host_failure", "Could not encode download tasks"))
    }).await.map_err(|_| NativeError::new("host_failure", "Download list query did not finish"))?
}

pub(super) async fn get(app: &AppHandle, owner: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
    require_capability(caps, READ_CAPABILITY)?;
    let id = parse_task_id(params)?;
    let kernel = app.state::<KernelContext>().inner().clone();
    let owner = owner.to_owned();
    tokio::task::spawn_blocking(move || {
        let result = kernel.download().extension_task_status(&owner, id)
            .map_err(|_| NativeError::new("host_failure", "Could not query download task status"))?;
        serde_json::to_value(result).map_err(|_| NativeError::new("host_failure", "Could not encode download task status"))
    }).await.map_err(|_| NativeError::new("host_failure", "Download status query did not finish"))?
}
