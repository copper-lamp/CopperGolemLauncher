//! Native SDK access to downloads owned by the calling extension.
use copper_native_module_protocol::downloads::{GetRequest, READ_CAPABILITY};
use serde_json::Value;
use tauri::{AppHandle, Manager};

use super::{native_backend::NativeError, native_grants::require_capability};
use crate::state::KernelContext;

pub(super) async fn get(app: &AppHandle, owner: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
    require_capability(caps, READ_CAPABILITY)?;
    let invalid = || NativeError::new("invalid_arguments", "Expected a valid download task ID");
    let request: GetRequest = serde_json::from_value(params).map_err(|_| invalid())?;
    let id = request.task_id.parse::<u64>().map_err(|_| invalid())?;
    if id == 0 || id > i64::MAX as u64 || id.to_string() != request.task_id { return Err(invalid()); }
    let kernel = app.state::<KernelContext>().inner().clone();
    let owner = owner.to_owned();
    tokio::task::spawn_blocking(move || {
        let result = kernel.download().extension_task_status(&owner, id)
            .map_err(|_| NativeError::new("host_failure", "Could not query download task status"))?;
        serde_json::to_value(result).map_err(|_| NativeError::new("host_failure", "Could not encode download task status"))
    }).await.map_err(|_| NativeError::new("host_failure", "Download status query did not finish"))?
}
