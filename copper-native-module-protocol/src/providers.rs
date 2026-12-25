//! Point-to-point native extension provider calls.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CALL: &str = "extensions.call";
pub const DISCOVER: &str = "extensions.discover";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscoverRequest {
    pub namespace: String,
    pub operation: String,
    pub min_version: u32,
    pub max_version: u32,
    pub provider_id: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderMatch {
    pub provider_id: String,
    pub method: String,
    pub version: u32,
}
pub const CALL_CAPABILITY: &str = "extensions.providers.call";
pub const PUBLIC_METHOD_PREFIX: &str = "provider.";
pub const DOWNLOAD_MIRROR_HOOK: &str = "provider.download.v1.chooseMirror";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadMirrorInput { pub url: String }

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadMirrorOutput { pub url: Option<String> }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallRequest {
    pub provider_id: String,
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderInput {
    pub caller_id: String,
    pub params: Value,
}
