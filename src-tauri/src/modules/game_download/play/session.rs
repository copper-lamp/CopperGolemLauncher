//! Google Play account session persisted in the platform secret store.
//!
//! One encrypted JSON blob keeps the AAS token, the minted Play OAuth token and
//! the checked-in device identity together: a partial write would otherwise
//! leave a token bound to a different device id, which Play rejects with an
//! opaque error. The blob carries the device snapshot used at check-in so a
//! restart can keep presenting the same fingerprint.

use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::state::KernelContext;

use super::device::DeviceProfile;

/// Secret-store namespace and entry.
const SECRET_SERVICE: &str = "copper.play";
const SECRET_ACCOUNT: &str = "session";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayAccount {
    pub email: String,
    /// Long-lived token exchanged from the EmbeddedSetup oauth_token.
    pub aas_token: String,
    /// Short-lived Play OAuth token minted with the AAS token.
    pub auth_token: String,
    /// Milliseconds since epoch; 0 means "mint now".
    pub auth_token_expiry: i64,
    /// Hex Android id returned by /checkin (no leading zeros).
    pub gsf_id: String,
    pub checkin_consistency_token: String,
    pub device_config_token: String,
    pub device_fingerprint: String,
    /// Device descriptor used for the check-in; reused so restarts stay stable.
    pub device: Option<DeviceProfile>,
    pub saved_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayAccountStatus {
    pub signed_in: bool,
    pub email: Option<String>,
    pub gsf_id: Option<String>,
}

pub fn load(kernel: &KernelContext) -> Result<Option<PlayAccount>, KernelError> {
    let raw = kernel
        .backends()
        .secret()
        .get(SECRET_SERVICE, SECRET_ACCOUNT)
        .map_err(|error| KernelError::Module(format!("play_secret_unavailable: {error}")))?;
    let Some(raw) = raw else { return Ok(None) };
    match serde_json::from_str::<PlayAccount>(&raw) {
        Ok(account) => Ok(Some(account)),
        // A corrupt blob must surface as "sign in again", not silently look
        // like a signed-out account that keeps failing later.
        Err(error) => Err(KernelError::Module(format!(
            "play_session_corrupted: 会话数据无法解析，请重新登录 Google 账号（{error}）"
        ))),
    }
}

pub fn save(kernel: &KernelContext, account: &PlayAccount) -> Result<(), KernelError> {
    let mut account = account.clone();
    account.saved_at = now_millis();
    let raw = serde_json::to_string(&account)
        .map_err(|error| KernelError::Module(format!("play_session_encode: {error}")))?;
    kernel
        .backends()
        .secret()
        .set(SECRET_SERVICE, SECRET_ACCOUNT, &raw)
        .map_err(|error| KernelError::Module(format!("play_secret_unavailable: {error}")))
}

pub fn clear(kernel: &KernelContext) -> Result<(), KernelError> {
    kernel
        .backends()
        .secret()
        .delete(SECRET_SERVICE, SECRET_ACCOUNT)
        .map_err(|error| KernelError::Module(format!("play_secret_unavailable: {error}")))
}

pub fn status(kernel: &KernelContext) -> Result<PlayAccountStatus, KernelError> {
    let account = load(kernel)?;
    Ok(match account {
        Some(account) => PlayAccountStatus {
            signed_in: true,
            email: Some(account.email.clone()).filter(|value| !value.is_empty()),
            gsf_id: Some(account.gsf_id.clone()).filter(|value| !value.is_empty()),
        },
        None => PlayAccountStatus {
            signed_in: false,
            email: None,
            gsf_id: None,
        },
    })
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}
