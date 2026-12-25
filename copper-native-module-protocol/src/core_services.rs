//! Native extension settings and HTTP request DTOs.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SETTINGS_READ: &str = "settings.own.read";
pub const SETTINGS_WRITE: &str = "settings.own.write";
pub const NETWORK: &str = "net.http";
pub const OBSERVE: &str = "events.observe";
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
pub const NET_FETCH: &str = "net.fetch";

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
