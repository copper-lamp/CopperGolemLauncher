//! Google Play (FDFE) protocol over HTTPS.
//!
//! Scope: sign in with the one-time EmbeddedSetup oauth token, check the device
//! in, mint a Play token, read Minecraft's listing and resolve delivery URLs.
//! Everything blocks on network I/O; callers run it on the async runtime.
//!
//! The field numbers below are the wire contract of Play's protobuf responses,
//! not an internal API. They are kept in one place so a schema change is a
//! single-file fix.

use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;

use crate::services::http_client;

use super::device::DeviceProfile;
use super::proto::{Message, Writer};
use super::session::PlayAccount;

pub const PACKAGE_NAME: &str = "com.mojang.minecraftpe";
const BASE: &str = "https://android.clients.google.com";
const FDFE: &str = "https://android.clients.google.com/fdfe";
const GOOGLE_CERT_SHA1: &str = "38918a453d07199354f8b19af05ec6562ced5788";
const PROTOBUF: &str = "application/x-protobuf";
const TOKEN_LIFETIME_FALLBACK_MS: i64 = 50 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayErrorKind {
    Unauthorized,
    NotPurchased,
    NotAvailable,
    Network,
    Server,
    RateLimited,
    Malformed,
    Unsupported,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct PlayError {
    pub kind: PlayErrorKind,
    pub message: String,
}

impl PlayError {
    pub fn new(kind: PlayErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Stable code used by the UI to choose an actionable message.
    pub fn code(&self) -> &'static str {
        match self.kind {
            PlayErrorKind::Unauthorized => "play_unauthorized",
            PlayErrorKind::NotPurchased => "play_not_purchased",
            PlayErrorKind::NotAvailable => "play_not_available",
            PlayErrorKind::Network => "play_network",
            PlayErrorKind::Server => "play_server",
            PlayErrorKind::RateLimited => "play_rate_limited",
            PlayErrorKind::Malformed => "play_malformed",
            PlayErrorKind::Unsupported => "play_unsupported_platform",
            PlayErrorKind::Cancelled => "play_cancelled",
        }
    }
}

impl std::fmt::Display for PlayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message)
    }
}

impl std::error::Error for PlayError {}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppDetails {
    pub package_name: String,
    pub title: String,
    pub version_code: u64,
    pub version_name: String,
    pub download_size: u64,
    pub updated_on: String,
    pub offer_type: u64,
}

#[derive(Debug, Clone)]
pub struct DeliveryFile {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha1: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Delivery {
    pub version_code: u64,
    pub files: Vec<DeliveryFile>,
    pub cookies: Vec<(String, String)>,
}

impl Delivery {
    pub fn cookie_header(&self) -> String {
        self.cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

pub struct PlayClient {
    http: reqwest::Client,
    device: DeviceProfile,
}

impl PlayClient {
    pub fn new(device: DeviceProfile) -> Result<Self, PlayError> {
        let http = http_client::client_builder(Duration::from_secs(40))
            .build()
            .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
        Ok(Self { http, device })
    }

    pub fn device(&self) -> &DeviceProfile {
        &self.device
    }

    /// Raw HTTP client for delivery downloads (cookies/range handled by caller).
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Exchange the EmbeddedSetup `oauth_token` cookie for an AAS token.
    pub async fn sign_in(
        &self,
        email: &str,
        oauth_token: &str,
    ) -> Result<PlayAccount, PlayError> {
        let form = [
            ("lang", self.device.locale.replace('_', "-")),
            (
                "google_play_services_version",
                self.device.gms_version.to_string(),
            ),
            ("sdk_version", self.device.sdk.to_string()),
            ("device_country", self.device.country_code.clone()),
            ("Email", email.to_string()),
            ("service", "ac2dm".to_string()),
            ("get_accountid", "1".to_string()),
            ("ACCESS_TOKEN", "1".to_string()),
            ("callerPkg", "com.google.android.gms".to_string()),
            ("add_account", "1".to_string()),
            ("Token", oauth_token.to_string()),
            ("callerSig", GOOGLE_CERT_SHA1.to_string()),
            ("droidguard_results", "null".to_string()),
        ];
        let request = self
            .http
            .post(format!("{BASE}/auth"))
            .header("app", "com.google.android.gms")
            .header("User-Agent", self.device.auth_user_agent())
            .form(&form);
        let body = self.execute(request, true).await?;
        let values = key_values(&body);
        let aas_token = values.get("Token").cloned().unwrap_or_default();
        if aas_token.is_empty() {
            return Err(PlayError::new(
                PlayErrorKind::Unauthorized,
                "Google 没有返回账户令牌",
            ));
        }
        let account_email = values
            .get("Email")
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_else(|| email.to_string());
        Ok(PlayAccount {
            email: account_email,
            aas_token,
            device: Some(self.device.clone()),
            ..Default::default()
        })
    }

    /// Check in, mint a Play token and upload the device configuration as needed.
    ///
    /// Mutates the account in place; the caller persists it afterwards so a
    /// failure mid-way cannot overwrite a still-valid token with a partial one.
    pub async fn ensure_session(&self, account: &mut PlayAccount) -> Result<(), PlayError> {
        if account.gsf_id.is_empty() || account.device_fingerprint != self.device.fingerprint {
            self.checkin(account).await?;
            account.device_config_token.clear();
        }
        if account.auth_token.is_empty() || crate::modules::game_download::play::session::now_millis() >= account.auth_token_expiry {
            self.mint_auth_token(account).await?;
        }
        if account.device_config_token.is_empty() {
            self.upload_device_config(account).await?;
        }
        account.device = Some(self.device.clone());
        Ok(())
    }

    async fn checkin(&self, account: &mut PlayAccount) -> Result<(), PlayError> {
        let request = self
            .http
            .post(format!("{BASE}/checkin"))
            .header("app", "com.google.android.gms")
            .header("User-Agent", self.device.auth_user_agent())
            .header("Content-Type", "application/x-protobuffer")
            .body(self.device.checkin_request());
        let body = self.execute(request, true).await?;
        let response = Message::parse(&body)
            .map_err(|error| PlayError::new(PlayErrorKind::Malformed, error))?;
        let android_id = response.int64(7);
        if android_id == 0 {
            return Err(PlayError::new(
                PlayErrorKind::Server,
                "Google Play 没有为这台设备注册标识",
            ));
        }
        account.gsf_id = format!("{android_id:x}");
        account.checkin_consistency_token = response.string(12);
        account.device_fingerprint = self.device.fingerprint.clone();
        Ok(())
    }

    async fn mint_auth_token(&self, account: &mut PlayAccount) -> Result<(), PlayError> {
        let sdk = self.device.sdk.to_string();
        let gms = self.device.gms_version.to_string();
        let request = self
            .http
            .post(format!("{BASE}/auth"))
            .query(&[
                ("androidId", account.gsf_id.as_str()),
                ("sdk_version", sdk.as_str()),
                ("Email", account.email.as_str()),
                ("google_play_services_version", gms.as_str()),
                ("device_country", self.device.country_code.as_str()),
                ("lang", self.device.language_code.as_str()),
                ("callerSig", GOOGLE_CERT_SHA1),
                ("app", "com.android.vending"),
                ("client_sig", GOOGLE_CERT_SHA1),
                ("callerPkg", "com.google.android.gms"),
                ("Token", account.aas_token.as_str()),
                ("oauth2_foreground", "1"),
                ("token_request_options", "CAA4AVAB"),
                ("check_email", "1"),
                ("system_partition", "1"),
                ("droidguard_results", "null"),
                (
                    "service",
                    "oauth2:https://www.googleapis.com/auth/googleplay",
                ),
            ])
            .header("app", "com.google.android.gms")
            .header("User-Agent", self.device.auth_user_agent())
            .header("device", account.gsf_id.as_str())
            .body(Vec::new());
        let body = self.execute(request, true).await?;
        let values = key_values(&body);
        let token = values.get("Auth").cloned().unwrap_or_default();
        if token.is_empty() {
            return Err(PlayError::new(
                PlayErrorKind::Unauthorized,
                "Google 没有返回 Play 访问令牌，请重新登录",
            ));
        }
        account.auth_token = token;
        account.auth_token_expiry = token_expiry(&values);
        Ok(())
    }

    async fn upload_device_config(&self, account: &mut PlayAccount) -> Result<(), PlayError> {
        let body = Writer::new()
            .message(1, &self.device.device_configuration())
            .into_bytes();
        for attempt in 0..2 {
            let request = self.sign(
                account,
                self.http
                    .post(format!("{FDFE}/uploadDeviceConfig"))
                    .header("Content-Type", PROTOBUF)
                    .body(body.clone()),
            );
            match self.execute(request, false).await {
                Ok(bytes) => {
                    let payload = payload(&bytes)?;
                    account.device_config_token = payload.message(28).string(1);
                    return Ok(());
                }
                Err(error)
                    if attempt == 0 && error.kind == PlayErrorKind::Unauthorized =>
                {
                    account.auth_token.clear();
                    account.auth_token_expiry = 0;
                    self.mint_auth_token(account).await?;
                }
                Err(error) => return Err(error),
            }
        }
        Err(PlayError::new(
            PlayErrorKind::Unauthorized,
            "上传设备配置失败，请重新登录",
        ))
    }

    async fn purchase(&self, account: &mut PlayAccount, version_code: u64, offer_type: u64) -> String {
        let request = self.http.post(format!("{FDFE}/purchase")).query(&[
            ("ot", offer_type.to_string()),
            ("doc", PACKAGE_NAME.to_string()),
            ("vc", version_code.to_string()),
        ]).body(Vec::new());
        match self.signed(account, request).await {
            Ok(bytes) => payload(&bytes)
                .map(|payload| payload.message(4).string(55))
                .unwrap_or_default(),
            // Paid apps answer /purchase with an error whether or not the
            // account owns them; /delivery below is the authoritative check.
            Err(_) => String::new(),
        }
    }

    pub async fn details(&self, account: &mut PlayAccount) -> Result<AppDetails, PlayError> {
        let request = self
            .http
            .get(format!("{FDFE}/details"))
            .query(&[("doc", PACKAGE_NAME)]);
        let body = self.signed(account, request).await?;
        let payload = payload(&body)?;
        let item = payload.path(&[2, 4]);
        if !item.has(13) {
            return Err(PlayError::new(
                PlayErrorKind::NotAvailable,
                "Google Play 没有该账号可见的 Minecraft 条目",
            ));
        }
        let app = item.path(&[13, 1]);
        let offer_type = item
            .messages(8)
            .first()
            .filter(|offer| offer.has(8))
            .map_or(1, |offer| offer.int64(8));
        Ok(AppDetails {
            package_name: if app.has(14) {
                app.string(14)
            } else {
                PACKAGE_NAME.to_string()
            },
            title: item.string(5),
            version_code: app.int64(3),
            version_name: app.string(4),
            download_size: app.int64(9),
            updated_on: app.string(16),
            offer_type,
        })
    }

    pub async fn delivery(
        &self,
        account: &mut PlayAccount,
        version_code: u64,
        offer_type: u64,
    ) -> Result<Delivery, PlayError> {
        let token = self.purchase(account, version_code, offer_type).await;
        let mut query = vec![
            ("ot", offer_type.to_string()),
            ("doc", PACKAGE_NAME.to_string()),
            ("vc", version_code.to_string()),
        ];
        if !token.is_empty() {
            query.push(("dtok", token));
        }
        let request = self.http.get(format!("{FDFE}/delivery")).query(&query);
        let body = self.signed(account, request).await?;
        let payload = payload(&body)?;
        let response = payload.message(21);
        let status = response.int64_or(1, 1);
        match status {
            1 => {}
            3 => {
                return Err(PlayError::new(
                    PlayErrorKind::NotPurchased,
                    "该 Google 账号尚未购买 Minecraft",
                ))
            }
            other => {
                return Err(PlayError::new(
                    PlayErrorKind::NotAvailable,
                    format!("Google Play 没有为该设备提供此版本（状态 {other}）"),
                ))
            }
        }
        let data = response.message(2);
        let mut delivery = Delivery {
            version_code,
            ..Default::default()
        };
        let base_url = data.string(3);
        if !base_url.is_empty() {
            delivery.files.push(DeliveryFile {
                name: "base".into(),
                url: base_url,
                size: data.int64(1),
                sha1: base64_to_hex(&data.string(2)),
                sha256: base64_to_hex(&data.string(19)),
            });
        }
        for split in data.messages(15) {
            let url = split.string(5);
            if url.is_empty() {
                continue;
            }
            delivery.files.push(DeliveryFile {
                name: split.string(1),
                url,
                size: split.int64(2),
                sha1: base64_to_hex(&split.string(4)),
                sha256: base64_to_hex(&split.string(9)),
            });
        }
        for cookie in data.messages(5) {
            delivery
                .cookies
                .push((cookie.string(1), cookie.string(2)));
        }
        if delivery.files.is_empty() {
            return Err(PlayError::new(
                PlayErrorKind::NotAvailable,
                "Google Play 没有返回可下载的文件",
            ));
        }
        Ok(delivery)
    }

    async fn signed(
        &self,
        account: &mut PlayAccount,
        request: reqwest::RequestBuilder,
    ) -> Result<Vec<u8>, PlayError> {
        self.ensure_session(account).await?;
        let first = request
            .try_clone()
            .ok_or_else(|| PlayError::new(PlayErrorKind::Malformed, "请求无法重试"))?;
        match self.execute(self.sign(account, first), false).await {
            Err(error) if error.kind == PlayErrorKind::Unauthorized => {
                account.auth_token.clear();
                account.auth_token_expiry = 0;
                self.ensure_session(account).await?;
                self.execute(self.sign(account, request), false).await
            }
            other => other,
        }
    }

    fn sign(&self, account: &PlayAccount, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut builder = builder
            .header("Authorization", format!("Bearer {}", account.auth_token))
            .header("User-Agent", self.device.store_user_agent())
            .header("X-DFE-Device-Id", &account.gsf_id)
            .header("Accept-Language", &self.device.language_tag)
            .header("X-DFE-Client-Id", "am-android-google")
            .header("X-DFE-Network-Type", "4")
            .header("X-DFE-Content-Filters", "")
            .header("X-Limit-Ad-Tracking-Enabled", "false")
            .header("X-Ad-Id", "")
            .header("X-DFE-UserLanguages", &self.device.locale)
            .header("X-DFE-Request-Params", "timeoutMs=4000");
        if !account.checkin_consistency_token.is_empty() {
            builder = builder.header(
                "X-DFE-Device-Checkin-Consistency-Token",
                &account.checkin_consistency_token,
            );
        }
        if !account.device_config_token.is_empty() {
            builder = builder.header("X-DFE-Device-Config-Token", &account.device_config_token);
        }
        builder
    }

    async fn execute(
        &self,
        request: reqwest::RequestBuilder,
        is_auth: bool,
    ) -> Result<Vec<u8>, PlayError> {
        let response = request
            .send()
            .await
            .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?;
        let status = response.status();
        let body = response
            .bytes()
            .await
            .map_err(|error| PlayError::new(PlayErrorKind::Network, error.to_string()))?
            .to_vec();
        if status.is_success() {
            return Ok(body);
        }
        let code = status.as_u16();
        let kind = if code == 429 {
            PlayErrorKind::RateLimited
        } else if code >= 500 {
            PlayErrorKind::Server
        } else if code == 401 || (is_auth && code == 403) {
            PlayErrorKind::Unauthorized
        } else if code == 403 {
            PlayErrorKind::NotPurchased
        } else if code == 404 {
            PlayErrorKind::NotAvailable
        } else if is_auth {
            PlayErrorKind::Unauthorized
        } else {
            PlayErrorKind::Network
        };
        Err(PlayError::new(kind, describe_error(&body, code)))
    }
}

fn payload(body: &[u8]) -> Result<Message, PlayError> {
    Message::parse(body)
        .map(|message| message.message(1))
        .map_err(|error| PlayError::new(PlayErrorKind::Malformed, error))
}

fn key_values(body: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(body);
    let mut values = BTreeMap::new();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                values.insert(key.to_string(), value.trim().to_string());
            }
        }
    }
    values
}

fn describe_error(body: &[u8], code: u16) -> String {
    let values = key_values(body);
    if let Some(error) = values.get("Error").filter(|value| !value.is_empty()) {
        return error.clone();
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if !trimmed.is_empty() && trimmed.len() < 200 && trimmed.is_ascii() {
        return trimmed.to_string();
    }
    format!("HTTP {code}")
}

fn token_expiry(values: &BTreeMap<String, String>) -> i64 {
    let now = crate::modules::game_download::play::session::now_millis();
    if let Some(seconds) = values
        .get("ExpiresInDurationSec")
        .and_then(|value| value.parse::<i64>().ok())
    {
        return now + seconds.saturating_mul(1000) - 60_000;
    }
    if let Some(epoch) = values
        .get("Expiry")
        .and_then(|value| value.parse::<i64>().ok())
    {
        return epoch.saturating_mul(1000) - 60_000;
    }
    now + TOKEN_LIFETIME_FALLBACK_MS
}

/// Play sends hashes as URL-safe base64, downloads verify hex.
pub fn base64_to_hex(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let engines = [
        base64::engine::general_purpose::URL_SAFE,
        base64::engine::general_purpose::URL_SAFE_NO_PAD,
        base64::engine::general_purpose::STANDARD,
        base64::engine::general_purpose::STANDARD_NO_PAD,
    ];
    for engine in engines {
        if let Ok(raw) = engine.decode(value) {
            return Some(raw.iter().map(|byte| format!("{byte:02x}")).collect());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_values_parse_auth_text() {
        let values = key_values(b"Token=abc\nEmail=user@example.com\nExpiresInDurationSec=3600\n");
        assert_eq!(values.get("Token").map(String::as_str), Some("abc"));
        assert_eq!(
            values.get("Email").map(String::as_str),
            Some("user@example.com")
        );
        assert_eq!(
            values.get("ExpiresInDurationSec").map(String::as_str),
            Some("3600")
        );
    }

    #[test]
    fn hashes_decode_from_url_safe_base64() {
        // SHA-1 of "abc" = a9993e364706816aba3e25717850c26c9cd0d89d
        let raw = [
            0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78,
            0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
        ];
        let encoded = base64::engine::general_purpose::URL_SAFE.encode(raw);
        assert_eq!(
            base64_to_hex(&encoded).as_deref(),
            Some("a9993e364706816aba3e25717850c26c9cd0d89d")
        );
    }

    #[test]
    fn details_path_matches_the_documented_layout() {
        let app = Writer::new()
            .int64(3, 952_400_001)
            .string(4, "1.21.90.3")
            .int64(9, 819_200_000)
            .string(16, "2026-01-01")
            .string(14, PACKAGE_NAME);
        let offer = Writer::new().int64(8, 1);
        let item = Writer::new()
            .string(5, "Minecraft")
            .message(13, &Writer::new().message(1, &app))
            .message(8, &offer);
        // Full response: field 1 is the payload, 2.4 is the doc block.
        let body = Writer::new().message(
            1,
            &Writer::new().message(2, &Writer::new().message(4, &item)),
        );
        let message = Message::parse(&body.into_bytes()).expect("parse");
        assert_eq!(message.message(1).path(&[2, 4]).string(5), "Minecraft");
        assert_eq!(
            message.message(1).path(&[2, 4, 13, 1]).int64(3),
            952_400_001
        );
    }
}
