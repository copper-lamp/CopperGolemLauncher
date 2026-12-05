//! Minecraft Bedrock 完整认证链。
//!
//! 从一次 MSA 授权结果出发，依次取得：
//!
//! 1. Xbox Live 用户票据（`user.auth.xboxlive.com`）；
//! 2. 三个 RelyingParty 的 XSTS 票据：Xbox Live、PlayFab、Realms；
//! 3. PlayFab 会话（尽力而为，失败只影响服务端功能，不阻断启动）；
//! 4. Minecraft 多人游戏证书链（用于确认账户确实拥有游戏）。
//!
//! 产出的 [`BedrockAuth`] 整体以 JSON 存进系统安全存储（Android Keystore /
//! Windows Credential Manager），由 [`crate::services::xal_export`] 转成游戏
//! 可识别的 XAL 文件。**不落明文磁盘、不进数据库**。
//!
//! 关于 Minecraft 证书链：这里用一次性生成的 P-384 公钥向官方接口换取证书链，
//! 目的是确认账户具备游戏资格并把 `xuid` / 玩家名取回来。游戏启动时的 XAL
//! 会用宿主设备密钥重新走一遍同一条链接，因此这里生成的私钥不参与后续启动，
//! 只在本次认证过程中使用。

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::KernelError;

/// Microsoft 公共客户端 ID（Minecraft: Bedrock Android）。
pub const MS_CLIENT_ID: &str = "0000000048183522";
/// 设备码与令牌都用 Live Connect 端点。
///
/// `MS_CLIENT_ID` 是 Microsoft 账户（MSA）公共客户端，不是 Azure AD 应用：
/// 把它发到 `login.microsoftonline.com/consumers/oauth2/v2.0/devicecode` 会得到
/// HTTP 400（unauthorized_client）。Bedrock 的社区登录一直走 `login.live.com`
/// 的 OAuth 设备码端点，刷新令牌也只在同一环境有效。
pub const MSA_DEVICE_CODE_URL: &str = "https://login.live.com/oauth20_connect.srf";
pub const MSA_TOKEN_URL: &str = "https://login.live.com/oauth20_token.srf";
/// Live Connect 的 Xbox Live 作用域；换取到的 access_token 可作 XBL 的 `d=` 票据。
pub const MSA_SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";
pub const XBOX_AUTH_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
pub const XSTS_AUTH_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
pub const PLAYFAB_LOGIN_URL: &str =
    "https://b980a380.minecraft.playfabapi.com/Client/LoginWithXbox";
pub const MINECRAFT_AUTH_URL: &str = "https://multiplayer.minecraft.net/authentication";

pub const RELYING_PARTY_XBOX: &str = "http://xboxlive.com";
pub const RELYING_PARTY_PLAYFAB: &str = "https://b980a380.minecraft.playfabapi.com/";
pub const RELYING_PARTY_REALMS: &str = "https://pocket.realms.minecraft.net/";

/// 刷新提前量：票据剩余有效期不足 5 分钟即视为需要刷新，避免启动到一半过期。
pub const REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// MSA 令牌。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsaCredentials {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix 毫秒。
    pub expires_at_ms: i64,
    /// Microsoft 账户对象 ID（XAL 的 `user_id`）。缺失时回退为 XUID。
    pub user_id: String,
}

/// Xbox / XSTS 票据。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XboxTicket {
    pub token: String,
    /// 用户的私有化哈希，构造 `XBL3.0 x=<uhs>;<token>` 时需要。
    pub uhs: String,
    #[serde(default)]
    pub xuid: Option<String>,
    #[serde(default)]
    pub gamertag: Option<String>,
    /// Unix 毫秒。
    pub expires_at_ms: i64,
}

/// PlayFab 会话（可选，仅用于记录）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayFabSession {
    pub session_ticket: String,
    #[serde(default)]
    pub entity_token: String,
    /// 0 表示服务端未给出可解析的过期时间；调用方不得据此判断有效性。
    #[serde(default)]
    pub expires_at_ms: i64,
}

/// 一个账户的完整认证产物。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BedrockAuth {
    pub msa: MsaCredentials,
    pub xbl_user: XboxTicket,
    pub xsts_live: XboxTicket,
    pub xsts_playfab: XboxTicket,
    pub xsts_realms: XboxTicket,
    #[serde(default)]
    pub playfab: Option<PlayFabSession>,
    /// Minecraft 多人游戏证书链。
    #[serde(default)]
    pub mc_chain: Vec<String>,
    #[serde(default)]
    pub mc_identity_public_key: String,
    pub updated_at_ms: i64,
}

impl BedrockAuth {
    /// 是否需要在启动前刷新。
    ///
    /// MSA 或任一 XSTS 票据进入刷新提前量即返回 true；PlayFab 会话不参与判定
    /// （它只影响服务端接口，游戏登录不依赖）。
    pub fn needs_refresh(&self, now: i64) -> bool {
        let deadline = now + REFRESH_MARGIN_MS;
        self.msa.expires_at_ms <= deadline
            || self.xsts_live.expires_at_ms <= deadline
            || self.xsts_playfab.expires_at_ms <= deadline
            || self.xsts_realms.expires_at_ms <= deadline
    }

    /// 票据是否仍能支撑一次离线上启动。
    pub fn can_launch_offline(&self, now: i64) -> bool {
        self.msa.expires_at_ms > now && self.xsts_live.expires_at_ms > now
    }

    /// 玩家可读身份。
    pub fn identity(&self) -> (Option<String>, String) {
        (
            self.xsts_live.xuid.clone(),
            self.xsts_live
                .gamertag
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "玩家".to_string()),
        )
    }
}

/// 使用 refresh_token 换一张新的 MSA access_token。
pub async fn refresh_msa(
    client: &Client,
    refresh_token: &str,
) -> Result<MsaCredentials, KernelError> {
    let resp = client
        .post(MSA_TOKEN_URL)
        .form(&[
            ("client_id", MS_CLIENT_ID),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("scope", MSA_SCOPE),
        ])
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;

    let access_token = resp
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| KernelError::Account("刷新令牌响应缺少 access_token".into()))?
        .to_string();
    let refresh_token = resp
        .get("refresh_token")
        .and_then(Value::as_str)
        .unwrap_or(refresh_token)
        .to_string();
    let expires_in = resp
        .get("expires_in")
        .and_then(Value::as_i64)
        .unwrap_or(3600)
        .max(60);
    // Live Connect 不返回 id_token，只返回 PUID（`user_id`）；优先用 oid，
    // 没有时退回 PUID，作为 XAL 的稳定账户标识。
    let user_id = resp
        .get("id_token")
        .and_then(Value::as_str)
        .and_then(|token| jwt_claim(token, "oid").or_else(|| jwt_claim(token, "sub")))
        .or_else(|| {
            resp.get("user_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();

    Ok(MsaCredentials {
        access_token,
        refresh_token,
        expires_at_ms: now_ms() + expires_in * 1000,
        user_id,
    })
}

/// 走完整认证链。
///
/// `msa_user_id` 为设备码登录返回的账户对象 ID；为空时回退为 XSTS 的 XUID，
/// 保证 XAL 文件内部（`user_id` / `msUserId` / 目录名）始终一致。
pub async fn complete(
    client: &Client,
    msa: MsaCredentials,
    msa_user_id: Option<String>,
) -> Result<BedrockAuth, KernelError> {
    let xbl_user = authenticate_xbox(client, &msa.access_token).await?;
    let xsts_live = authorize_xsts(client, &xbl_user.token, RELYING_PARTY_XBOX).await?;
    let xsts_playfab = authorize_xsts(client, &xbl_user.token, RELYING_PARTY_PLAYFAB).await?;
    let xsts_realms = authorize_xsts(client, &xbl_user.token, RELYING_PARTY_REALMS).await?;

    let (xuid, _gamertag) = identity_from_ticket(&xsts_live);
    let user_id = msa_user_id
        .filter(|value| !value.trim().is_empty())
        .or_else(|| Some(msa.user_id.clone()).filter(|value| !value.trim().is_empty()))
        .or_else(|| xuid.clone())
        .ok_or_else(|| {
            KernelError::Account("Microsoft 与 Xbox 都没有返回账户标识，无法保存凭证".into())
        })?;

    let (mc_chain, mc_identity_public_key) =
        fetch_minecraft_chain(client, &xsts_live).await?;
    let playfab = login_playfab(client, &xsts_playfab).await;

    Ok(BedrockAuth {
        msa: MsaCredentials {
            user_id,
            ..msa
        },
        xbl_user,
        xsts_live,
        xsts_playfab,
        xsts_realms,
        playfab,
        mc_chain,
        mc_identity_public_key,
        updated_at_ms: now_ms(),
    })
}

/// 用 refresh_token 刷新整条链。
pub async fn refresh(client: &Client, existing: &BedrockAuth) -> Result<BedrockAuth, KernelError> {
    let msa = refresh_msa(client, &existing.msa.refresh_token).await?;
    // 刷新响应通常不带 id_token 的 oid；沿用既有 user_id，保持 XAL 目录稳定。
    let user_id = if msa.user_id.trim().is_empty() {
        Some(existing.msa.user_id.clone())
    } else {
        Some(msa.user_id.clone())
    };
    complete(client, msa, user_id).await
}

/// Xbox Live 用户认证。
async fn authenticate_xbox(client: &Client, msa_access: &str) -> Result<XboxTicket, KernelError> {
    let resp = client
        .post(XBOX_AUTH_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={msa_access}"),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        }))
        .send()
        .await?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(KernelError::Account(format!(
            "Xbox Live 用户认证失败（{status}）：{}",
            body.chars().take(300).collect::<String>()
        )));
    }
    let value: Value = serde_json::from_str(&body)
        .map_err(|e| KernelError::Account(format!("Xbox Live 响应不是 JSON: {e}")))?;
    let token = value
        .get("Token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| KernelError::Account("Xbox Live 响应缺少 Token".into()))?
        .to_string();
    let display = value
        .get("DisplayClaims")
        .and_then(|claims| claims.get("xui"))
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    Ok(XboxTicket {
        token: token.clone(),
        uhs: claim(display, "uhs").unwrap_or_default(),
        xuid: claim(display, "xid"),
        gamertag: claim(display, "gtg").or_else(|| claim(display, "gt")),
        expires_at_ms: jwt_exp_ms(&token).unwrap_or_else(|| now_ms() + 12 * 60 * 60 * 1000),
    })
}

/// XSTS 授权。
async fn authorize_xsts(
    client: &Client,
    xbl_token: &str,
    relying_party: &str,
) -> Result<XboxTicket, KernelError> {
    let resp = client
        .post(XSTS_AUTH_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": {
                "SandboxId": "RETAIL",
                "UserTokens": [xbl_token],
            },
            "RelyingParty": relying_party,
            "TokenType": "JWT",
        }))
        .send()
        .await?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(KernelError::Account(format!(
            "XSTS 授权失败（{status}）：{}",
            body.chars().take(300).collect::<String>()
        )));
    }
    let value: Value = serde_json::from_str(&body)
        .map_err(|e| KernelError::Account(format!("XSTS 响应不是 JSON: {e}")))?;
    let token = value
        .get("Token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| KernelError::Account("XSTS 响应缺少 Token".into()))?
        .to_string();
    let display = value
        .get("DisplayClaims")
        .and_then(|claims| claims.get("xui"))
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    Ok(XboxTicket {
        token: token.clone(),
        uhs: claim(display, "uhs").unwrap_or_default(),
        xuid: claim(display, "xid"),
        gamertag: claim(display, "gtg").or_else(|| claim(display, "gt")),
        expires_at_ms: jwt_exp_ms(&token).unwrap_or_else(|| now_ms() + 12 * 60 * 60 * 1000),
    })
}

/// 用一次性 P-384 公钥向官方接口换取 Minecraft 证书链。
///
/// 这一步同时充当「账户是否拥有游戏」的校验：没有资格的账户在这里会被拒绝，
/// 而不是等到进入游戏后弹一个玩家看不懂的购买提示。
async fn fetch_minecraft_chain(
    client: &Client,
    xsts: &XboxTicket,
) -> Result<(Vec<String>, String), KernelError> {
    let public_key = generate_identity_public_key()?;
    if xsts.uhs.is_empty() {
        return Err(KernelError::Account(
            "XSTS 响应缺少用户哈希（uhs），无法申请 Minecraft 证书".into(),
        ));
    }
    let resp = client
        .post(MINECRAFT_AUTH_URL)
        .header(
            "Authorization",
            format!("XBL3.0 x={};{}", xsts.uhs, xsts.token),
        )
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({ "identityPublicKey": public_key }))
        .send()
        .await?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(KernelError::Account(format!(
            "Minecraft 证书链申请失败（{status}），请确认该账户已购买 Minecraft: Bedrock Edition：{}",
            body.chars().take(300).collect::<String>()
        )));
    }
    let value: Value = serde_json::from_str(&body)
        .map_err(|e| KernelError::Account(format!("Minecraft 认证响应不是 JSON: {e}")))?;
    let chain = value
        .get("chain")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if chain.is_empty() {
        return Err(KernelError::Account("Minecraft 认证响应缺少证书链".into()));
    }
    Ok((chain, public_key))
}

/// 生成 P-384 公钥（X.509 SubjectPublicKeyInfo DER 的标准 Base64）。
fn generate_identity_public_key() -> Result<String, KernelError> {
    use openssl::ec::{EcGroup, EcKey};
    use openssl::nid::Nid;
    use openssl::pkey::PKey;

    let group = EcGroup::from_curve_name(Nid::SECP384R1)
        .map_err(|e| KernelError::Account(format!("创建 P-384 曲线失败: {e}")))?;
    let key = EcKey::generate(&group)
        .map_err(|e| KernelError::Account(format!("生成设备密钥失败: {e}")))?;
    let pkey =
        PKey::from_ec_key(key).map_err(|e| KernelError::Account(format!("包装设备密钥失败: {e}")))?;
    let der = pkey
        .public_key_to_der()
        .map_err(|e| KernelError::Account(format!("导出设备公钥失败: {e}")))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(der))
}

/// PlayFab 登录（尽力而为）。
///
/// XAL 的启动链路不需要它；失败只记日志并返回 None，避免一个服务端接口
/// 把整个账号登录阻断。
async fn login_playfab(client: &Client, xsts: &XboxTicket) -> Option<PlayFabSession> {
    if xsts.uhs.is_empty() || xsts.token.is_empty() {
        return None;
    }
    let resp = client
        .post(PLAYFAB_LOGIN_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({
            "XboxToken": format!("XBL3.0 x={};{}", xsts.uhs, xsts.token),
            "CreateAccount": false,
            "InfoRequestParameters": {
                "GetUserAccountInfo": false,
                "GetUserInventory": false,
                "GetPlayerProfile": false,
                "GetUserData": false,
                "GetUserReadOnlyData": false,
                "GetUserVirtualCurrency": false,
                "GetCharacterInventories": false,
                "GetCharacterList": false,
                "GetTitleData": false,
                "GetUserStatistics": false,
            },
        }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        log::warn!("[bedrock_auth] PlayFab 登录失败（不影响启动）: {}", resp.status());
        return None;
    }
    let value: Value = resp.json().await.ok()?;
    let data = value.get("data")?;
    let session_ticket = data.get("SessionTicket").and_then(Value::as_str)?.to_string();
    let entity_token = data
        .get("EntityToken")
        .and_then(|token| token.get("EntityToken"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some(PlayFabSession {
        session_ticket,
        entity_token,
        expires_at_ms: 0,
    })
}

fn identity_from_ticket(ticket: &XboxTicket) -> (Option<String>, String) {
    let gamertag = ticket
        .gamertag
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "玩家".to_string());
    (ticket.xuid.clone(), gamertag)
}

fn claim(display: Option<&Value>, key: &str) -> Option<String> {
    display
        .and_then(|item| item.get(key))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// 解析 JWT 的 payload（不校验签名，仅读取声明）。
fn jwt_payload(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn jwt_claim(token: &str, key: &str) -> Option<String> {
    jwt_payload(token)?
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// JWT 的 `exp`（秒）转 Unix 毫秒。
fn jwt_exp_ms(token: &str) -> Option<i64> {
    jwt_payload(token)?
        .get("exp")
        .and_then(Value::as_i64)
        .map(|seconds| seconds * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：MSA 公共客户端必须走 Live Connect，否则设备码接口返回 HTTP 400。
    #[test]
    fn msa_endpoints_use_live_connect() {
        assert!(MSA_DEVICE_CODE_URL.starts_with("https://login.live.com/"));
        assert!(MSA_TOKEN_URL.starts_with("https://login.live.com/"));
        assert_eq!(MSA_SCOPE, "service::user.auth.xboxlive.com::MBI_SSL");
    }

    fn ticket(expires_at_ms: i64) -> XboxTicket {
        XboxTicket {
            token: "t".into(),
            uhs: "u".into(),
            xuid: Some("1".into()),
            gamertag: Some("Steve".into()),
            expires_at_ms,
        }
    }

    fn auth(msa_exp: i64, xsts_exp: i64) -> BedrockAuth {
        BedrockAuth {
            msa: MsaCredentials {
                access_token: "a".into(),
                refresh_token: "r".into(),
                expires_at_ms: msa_exp,
                user_id: "oid".into(),
            },
            xbl_user: ticket(xsts_exp),
            xsts_live: ticket(xsts_exp),
            xsts_playfab: ticket(xsts_exp),
            xsts_realms: ticket(xsts_exp),
            playfab: None,
            mc_chain: vec!["chain".into()],
            mc_identity_public_key: "key".into(),
            updated_at_ms: 0,
        }
    }

    #[test]
    fn needs_refresh_uses_margin() {
        let now = 1_000_000;
        assert!(!auth(now + REFRESH_MARGIN_MS + 1, now + REFRESH_MARGIN_MS + 1).needs_refresh(now));
        assert!(auth(now + REFRESH_MARGIN_MS, now + REFRESH_MARGIN_MS + 1).needs_refresh(now));
        assert!(auth(now + REFRESH_MARGIN_MS + 1, now + 1).needs_refresh(now));
    }

    #[test]
    fn offline_launch_requires_live_tokens() {
        let now = 1_000_000;
        assert!(auth(now + 1, now + 1).can_launch_offline(now));
        assert!(!auth(now, now + 1).can_launch_offline(now));
        assert!(!auth(now + 1, now).can_launch_offline(now));
    }

    #[test]
    fn jwt_exp_is_read_from_payload() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"exp":1700000000,"oid":"abc"}"#);
        let token = format!("h.{payload}.s");
        assert_eq!(jwt_exp_ms(&token), Some(1_700_000_000_000));
        assert_eq!(jwt_claim(&token, "oid").as_deref(), Some("abc"));
        assert_eq!(jwt_claim(&token, "sub"), None);
    }

    #[test]
    fn identity_prefers_gamertag_and_falls_back() {
        let mut value = ticket(0);
        assert_eq!(
            identity_from_ticket(&value),
            (Some("1".into()), "Steve".into())
        );
        value.gamertag = Some("   ".into());
        assert_eq!(identity_from_ticket(&value).1, "玩家");
    }
}
