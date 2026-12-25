//! Extension-owned download status, without transport or filesystem details.
use serde::{Deserialize, Serialize};

pub const GET: &str = "downloads.get";
pub const LIST: &str = "downloads.list";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListRequest {
    pub before_task_id: Option<String>,
    pub limit: Option<u16>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListResponse {
    pub tasks: Vec<TaskStatus>,
    pub next_before_task_id: Option<String>,
}
pub const INSTALL_CONTENT: &str = "content.installDownload";
pub const RESTORE_BACKUP: &str = "instances.backup.restoreDownload";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreBackupRequest { pub task_id: String, pub name: String, pub format: BackupFormat }

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupFormat { Mcpe, LeviBackup }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreBackupResponse { pub instance_name: String }
pub const INSTALL_CONTENT_CAPABILITY: &str = "content.install";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallDownloadResponse { pub instance_id: String }

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ImportKind { Pack, Addon, World, WorldTemplate }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallDownloadRequest {
    pub instance_id: String,
    pub task_id: String,
    pub kind: ImportKind,
    #[serde(default)]
    pub replace: bool,
}
pub const PAUSE: &str = "downloads.pause";
pub const CANCEL: &str = "downloads.cancel";
pub const RESUME: &str = "downloads.resume";
pub const RETRY: &str = "downloads.retry";

#[derive(Clone, Copy)]
pub enum Control { Pause, Cancel, Resume, Retry }

impl Control {
    pub fn from_method(method: &str) -> Option<Self> {
        match method {
            PAUSE => Some(Self::Pause),
            CANCEL => Some(Self::Cancel),
            RESUME => Some(Self::Resume),
            RETRY => Some(Self::Retry),
            _ => None,
        }
    }
}
#[cfg(test)]
#[test]
fn download_control_routes_only_known_methods() {
    assert!(matches!(Control::from_method(PAUSE), Some(Control::Pause)));
    assert!(matches!(Control::from_method(CANCEL), Some(Control::Cancel)));
    assert!(matches!(Control::from_method(RESUME), Some(Control::Resume)));
    assert!(matches!(Control::from_method(RETRY), Some(Control::Retry)));
    assert!(Control::from_method("downloads.remove").is_none());
}

pub const CONTROL_CAPABILITY: &str = "downloads.own.control";
pub const SUBMIT: &str = "downloads.submit";
pub const SUBMIT_CAPABILITY: &str = "downloads.own.submit";
/// Explicit permission to fetch arbitrary HTTP(S) endpoints, including local services.
pub const SUBMIT_NETWORK_CAPABILITY: &str = "downloads.own.submit.network";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitRequest {
    pub url: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitResponse {
    pub task_id: String,
    /// Relative to the native extension's private data directory.
    pub relative_path: String,
}

#[cfg(test)]
#[test]
fn submit_rejects_caller_destination_and_owner() {
    for request in [r#"{"url":"https://cdn.modrinth.com/data/file","dest":"elsewhere"}"#, r#"{"url":"https://cdn.modrinth.com/data/file","owner":"other"}"#] {
        assert!(serde_json::from_str::<SubmitRequest>(request).is_err());
    }
    assert!(serde_json::from_str::<SubmitRequest>(r#"{"url":"https://cdn.modrinth.com/data/file"}"#).is_ok());
}
pub const READ_CAPABILITY: &str = "downloads.own.read";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetRequest { pub task_id: String }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatus {
    pub task_id: String,
    pub status: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
}

#[cfg(test)]
#[test]
fn download_query_uses_string_ids_and_rejects_caller_identity() {
    let request: GetRequest = serde_json::from_str(r#"{"taskId":"9007199254740993"}"#).unwrap();
    assert_eq!(request.task_id, "9007199254740993");
    assert!(serde_json::from_str::<GetRequest>(r#"{"taskId":"1","owner":"other"}"#).is_err());
    assert!(serde_json::from_str::<GetRequest>(r#"{"taskId":1}"#).is_err());
}
