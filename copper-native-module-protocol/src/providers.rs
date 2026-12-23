//! Point-to-point native extension provider calls.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CALL: &str = "extensions.call";
pub const CALL_CAPABILITY: &str = "extensions.providers.call";
pub const PUBLIC_METHOD_PREFIX: &str = "provider.";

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
