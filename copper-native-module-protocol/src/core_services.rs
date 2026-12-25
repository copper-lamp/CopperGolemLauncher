//! Native extension settings and HTTP request DTOs.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SETTINGS_READ: &str = "settings.own.read";
pub const SETTINGS_WRITE: &str = "settings.own.write";
pub const NETWORK: &str = "net.http";
pub const OBSERVE: &str = "events.observe";
pub const NOTICE_SHOW: &str = "notifications.show";
pub const NOTICE_CAPABILITY: &str = "notifications.show";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeKind { Info, Success, Error }

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NoticeRequest { pub message: String, pub kind: Option<NoticeKind> }

pub const LOG_WRITE: &str = "logs.write";
pub const LOG_CAPABILITY: &str = "logs.own.write";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel { Debug, Info, Warn, Error }

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LogRequest { pub level: LogLevel, pub message: String }
pub const POLL_EVENTS: &str = "events.poll";
pub const SDK_DESCRIBE: &str = "sdk.describe";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkMethod {
    pub method: String,
    pub version: u32,
    pub supported: bool,
    pub authorized: bool,
    /// Any one of these grants permits basic access. Individual arguments can require more.
    pub any_capability: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkDescription {
    pub ipc_version: u32,
    pub platform: String,
    pub location_path_kinds: Vec<String>,
    pub methods: Vec<SdkMethod>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PollEventsRequest {}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedEvent {
    pub sequence: String,
    pub topic: String,
    pub payload: Value,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollEventsResponse {
    pub resync_required: bool,
    pub events: Vec<ObservedEvent>,
}
pub const SETTINGS_GET: &str = "settings.get";
pub const SETTINGS_SET: &str = "settings.set";
pub const SETTINGS_DELETE: &str = "settings.delete";

#[derive(Debug, Deserialize, Serialize)]
pub struct SettingDeleteResult { pub deleted: bool }
pub const NET_FETCH: &str = "net.fetch";
pub const LOCALE_GET: &str = "i18n.getLocale";
pub const LOCALE_SET: &str = "i18n.setLocale";
pub const LOCALE_READ: &str = "i18n.locale.read";
pub const LOCALE_WRITE: &str = "i18n.locale.write";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetLocaleRequest { pub locale: String }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocaleInfo {
    pub locale: String,
    pub supported_locales: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SettingKey { pub key: String }

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SettingWrite { pub key: String, pub value: Value }

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FetchRequest {
    pub url: String,
    pub method: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub body_base64: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchResponse {
    pub status: u16,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body_base64: String,
}
