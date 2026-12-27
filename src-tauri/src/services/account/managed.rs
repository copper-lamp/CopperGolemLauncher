//! Windows managed Xbox authentication for the BLoader in-memory session.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, Utc};
use openssl::{
    bn::BigNumContext,
    ec::{EcGroup, EcKey, PointConversionForm},
    ecdsa::EcdsaSig,
    nid::Nid,
    pkey::Private,
};
use rusqlite::OptionalExtension;
use serde::de::DeserializeOwned;
use zeroize::{Zeroize, Zeroizing};
mod device_ticket;
pub(super) const CLIENT_ID: &str = "00000000402b5328";
const REFRESH_SERVICE: &str = "copper-golem:windows-xbox-refresh-v1";
const SIGNING_IDENTITY_SERVICE: &str = "copper-golem:windows-xbox-signing-v1";
const DEVICE_SERVICE: &str = "copper-golem:windows-xbox-device-v1";
const DEVICE: &str = "https://device.auth.xboxlive.com/device/authenticate";
const USER: &str = "https://user.auth.xboxlive.com/user/authenticate";
const TITLE: &str = "https://title.auth.xboxlive.com/title/authenticate";
const XSTS: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const SISU: &str = "https://sisu.xboxlive.com/authorize";
const LIVE: &str = "http://xboxlive.com";
const PLAYFAB: &str = "https://b980a380.minecraft.playfabapi.com/";
const MULTIPLAYER: &str = "https://multiplayer.minecraft.net/";
const REALMS: &str = "https://pocket.realms.minecraft.net/";
const LICENSING: &str = "http://licensing.xboxlive.com";
const TITLE_ID: u64 = 896928775;
const MARGIN: i64 = 120;
const MAX_PAYLOAD: usize = 256 * 1024;
fn err(message: impl Into<String>) -> KernelError {
    KernelError::Account(message.into())
}
fn stage_err(stage: &str) -> KernelError {
    err(format!("Xbox 托管认证失败：{stage}"))
}
fn client() -> Client {
    http_client::client_builder(Duration::from_secs(30))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("managed auth HTTP client")
}
// Credential Manager limits are measured in UTF-16 bytes. Store ASCII base64 in
// individually bounded entries, committing the generation pointer last.
const CHUNK: usize = 1000;
const MAX_CHUNKS: usize = 64;
fn manifest(value: &str) -> Option<(&str, usize)> {
    let (generation, count) = value.split_once(':')?;
    Uuid::parse_str(generation).ok()?;
    let count = count.parse().ok()?;
    (count > 0 && count <= MAX_CHUNKS).then_some((generation, count))
}
fn read_secret(
    secret: &SharedSecretStore,
    service: &str,
    id: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, KernelError> {
    let Some(pointer) = secret
        .get(service, id)
        .map_err(|_| stage_err("读取系统凭证"))?
    else {
        return Ok(None);
    };
    let (generation, count) = manifest(&pointer).ok_or_else(|| stage_err("系统凭证索引损坏"))?;
    let mut encoded = Zeroizing::new(String::new());
    for i in 0..count {
        let mut chunk = Zeroizing::new(
            secret
                .get(service, &format!("{id}:{generation}:{i}"))
                .map_err(|_| stage_err("读取系统凭证"))?
                .ok_or_else(|| stage_err("系统凭证缺失"))?,
        );
        if chunk.len() > CHUNK || !chunk.is_ascii() {
            return Err(stage_err("系统凭证损坏"));
        }
        encoded.push_str(&chunk);
        chunk.zeroize();
    }
    Ok(Some(Zeroizing::new(
        STANDARD
            .decode(encoded.as_bytes())
            .map_err(|_| stage_err("系统凭证损坏"))?,
    )))
}
fn remove_generation(
    secret: &SharedSecretStore,
    service: &str,
    id: &str,
    generation: &str,
    count: usize,
) {
    for i in 0..count {
        let _ = secret.delete(service, &format!("{id}:{generation}:{i}"));
    }
}
fn write_secret(
    secret: &SharedSecretStore,
    service: &str,
    id: &str,
    bytes: &[u8],
) -> Result<(), KernelError> {
    let previous = secret
        .get(service, id)
        .map_err(|_| stage_err("读取系统凭证"))?;
    let encoded = Zeroizing::new(STANDARD.encode(bytes));
    let count = encoded.len().div_ceil(CHUNK);
    if count == 0 || count > MAX_CHUNKS {
        return Err(stage_err("系统凭证长度无效"));
    }
    let generation = Uuid::new_v4().to_string();
    for (i, chunk) in encoded.as_bytes().chunks(CHUNK).enumerate() {
        if secret
            .set(
                service,
                &format!("{id}:{generation}:{i}"),
                std::str::from_utf8(chunk).expect("base64 ASCII"),
            )
            .is_err()
        {
            remove_generation(secret, service, id, &generation, i + 1);
            return Err(stage_err("保存系统凭证"));
        }
    }
    if secret
        .set(service, id, &format!("{generation}:{count}"))
        .is_err()
    {
        remove_generation(secret, service, id, &generation, count);
        return Err(stage_err("提交系统凭证"));
    }
    if let Some((old, n)) = previous.as_deref().and_then(manifest) {
        remove_generation(secret, service, id, old, n);
    }
    Ok(())
}
pub(super) fn remove_refresh(secret: &SharedSecretStore, id: &str) -> Result<(), KernelError> {
    if let Some(pointer) = secret
        .get(REFRESH_SERVICE, id)
        .map_err(|_| stage_err("读取系统凭证"))?
    {
        if let Some((generation, count)) = manifest(&pointer) {
            for i in 0..count {
                secret
                    .delete(REFRESH_SERVICE, &format!("{id}:{generation}:{i}"))
                    .map_err(|_| stage_err("删除系统凭证"))?;
            }
        }
        secret
            .delete(REFRESH_SERVICE, id)
            .map_err(|_| stage_err("删除系统凭证"))?;
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Ticket {
    token: String,
    not_after: String,
    #[serde(default)]
    display_claims: Claims,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}
#[derive(Default, Deserialize)]
struct Claims {
    #[serde(default)]
    xui: Vec<UserClaims>,
    #[serde(default)]
    xti: Value,
}
#[derive(Deserialize)]
struct UserClaims {
    xid: Option<String>,
    uhs: Option<String>,
    gtg: Option<String>,
    agg: Option<String>,
    prv: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Sisu {
    authorization_token: Ticket,
}
fn nonzero_decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u64>().is_ok_and(|v| v != 0)
}
impl Ticket {
    fn expiry(&self) -> Result<String, KernelError> {
        let timestamp = DateTime::parse_from_rfc3339(&self.not_after)
            .map_err(|_| stage_err("票据过期时间无效"))?
            .timestamp();
        if self.token.is_empty() || timestamp <= Utc::now().timestamp() + MARGIN {
            return Err(stage_err("票据即将过期"));
        }
        Ok(timestamp.to_string())
    }
    fn claims(&self, xuid: &str) -> Result<&UserClaims, KernelError> {
        self.expiry()?;
        let [claim] = self.display_claims.xui.as_slice() else {
            return Err(stage_err("Xbox 票据身份缺失"));
        };
        // The verified Xbox profile binds the MSA login. BMCBL also accepts RP
        // tickets that carry uhs but omit xid; never accept a contradictory xid.
        if claim.xid.as_deref().is_some_and(|id| id != xuid) {
            return Err(stage_err("Xbox 票据身份不匹配"));
        }
        if !claim.uhs.as_deref().is_some_and(nonzero_decimal) {
            return Err(stage_err("Xbox 票据缺少有效用户哈希"));
        }
        Ok(claim)
    }
}
fn crypto<T>(result: Result<T, openssl::error::ErrorStack>) -> Result<T, KernelError> {
    result.map_err(|_| stage_err("P-256 签名"))
}
struct Identity {
    id: String,
    key: EcKey<Private>,
    point: Vec<u8>,
}
impl Identity {
    fn new() -> Result<Self, KernelError> {
        let group = crypto(EcGroup::from_curve_name(Nid::X9_62_PRIME256V1))?;
        let key = crypto(EcKey::generate(&group))?;
        Self::with_key(format!("{{{}}}", Uuid::new_v4()), key)
    }
    fn with_key(id: String, key: EcKey<Private>) -> Result<Self, KernelError> {
        let mut context = crypto(BigNumContext::new())?;
        let point = crypto(key.public_key().to_bytes(
            key.group(),
            PointConversionForm::UNCOMPRESSED,
            &mut context,
        ))?;
        if point.len() != 65 {
            return Err(stage_err("P-256 公钥"));
        }
        Ok(Self { id, key, point })
    }
    fn load_or_create(secret: &SharedSecretStore) -> Result<Self, KernelError> {
        #[derive(serde::Serialize, Deserialize)]
        struct StoredIdentity { id: String, private_key: Vec<u8> }
        impl Drop for StoredIdentity {
            fn drop(&mut self) { self.private_key.zeroize(); }
        }
        const ENTRY: &str = "local";
        static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _guard = LOCK.lock();
        if let Some(bytes) = read_secret(secret, SIGNING_IDENTITY_SERVICE, ENTRY)? {
            let saved: StoredIdentity = serde_json::from_slice(&bytes).map_err(|_| stage_err("Xbox 签名身份损坏"))?;
            let key = crypto(EcKey::private_key_from_der(&saved.private_key))?;
            if key.group().curve_name() != Some(Nid::X9_62_PRIME256V1) || Uuid::parse_str(&saved.id).is_err() {
                return Err(stage_err("Xbox 签名身份损坏"));
            }
            return Self::with_key(saved.id.clone(), key);
        }
        let identity = Self::new()?;
        let saved = StoredIdentity { id: identity.id.clone(), private_key: crypto(identity.key.private_key_to_der())? };
        let bytes = Zeroizing::new(serde_json::to_vec(&saved).map_err(|_| stage_err("编码 Xbox 签名身份"))?);
        write_secret(secret, SIGNING_IDENTITY_SERVICE, ENTRY, &bytes)?;
        Ok(identity)
    }
    fn proof(&self) -> Value {
        json!({"alg":"ES256","crv":"P-256","kty":"EC","use":"sig","x":STANDARD.encode(&self.point[1..33]),"y":STANDARD.encode(&self.point[33..])})
    }
    fn blob(&self) -> Result<Zeroizing<String>, KernelError> {
        let mut blob = Zeroizing::new(Vec::with_capacity(104));
        blob.extend_from_slice(b"ECS2");
        blob.extend_from_slice(&32u32.to_le_bytes());
        blob.extend_from_slice(&self.point[1..]);
        let private = Zeroizing::new(crypto(self.key.private_key().to_vec_padded(32))?);
        blob.extend_from_slice(&private);
        Ok(Zeroizing::new(STANDARD.encode(&blob)))
    }
    fn signature(
        &self,
        path: &str,
        authorization: &str,
        body: &[u8],
    ) -> Result<String, KernelError> {
        let version = 1u32.to_be_bytes();
        let timestamp = (u64::try_from(Utc::now().timestamp())
            .map_err(|_| stage_err("系统时钟"))?
            + 11_644_473_600)
            .checked_mul(10_000_000)
            .ok_or_else(|| stage_err("系统时钟"))?
            .to_be_bytes();
        let mut signed = Zeroizing::new(Vec::new());
        for field in [
            version.as_slice(),
            timestamp.as_slice(),
            b"POST",
            path.as_bytes(),
            authorization.as_bytes(),
            body,
        ] {
            signed.extend_from_slice(field);
            signed.push(0);
        }
        let sig = crypto(EcdsaSig::sign(&openssl::sha::sha256(&signed), &self.key))?;
        let mut header = Vec::with_capacity(76);
        header.extend_from_slice(&version);
        header.extend_from_slice(&timestamp);
        header.extend_from_slice(&crypto(sig.r().to_vec_padded(32))?);
        header.extend_from_slice(&crypto(sig.s().to_vec_padded(32))?);
        Ok(STANDARD.encode(header))
    }
}
async fn signed<T: DeserializeOwned>(
    client: &Client,
    identity: &Identity,
    endpoint: &str,
    authorization: &str,
    mut body: Value,
    stage: &str,
) -> Result<T, KernelError> {
    let url = reqwest::Url::parse(endpoint).map_err(|_| stage_err(stage))?;
    let encoded = serde_json::to_vec(&body);
    wipe_json(&mut body);
    let bytes = Zeroizing::new(encoded.map_err(|_| stage_err(stage))?);
    let signature = identity.signature(url.path(), authorization, &bytes)?;
    let mut request = client
        .post(url)
        .header("User-Agent", "XAL Xbox Live Game (Windows; SDK; 1.0.0.0)")
        .header("Content-Type", "application/json")
        .header(
            "x-xbl-contract-version",
            if stage == "profile" { "2" } else { "1" },
        )
        .header("Signature", signature)
        .body(bytes.to_vec());
    if !authorization.is_empty() {
        let mut header =
            reqwest::header::HeaderValue::from_str(authorization).map_err(|_| stage_err(stage))?;
        header.set_sensitive(true);
        request = request.header("Authorization", header);
    }
    let mut response = request.send().await.map_err(|_| stage_err(stage))?;
    let status = response.status();
    if !status.is_success() {
        return Err(err(format!(
            "Xbox 托管认证失败：{stage} (HTTP {})",
            status.as_u16()
        )));
    }
    let mut data = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|_| stage_err(stage))? {
        if data.len().saturating_add(chunk.len()) > 1024 * 1024 {
            return Err(stage_err(stage));
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| stage_err(stage))
}
fn wipe_json(value: &mut Value) {
    match value {
        Value::String(value) => value.zeroize(),
        Value::Array(values) => values.iter_mut().for_each(wipe_json),
        Value::Object(fields) => fields.values_mut().for_each(wipe_json),
        _ => {}
    }
}
async fn device(client: &Client, identity: &Identity) -> Result<Ticket, KernelError> {
    let token: Ticket = signed(client, identity, DEVICE, "", json!({"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT","Properties":{"AuthMethod":"ProofOfPossession","Id":identity.id,"DeviceType":"Win32","Version":"10.0.22631","ProofKey":identity.proof()}}), "device-auth").await?;
    token.expiry()?;
    Ok(token)
}
async fn sisu(
    client: &Client,
    identity: &Identity,
    access: &str,
    device: &Ticket,
    rp: &str,
) -> Result<Ticket, KernelError> {
    let response: Sisu = signed(client, identity, SISU, "", json!({"AccessToken":format!("t={access}"),"AppId":CLIENT_ID,"deviceToken":device.token,"Sandbox":"RETAIL","UseModernGamertag":true,"SiteName":"user.auth.xboxlive.com","RelyingParty":rp,"OfferTermsAcceptance":true,"AcceptOffers":true,"ProofKey":identity.proof()}), "sisu").await?;
    response.authorization_token.expiry()?;
    Ok(response.authorization_token)
}
pub(super) struct Profile {
    pub xuid: String,
    pub gamertag: String,
    pub avatar: Option<String>,
}
async fn profile(
    client: &Client,
    identity: &Identity,
    token: &Ticket,
) -> Result<Profile, KernelError> {
    let xuid = token
        .display_claims
        .xui
        .first()
        .and_then(|c| c.xid.as_deref())
        .filter(|s| nonzero_decimal(s))
        .ok_or_else(|| stage_err("Xbox XUID 缺失"))?;
    let claim = token.claims(xuid)?;
    let authorization = Zeroizing::new(format!(
        "XBL3.0 x={};{}",
        claim.uhs.as_deref().unwrap(),
        token.token
    ));
    let result: Value = signed(
        client,
        identity,
        "https://profile.xboxlive.com/users/batch/profile/settings",
        &authorization,
        json!({"userIds":[xuid],"settings":["Gamertag","GameDisplayPicRaw"]}),
        "profile",
    )
    .await?;
    let row = result["profileUsers"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"].as_str() == Some(xuid)))
        .ok_or_else(|| stage_err("Xbox 档案身份不匹配"))?;
    let setting = |name| {
        row["settings"]
            .as_array()?
            .iter()
            .find(|v| v["id"].as_str() == Some(name))?["value"]
            .as_str()
            .filter(|v| !v.trim().is_empty())
    };
    let gamertag = setting("Gamertag")
        .or(claim.gtg.as_deref())
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| stage_err("Xbox Gamertag 缺失"))?;
    Ok(Profile {
        xuid: xuid.into(),
        gamertag: gamertag.into(),
        avatar: setting("GameDisplayPicRaw")
            .filter(|v| v.starts_with("https://"))
            .map(str::to_owned),
    })
}
struct ProfileContext { identity: Identity, device: Ticket, token: Ticket, profile: Profile }
async fn profile_context(client: &Client, secret: &SharedSecretStore, access: &str) -> Result<ProfileContext, KernelError> {
    let identity = Identity::load_or_create(secret)?;
    let device = device(client, &identity).await?;
    let token = sisu(client, &identity, access, &device, LIVE).await?;
    let profile = profile(client, &identity, &token).await?;
    Ok(ProfileContext { identity, device, token, profile })
}
pub(super) async fn prepare_login(secret: &SharedSecretStore, access: &str, expected_xuid: Option<&str>)
    -> Result<(Profile, Option<Zeroizing<Vec<u8>>>), KernelError> {
    let client = client();
    let authenticated = authenticate_game(&client, secret, access).await?;
    if expected_xuid.is_some_and(|xuid| xuid != authenticated.profile.xuid) {
        return Ok((authenticated.profile, None));
    }
    // As in BMCBL, Xbox authentication must succeed; only serialization of
    // the optional prelaunch session may fail without discarding the profile.
    let prepared = match authenticated.launch_payload() {
        Ok(payload) => Some(payload),
        Err(error) => { log::warn!("[home/managed] game preauth deferred: {}", error.payload()); None }
    };
    Ok((authenticated.profile, prepared))
}
pub(super) fn save_refresh(
    secret: &SharedSecretStore,
    id: &str,
    refresh: &str,
) -> Result<(), KernelError> {
    write_secret(secret, REFRESH_SERVICE, id, refresh.as_bytes())
}
pub(super) fn has_refresh(secret: &SharedSecretStore, id: &str) -> Result<bool, KernelError> {
    Ok(secret
        .get(REFRESH_SERVICE, id)
        .map_err(|_| stage_err("读取系统凭证"))?
        .is_some())
}
#[derive(Deserialize)]
struct OAuth {
    access_token: Option<String>,
    refresh_token: Option<String>,
    error: Option<String>,
}
impl Drop for OAuth {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}
async fn refresh(
    client: &Client,
    refresh: &str,
) -> Result<(Zeroizing<String>, Zeroizing<String>), KernelError> {
    let response = client
        .post(MSA_TOKEN_URL)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&[
            ("client_id", CLIENT_ID),
            ("scope", bedrock_auth::MSA_SCOPE),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
        ])
        .send()
        .await
        .map_err(|_| stage_err("Microsoft 刷新请求"))?;
    let status = response.status();
    let mut oauth: OAuth = response
        .json()
        .await
        .map_err(|_| stage_err("Microsoft 刷新响应"))?;
    if matches!(
        oauth.error.as_deref(),
        Some("invalid_grant" | "interaction_required")
    ) {
        log::warn!("[home/managed] Microsoft refresh requires interaction: {} (HTTP {status})", oauth.error.as_deref().unwrap_or("unknown"));
        return Err(err(bedrock_auth::MSA_REAUTH_REQUIRED));
    }
    if !status.is_success() || oauth.error.is_some() {
        log::warn!("[home/managed] Microsoft refresh rejected (HTTP {status})");
        return Err(stage_err("Microsoft 拒绝刷新"));
    }
    let access = oauth
        .access_token
        .take()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| stage_err("Microsoft 缺少访问令牌"))?;
    let next = oauth.refresh_token.take().filter(|v| !v.is_empty())
        .ok_or_else(|| stage_err("Microsoft 缺少刷新令牌"))?;
    Ok((Zeroizing::new(access), Zeroizing::new(next)))
}
async fn title_xsts(
    client: &Client,
    identity: &Identity,
    user: &Ticket,
    rps: &str,
) -> Result<Ticket, KernelError> {
    let device: Ticket = signed(client, identity, DEVICE, "", json!({"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT","Properties":{"AuthMethod":"RPS","RpsTicket":rps,"SiteName":"user.auth.xboxlive.com","Version":"10.0.22631","ProofKey":identity.proof()}}), "device-auth-rps").await?;
    device.expiry()?;
    let title: Ticket = signed(client, identity, TITLE, "", json!({"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT","Properties":{"DeviceToken":device.token,"ProofKey":identity.proof(),"TitleId":TITLE_ID}}), "title-auth").await?;
    title.expiry()?;
    if title.display_claims.xti["tid"]
        .as_u64()
        .or_else(|| title.display_claims.xti["tid"].as_str()?.parse().ok())
        != Some(TITLE_ID)
    {
        return Err(stage_err("Xbox Title ID 不匹配"));
    }
    signed(client, identity, XSTS, "", json!({"RelyingParty":LIVE,"TokenType":"JWT","Properties":{"SandboxId":"RETAIL","UserTokens":[user.token],"DeviceToken":device.token,"TitleToken":title.token}}), "xsts-title").await
}
fn normalize_privileges(raw: &str) -> Option<String> {
    let mut values = raw.split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter_map(|v| v.parse::<u32>().ok()).collect::<Vec<_>>();
    values.sort_unstable();
    values.dedup();
    (!values.is_empty()).then(|| values.into_iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" "))
}

#[derive(Serialize)]
struct Wire<'a> {
    ecc_private_blob_b64: &'a str,
    xbl_xuid: &'a str,
    xbl_gamertag: &'a str,
    xbl_age_group: Option<&'a str>,
    xbl_privileges: Option<&'a str>,
    xbl_token: &'a str,
    xbl_uhs: &'a str,
    xbl_token_expiry_epoch: String,
    sisu_token: &'a str,
    sisu_uhs: &'a str,
    sisu_rp: &'a str,
    sisu_expiry_epoch: String,
    mp_token: &'a str,
    mp_uhs: &'a str,
    mp_rp: &'a str,
    mp_expiry_epoch: String,
    realms_token: &'a str,
    realms_uhs: &'a str,
    realms_rp: &'a str,
    realms_expiry_epoch: String,
    lic_token: Option<&'a str>,
    lic_uhs: Option<&'a str>,
    lic_rp: Option<&'a str>,
    lic_expiry_epoch: Option<String>,
}
fn payload(
    identity: &Identity,
    profile: &Profile,
    profile_token: &Ticket,
    live: &Ticket,
    playfab: &Ticket,
    mp: &Ticket,
    realms: &Ticket,
    lic: Option<&Ticket>,
) -> Result<Zeroizing<Vec<u8>>, KernelError> {
    let xuid = &profile.xuid;
    let claims = profile_token.claims(xuid)?;
    let privileges = claims.prv.as_deref().and_then(normalize_privileges);
    let blob = identity.blob()?;
    let lic_hash = lic
        .map(|t| t.claims(xuid))
        .transpose()?
        .and_then(|c| c.uhs.as_deref());
    let wire = Wire {
        ecc_private_blob_b64: &blob,
        xbl_xuid: xuid,
        xbl_gamertag: &profile.gamertag,
        xbl_age_group: claims.agg.as_deref(),
        xbl_privileges: privileges.as_deref(),
        xbl_token: &live.token,
        xbl_uhs: live.claims(xuid)?.uhs.as_deref().unwrap(),
        xbl_token_expiry_epoch: live.expiry()?,
        sisu_token: &playfab.token,
        sisu_uhs: playfab.claims(xuid)?.uhs.as_deref().unwrap(),
        sisu_rp: PLAYFAB,
        sisu_expiry_epoch: playfab.expiry()?,
        mp_token: &mp.token,
        mp_uhs: mp.claims(xuid)?.uhs.as_deref().unwrap(),
        mp_rp: MULTIPLAYER,
        mp_expiry_epoch: mp.expiry()?,
        realms_token: &realms.token,
        realms_uhs: realms.claims(xuid)?.uhs.as_deref().unwrap(),
        realms_rp: REALMS,
        realms_expiry_epoch: realms.expiry()?,
        lic_token: lic.map(|t| t.token.as_str()),
        lic_uhs: lic_hash,
        lic_rp: lic.map(|_| LICENSING),
        lic_expiry_epoch: lic.map(Ticket::expiry).transpose()?,
    };
    let bytes = Zeroizing::new(serde_json::to_vec(&wire).map_err(|_| stage_err("编码会话"))?);
    if bytes.len() > MAX_PAYLOAD {
        return Err(stage_err("会话过大"));
    }
    Ok(bytes)
}
impl AccountService {
    fn managed_needs_login(&self, account_id: &str) -> Result<(), KernelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE core_account SET needs_login=1 WHERE id=?1",
                [account_id],
            )?;
            Ok(())
        })?;
        self.publish_accounts(None);
        Ok(())
    }
    async fn managed_access(
        &self,
        account_id: &str,
        client: &Client,
    ) -> Result<(AccountInfo, Zeroizing<String>, Zeroizing<String>), KernelError> {
        let account = self
            .find(account_id)?
            .ok_or_else(|| err("账户不存在或已被删除"))?;
        if !account.xuid.as_deref().is_some_and(nonzero_decimal) {
            return Err(stage_err("保存账户缺少有效 XUID"));
        }
        let Some(raw) = read_secret(&self.secret, REFRESH_SERVICE, account_id)? else {
            log::warn!("[home/managed] no stored refresh credential for selected Xbox account");
            self.managed_needs_login(account_id)?;
            return Err(err("该账户没有 Windows 托管凭证，请重新登录原 Xbox 账户"));
        };
        let raw = std::str::from_utf8(&raw).map_err(|_| stage_err("系统凭证损坏"))?;
        let (access, rotated) = match refresh(client, raw).await {
            Ok(v) => v,
            Err(KernelError::Account(message)) if message == bedrock_auth::MSA_REAUTH_REQUIRED => {
                self.managed_needs_login(account_id)?;
                return Err(err("微软要求重新登录，请重新登录原 Xbox 账户"));
            }
            Err(e) => return Err(e),
        };
        Ok((account, access, rotated))
    }
    fn commit_managed_refresh(&self, account_id: &str, profile: &Profile, next: &str) -> Result<(), KernelError> {
        self.db.with_conn(|conn| {
            let still_present = conn.query_row(
                "SELECT 1 FROM core_account WHERE id=?1 AND xuid=?2",
                rusqlite::params![account_id, profile.xuid], |_| Ok(()),
            ).optional()?.is_some();
            if !still_present { return Err(err("账户已被删除或更改")); }
            save_refresh(&self.secret, account_id, next)?;
            conn.execute("UPDATE core_account SET gamertag=?1, avatar_url=COALESCE(?2,avatar_url), needs_login=0, updated_at=?3 WHERE id=?4 AND xuid=?5", rusqlite::params![profile.gamertag, profile.avatar, bedrock_auth::now_ms(), account_id, profile.xuid])?;
            Ok(())
        })?;
        self.publish_accounts(None);
        Ok(())
    }
    async fn managed_profile_refresh(&self, account_id: &str) -> Result<(), KernelError> {
        let _lock = self.refresh_lock.lock().await;
        let client = client();
        let (account, access, next) = self.managed_access(account_id, &client).await?;
        let profile = profile_context(&client, &self.secret, &access).await?.profile;
        if account.xuid.as_deref() != Some(profile.xuid.as_str()) {
            return Err(stage_err("Xbox 账户身份不匹配"));
        }
        self.commit_managed_refresh(account_id, &profile, &next)
    }
    pub(super) async fn refresh_windows_profile(
        &self,
        account_id: &str,
    ) -> Result<(), KernelError> {
        self.managed_profile_refresh(account_id).await
    }
    /// Blocking launch worker entry. Never use this from an async runtime worker.
    pub fn prepare_windows_managed_session(
        &self,
        account_id: &str,
    ) -> Result<Zeroizing<Vec<u8>>, KernelError> {
        if tokio::runtime::Handle::try_current().is_ok() {
            return std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        self.runtime
                            .block_on(self.prepare_managed_async(account_id))
                    })
                    .join()
                    .map_err(|_| stage_err("认证任务退出"))?
            });
        }
        self.runtime
            .block_on(self.prepare_managed_async(account_id))
    }
    async fn prepare_managed_async(
        &self,
        account_id: &str,
    ) -> Result<Zeroizing<Vec<u8>>, KernelError> {
        let _lock = self.refresh_lock.lock().await;
        let client = client();
        let account = self.find(account_id)?.ok_or_else(|| err("账户不存在或已被删除"))?;
        let xuid = account.xuid.as_deref().ok_or_else(|| stage_err("保存账户缺少有效 XUID"))?;
        {
            let cache = self.managed_sessions.lock();
            if let Some(cached) = cache.get(account_id).filter(|entry| entry.xuid == xuid && entry.created.elapsed().as_secs() < 7200) {
                if session_is_current(&cached.payload, xuid) {
                    log::info!("[home/managed] using a current preauthenticated game session");
                    return Ok(Zeroizing::new(cached.payload.to_vec()));
                }
            }
        }
        log::info!("[home/managed] preparing game session via Microsoft refresh");
        let (_, access, next) = self.managed_access(account_id, &client).await?;
        let authenticated = authenticate_game(&client, &self.secret, &access).await?;
        if xuid != authenticated.profile.xuid { return Err(stage_err("Xbox 账户身份不匹配")); }
        let bytes = authenticated.launch_payload()?;
        self.commit_managed_refresh(account_id, &authenticated.profile, &next)?;
        Ok(bytes)
    }
}

struct GameAuthentication {
    identity: Identity, profile: Profile, profile_token: Ticket, title: Option<Ticket>,
    playfab: Ticket, multiplayer: Ticket, realms: Ticket, licensing: Option<Ticket>,
}
impl GameAuthentication {
    fn launch_payload(&self) -> Result<Zeroizing<Vec<u8>>, KernelError> {
        let title = self.title.as_ref().ok_or_else(|| err("未能获取 Minecraft 专用 Xbox 令牌，请检查网络后重试启动"))?;
        payload(&self.identity, &self.profile, &self.profile_token, title, &self.playfab,
            &self.multiplayer, &self.realms, self.licensing.as_ref())
    }
}

async fn authenticate_game(client: &Client, secret: &SharedSecretStore, access: &str) -> Result<GameAuthentication, KernelError> {
    let identity = Identity::load_or_create(secret)?;
    let dev = device(client, &identity).await?;
    let user: Ticket = signed(client, &identity, USER, "", json!({"RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT","Properties":{"AuthMethod":"RPS","SiteName":"user.auth.xboxlive.com","RpsTicket":format!("t={access}")}}), "user-auth").await?;
    user.expiry()?;
    let title = match async {
        let rps = device_ticket::acquire(client, secret).await?;
        title_xsts(client, &identity, &user, &rps).await
    }.await {
        Ok(title) => Some(title),
        Err(error) => { log::warn!("[home/managed] Minecraft title token unavailable: {}", error.payload()); None }
    };
    if title.is_none() {
        let fallback: Result<Ticket, _> = signed(client, &identity, XSTS, "", json!({"RelyingParty":LIVE,"TokenType":"JWT","Properties":{"SandboxId":"RETAIL","UserTokens":[user.token]}}), "xsts-achievements").await;
        if let Err(error) = fallback { log::debug!("[home/managed] optional achievements token unavailable: {}", error.payload()); }
    }
    let playfab = sisu(client, &identity, access, &dev, PLAYFAB).await?;
    let multiplayer = sisu(client, &identity, access, &dev, MULTIPLAYER).await?;
    let realms = sisu(client, &identity, access, &dev, REALMS).await?;
    let licensing = match sisu(client, &identity, access, &dev, LICENSING).await {
        Ok(token) => Some(token),
        Err(error) => { log::debug!("[home/managed] optional licensing token unavailable: {}", error.payload()); None }
    };
    let profile_token = sisu(client, &identity, access, &dev, LIVE).await?;
    let profile = profile(client, &identity, &profile_token).await?;
    Ok(GameAuthentication { identity, profile, profile_token, title, playfab, multiplayer, realms, licensing })
}

pub(super) type SessionCache = parking_lot::Mutex<std::collections::HashMap<String, CachedSession>>;
pub(super) struct CachedSession {
    xuid: String,
    created: std::time::Instant,
    payload: Zeroizing<Vec<u8>>,
}
pub(super) fn cache_session(cache: &SessionCache, id: String, xuid: String, payload: Option<Zeroizing<Vec<u8>>>) {
    let mut cache = cache.lock();
    match payload {
        Some(payload) => {
            cache.retain(|_, entry| entry.created.elapsed().as_secs() < 7200);
            if cache.len() >= 8 && !cache.contains_key(&id) {
                if let Some(oldest) = cache.iter().min_by_key(|(_, entry)| entry.created).map(|(id, _)| id.clone()) {
                    cache.remove(&oldest);
                }
            }
            cache.insert(id, CachedSession { xuid, created: std::time::Instant::now(), payload });
        }
        None => { cache.remove(&id); }
    }
}
fn session_is_current(bytes: &[u8], expected_xuid: &str) -> bool {
    #[derive(Deserialize)]
    struct Session<'a> {
        xbl_xuid: &'a str,
        xbl_token_expiry_epoch: &'a str,
        sisu_expiry_epoch: &'a str,
        mp_expiry_epoch: &'a str,
        realms_expiry_epoch: &'a str,
        #[serde(borrow)] lic_expiry_epoch: Option<&'a str>,
    }
    let Ok(s) = serde_json::from_slice::<Session>(bytes) else { return false; };
    s.xbl_xuid == expected_xuid && [s.xbl_token_expiry_epoch, s.sisu_expiry_epoch, s.mp_expiry_epoch, s.realms_expiry_epoch]
        .into_iter().chain(s.lic_expiry_epoch).all(|v| v.parse::<i64>().is_ok_and(|time| time > Utc::now().timestamp() + MARGIN))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ticket(xuid: &str, hash: &str, seconds: i64) -> Ticket {
        serde_json::from_value(json!({"Token":"test-token","NotAfter":(Utc::now()+chrono::Duration::seconds(seconds)).to_rfc3339(),"DisplayClaims":{"xui":[{"xid":xuid,"uhs":hash,"gtg":"test"}]}})).unwrap()
    }
    #[test]
    fn cached_session_requires_matching_account_and_unexpired_game_tickets() {
        let mut wire = json!({"xbl_xuid":"123", "xbl_token_expiry_epoch":"4102444800",
            "sisu_expiry_epoch":"4102444800", "mp_expiry_epoch":"4102444800", "realms_expiry_epoch":"4102444800"});
        assert!(session_is_current(&serde_json::to_vec(&wire).unwrap(), "123"));
        assert!(!session_is_current(&serde_json::to_vec(&wire).unwrap(), "456"));
        wire["realms_expiry_epoch"] = json!("0");
        assert!(!session_is_current(&serde_json::to_vec(&wire).unwrap(), "123"));
    }

    #[test]
    fn managed_payload_rejects_mismatched_and_near_expiry_tokens() {
        let identity = Identity::new().unwrap();
        let profile = Profile {
            xuid: "123".into(),
            gamertag: "Test".into(),
            avatar: None,
        };
        let good = ticket("123", "456", 3600);
        let wrong = ticket("999", "456", 3600);
        let expired = ticket("123", "456", 30);
        assert!(payload(&identity, &profile, &good, &good, &wrong, &good, &good, None).is_err());
        assert!(payload(&identity, &profile, &good, &good, &good, &expired, &good, None).is_err());
        let bytes = payload(&identity, &profile, &good, &good, &good, &good, &good, None).unwrap();
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["xbl_xuid"], "123");
        assert_eq!(doc["sisu_rp"], PLAYFAB);
        assert_eq!(doc["mp_rp"], MULTIPLAYER);
        let blob = STANDARD
            .decode(doc["ecc_private_blob_b64"].as_str().unwrap())
            .unwrap();
        assert_eq!(&blob[..8], b"ECS2\x20\0\0\0");
        assert_eq!(blob.len(), 104);
    }
}
