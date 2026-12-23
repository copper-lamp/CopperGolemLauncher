//! Extension-owned download status, without transport or filesystem details.
use serde::{Deserialize, Serialize};

pub const GET: &str = "downloads.get";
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
