//! Windows Live device credential and Xbox RST2 ticket exchange. Store scope
//! is not a substitute for the Xbox compact/delegated RPS ticket.
use super::*;
use crate::services::{native_install, store_device, store_rst, store_rst_transport as rst};
use openssl::{hash::MessageDigest, pkey::PKey, sign::Signer};
const ID: &str = "machine";
const SCOPE: &str = "scope=service::user.auth.xboxlive.com::MBI_SSL&api-version=2.0";
const APP: &str = "{28C08266-F973-4AE6-FFE4-409B249F138F}";
const UA: &str = "MSAWindows/55 (OS 10.0.26100.0.0 ge_release; IDK 10.0.26100.5074 ge_release; Cfg 16.000.29325.00; Test 0)";
#[derive(Serialize, Deserialize)]
struct Credential {
    member: String,
    private_key: String,
}
impl Drop for Credential {
    fn drop(&mut self) {
        self.member.zeroize();
        self.private_key.zeroize();
    }
}
fn rst_err<T, E>(res: Result<T, E>) -> Result<T, KernelError> {
    res.map_err(|_| stage_err("Xbox 设备 RST2"))
}
async fn provision(client: &Client, secret: &SharedSecretStore) -> Result<Credential, KernelError> {
    let info = rst_err(native_install::device_info::device_info_xml())?;
    let device = rst_err(store_device::provision_device(client, ID.into(), &info).await)?;
    let mut blocks = rst_err(crate::platform::msixvc::parse_license_blocks(
        &device.license_block,
    ))?;
    let encrypted = Zeroizing::new(
        blocks
            .remove(&0x12d)
            .ok_or_else(|| stage_err("Xbox 设备私钥缺失"))?,
    );
    for value in blocks.values_mut() {
        value.zeroize();
    }
    let blob = Zeroizing::new(rst_err(store_rst::encrypted_state_secret(&encrypted, 544))?);
    let key = rst_err(store_rst::parse_bcrypt_rsa_private(&blob))?;
    let der = Zeroizing::new(rst_err(key.private_key_to_der())?);
    let credential = Credential {
        member: device.member.clone(),
        private_key: STANDARD.encode(&der),
    };
    let bytes = Zeroizing::new(
        serde_json::to_vec(&credential).map_err(|_| stage_err("保存 Xbox 设备凭证"))?,
    );
    write_secret(secret, DEVICE_SERVICE, ID, &bytes)?;
    Ok(credential)
}
pub(super) async fn acquire(
    client: &Client,
    secret: &SharedSecretStore,
) -> Result<Zeroizing<String>, KernelError> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let credential: Credential = match read_secret(secret, DEVICE_SERVICE, ID)? {
        Some(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| stage_err("Xbox 设备凭证损坏"))?
        }
        None => provision(client, secret).await?,
    };
    let der = Zeroizing::new(rst_err(STANDARD.decode(&credential.private_key))?);
    let rsa = rst_err(openssl::rsa::Rsa::private_key_from_der(&der))?;
    let key = rst_err(PKey::from_rsa(rsa))?;
    let context = rst::RstTransportContext {
        user_agent: UA.into(),
        ..Default::default()
    };
    let first = rst_err(rst::make_rst(
        &credential.member,
        rst::TOKEN_BROKER_SCOPE,
        None,
        Some(&key),
        None,
    ))?;
    let response = rst_err(rst::post_rst(client, &context, &first, None).await)?;
    if !response.is_success() || response.fault_count() != 0 {
        return Err(stage_err("Xbox 设备 RST2 认证被拒绝"));
    }
    let ticket = Zeroizing::new(rst_err(response.requested_token_xml())?);
    let proof = Zeroizing::new(rst_err(
        STANDARD.decode(rst_err(response.binary_secret())?.trim()),
    )?);
    let proof = Zeroizing::new(rst_err(store_rst::decrypt_clep(&proof, 48))?);
    let shared = Zeroizing::new(
        proof
            .get(12..44)
            .ok_or_else(|| stage_err("Xbox 设备 proof 无效"))?
            .to_vec(),
    );
    let bytes = xbox_request(&ticket, &shared)?;
    let response = client
        .post(rst::RST_ENDPOINT)
        .header("Content-Type", "application/soap+xml")
        .header("User-Agent", UA)
        .body(bytes.to_vec())
        .send()
        .await
        .map_err(|_| stage_err("Xbox compact RPS 网络"))?;
    if !response.status().is_success() {
        return Err(err(format!(
            "Xbox compact RPS HTTP {}",
            response.status().as_u16()
        )));
    }
    let mut response = response;
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| stage_err("Xbox compact RPS 响应"))?
    {
        if bytes.len().saturating_add(chunk.len()) > rst::RST_RESPONSE_LIMIT {
            return Err(stage_err("Xbox compact RPS 响应过大"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut doc = rst_err(rst::XmlDocument::parse(&bytes))?;
    let root = doc.root();
    if !doc.find_all(root, "Fault").is_empty() {
        return Err(stage_err("Xbox compact RPS 被拒绝"));
    }
    // Authenticate the signed response before extracting the decrypted token.
    rst_err(rst::decrypt_rst_response(&mut doc, &shared))?;
    let parent = rst_err(doc.find_unique(root, "RequestedSecurityToken"))?;
    let token = Zeroizing::new(doc.text(rst_err(doc.find_unique(parent, "BinarySecurityToken"))?));
    if token.trim().is_empty() {
        return Err(stage_err("Xbox compact RPS 缺少票据"));
    }
    Ok(token)
}
fn xbox_request(ticket: &str, secret: &[u8]) -> Result<Zeroizing<Vec<u8>>, KernelError> {
    // Reuse the canonical XML builder, changing Xbox-only signed fields before
    // recalculating ALL reference digests and the HMAC. Never alter Store requests.
    let template = rst_err(rst::make_rst("", SCOPE, Some(ticket), None, Some(secret)))?;
    let mut doc = template.document().clone();
    let root = doc.root();
    let app = rst_err(doc.find_unique(root, "HostingApp"))?;
    rst_err(doc.set_text(app, APP))?;
    let policy = rst_err(doc.find_unique(root, "PolicyReference"))?;
    rst_err(doc.set_attribute(policy, "URI", "TOKEN_BROKER"))?;
    let signed = rst_err(doc.find_unique(root, "SignedInfo"))?;
    for reference in doc.children(signed) {
        if doc.local_name(reference) != "Reference" {
            continue;
        }
        let id = doc
            .attribute(reference, "URI")
            .and_then(|s| s.strip_prefix('#'))
            .ok_or_else(|| stage_err("Xbox RST 签名目标"))?;
        let target = doc
            .descendants(root)
            .into_iter()
            .find(|node| doc.element_id(*node) == Some(id))
            .ok_or_else(|| stage_err("Xbox RST 签名目标"))?;
        let digest = STANDARD.encode(openssl::sha::sha256(&rst_err(doc.canonicalize(target))?));
        let digest_node = rst_err(doc.find_unique(reference, "DigestValue"))?;
        rst_err(doc.set_text(digest_node, &digest))?;
    }
    let key_material = Zeroizing::new(rst_err(rst::derived(secret, template.nonce()))?);
    let key = rst_err(PKey::hmac(&*key_material))?;
    let mut signer = rst_err(Signer::new(MessageDigest::sha256(), &key))?;
    rst_err(signer.update(&rst_err(doc.canonicalize(signed))?))?;
    let signature = STANDARD.encode(rst_err(signer.sign_to_vec())?);
    let value = rst_err(doc.find_unique(root, "SignatureValue"))?;
    rst_err(doc.set_text(value, &signature))?;
    Ok(Zeroizing::new(rst_err(doc.canonicalize_root())?))
}
