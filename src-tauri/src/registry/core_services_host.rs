//! Native extension access to persistent settings and outbound HTTP(S).
use base64::{engine::general_purpose::STANDARD, Engine as _};
use copper_native_module_protocol::core_services::*;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use super::{download_host::network_download_url, native_backend::NativeError, native_grants::require_capability};
use crate::state::KernelContext;

const MAX_BODY: usize = 256 * 1024;
const MAX_HEADERS: usize = 16 * 1024;

pub(super) fn is_method(method: &str) -> bool {
    matches!(method, SETTINGS_GET | SETTINGS_SET | NET_FETCH)
}

fn invalid() -> NativeError { NativeError::new("invalid_arguments", "Invalid service request") }
fn failed() -> NativeError { NativeError::new("host_failure", "Service request could not be completed") }

pub(super) async fn dispatch(
    app: &AppHandle, owner: &str, caps: &[String], method: &str, params: Value,
) -> Result<Value, NativeError> {
    if method == NET_FETCH {
        require_capability(caps, NETWORK)?;
        return fetch(serde_json::from_value(params).map_err(|_| invalid())?).await;
    }
    let (key, write) = match method {
        SETTINGS_GET => {
            require_capability(caps, SETTINGS_READ)?;
            let request: SettingKey = serde_json::from_value(params).map_err(|_| invalid())?;
            (request.key, None)
        }
        SETTINGS_SET => {
            require_capability(caps, SETTINGS_WRITE)?;
            let request: SettingWrite = serde_json::from_value(params).map_err(|_| invalid())?;
            if serde_json::to_vec(&request.value).map_err(|_| invalid())?.len() > MAX_BODY { return Err(invalid()); }
            (request.key, Some(request.value))
        }
        _ => return Err(invalid()),
    };
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
        return Err(invalid());
    }
    let key = format!("extension.settings/{owner}/{key}");
    let kernel = app.state::<KernelContext>().inner().clone();
    tokio::task::spawn_blocking(move || {
        let settings = kernel.settings();
        if let Some(value) = write {
            // Store an envelope so JSON null remains a valid configured value.
            settings.set(&key, &serde_json::json!({ "value": value })).map_err(|_| failed())?;
            return Ok(Value::Null);
        }
        Ok(settings.get::<Value>(&key).unwrap_or_else(|| serde_json::json!({})))
    }).await.map_err(|_| failed())?
}

async fn fetch(request: FetchRequest) -> Result<Value, NativeError> {
    let url = network_download_url(&request.url).ok_or_else(invalid)?;
    let method = reqwest::Method::from_bytes(request.method.as_deref().unwrap_or("GET").as_bytes()).map_err(|_| invalid())?;
    if method == reqwest::Method::CONNECT || method == reqwest::Method::TRACE { return Err(invalid()); }
    let mut header_bytes = 0;
    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in request.headers {
        header_bytes += name.len() + value.len();
        if header_bytes > MAX_HEADERS { return Err(invalid()); }
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
        if matches!(name.as_str(), "host" | "content-length" | "transfer-encoding" | "connection" | "upgrade" | "proxy-authorization") { return Err(invalid()); }
        headers.insert(name, reqwest::header::HeaderValue::from_str(&value).map_err(|_| invalid())?);
    }
    let body = request.body_base64.map(|data| STANDARD.decode(data).map_err(|_| invalid())).transpose()?;
    if body.as_ref().is_some_and(|body| body.len() > MAX_BODY) { return Err(invalid()); }
    let client = crate::services::http_client::client_builder(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none()).build().map_err(|_| failed())?;
    let mut outbound = client.request(method, url).headers(headers);
    if let Some(body) = body { outbound = outbound.body(body); }
    let mut response = outbound.send().await.map_err(|_| failed())?;
    let status = response.status().as_u16();
    let mut header_bytes = 0;
    let mut headers = std::collections::BTreeMap::<String, Vec<String>>::new();
    for (name, value) in response.headers() {
        let Ok(value) = value.to_str() else { continue; };
        header_bytes += name.as_str().len() + value.len();
        if header_bytes > MAX_HEADERS { return Err(NativeError::new("response_too_large", "HTTP response headers exceed SDK limit")); }
        headers.entry(name.as_str().into()).or_default().push(value.into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
        if body.len() + chunk.len() > MAX_BODY { return Err(NativeError::new("response_too_large", "Use the download SDK for large responses")); }
        body.extend_from_slice(&chunk);
    }
    serde_json::to_value(FetchResponse { status, headers, body_base64: STANDARD.encode(body) }).map_err(|_| failed())
}
