//! 把内核持有的认证产物写成 Minecraft 可识别的 XAL 凭证。
//!
//! 目录固定为 `<filesDir>/xal`（Android 应用私有目录），文件格式是游戏 XAL
//! 组件的读取契约：
//!
//! ```text
//! xal/
//!   Xal.Accounts.json
//!   <b64url(msUserId)>/
//!     Xal.1739947436.Production.Default.json
//!     Xal.1739947436.Production.Msa.<b64url>.json
//!     Xal.1739947436.Production.RETAIL.User.<b64url>.json
//!     Xal.Production.RETAIL.DeviceIdentity.json
//!   .copper-managed.json   // 本启动器接管标记
//!   .copper-device.json    // 设备标识（宿主据此生成密钥对）
//! ```
//!
//! 所有写入先落临时文件再原子 `rename`：游戏与启动器的准备进程可能并发读，
//! 半截 JSON 会让 XAL 直接判定凭证损坏。切换账户时先写新账户目录、再改
//! `Xal.Accounts.json` 的 `active`、最后写接管标记，任何一步失败都不会留下
//! 「标记为受管但凭证缺失」的组合。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::KernelError;
use crate::services::bedrock_auth::{now_ms, BedrockAuth, XboxTicket};

/// 游戏 XAL 使用的 Title ID。
pub const XAL_TITLE_ID: &str = "1739947436";
/// 接管标记：存在即表示凭证由启动器管理。
pub const MANAGED_MARKER: &str = ".copper-managed.json";
/// 设备标识文件。
pub const DEVICE_FILE: &str = ".copper-device.json";

/// 写入 `Xal.Accounts.json` 的一条账户公开信息。
#[derive(Debug, Clone)]
pub struct XalAccountEntry {
    pub local_id: String,
    pub msa_user_id: String,
    pub gamertag: String,
    pub xuid: Option<String>,
    pub avatar_url: Option<String>,
    pub active: bool,
}

/// XAL 根目录（`<filesDir>/xal`）。
pub fn xal_root(launcher_root: &Path) -> PathBuf {
    launcher_root.join("xal")
}

/// 读取（必要时创建）稳定的设备标识。
///
/// 设备标识必须跨启动稳定：游戏用它匹配设备密钥对，变化会导致已登录的
/// 凭证被判定为来自另一台设备。
pub fn ensure_device_id(root: &Path) -> Result<String, KernelError> {
    let path = root.join(DEVICE_FILE);
    if let Ok(raw) = std::fs::read(&path) {
        if let Ok(value) = serde_json::from_slice::<Value>(&raw) {
            if let Some(id) = value.get("id").and_then(Value::as_str) {
                if !id.trim().is_empty() {
                    return Ok(id.to_string());
                }
            }
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    write_atomic(&path, &serde_json::to_vec_pretty(&json!({ "id": id }))?)?;
    Ok(id)
}

/// 是否处于启动器接管状态。
pub fn is_managed(root: &Path) -> bool {
    root.join(MANAGED_MARKER).is_file()
}

/// 关闭启动器托管：只删除标记，保留游戏自身写入的登录数据。
pub fn clear_managed(root: &Path) -> Result<(), KernelError> {
    match std::fs::remove_file(root.join(MANAGED_MARKER)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// 读取游戏可能已经轮换后的 refresh_token。
///
/// 游戏启动后 XAL 会刷新并改写 `Msa.*.json`。启动器下一次导出前必须回读它，
/// 否则用旧令牌覆盖会把游戏刚换来的新令牌冲掉，下一次刷新必然失败。
pub fn read_back_refresh_token(root: &Path, msa_user_id: &str) -> Option<String> {
    let b64 = encode_user_id(msa_user_id);
    let path = root
        .join(&b64)
        .join(format!("Xal.{XAL_TITLE_ID}.Production.Msa.{b64}.json"));
    let raw = std::fs::read(path).ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    if value.get("user_id").and_then(Value::as_str) != Some(msa_user_id) {
        return None;
    }
    value
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|token| !token.is_empty())
}

/// 删除某个账户的 XAL 目录。
pub fn remove_account(root: &Path, msa_user_id: &str) {
    let dir = root.join(encode_user_id(msa_user_id));
    let _ = std::fs::remove_dir_all(dir);
}

/// 票据在导出时是否仍然可用。
///
/// XAL 读到过期票据不会「忽略这一条」，而是把整份 User 文件判为不可用：
/// 游戏表现为静默登录失败，且 26.60 起会超时后直接抛网络错误，而不是像旧版本
/// 那样一直重试。因此过期的票据必须**不写进文件**，而不是照写。
fn ticket_is_valid(ticket: &XboxTicket, now: i64) -> bool {
    !ticket.token.trim().is_empty() && ticket.expires_at_ms > now
}

/// 导出活动账户凭证，并刷新 `Xal.Accounts.json`。
pub fn export(
    root: &Path,
    auth: &BedrockAuth,
    accounts: &[XalAccountEntry],
) -> Result<(), KernelError> {
    let active = accounts
        .iter()
        .find(|account| account.active)
        .ok_or_else(|| KernelError::Account("没有当前启动账户，无法导出凭证".into()))?;
    if active.msa_user_id.trim().is_empty() {
        return Err(KernelError::Account(
            "当前账户缺少 Microsoft 账户标识，无法导出凭证".into(),
        ));
    }

    // 导出前校验：MSA 与 Xbox Live 票据是游戏登录的最低要求，缺一不可。
    // 过期时宁可让启动失败并给出可读原因，也不要把坏凭证写进游戏目录——
    // 后者只会让游戏在登录阶段无声失败，用户拿不到任何线索。
    let now = now_ms();
    if auth.msa.access_token.trim().is_empty() || auth.msa.expires_at_ms <= now {
        return Err(KernelError::Account(
            "Microsoft 凭证已过期，无法导出；请重新登录账户".into(),
        ));
    }
    if !ticket_is_valid(&auth.xsts_live, now) {
        return Err(KernelError::Account(
            "Xbox Live 票据已过期，无法导出；请重新登录账户".into(),
        ));
    }

    let device_id = ensure_device_id(root)?;
    let b64 = encode_user_id(&active.msa_user_id);
    let user_dir = root.join(&b64);
    std::fs::create_dir_all(&user_dir)?;
    restrict_permissions(&user_dir, true);

    write_json(
        &user_dir.join(format!("Xal.{XAL_TITLE_ID}.Production.Default.json")),
        &json!({ "default": active.msa_user_id }),
    )?;
    write_json(
        &user_dir.join(format!("Xal.{XAL_TITLE_ID}.Production.Msa.{b64}.json")),
        &msa_document(auth, &active.msa_user_id),
    )?;
    let user_document = user_document(auth, &active.msa_user_id, &device_id, now);
    let written = user_document
        .get("tokens")
        .and_then(Value::as_array)
        .map(|tokens| tokens.len())
        .unwrap_or(0);
    log::info!(
        "[xal] 导出凭证完成：root={} msa_exp={} tokens={}",
        root.display(),
        auth.msa.expires_at_ms,
        written
    );
    write_json(
        &user_dir.join(format!("Xal.{XAL_TITLE_ID}.Production.RETAIL.User.{b64}.json")),
        &user_document,
    )?;
    write_json(
        &user_dir.join("Xal.Production.RETAIL.DeviceIdentity.json"),
        &json!({ "Id": format!("{{{device_id}}}"), "Key": "Serialized to SharedPreferences" }),
    )?;

    // 账户列表最后写：它决定游戏去哪个目录找凭证。
    write_json(&root.join("Xal.Accounts.json"), &accounts_document(accounts))?;
    write_json(
        &root.join(MANAGED_MARKER),
        &json!({
            "accountId": active.local_id,
            "deviceId": device_id,
            "exportedAt": now_ms(),
        }),
    )?;
    Ok(())
}

fn accounts_document(accounts: &[XalAccountEntry]) -> Value {
    Value::Array(
        accounts
            .iter()
            .map(|account| {
                json!({
                    "id": account.local_id,
                    "msUserId": account.msa_user_id,
                    "xboxGamertag": account.gamertag,
                    "minecraftUsername": account.gamertag,
                    "xuid": account.xuid.clone().unwrap_or_default(),
                    "xboxAvatarUrl": account.avatar_url.clone().unwrap_or_default(),
                    "lastUpdated": now_ms(),
                    "active": account.active,
                })
            })
            .collect(),
    )
}

fn msa_document(auth: &BedrockAuth, msa_user_id: &str) -> Value {
    json!({
        // 与账号目录和 Default 文件保持一致；刷新响应可能返回另一种身份标识。
        "user_id": msa_user_id,
        "refresh_token": auth.msa.refresh_token,
        "foci": "",
        "access_tokens": [{
            "access_token": format!("t={}", auth.msa.access_token),
            "xal_expires": format_utc_ms(auth.msa.expires_at_ms),
            "scopes": "service::user.auth.xboxlive.com::mbi_ssl",
        }],
    })
}

fn user_document(auth: &BedrockAuth, msa_user_id: &str, device_id: &str, now: i64) -> Value {
    // 只写仍然有效的票据：过期的条目会让 XAL 判定整份凭证不可用。
    // PlayFab / Realms / 用户票据过期时直接省略，游戏会用自己的 MSA 令牌重取。
    let mut tokens = Vec::new();
    for (identity_type, relying_party, ticket) in [
        ("Xtoken", "http://xboxlive.com", &auth.xsts_live),
        (
            "Xtoken",
            "https://b980a380.minecraft.playfabapi.com/",
            &auth.xsts_playfab,
        ),
        (
            "Xtoken",
            "https://pocket.realms.minecraft.net/",
            &auth.xsts_realms,
        ),
        ("Utoken", "http://auth.xboxlive.com", &auth.xbl_user),
    ] {
        if ticket_is_valid(ticket, now) {
            tokens.push(token_envelope(identity_type, relying_party, msa_user_id, ticket, now));
        } else {
            log::warn!(
                "[xal] 跳过已过期票据：rp={relying_party} expires_at={}",
                ticket.expires_at_ms
            );
        }
    }
    json!({
        "deviceId": format!("{{{device_id}}}"),
        "tokens": tokens,
    })
}

fn token_envelope(
    identity_type: &str,
    relying_party: &str,
    msa_user_id: &str,
    ticket: &XboxTicket,
    now: i64,
) -> Value {
    let xuid = ticket.xuid.clone().unwrap_or_default();
    let gamertag = ticket.gamertag.clone().unwrap_or_default();
    // 优先用 Xbox/XSTS 响应里的真实时间。JWE 票据解析不到 exp 时，
    // expires_at_ms 只是本地估算；若继续用 expires_at_ms - 8h 伪造
    // IssueInstant，它会落到未来，严格的 XAL 会判为尚未生效。
    let not_after = ticket
        .not_after
        .clone()
        .unwrap_or_else(|| format_utc_ms(ticket.expires_at_ms));
    let issue_instant = ticket.issue_instant.clone().unwrap_or_else(|| {
        // 旧凭证没有真实签发时间：用估算再夹到“现在之前”，
        // 绝不能因为本地估算把 IssueInstant 写到未来。
        format_utc_ms((ticket.expires_at_ms - 8 * 60 * 60 * 1000).min(now - 60_000))
    });
    json!({
        "MsaUserId": msa_user_id,
        "HasSignInDisplayClaims": true,
        "IdentityType": identity_type,
        "Environment": "Production",
        "Sandbox": "RETAIL",
        "TokenType": "JWT",
        "RelyingParty": relying_party,
        "SubRelyingParty": "",
        "TokenData": {
            "Token": ticket.token,
            "NotAfter": not_after,
            "IssueInstant": issue_instant,
            "ClientAttested": false,
            "DisplayClaims": {
                "xui": [{
                    "uhs": ticket.uhs,
                    "gtg": gamertag,
                    "mgt": "",
                    "mgs": "",
                    "umg": "",
                    "xid": xuid,
                    "agg": "",
                    "prv": "",
                    "usr": "",
                    "uer": "",
                    "utr": "",
                }],
            },
        },
    })
}

/// Base64url（无填充）编码 MSA 用户 ID。
fn encode_user_id(user_id: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(user_id.as_bytes())
}

fn write_json(path: &Path, value: &Value) -> Result<(), KernelError> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic(path, &bytes)
}

/// 临时文件 + 原子重命名。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), KernelError> {
    let parent = path
        .parent()
        .ok_or_else(|| KernelError::Config("凭证文件没有父目录".into()))?;
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "xal".into()),
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&temp, bytes)?;
    restrict_permissions(&temp, false);
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_permissions(path: &Path, directory: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if directory { 0o700 } else { 0o600 };
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path, _directory: bool) {}

/// Unix 毫秒 → `yyyy-MM-ddTHH:mm:ss.SSSZ`（UTC）。
///
/// 只用于 XAL 的时间字段；不引入日期库，避免为一个格式多背一份依赖。
fn format_utc_ms(millis: i64) -> String {
    let millis = millis.max(0);
    let total_seconds = millis / 1000;
    let days = total_seconds.div_euclid(86_400);
    let seconds_of_day = total_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        millis % 1000
    )
}

/// 由「1970-01-01 起的天数」还原公历年月日（Howard Hinnant 算法）。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_auth() -> BedrockAuth {
        let ticket = XboxTicket {
            token: "token".into(),
            uhs: "uhs".into(),
            xuid: Some("2535".into()),
            gamertag: Some("Steve".into()),
            issue_instant: None,
            not_after: None,
            expires_at_ms: now_ms() + 3_600_000,
        };
        BedrockAuth {
            msa: crate::services::bedrock_auth::MsaCredentials {
                access_token: "access".into(),
                refresh_token: "refresh".into(),
                expires_at_ms: now_ms() + 3_600_000,
                user_id: "msa-user".into(),
            },
            xbl_user: ticket.clone(),
            xsts_live: ticket.clone(),
            xsts_playfab: ticket.clone(),
            xsts_realms: ticket,
            playfab: None,
            mc_chain: vec!["chain".into()],
            mc_identity_public_key: "key".into(),
            updated_at_ms: 0,
        }
    }

    fn sample_accounts() -> Vec<XalAccountEntry> {
        vec![XalAccountEntry {
            local_id: "local".into(),
            msa_user_id: "msa-user".into(),
            gamertag: "Steve".into(),
            xuid: Some("2535".into()),
            avatar_url: None,
            active: true,
        }]
    }

    #[test]
    fn user_id_encoding_is_url_safe_without_padding() {
        assert_eq!(encode_user_id("msa-user"), "bXNhLXVzZXI");
    }

    #[test]
    fn utc_format_matches_iso8601() {
        assert_eq!(format_utc_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_utc_ms(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }

    #[test]
    fn export_writes_contract_files_and_marker() {
        let root = std::env::temp_dir().join(format!("copper_xal_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let auth = sample_auth();
        export(&root, &auth, &sample_accounts()).unwrap();

        assert!(is_managed(&root));
        let accounts: Value =
            serde_json::from_slice(&std::fs::read(root.join("Xal.Accounts.json")).unwrap()).unwrap();
        assert_eq!(accounts[0]["msUserId"], "msa-user");
        assert_eq!(accounts[0]["active"], true);

        let b64 = encode_user_id("msa-user");
        let user_dir = root.join(&b64);
        assert!(user_dir
            .join(format!("Xal.{XAL_TITLE_ID}.Production.Default.json"))
            .is_file());
        let user: Value = serde_json::from_slice(
            &std::fs::read(
                user_dir.join(format!(
                    "Xal.{XAL_TITLE_ID}.Production.RETAIL.User.{b64}.json"
                )),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(user["deviceId"].as_str().unwrap().starts_with('{'), true);
        assert_eq!(user["tokens"].as_array().unwrap().len(), 4);

        assert_eq!(
            read_back_refresh_token(&root, "msa-user").as_deref(),
            Some("refresh")
        );

        clear_managed(&root).unwrap();
        assert!(!is_managed(&root));
        remove_account(&root, "msa-user");
        assert!(!user_dir.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归：过期的 PlayFab / Realms / 用户票据不得写进 User 文件。
    ///
    /// XAL 读到过期条目会把整份凭证判为不可用，游戏表现为静默登录失败；
    /// 26.60 起还会超时后直接抛网络错误。
    #[test]
    fn expired_optional_tickets_are_omitted() {
        let root = std::env::temp_dir().join(format!("copper_xal_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let mut auth = sample_auth();
        let expired = now_ms() - 1_000;
        auth.xsts_playfab.expires_at_ms = expired;
        auth.xsts_realms.expires_at_ms = expired;
        auth.xbl_user.expires_at_ms = expired;
        export(&root, &auth, &sample_accounts()).unwrap();

        let b64 = encode_user_id("msa-user");
        let user: Value = serde_json::from_slice(
            &std::fs::read(
                root.join(&b64).join(format!(
                    "Xal.{XAL_TITLE_ID}.Production.RETAIL.User.{b64}.json"
                )),
            )
            .unwrap(),
        )
        .unwrap();
        let tokens = user["tokens"].as_array().unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0]["RelyingParty"], "http://xboxlive.com");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归：MSA 或 Xbox Live 票据过期时必须拒绝导出，而不是写坏凭证。
    #[test]
    fn expired_required_credentials_abort_export() {
        let root = std::env::temp_dir().join(format!("copper_xal_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let mut auth = sample_auth();
        auth.msa.expires_at_ms = now_ms() - 1_000;
        assert!(export(&root, &auth, &sample_accounts()).is_err());

        let mut auth = sample_auth();
        auth.xsts_live.expires_at_ms = now_ms() - 1_000;
        assert!(export(&root, &auth, &sample_accounts()).is_err());

        // 拒绝导出时不得留下「标记为受管但凭证缺失」的组合。
        assert!(!is_managed(&root));
        let _ = std::fs::remove_dir_all(&root);
    }
}
