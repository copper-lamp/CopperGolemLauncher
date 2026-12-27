//! Native extension access to persistent settings and outbound HTTP(S).
use base64::{engine::general_purpose::STANDARD, Engine as _};
use copper_native_module_protocol::core_services::*;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use super::{download_host::network_download_url, native_backend::NativeError, native_grants::require_capability};
use crate::state::KernelContext;

const MAX_BODY: usize = 256 * 1024;
const MAX_HEADERS: usize = 16 * 1024;

pub(super) fn is_method(method: &str) -> bool {
    matches!(method, SDK_DESCRIBE | SETTINGS_GET | SETTINGS_SET | SETTINGS_DELETE | NET_FETCH | LOCALE_GET | LOCALE_SET)
}

fn invalid() -> NativeError { NativeError::new("invalid_arguments", "Invalid service request") }
fn failed() -> NativeError { NativeError::new("host_failure", "Service request could not be completed") }

pub(super) async fn dispatch(
    app: &AppHandle, owner: &str, caps: &[String], method: &str, params: Value,
) -> Result<Value, NativeError> {
    if method == SDK_DESCRIBE {
        let _: PollEventsRequest = serde_json::from_value(params).map_err(|_| invalid())?;
        return serde_json::to_value(describe(caps)).map_err(|_| failed());
    }
    if matches!(method, LOCALE_GET | LOCALE_SET) {
        let requested = if method == LOCALE_GET {
            require_capability(caps, LOCALE_READ)?;
            let _: PollEventsRequest = serde_json::from_value(params).map_err(|_| invalid())?;
            None
        } else {
            require_capability(caps, LOCALE_WRITE)?;
            let request: SetLocaleRequest = serde_json::from_value(params).map_err(|_| invalid())?;
            Some(request.locale)
        };
        let kernel = app.state::<KernelContext>().inner().clone();
        return tokio::task::spawn_blocking(move || {
            let i18n = kernel.i18n();
            if let Some(locale) = requested {
                i18n.set_locale(&locale).map_err(|error| match error {
                    crate::error::KernelError::InvalidArgument(_) => NativeError::new("unsupported_locale", "Locale is not supported by the launcher"),
                    _ => failed(),
                })?;
                return Ok(Value::Null);
            }
            serde_json::to_value(LocaleInfo {
                locale: i18n.current_locale(), supported_locales: i18n.supported_locales(),
            }).map_err(|_| failed())
        }).await.map_err(|_| failed())?;
    }
    if method == NET_FETCH {
        require_capability(caps, NETWORK)?;
        return fetch(serde_json::from_value(params).map_err(|_| invalid())?).await;
    }
    let (key, write) = match method {
        SETTINGS_GET | SETTINGS_DELETE => {
            require_capability(caps, if method == SETTINGS_GET { SETTINGS_READ } else { SETTINGS_WRITE })?;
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
    let delete = method == SETTINGS_DELETE;
    let owner = owner.to_owned();
    let kernel = app.state::<KernelContext>().inner().clone();
    tokio::task::spawn_blocking(move || {
        let settings = kernel.settings();
        if delete {
            let deleted = settings.delete_extension_setting(&owner, &key).map_err(|_| failed())?;
            return serde_json::to_value(SettingDeleteResult { deleted }).map_err(|_| failed());
        }
        let key = format!("extension.settings/{owner}/{key}");
        if let Some(value) = write {
            // Store an envelope so JSON null remains a valid configured value.
            settings.set(&key, &serde_json::json!({ "value": value })).map_err(|_| failed())?;
            return Ok(Value::Null);
        }
        Ok(settings.get::<Value>(&key).unwrap_or_else(|| serde_json::json!({})))
    }).await.map_err(|_| failed())?
}

pub(super) struct LogBudget {
    window: std::time::Instant,
    count: u16,
}

impl Default for LogBudget {
    fn default() -> Self { Self { window: std::time::Instant::now(), count: 0 } }
}

impl LogBudget {
    pub(super) fn notify(&mut self, app: &AppHandle, owner: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
        require_capability(caps, NOTICE_CAPABILITY)?;
        let request: NoticeRequest = serde_json::from_value(params).map_err(|_| invalid())?;
        let message = request.message.trim();
        if message.is_empty() || message.len() > 512 || message.chars().any(char::is_control) { return Err(invalid()); }
        if self.window.elapsed() >= std::time::Duration::from_secs(60) { *self = Self::default(); }
        if self.count >= 6 { return Err(NativeError::new("rate_limited", "Extension notification budget exhausted")); }
        self.count += 1;
        if app.get_webview_window("main").is_none() { return Err(failed()); }
        app.emit_to("main", "sdk-extension-notice", serde_json::json!({
            "source": owner, "message": message, "kind": request.kind.unwrap_or(NoticeKind::Info),
        })).map_err(|_| failed())?;
        Ok(Value::Null)
    }

    pub(super) fn write(&mut self, owner: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
        require_capability(caps, LOG_CAPABILITY)?;
        let request: LogRequest = serde_json::from_value(params).map_err(|_| invalid())?;
        if request.message.is_empty() || request.message.len() > 4096 { return Err(invalid()); }
        if self.window.elapsed() >= std::time::Duration::from_secs(60) {
            *self = Self::default();
        }
        if self.count >= 120 { return Err(NativeError::new("rate_limited", "Extension log budget exhausted")); }
        self.count += 1;
        let level = match request.level {
            LogLevel::Debug => log::Level::Debug,
            LogLevel::Info => log::Level::Info,
            LogLevel::Warn => log::Level::Warn,
            LogLevel::Error => log::Level::Error,
        };
        log::log!(target: "extension", level, "[{owner}] {:?}", request.message);
        Ok(Value::Null)
    }
}

pub(super) fn describe(caps: &[String]) -> SdkDescription {
    use copper_native_module_protocol::{downloads as d, instance_source as i, providers as p};
    use copper_native_module_protocol::android_sessions as a;
    let android = cfg!(target_os = "android");
    let windows = cfg!(target_os = "windows");
    let game = cfg!(any(target_os = "windows", target_os = "android"));
    let desktop_paths = cfg!(any(target_os = "windows", target_os = "linux", target_os = "macos"));
    let rows: &[(&str, bool, &[&str])] = &[
        (SDK_DESCRIBE, true, &[]),
        ("permissions.status", android, &[]),
        ("permissions.request", android, &[]),
        ("theme.get", true, &[super::theme_host::THEME_READ_CAPABILITY]),
        (a::VPN_PERMISSION_STATUS, android, &[a::VPN_CAPABILITY]),
        (a::VPN_PERMISSION_REQUEST, android, &[a::VPN_CAPABILITY]),
        (a::MICROPHONE_PERMISSION_STATUS, android, &[a::MICROPHONE_CAPABILITY]),
        (a::MICROPHONE_PERMISSION_REQUEST, android, &[a::MICROPHONE_CAPABILITY]),
        (a::VPN_START, android, &[a::VPN_CAPABILITY]),
        (a::VPN_STATUS, android, &[a::VPN_CAPABILITY]),
        ("android.vpn.session.exchange", android, &[a::VPN_CAPABILITY]),
        ("tasks.sleep", game, &[]),
        ("network.tls.open", game, &["network:tls"]),
        ("network.tls.exchange", game, &["network:tls"]),
        ("network.tls.close", game, &["network:tls"]),
        (a::VPN_STOP, android, &[a::VPN_CAPABILITY]),
        (a::VOICE_START, android, &[a::MICROPHONE_CAPABILITY]),
        (a::VOICE_STATUS, android, &[a::MICROPHONE_CAPABILITY]),
        (a::VOICE_STOP, android, &[a::MICROPHONE_CAPABILITY]),
        (a::VOICE_MUTE, android, &[a::MICROPHONE_CAPABILITY]),
        (LOG_WRITE, true, &[LOG_CAPABILITY]),
        (NOTICE_SHOW, true, &[NOTICE_CAPABILITY]),
        (SETTINGS_GET, true, &[SETTINGS_READ]), (SETTINGS_SET, true, &[SETTINGS_WRITE]),
        (SETTINGS_DELETE, true, &[SETTINGS_WRITE]),
        (NET_FETCH, true, &[NETWORK]), (POLL_EVENTS, true, &[OBSERVE]),
        (LOCALE_GET, true, &[LOCALE_READ]), (LOCALE_SET, true, &[LOCALE_WRITE]),
        (d::SUBMIT, true, &[d::SUBMIT_CAPABILITY, d::SUBMIT_NETWORK_CAPABILITY]),
        (d::GET, true, &[d::READ_CAPABILITY]), (d::LIST, true, &[d::READ_CAPABILITY]),
        (d::PAUSE, true, &[d::CONTROL_CAPABILITY]), (d::CANCEL, true, &[d::CONTROL_CAPABILITY]),
        (d::RESUME, true, &[d::CONTROL_CAPABILITY]), (d::RETRY, true, &[d::CONTROL_CAPABILITY]),
        (d::INSTALL_CONTENT, true, &[d::INSTALL_CONTENT_CAPABILITY]),
        (i::LIST, true, &[i::CAPABILITY]), (i::GET, true, &[i::CAPABILITY]),
        (i::GET_SELECTED, true, &[i::CAPABILITY]),
        (i::SELECT, true, &[i::SELECT_CAPABILITY]), (i::GAME_LAUNCH, game, &[i::GAME_LAUNCH_CAPABILITY]),
        (i::GAME_STATUS, game, &[i::GAME_STATUS]), (i::GAME_STOP, windows, &[i::GAME_STOP]),
        (i::WORLDS_LIST, true, &[i::CAPABILITY]), (i::WORLDS_EXPORT, !cfg!(target_os = "ios"), &[i::WORLDS_EXPORT]),
        (d::RESTORE_BACKUP, cfg!(target_os = "android"), &[d::RESTORE_BACKUP]),
        (i::BACKUP_EXPORT, cfg!(target_os = "android"), &[i::BACKUP_EXPORT]),
        (i::CONTENT_LIST, true, &[i::CAPABILITY]), (i::LOCATION_PATH, true, &[i::LOCATION_PATH_CAPABILITY]),
        (i::LOCATION_RESOLVE, true, &[i::LOCATION_READ_CAPABILITY, i::INSTANCE_TREE_READ]),
        (i::LOCATION_LIST, true, &[i::LOCATION_READ_CAPABILITY]), (i::LOCATION_BROWSE, true, &[i::INSTANCE_TREE_READ]),
        (i::SCAN, true, &[i::CAPABILITY]), (i::SNAPSHOT, true, &[i::CAPABILITY]), (i::READ, true, &[i::CAPABILITY]),
        (i::RECORDS_DESCRIBE, true, &[i::RECORDS_READ_CAPABILITY]),
        (i::RECORDS_READ, true, &[i::RECORDS_READ_CAPABILITY]), (i::RECORDS_PATCH, true, &[i::RECORDS_WRITE_CAPABILITY]),
        (p::CALL, true, &[p::CALL_CAPABILITY]), (p::DISCOVER, true, &[p::CALL_CAPABILITY]),
    ];
    let platform = crate::services::registry::model::Platform::current().map_or_else(|| std::env::consts::OS.to_owned(), |platform| platform.as_str().to_owned());
    let mut location_path_kinds = vec!["instance".to_owned()];
    if desktop_paths { location_path_kinds.extend(["data", "cache", "logs"].map(str::to_owned)); }
    let methods = rows.iter().map(|&(method, supported, required)| SdkMethod {
        method: method.into(), version: 1, supported,
        authorized: supported && (required.is_empty() || caps.iter().any(|cap| required.contains(&cap.as_str()))),
        any_capability: required.iter().map(|value| (*value).to_owned()).collect(),
    }).collect();
    SdkDescription { ipc_version: if game { copper_native_module_protocol::wasm::IPC_VERSION } else { copper_native_module_protocol::IPC_VERSION }, platform, location_path_kinds, methods }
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
