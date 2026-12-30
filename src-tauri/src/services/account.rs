//! 账户服务：正版 MCBE（Microsoft 账户）设备码登录。
//!
//! 流程：MSA 设备码授权 → 换取 MSA access_token → Xbox Live 用户认证 → XSTS
//!（RelyingParty `http://xboxlive.com`，MCBE 客户端使用）。
//!
//! 凭证安全：refresh_token / access_token 经系统安全存储加密保存
//!（见 `platform::secret`：Windows Credential Manager / Linux Secret Service /
//! Android 待接 Keystore），数据库仅保存账户公开信息（gamertag / xuid）。
//!
//! 事件：`account.login.state`（登录流程状态）、`account.changed`（账户变化）。

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use reqwest::Client;

use crate::platform::secret::SharedSecretStore;
use crate::services::http_client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::KernelError;
use crate::registry::events::EventBus;
use crate::services::bedrock_auth::{self, BedrockAuth, MsaCredentials};
use crate::services::database::DatabaseService;
use crate::services::paths::Paths;
use crate::services::xal_export::{self, XalAccountEntry};

/// Microsoft 应用客户端 ID。
/// 默认使用公开的 Minecraft: Bedrock Android 客户端 ID（社区设备码流程通用），
/// 正式发布前应替换为自注册的 Azure 应用 ID。
const MS_CLIENT_ID: &str = bedrock_auth::MS_CLIENT_ID;
#[cfg(windows)]
mod managed;
#[cfg(windows)]
const DEVICE_CODE_CLIENT_ID: &str = managed::CLIENT_ID;
#[cfg(not(windows))]
const DEVICE_CODE_CLIENT_ID: &str = MS_CLIENT_ID;
const MSA_DEVICE_CODE_URL: &str = bedrock_auth::MSA_DEVICE_CODE_URL;
const MSA_TOKEN_URL: &str = bedrock_auth::MSA_TOKEN_URL;
const XBOX_AUTH_URL: &str = bedrock_auth::XBOX_AUTH_URL;
const XSTS_AUTH_URL: &str = bedrock_auth::XSTS_AUTH_URL;
/// Xbox 档案接口（取头像 `GameDisplayPicRaw`）。需要 XSTS 票据 + 用户 uhs。
const XBOX_PROFILE_URL: &str = "https://profile.xboxlive.com/users/xuid({xuid})/profile/settings";
/// 头像请求的上限：登录主流程在等它，宁可没有头像也不能卡住登录。
const AVATAR_TIMEOUT: Duration = Duration::from_secs(2);
const KEYRING_SERVICE: &str = "copper-golem";

/// access_token 的存储命名空间。
///
/// 与 refresh_token 分属不同 service，避免同一账户的两类令牌互相覆盖；
/// 键位与既有密钥环布局保持一致，升级后已登录用户无需重新登录。
fn access_service() -> String {
    format!("{KEYRING_SERVICE}:access")
}

/// 完整认证链的存储命名空间（按账户 ID 存一个加密 JSON）。
fn bedrock_service() -> String {
    format!("{KEYRING_SERVICE}:bedrock")
}

/// 账户公开信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AccountInfo {
    pub id: String,
    pub gamertag: String,
    /// 真实 Xbox XUID（十进制）。
    pub xuid: Option<String>,
    /// WAM 的 `WebAccount.Id`（PUID，可能含 A-F）。只用于向 WAM 取票，不参与
    /// profile 比对或 license 绑定。
    #[serde(default)]
    pub wam_account_id: Option<String>,
    /// Xbox 档案头像（GameDisplayPicRaw）的绝对 URL。
    ///
    /// 取不到就是 None：前端回退成 gamertag 首字母。头像只是一张图，
    /// 不允许它把登录流程拖垮，所以所有获取路径都是「尽力而为」。
    #[serde(default)]
    pub avatar_url: Option<String>,
    /// Microsoft 账户对象 ID（XAL 的 `user_id` / `msUserId`）。
    #[serde(default)]
    pub msa_user_id: Option<String>,
    /// 是否为当前启动账户（同一时刻最多一个）。
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub needs_login: bool,
}

/// 设备码信息（前端展示授权链接与用户码）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct DeviceCodeInfo {
    // OAuth device_code stays in the backend.
    pub user_code: String,
    pub verification_uri: String,
    /// 带一次性代码的授权链接：浏览器打开后自动填入用户码，用户只需确认。
    pub verification_uri_complete: String,
    pub message: String,
    pub expires_in_sec: u64,
}

/// 登录流程状态（经 `account.login.state` 广播）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    Waiting,
    /// 浏览器里已确认授权，正在换取 Xbox 票据并保存账户。
    Authorized,
    Done,
    Failed,
    Cancelled,
}

/// 一次进行中的登录。设备码与内置授权码流程互斥。
///
/// 保存完整授权链接是为了让「重新打开授权页」不必重新请求设备码；保存
/// device_code / state 则是后台任务判断自己是否仍是当前流程的唯一依据——
/// 用户取消后立即重试时，旧任务必须在下一个检查点自行退出。
enum PendingLogin {
    Device {
        device_code: String,
        verification_uri_complete: String,
    },
    Web {
        state: String,
        expires_at: Instant,
    },
}

/// 登录流程的身份：用于判断旧任务/旧回调是否仍属于当前流程。
#[derive(Debug, Clone, PartialEq, Eq)]
enum LoginKey {
    Device(String),
    Web(String),
}

/// 面向界面的登录错误码。前端按码翻译，技术细节只写日志。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginErrorCode {
    Network,
    Timeout,
    Proxy,
    Declined,
    Expired,
    InvalidCode,
    AccountMismatch,
    Config,
    Server,
    WebNetwork,
    WebSsl,
    WebBlocked,
    WebPasskey,
    Unknown,
}

#[derive(Debug, Clone)]
struct LoginFailure {
    code: LoginErrorCode,
    detail: String,
    http_status: Option<u16>,
}

impl LoginFailure {
    fn new(code: LoginErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            http_status: None,
        }
    }

    fn with_http_status(mut self, status: reqwest::StatusCode) -> Self {
        if !status.is_success() {
            self.http_status = Some(status.as_u16());
        }
        self
    }

    /// 瞬时传输错误值得重试；OAuth 业务错误不重试。
    fn transient(&self) -> bool {
        matches!(
            self.code,
            LoginErrorCode::Network
                | LoginErrorCode::Timeout
                | LoginErrorCode::Proxy
                | LoginErrorCode::Server
        )
    }
}

/// 内置登录的授权信息。前端只用于打开页面，不接触任何令牌。
#[derive(Debug, Clone, Serialize)]
pub struct WebLoginInfo {
    pub authorize_url: String,
    pub redirect_uri: String,
}

/// 登录流程共享句柄。
///
/// 认证客户端在这里**延迟创建**：Android 的系统代理由 Kotlin 在 Activity 启动时
/// 推入内核，启动阶段创建的客户端可能读不到代理。`direct` 用于代理连接失败后的
/// 直连回退。
#[derive(Clone)]
struct LoginHandles {
    db: Arc<DatabaseService>,
    events: Arc<EventBus>,
    secret: SharedSecretStore,
    client: Client,
    direct: Option<Client>,
    pending: Arc<Mutex<Option<PendingLogin>>>,
    #[cfg(windows)]
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    #[cfg(windows)]
    managed_sessions: Arc<managed::SessionCache>,
}

/// Only the latest observed result of an existing online install request, not account ownership.
#[cfg(windows)]
#[derive(Clone, Default, serde::Serialize)]
pub(crate) struct StoreInstallStatus {
    pub(crate) release: Option<&'static str>,
    pub(crate) preview: Option<&'static str>,
    pub(crate) login_required: bool,
}

/// 账户服务。
pub struct AccountService {
    db: Arc<DatabaseService>,
    events: Arc<EventBus>,
    secret: SharedSecretStore,
    client: Client,
    runtime: tokio::runtime::Handle,
    paths: Arc<Paths>,
    /// 当前登录进行中的设备码流程（避免重复发起；轮询任务结束或取消即清空）。
    pending_login: Arc<Mutex<Option<PendingLogin>>>,
    /// 刷新单飞：同一时刻只允许一个刷新流程，避免并发轮换 refresh_token
    /// 导致其中一个写回旧值、另一个的新令牌失效。
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    #[cfg(windows)]
    managed_sessions: Arc<managed::SessionCache>,
    #[cfg(windows)]
    store_install_status: Mutex<std::collections::HashMap<(String, String), StoreInstallStatus>>,
}

impl AccountService {
    pub fn new(
        db: Arc<DatabaseService>,
        events: Arc<EventBus>,
        secret: SharedSecretStore,
        runtime: tokio::runtime::Handle,
        paths: Arc<Paths>,
    ) -> Self {
        let client = http_client::build_client(Duration::from_secs(30));
        Self {
            db,
            events,
            secret,
            client,
            runtime,
            paths,
            pending_login: Arc::new(Mutex::new(None)),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(windows)]
            managed_sessions: Arc::new(managed::SessionCache::default()),
            #[cfg(windows)]
            store_install_status: Mutex::new(std::collections::HashMap::new()),
        }
    }

    #[cfg(windows)]
    pub(crate) fn store_install_status(&self) -> Option<StoreInstallStatus> {
        self.store_status_for(&self.current()?)
    }

    #[cfg(windows)]
    pub(crate) fn store_status_for(&self, account: &AccountInfo) -> Option<StoreInstallStatus> {
        let key = (account.id.clone(), account.wam_account_id.clone()?);
        Some(self.store_install_status.lock().get(&key).cloned().unwrap_or_default())
    }

    #[cfg(windows)]
    pub(crate) fn observe_store_install(&self, account: &AccountInfo, channel: &str, status: &'static str) {
        let Some(wam) = account.wam_account_id.clone() else { return; };
        let mut observations = self.store_install_status.lock();
        let entry = observations.entry((account.id.clone(), wam)).or_default();
        match channel {
            "release" => entry.release = Some(status),
            "preview" => entry.preview = Some(status),
            _ => return,
        }
    }

    /// 全部账户，当前启动账户排在最前。
    pub fn list(&self) -> Vec<AccountInfo> {
        self.list_checked().unwrap_or_default()
    }

    pub fn list_checked(&self) -> Result<Vec<AccountInfo>, KernelError> {
        self.db.with_conn(|conn| self.query_accounts(conn, None))
    }

    /// 当前启动账户。
    ///
    /// 正常情况下 `active = 1` 只有一行；历史数据或手工改库导致没有 active 时，
    /// 回退到最新一行，保证「已登录」与「可启动」不会出现分歧。
    pub fn current(&self) -> Option<AccountInfo> {
        #[cfg(windows)]
        { return self.list().into_iter().find(|row| row.active && row.wam_account_id.is_some()); }
        #[cfg(not(windows))]
        self.list().into_iter().next()
    }

    /// 切换当前启动账户。
    pub fn select(&self, account_id: &str) -> Result<AccountInfo, KernelError> {
        let now = bedrock_auth::now_ms();
        self.db.with_conn(|conn| {
            let tx = conn.transaction()?;
            #[cfg(windows)]
            let eligibility = "SELECT COUNT(1) FROM core_account WHERE id = ?1 AND wam_account_id IS NOT NULL AND wam_account_id != ''";
            #[cfg(not(windows))]
            let eligibility = "SELECT COUNT(1) FROM core_account WHERE id = ?1";
            let exists: i64 = tx.query_row(
                eligibility,
                [account_id],
                |row| row.get(0),
            )?;
            if exists == 0 {
                return Err(KernelError::Account("账户不存在或已被删除".into()));
            }
            tx.execute("UPDATE core_account SET active = 0 WHERE active <> 0", [])?;
            tx.execute(
                "UPDATE core_account SET active = 1, updated_at = ?2 WHERE id = ?1",
                rusqlite::params![account_id, now],
            )?;
            tx.commit()?;
            Ok(())
        })?;
        let account = self
            .find(account_id)?
            .ok_or_else(|| KernelError::Account("账户不存在或已被删除".into()))?;
        self.publish_accounts(Some(account.clone()));
        Ok(account)
    }

    /// 删除一个账户：凭证、数据库行与 XAL 目录一起清掉。
    pub fn remove(&self, account_id: &str) -> Result<(), KernelError> {
        let Some(account) = self.find(account_id)? else {
            return Ok(());
        };
        #[cfg(windows)]
        {
            managed::remove_refresh(&self.secret, account_id)?;
            self.managed_sessions.lock().remove(account_id);
        }
        for service in [KEYRING_SERVICE.to_string(), access_service(), bedrock_service()] {
            if let Err(error) = self.secret.delete(&service, account_id) {
                log::warn!("[account] 删除账户凭证失败（{service}）: {error}");
            }
        }
        let was_active = account.active;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM core_account WHERE id = ?1", [account_id])?;
            Ok(())
        })?;
        if let Some(msa_user_id) = account.msa_user_id.as_deref() {
            xal_export::remove_account(&xal_export::xal_root(self.paths.launcher_root()), msa_user_id);
        }
        if was_active {
            #[cfg(windows)]
            let next = self.list().into_iter().find(|row| row.wam_account_id.is_some());
            #[cfg(not(windows))]
            let next = self.list().into_iter().next();
            if let Some(next) = next {
                self.select(&next.id)?;
            } else {
                let _ = xal_export::clear_managed(&xal_export::xal_root(self.paths.launcher_root()));
                self.publish_accounts(None);
            }
        } else {
            self.publish_accounts(None);
        }
        Ok(())
    }

    fn find(&self, account_id: &str) -> Result<Option<AccountInfo>, KernelError> {
        self.db
            .with_conn(|conn| self.query_accounts(conn, Some(account_id)))
            .map(|accounts| accounts.into_iter().next())
    }

    fn query_accounts(
        &self,
        conn: &mut rusqlite::Connection,
        account_id: Option<&str>,
    ) -> Result<Vec<AccountInfo>, KernelError> {
        let sql = "SELECT id, gamertag, xuid, wam_account_id, avatar_url, msa_user_id, active, needs_login
                     FROM core_account
                    WHERE (?1 IS NULL OR id = ?1)
                    ORDER BY active DESC, updated_at DESC";
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params![account_id], |row| {
            Ok(AccountInfo {
                id: row.get(0)?,
                gamertag: row.get(1)?,
                xuid: row.get(2)?,
                wam_account_id: row.get(3)?,
                avatar_url: row.get(4)?,
                msa_user_id: row.get(5)?,
                active: row.get::<_, i64>(6)? != 0,
                needs_login: row.get::<_, i64>(7)? != 0,
            })
        })?;
        let mut accounts = Vec::new();
        for row in rows {
            accounts.push(row?);
        }
        Ok(accounts)
    }

    /// 广播账户列表与当前账户。
    fn publish_accounts(&self, active: Option<AccountInfo>) {
        let accounts = self.list();
        let active = active.or_else(|| accounts.iter().find(|item| item.active).cloned());
        self.events.publish(
            "account.changed",
            json!({ "account": active, "accounts": accounts }),
        );
    }

    /// 发起设备码登录：返回授权信息并后台轮询授权结果。
    ///
    /// 这里**不打开浏览器**：前端先展示登录弹窗，由用户选择验证方式并点击
    /// 「打开浏览器」后才调用 `account_open_login_page`。
    pub async fn begin_login(&self, account_id: Option<&str>) -> Result<DeviceCodeInfo, KernelError> {
        let expected_xuid = account_id.map(|id| {
            self.find(id)?.and_then(|account| account.xuid).ok_or_else(|| KernelError::Account("指定账户没有可核验的 Xbox 身份，请使用添加账户".into()))
        }).transpose()?;
        if self.pending_login.lock().is_some() {
            return Err(KernelError::Account("已有进行中的登录流程".into()));
        }
        let handles = self.login_handles();
        let params = [
            ("client_id", DEVICE_CODE_CLIENT_ID),
            ("scope", bedrock_auth::MSA_SCOPE),
            ("response_type", "device_code"),
        ];
        let response = match post_form_with_retry(&handles, MSA_DEVICE_CODE_URL, &params).await {
            Ok(response) => response,
            Err(failure) => {
                log::warn!("[account] 设备码请求失败: {}", failure.detail);
                fail_start(&handles, failure);
                return Err(KernelError::Account("无法连接微软登录服务器，请检查网络或代理后重试".into()));
            }
        };
        let status = response.status();
        if !status.is_success() {
            let detail = response.text().await.unwrap_or_default();
            let failure = LoginFailure::new(
                LoginErrorCode::Server,
                format!("Microsoft 设备码请求失败（HTTP {}）：{}", status.as_u16(), detail.trim()),
            ).with_http_status(status);
            log::warn!("[account] {}", failure.detail);
            fail_start(&handles, failure);
            return Err(KernelError::Account("微软登录服务暂时不可用，请稍后重试".into()));
        }
        let resp: Value = response.json().await?;

        let device_code = resp
            .get("device_code")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Account("设备码响应缺少 device_code".into()))?
            .to_string();
        let verification_uri = resp
            .get("verification_uri")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let user_code = resp
            .get("user_code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !is_device_verification_url(&verification_uri) || user_code.is_empty() || user_code.len() > 64 {
            return Err(KernelError::Account("微软未返回有效的验证地址或代码，请重试".into()));
        }
        // 微软部分客户端会直接返回完整链接；没有时按同一约定补上 `otc`，
        // 浏览器打开后代码已填好，用户只需确认账户。
        let verification_uri_complete = resp
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .filter(|value| is_device_verification_url(value))
            .map(str::to_string)
            .unwrap_or_else(|| complete_verification_uri(&verification_uri, &user_code));
        let info = DeviceCodeInfo {
            user_code,
            verification_uri,
            verification_uri_complete: verification_uri_complete.clone(),
            message: resp
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            expires_in_sec: resp.get("expires_in").and_then(Value::as_u64).unwrap_or(900),
        };

        *self.pending_login.lock() = Some(PendingLogin::Device {
            device_code: device_code.clone(),
            verification_uri_complete,
        });
        self.publish_login_state(LoginState::Waiting, None, None);

        let key = LoginKey::Device(device_code);
        let interval = resp.get("interval").and_then(Value::as_u64).unwrap_or(5);
        let expires = info.expires_in_sec;
        #[cfg(windows)]
        let reauth_id = account_id.map(str::to_owned);
        self.runtime.spawn(async move {
            poll_login_completion(handles, key, interval, expires, expected_xuid,
                #[cfg(windows)] reauth_id,
            ).await;
        });

        Ok(info)
    }

    /// 当前进行中设备码登录的完整授权链接（供「重新打开授权页」使用）。
    pub fn pending_auth_uri(&self) -> Option<String> {
        self.pending_login.lock().as_ref().and_then(|pending| match pending {
            PendingLogin::Device {
                verification_uri_complete,
                ..
            } => Some(verification_uri_complete.clone()),
            PendingLogin::Web { .. } => None,
        })
    }

    /// 取消当前登录：清空进行中标记并广播 `cancelled`。
    ///
    /// 取消是幂等操作：流程已经结束时（成功、失败或已取消）直接返回成功。
    /// 前端关闭登录弹层不应因为「没有进行中的登录」而收到错误提示。
    ///
    /// 后台任务在每个检查点比对 device_code / state，发现不是当前流程就静默退出，
    /// 因此这里不需要持有任务句柄，也不会出现「取消后又写入账户」的结果。
    pub fn cancel_login(&self) -> Result<(), KernelError> {
        if self.pending_login.lock().take().is_some() {
            self.publish_login_state(LoginState::Cancelled, Some("已取消登录"), None);
        }
        Ok(())
    }

    /// 发起内置授权码登录：生成 state 与授权链接，并等待 WebView 回调。
    ///
    /// 结果文件由 Android WebView Activity 写入；Rust 只轮询该文件，不反向
    /// 调用 Kotlin，避免 JNI 线程和 pending exception 问题。
    pub fn begin_web_login(
        &self,
        result_path: std::path::PathBuf,
    ) -> Result<WebLoginInfo, KernelError> {
        if self.pending_login.lock().is_some() {
            return Err(KernelError::Account("已有进行中的登录流程".into()));
        }
        let _ = std::fs::remove_file(&result_path);
        let state = Uuid::new_v4().simple().to_string();
        let authorize_url = bedrock_auth::authorize_url(&state);
        *self.pending_login.lock() = Some(PendingLogin::Web {
            state: state.clone(),
            expires_at: Instant::now() + Duration::from_secs(600),
        });
        self.publish_login_state(LoginState::Waiting, None, None);

        let handles = self.login_handles();
        let key = LoginKey::Web(state);
        self.runtime.spawn(async move {
            watch_web_result(handles, key, result_path).await;
        });
        Ok(WebLoginInfo {
            authorize_url,
            redirect_uri: bedrock_auth::MSA_REDIRECT_URI.to_string(),
        })
    }

    /// Xbox Live 账户登录（WAM 交互路径）。
    ///
    /// 与旧实现的关键区别：
    /// - WAM scope 用 **Xbox Live**（`service::user.auth.xboxlive.com::MBI_SSL`），
    ///   不再用 Store scope；
    /// - 票据换 XBL User Token + XSTS，从 XSTS 的 `DisplayClaims.xui[0].xid` 取
    ///   **真实 XUID**；WAM 返回的 `WebAccount.Id` 只是 PUID，单独存字段。
    ///
    /// 这条路径同时刷新系统 Xbox Identity Provider 的 TokenBroker 账户，游戏才能
    /// 用同一个账户静默登录。阻塞时长不可控，因此放到阻塞线程池执行。
    pub async fn begin_wam_sign_in(&self, hwnd: isize) -> Result<AccountInfo, KernelError> {
        self.publish_login_state(LoginState::Waiting, None, None);
        let outcome = self
            .runtime
            .spawn_blocking(move || crate::services::store_wam::xbox_ticket_interactive(hwnd))
            .await
            .map_err(|e| KernelError::Account(format!("账户授权任务异常退出: {e}")))?;

        let ticket = match outcome {
            Ok(ticket) => ticket,
            Err(crate::services::store_wam::WamStoreError::UserCancelled) => {
                self.publish_login_state(
                    LoginState::Failed,
                    Some("已取消账户授权"),
                    Some(LoginErrorCode::Declined),
                );
                return Err(KernelError::Account("已取消账户授权".into()));
            }
            Err(e) => {
                let reason = e.to_string();
                self.publish_login_state(
                    LoginState::Failed,
                    Some(&reason),
                    Some(LoginErrorCode::Unknown),
                );
                return Err(KernelError::Account(reason));
            }
        };

        // WAM 票据 → XBL User Token → XSTS。失败同样要落状态，不能停在「等待中」。
        let result: Result<(String, String, Option<String>), KernelError> = async {
            let xbl = exchange_xbox_wam(&self.client, &ticket.ticket).await?;
            // xid / gtg / uhs 都在 XSTS **响应体**的 DisplayClaims 里，不在 Token 的 JWT 里。
            let xsts = exchange_xsts_with_identity(&self.client, &xbl).await?;
            let XstsAuth { token, uhs, xuid, gamertag } = xsts;
            let xuid = xuid.ok_or_else(|| {
                KernelError::Account("XSTS 响应里没有 xid（不是 Xbox 账户）".into())
            })?;
            let avatar = fetch_avatar(&self.client, &token, uhs.as_deref(), Some(&xuid)).await;
            Ok((xuid, gamertag, avatar))
        }
        .await;

        let (xuid, gamertag, avatar_url) = match result {
            Ok(value) => value,
            Err(error) => {
                self.publish_login_state(
                    LoginState::Failed,
                    Some(&error.to_string()),
                    Some(LoginErrorCode::Unknown),
                );
                return Err(error);
            }
        };

        let display_name = if gamertag.trim().is_empty() {
            xuid.clone()
        } else {
            gamertag
        };
        let account = self.save_account(
            display_name,
            Some(xuid),
            Some(ticket.account_id),
            avatar_url,
            None,
        )?;
        self.publish_login_state(LoginState::Done, None, None);
        Ok(account)
    }

    /// 退出登录：清除安全存储中的凭证与数据库记录。
    pub fn logout(&self) -> Result<(), KernelError> {
        // 清除凭证的失败必须留痕：登出的语义是「令牌不再可用」，静默忽略会让
        // 「点了登出但令牌仍留在盘上」这种安全事件完全不可见。
        // 仍继续执行库清理——否则一次密钥环故障会把用户卡在「登不出去」的状态。
        let accounts = self.list();
        for account in &accounts {
            #[cfg(windows)]
            managed::remove_refresh(&self.secret, &account.id)?;
            for service in [KEYRING_SERVICE.to_string(), access_service(), bedrock_service()] {
                if let Err(e) = self.secret.delete(&service, &account.id) {
                    log::warn!("[account] 登出时清除凭证失败（{service}）: {e}");
                }
            }
            if let Some(msa_user_id) = account.msa_user_id.as_deref() {
                xal_export::remove_account(
                    &xal_export::xal_root(self.paths.launcher_root()),
                    msa_user_id,
                );
            }
        }
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM core_account", [])?;
            Ok(())
        })?;
        let _ = xal_export::clear_managed(&xal_export::xal_root(self.paths.launcher_root()));
        self.publish_accounts(None);
        Ok(())
    }

    /// 手动刷新当前账户令牌（失败时前端提示重新登录）。
    pub async fn refresh(&self) -> Result<(), KernelError> {
        let account = self
            .current()
            .ok_or_else(|| KernelError::Account("未登录".into()))?;
        #[cfg(windows)]
        if managed::has_refresh(&self.secret, &account.id)? {
            return self.refresh_windows_profile(&account.id).await;
        }
        if self.load_auth(&account.id)?.is_some() {
            self.refresh_auth_locked(&account.id).await.map(|_| ())
        } else {
            self.do_refresh(&account).await
        }
    }

    /// 补齐头像：只对「已登录但没有头像」的账户跑一次。
    ///
    /// 旧版本登录写下的账户行没有 `avatar_url`。没有这条补取路径，老用户必须
    /// 退出再登录才能看到自己的头像——那不是一个可接受的修复。
    /// 返回最新头像 URL；仍为 None 时说明取不到（例如只完成了商店授权、没有 MSA 凭据）。
    pub async fn ensure_avatar(&self) -> Result<Option<String>, KernelError> {
        let account = self
            .current()
            .ok_or_else(|| KernelError::Account("未登录".into()))?;
        if let Some(url) = account.avatar_url.clone() {
            return Ok(Some(url));
        }
        #[cfg(windows)]
        if managed::has_refresh(&self.secret, &account.id)? {
            self.refresh_windows_profile(&account.id).await?;
            return Ok(self.find(&account.id)?.and_then(|row| row.avatar_url));
        }
        let xuid = account
            .xuid
            .clone()
            .ok_or_else(|| KernelError::Account("账户缺少 XUID，无法获取头像".into()))?;
        // 两条取票路径：有 MSA 令牌就走设备码那套；只完成过商店授权的账户没有
        // MSA 令牌，只能复用 WAM 缓存账户静默取票（不弹窗）。
        let xsts = match self.xsts_via_msa(&account).await {
            Some(xsts) => xsts,
            None => self.xsts_via_wam().await.ok_or_else(|| {
                KernelError::Account("暂时取不到 Xbox 票据，头像稍后再试".into())
            })?,
        };
        if xsts.xuid.as_deref() != Some(xuid.as_str()) {
            return Err(KernelError::Account("Xbox 头像凭证与账户不匹配".into()));
        }
        let avatar =
            fetch_avatar(&self.client, &xsts.token, xsts.uhs.as_deref(), Some(&xuid)).await;
        if let Some(url) = avatar.clone() {
            self.update_avatar(&account.id, &url)?;
        }
        Ok(avatar)
    }

    /// 用 MSA 令牌换 XSTS。access_token 只有一小时有效期，老账户行里的那份几乎
    /// 必然过期，所以失败后先用 refresh_token 换一张新的再试一次。
    async fn xsts_via_msa(&self, account: &AccountInfo) -> Option<XstsAuth> {
        let Ok(ms_token) = self.load_ms_token(account) else {
            return None;
        };
        let mut xbl = exchange_xbox(&self.client, &ms_token).await;
        if xbl.is_err() {
            self.do_refresh(account).await.ok()?;
            let retry = self.load_ms_token(account).ok()?;
            xbl = exchange_xbox(&self.client, &retry).await;
        }
        exchange_xsts_with_identity(&self.client, &xbl.ok()?).await.ok()
    }

    /// 复用 WAM 缓存账户静默取 Xbox 票据（不弹系统界面）。
    ///
    /// 只完成商店授权（WAM）的账户没有 MSA 令牌，这条是它唯一的取头像通道。
    /// WAM 是阻塞 API，必须放到阻塞线程池，不能占用 async 线程。
    async fn xsts_via_wam(&self) -> Option<XstsAuth> {
        #[cfg(windows)]
        {
            let client = self.client.clone();
            let ticket = self
                .runtime
                .spawn_blocking(crate::services::store_wam::xbox_ticket_silent)
                .await
                .ok()?
                .ok()?;
            let xbl = exchange_xbox_wam(&client, &ticket.ticket).await.ok()?;
            exchange_xsts_with_identity(&client, &xbl).await.ok()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// 头像落库并广播 `account.changed`：前端不用重新拉取账户就能换上新头像。
    fn update_avatar(&self, account_id: &str, url: &str) -> Result<(), KernelError> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE core_account SET avatar_url = ?1, updated_at = ?2 WHERE id = ?3",
                rusqlite::params![url, now_ms, account_id],
            )?;
            Ok(())
        })?;
        if let Some(account) = self.find(account_id)? {
            self.publish_accounts(Some(account));
        }
        Ok(())
    }

    /// 启动前准备受管登录。
    ///
    /// 顺序：回读游戏可能轮换过的 refresh_token → 需要时刷新整条链 → 导出 XAL。
    /// `enabled = false` 时只移除接管标记，不动游戏自身的登录数据。
    pub async fn prepare_launch(&self, enabled: bool) -> Result<(), KernelError> {
        let root = xal_export::xal_root(self.paths.launcher_root());
        if !enabled {
            xal_export::clear_managed(&root)?;
            return Ok(());
        }
        let Some(account) = self.current() else {
            // 没有当前账户时交还游戏登录，不能继续使用上次导出的账号。
            xal_export::clear_managed(&root)?;
            return Ok(());
        };
        let msa_user_id = account.msa_user_id.clone().filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                KernelError::Account(
                    "该账户缺少 Microsoft 账户标识，请重新登录；或在设置中关闭「使用启动器账号登录」".into(),
                )
            })?;

        let mut auth = match self.load_auth(&account.id)? {
            Some(auth) => auth,
            None => {
                // 升级自旧版本：只有 refresh_token，补一次完整认证链。
                let refresh = self
                    .secret
                    .get(KEYRING_SERVICE, &account.id)
                    .map_err(KernelError::Secret)?
                    .ok_or_else(|| {
                        KernelError::Account(
                            "本地凭证缺失，请重新登录 Microsoft 账户；或在设置中关闭「使用启动器账号登录」"
                                .into(),
                        )
                    })?;
                let msa = bedrock_auth::refresh_msa(&self.client, &refresh).await?;
                let built =
                    bedrock_auth::complete(&self.client, msa, Some(msa_user_id.clone())).await?;
                self.store_auth(&account.id, &built)?;
                self.persist_msa_tokens(&account.id, &built)?;
                built
            }
        };

        // 游戏启动后会用自己的 XAL 刷新并改写 Msa 文件；不先回读就会用旧令牌
        // 覆盖掉新令牌，下一次刷新必然失败。
        //
        // 回读到新 refresh_token 时必须连带作废本地 access_token：游戏轮换令牌
        // 说明它已经换过一张 access_token，我们手里这张随时可能被吊销。留着它
        // 会让 `needs_refresh` 判定为「无需刷新」，把一张坏令牌写进 XAL 文件。
        if let Some(rotated) = xal_export::read_back_refresh_token(&root, &msa_user_id) {
            if rotated != auth.msa.refresh_token {
                auth.msa.refresh_token = rotated.clone();
                auth.msa.expires_at_ms = 0;
                self.store_auth(&account.id, &auth)?;
                self.persist_msa_tokens(&account.id, &auth)?;
            }
        }

        let now = bedrock_auth::now_ms();
        if auth.needs_refresh(now) {
            match self.refresh_auth_locked(&account.id).await {
                Ok(next) => auth = next,
                Err(error) => {
                    if auth.can_launch_offline(now) {
                        log::warn!("[account] 刷新失败，改用仍有效的票据离线启动: {error}");
                    } else {
                        return Err(KernelError::Account(format!(
                            "账号凭证已过期，请重新登录；或在设置中关闭「使用启动器账号登录」后由游戏自行登录：{error}"
                        )));
                    }
                }
            }
        }

        let accounts = self
            .list()
            .into_iter()
            .filter_map(|item| {
                item.msa_user_id.clone().map(|msa_user_id| XalAccountEntry {
                    local_id: item.id,
                    msa_user_id,
                    gamertag: item.gamertag,
                    xuid: item.xuid,
                    avatar_url: item.avatar_url,
                    active: item.active,
                })
            })
            .collect::<Vec<_>>();
        xal_export::export(&root, &auth, &accounts)?;
        Ok(())
    }

    /// 关闭启动器托管（启动设置开关关闭时调用）。
    pub fn clear_launcher_managed(&self) -> Result<(), KernelError> {
        xal_export::clear_managed(&xal_export::xal_root(self.paths.launcher_root()))
    }

    /// 供游戏启动使用：取当前账户的 MSA + XSTS 凭证（自动刷新）。
    pub async fn credentials(&self) -> Result<Value, KernelError> {
        let account = self
            .current()
            .ok_or_else(|| KernelError::Account("未登录".into()))?;
        let ms_token = self.load_ms_token(&account)?;
        let xsts = self.exchange_xsts(&ms_token).await?;
        Ok(json!({
            "gamertag": account.gamertag,
            "xuid": account.xuid,
            "xsts_token": xsts,
        }))
    }

    // ---- 内部实现 ----

    /// 登录流程专用句柄：认证客户端在这里延迟创建，确保读到最新的系统代理。
    fn login_handles(&self) -> LoginHandles {
        let client = http_client::build_client(Duration::from_secs(30));
        let direct = if http_client::resolved_proxy().is_some() {
            Some(http_client::direct_client(Duration::from_secs(30)))
        } else {
            None
        };
        LoginHandles {
            db: self.db.clone(),
            events: self.events.clone(),
            secret: self.secret.clone(),
            client,
            direct,
            pending: self.pending_login.clone(),
            #[cfg(windows)]
            refresh_lock: self.refresh_lock.clone(),
            #[cfg(windows)]
            managed_sessions: self.managed_sessions.clone(),
        }
    }

    fn publish_login_state(
        &self,
        state: LoginState,
        reason: Option<&str>,
        code: Option<LoginErrorCode>,
    ) {
        publish_login_state_event(&self.events, state, reason, code, None);
    }

    fn store_auth(&self, account_id: &str, auth: &BedrockAuth) -> Result<(), KernelError> {
        let json = serde_json::to_string(auth)?;
        self.secret
            .set(&bedrock_service(), account_id, &json)
            .map_err(|error| KernelError::Secret(format!("保存认证链失败: {error}")))
    }

    fn load_auth(&self, account_id: &str) -> Result<Option<BedrockAuth>, KernelError> {
        let Some(raw) = self
            .secret
            .get(&bedrock_service(), account_id)
            .map_err(KernelError::Secret)?
        else {
            return Ok(None);
        };
        // 解析失败按「需要重新认证」处理：宁可多走一次刷新，也不要拿半个结构
        // 去导出 XAL 文件。
        Ok(serde_json::from_str(&raw).ok())
    }

    /// 同步旧键位（登录接口与部分历史逻辑仍读它们）。
    fn persist_msa_tokens(
        &self,
        account_id: &str,
        auth: &BedrockAuth,
    ) -> Result<(), KernelError> {
        // refresh_token 轮换后旧值立即失效，写入失败必须上抛。
        self.secret
            .set(KEYRING_SERVICE, account_id, &auth.msa.refresh_token)
            .map_err(|error| {
                KernelError::Secret(format!("保存轮换后的刷新令牌失败: {error}"))
            })?;
        if let Err(error) = self
            .secret
            .set(&access_service(), account_id, &auth.msa.access_token)
        {
            log::warn!("[account] 写入 access_token 失败（不影响登录状态）: {error}");
        }
        Ok(())
    }

    /// 单飞刷新整条认证链，并把公开身份写回数据库。
    async fn refresh_auth_locked(&self, account_id: &str) -> Result<BedrockAuth, KernelError> {
        let _guard = self.refresh_lock.lock().await;
        let existing = self
            .load_auth(account_id)?
            .ok_or_else(|| KernelError::Account("本地认证链缺失，请重新登录".into()))?;
        let next = match bedrock_auth::refresh(&self.client, &existing).await {
            Ok(next) => next,
            Err(KernelError::Account(reason)) if cfg!(windows) && reason == bedrock_auth::MSA_REAUTH_REQUIRED => {
                self.db.with_conn(|conn| {
                    conn.execute("UPDATE core_account SET needs_login = 1 WHERE id = ?1", [account_id])?;
                    Ok(())
                })?;
                self.publish_accounts(None);
                return Err(KernelError::Account("微软要求重新登录，请在账户列表重新登录原账户".into()));
            }
            Err(error) => return Err(error),
        };
        self.store_auth(account_id, &next)?;
        self.persist_msa_tokens(account_id, &next)?;

        let (xuid, gamertag) = next.identity();
        let now = bedrock_auth::now_ms();
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE core_account
                    SET gamertag = ?1, xuid = COALESCE(?2, xuid), updated_at = ?3, needs_login = 0
                  WHERE id = ?4",
                rusqlite::params![gamertag, xuid, now, account_id],
            )?;
            Ok(())
        })?;
        if let Some(account) = self.find(account_id)? {
            self.publish_accounts(Some(account));
        }
        Ok(next)
    }

    /// 写入账户记录并广播 `account.changed`。
    fn save_account(
        &self,
        gamertag: String,
        xuid: Option<String>,
        wam_account_id: Option<String>,
        avatar_url: Option<String>,
        msa_user_id: Option<String>,
    ) -> Result<AccountInfo, KernelError> {
        let now_ms = bedrock_auth::now_ms();
        // 同一 Xbox 账户重复登录必须复用同一行：否则多账号列表会出现两个
        // 看起来一样的条目，而凭证只挂在其中一行上。
        let existing = self.list().into_iter().find(|item| {
            (xuid.is_some() && item.xuid == xuid)
                || (msa_user_id.is_some() && item.msa_user_id == msa_user_id)
        });
        let account = AccountInfo {
            id: existing
                .as_ref()
                .map(|item| item.id.clone())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            gamertag,
            xuid,
            wam_account_id,
            avatar_url,
            msa_user_id: msa_user_id.or_else(|| existing.as_ref().and_then(|item| item.msa_user_id.clone())),
            active: true,
            needs_login: false,
        };
        self.db.with_conn(|conn| {
            let tx = conn.transaction()?;
            tx.execute("UPDATE core_account SET active = 0 WHERE active <> 0", [])?;
            match existing {
                Some(_) => {
                    tx.execute(
                        "UPDATE core_account
                            SET gamertag = ?1, xuid = ?2, wam_account_id = ?3,
                                avatar_url = ?4, msa_user_id = ?5, active = 1, updated_at = ?6
                          WHERE id = ?7",
                        rusqlite::params![
                            account.gamertag,
                            account.xuid,
                            account.wam_account_id,
                            account.avatar_url,
                            account.msa_user_id,
                            now_ms,
                            account.id
                        ],
                    )?;
                }
                None => {
                    tx.execute(
                        "INSERT INTO core_account
                             (id, gamertag, xuid, wam_account_id, avatar_url, msa_user_id,
                              active, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?7)",
                        rusqlite::params![
                            account.id,
                            account.gamertag,
                            account.xuid,
                            account.wam_account_id,
                            account.avatar_url,
                            account.msa_user_id,
                            now_ms
                        ],
                    )?;
                }
            }
            tx.commit()?;
            Ok(())
        })?;
        self.publish_accounts(Some(account.clone()));
        Ok(account)
    }

    fn load_ms_token(&self, account: &AccountInfo) -> Result<String, KernelError> {
        self.secret
            .get(&access_service(), &account.id)
            .map_err(KernelError::Secret)?
            .ok_or_else(|| {
                // 两条登录路径写入的是同一张 `core_account` 行，但只有设备码登录会往
                // 密钥环写 MSA 令牌。仅完成商店授权（WAM）时必然落到这里，因此文案
                // 必须同时点出两种成因，不能笼统说成「凭证过期」。
                KernelError::Account(
                    "缺少启动正版所需的 MSA 凭据：若仅完成了商店授权，请改用「登录正版（Microsoft）」完成设备码登录；若已登录过，可能是凭证已失效，请重新登录"
                        .into(),
                )
            })
    }

    async fn do_refresh(&self, account: &AccountInfo) -> Result<(), KernelError> {
        let refresh_token = self
            .secret
            .get(KEYRING_SERVICE, &account.id)
            .map_err(KernelError::Secret)?
            .ok_or_else(|| KernelError::Account("本地凭证缺失，请重新登录".into()))?;
        let resp = self
            .client
            .post(MSA_TOKEN_URL)
            .form(&[
                ("client_id", MS_CLIENT_ID),
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh_token),
                ("scope", bedrock_auth::MSA_SCOPE),
            ])
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        let access = resp
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Account("刷新令牌响应缺少 access_token".into()))?;
        let new_refresh = resp
            .get("refresh_token")
            .and_then(Value::as_str)
            .unwrap_or(&refresh_token);

        // MSA 每次刷新都可能轮换 refresh_token，**旧的随即失效**：轮换值没落盘
        // 就等于本地留了一个死令牌，下次刷新必然失败。因此这里必须上抛，而不是
        // 像此前那样 `let _ =` 吞掉——吞掉的代价是用户过一会儿莫名其妙掉登录。
        if new_refresh != refresh_token {
            self.secret
                .set(KEYRING_SERVICE, &account.id, new_refresh)
                .map_err(|e| KernelError::Secret(format!("保存轮换后的刷新令牌失败: {e}")))?;
        }
        // access_token 是短期的可再生产物：写失败只影响下一次刷新的时机，故不致命，
        // 但仍要留痕，避免「每次启动都刷新」这类问题无从定位。
        if let Err(e) = self.secret.set(&access_service(), &account.id, access) {
            log::warn!("[account] 写入 access_token 失败（不影响登录状态）: {e}");
        }
        Ok(())
    }

    /// 用 MSA access_token 换取 XSTS（RelyingParty xboxlive.com）。
    async fn exchange_xsts(&self, ms_access: &str) -> Result<String, KernelError> {
        let xbl = exchange_xbox(&self.client, ms_access).await?;
        exchange_xsts(&self.client, &xbl).await
    }
}

/// 判断后台任务是否仍是当前登录流程。
///
/// 用户取消或重新发起登录时 `pending` 会被替换/清空，旧任务据此在下一个检查点
/// 静默退出，不广播任何状态，也不写入账户。
fn login_is_current(pending: &Arc<Mutex<Option<PendingLogin>>>, key: &LoginKey) -> bool {
    pending
        .lock()
        .as_ref()
        .is_some_and(|current| match (current, key) {
            (PendingLogin::Device { device_code, .. }, LoginKey::Device(expected)) => {
                device_code == expected
            }
            (PendingLogin::Web { state, .. }, LoginKey::Web(expected)) => state == expected,
            _ => false,
        })
}

/// 后台轮询授权并完成登录。`pending` 用于在流程结束时清空「进行中」标记，
/// 以便用户失败后能再次发起登录。
async fn poll_login_completion(
    handles: LoginHandles,
    key: LoginKey,
    interval_sec: u64,
    expires_in_sec: u64,
    expected_xuid: Option<String>,
    #[cfg(windows)] reauth_id: Option<String>,
) {
    let deadline = Instant::now() + Duration::from_secs(expires_in_sec.max(60));
    let mut interval = Duration::from_secs(interval_sec.max(1));
    let LoginKey::Device(device_code) = &key else {
        return;
    };
    let mut transient_failures = 0u32;

    let ms_token = loop {
        if !login_is_current(&handles.pending, &key) {
            return;
        }
        if Instant::now() >= deadline {
            fail_login(
                &handles,
                &key,
                LoginFailure::new(LoginErrorCode::Expired, "授权超时，请重试"),
            );
            return;
        }
        tokio::time::sleep(interval).await;
        if !login_is_current(&handles.pending, &key) {
            return;
        }

        let form = [
            ("client_id", DEVICE_CODE_CLIENT_ID),
            (
                "grant_type",
                if cfg!(windows) { "device_code" } else { "urn:ietf:params:oauth:grant-type:device_code" },
            ),
            ("device_code", device_code.as_str()),
        ];
        let response = match post_form_with_fallback(&handles, MSA_TOKEN_URL, &form).await {
            Ok(response) => {
                transient_failures = 0;
                response
            }
            Err(failure) if failure.transient() && transient_failures < 3 => {
                transient_failures += 1;
                log::warn!(
                    "[account] 令牌轮询瞬时失败（第 {transient_failures} 次），稍后重试: {}",
                    failure.detail
                );
                continue;
            }
            Err(failure) => {
                fail_login(&handles, &key, failure);
                return;
            }
        };
        // 请求期间用户可能已取消并重新发起：旧响应必须丢弃。
        if !login_is_current(&handles.pending, &key) {
            return;
        }

        let status = response.status();
        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(error) => {
                fail_login(
                    &handles,
                    &key,
                    LoginFailure::new(
                        LoginErrorCode::Network,
                        format!("令牌响应解析失败: {error}"),
                    ).with_http_status(status),
                );
                return;
            }
        };
        if !login_is_current(&handles.pending, &key) {
            return;
        }

        if let Some(access) = body.get("access_token").and_then(Value::as_str) {
            let oid = identify_oid(&body);
            break (
                access.to_string(),
                body.get("refresh_token")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                oid,
                body.get("expires_in")
                    .and_then(Value::as_i64)
                    .unwrap_or(3600)
                    .max(60),
            );
        }
        // 错误处理：authorization_pending 继续等待，slow_down 扩大间隔，其余失败终止。
        let error = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        match error {
            "authorization_pending" => continue,
            "slow_down" => {
                interval += Duration::from_secs(5);
                continue;
            }
            other => {
                fail_login(
                    &handles,
                    &key,
                    classify_oauth(
                        other,
                        body.get("error_description").and_then(Value::as_str),
                    ).with_http_status(status),
                );
                return;
            }
        }
    };

    let (access, refresh, oid, expires_in) = ms_token;
    let Some(refresh) = refresh.filter(|value| !value.is_empty()) else {
        fail_login(
            &handles,
            &key,
            LoginFailure::new(
                LoginErrorCode::Unknown,
                "Microsoft 未返回刷新令牌，无法保持登录",
            ),
        );
        return;
    };
    let msa = MsaCredentials {
        access_token: access,
        refresh_token: refresh,
        expires_at_ms: bedrock_auth::now_ms() + expires_in * 1000,
        user_id: oid.clone().unwrap_or_default(),
    };
    #[cfg(windows)]
    complete_windows_login(&handles, &key, msa, expected_xuid.as_deref(), reauth_id.as_deref()).await;
    #[cfg(not(windows))]
    complete_login(&handles, &key, msa, oid, expected_xuid.as_deref()).await;
}

/// 用 MSA 凭证完成 XBL/XSTS 认证、保存账户并广播最终状态。
///
/// 设备码轮询和内置授权码回调共用这一段；`key` 保证旧流程不会覆盖新流程。
#[cfg(windows)]
async fn complete_windows_login(handles: &LoginHandles, key: &LoginKey, msa: MsaCredentials, expected_xuid: Option<&str>, reauth_id: Option<&str>) {
    use zeroize::Zeroizing;
    let access = Zeroizing::new(msa.access_token);
    let refresh = Zeroizing::new(msa.refresh_token);
    if !login_is_current(&handles.pending, key) { return; }
    publish_login_state_event(&handles.events, LoginState::Authorized, None, None, None);
    let _refresh_guard = handles.refresh_lock.lock().await;
    if !login_is_current(&handles.pending, key) { return; }
    let (profile, prepared) = match managed::prepare_login(&handles.secret, &access, expected_xuid).await {
        Ok(result) => result,
        Err(error) => { fail_login(handles,key,LoginFailure::new(LoginErrorCode::Unknown,error.to_string())); return; }
    };
    if expected_xuid.is_some_and(|expected| expected != profile.xuid) {
        fail_login(handles,key,LoginFailure::new(LoginErrorCode::AccountMismatch,"请在浏览器使用要重新登录的 Xbox 账户")); return;
    }
    if !login_is_current(&handles.pending,key) { return; }
    let result = handles.db.with_conn(|conn| {
        let tx = conn.transaction()?;
        let id = reauth_id.map(str::to_owned).unwrap_or_else(|| Uuid::new_v4().to_string());
        let now=bedrock_auth::now_ms();
        if reauth_id.is_some() {
            let updated = tx.execute("UPDATE core_account SET gamertag=?2, avatar_url=COALESCE(?4,avatar_url), msa_user_id=?5, updated_at=?6, needs_login=0 WHERE id=?1 AND xuid=?3",
                rusqlite::params![id,profile.gamertag,profile.xuid,profile.avatar,msa.user_id,now])?;
            if updated != 1 { return Err(KernelError::Account("原账户已删除或身份已改变，请重新添加".into())); }
        } else {
            tx.execute("INSERT INTO core_account (id,gamertag,xuid,avatar_url,msa_user_id,active,created_at,updated_at,needs_login) VALUES (?1,?2,?3,?4,?5,0,?6,?6,0)",
                rusqlite::params![id,profile.gamertag,profile.xuid,profile.avatar,msa.user_id,now])?;
        }
        managed::save_refresh(&handles.secret,&id,&refresh)?;
        if let Err(error) = tx.commit() {
            if reauth_id.is_none() { let _ = managed::remove_refresh(&handles.secret, &id); }
            return Err(error.into());
        }
        Ok(id)
    });
    let id=match result { Ok(id)=>id, Err(error)=>{ fail_login(handles,key,LoginFailure::new(LoginErrorCode::Unknown,error.to_string())); return; } };
    if !login_is_current(&handles.pending,key) { return; }
    managed::cache_session(&handles.managed_sessions, id.clone(), profile.xuid, prepared);
    *handles.pending.lock()=None;
    handles.events.publish("account.login.state",json!({"state":LoginState::Done,"reason":null,"code":null,"account_id":id}));
    let active=handles.db.with_conn(|conn| {
        conn.query_row("SELECT id,gamertag,xuid,avatar_url FROM core_account WHERE active=1 LIMIT 1",[],|r|Ok(json!({"id":r.get::<_,String>(0)?,"gamertag":r.get::<_,String>(1)?,"xuid":r.get::<_,Option<String>>(2)?,"avatar_url":r.get::<_,Option<String>>(3)?,"active":true}))).map_err(KernelError::Database)
    }).unwrap_or(Value::Null);
    handles.events.publish("account.changed",json!({"account":active,"windows_account_id":id}));
}

async fn complete_login(
    handles: &LoginHandles,
    key: &LoginKey,
    msa: MsaCredentials,
    oid: Option<String>,
    expected_xuid: Option<&str>,
) {
    if !login_is_current(&handles.pending, key) {
        return;
    }
    // 浏览器已确认授权：先让界面从「等待授权」切换到「正在完成登录」。
    publish_login_state_event(&handles.events, LoginState::Authorized, None, None, None);

    // 认证链：XBL → 三个 XSTS。登录阶段不做 Minecraft 购买校验。
    let auth = match bedrock_auth::complete(&handles.client, msa, oid.clone()).await {
        Ok(auth) => auth,
        Err(error) => {
            fail_login(
                handles,
                key,
                LoginFailure::new(LoginErrorCode::Unknown, error.friendly()),
            );
            return;
        }
    };
    if !login_is_current(&handles.pending, key) {
        return;
    }

    let (xuid, gamertag) = auth.identity();
    if expected_xuid.is_some_and(|expected| Some(expected) != xuid.as_deref()) {
        fail_login(handles, key, LoginFailure::new(LoginErrorCode::AccountMismatch, "请在浏览器使用要重新登录的 Xbox 账户"));
        return;
    }
    let msa_user_id = auth.msa.user_id.clone();
    let avatar_url = fetch_avatar(
        &handles.client,
        &auth.xsts_live.token,
        Some(auth.xsts_live.uhs.as_str()),
        xuid.as_deref(),
    )
    .await;
    if !login_is_current(&handles.pending, key) {
        return;
    }

    // 同一 Xbox 账户复用已有行：重复登录不应产生两个一模一样的账户。
    let existing_id: Option<String> = handles
        .db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT id FROM core_account
                  WHERE (?1 IS NOT NULL AND xuid = ?1)
                     OR (?2 IS NOT NULL AND msa_user_id = ?2)
                  ORDER BY updated_at DESC LIMIT 1",
                rusqlite::params![xuid, msa_user_id],
                |row| row.get(0),
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(KernelError::Database(other)),
            })
        })
        .unwrap_or(None);
    let id = existing_id.clone().unwrap_or_else(|| Uuid::new_v4().to_string());
    let account = AccountInfo {
        id: id.clone(),
        gamertag,
        xuid,
        wam_account_id: None,
        avatar_url,
        msa_user_id: Some(msa_user_id),
        active: true,
        needs_login: false,
    };

    // 先把凭证写进安全存储，**写失败即视为登录失败**：否则界面显示已登录、
    // 安全存储里却没有令牌，用户重启后掉登录且没有任何线索。
    let auth_json = match serde_json::to_string(&auth) {
        Ok(json) => json,
        Err(error) => {
            fail_login(
                handles,
                key,
                LoginFailure::new(
                    LoginErrorCode::Unknown,
                    format!("序列化认证链失败: {error}"),
                ),
            );
            return;
        }
    };
    let mut written: Vec<String> = Vec::new();
    for (service, value) in [
        (bedrock_service(), auth_json.as_str()),
        (KEYRING_SERVICE.to_string(), auth.msa.refresh_token.as_str()),
        (access_service(), auth.msa.access_token.as_str()),
    ] {
        if let Err(error) = handles.secret.set(&service, &id, value) {
            for service in &written {
                let _ = handles.secret.delete(service.as_str(), &id);
            }
            fail_login(
                handles,
                key,
                LoginFailure::new(
                    LoginErrorCode::Unknown,
                    format!("保存登录凭证失败: {error}"),
                ),
            );
            return;
        }
        written.push(service);
    }

    let now_ms = bedrock_auth::now_ms();
    let saved = handles.db.with_conn(|conn| {
        let tx = conn.transaction()?;
        if !cfg!(windows) { tx.execute("UPDATE core_account SET active = 0 WHERE active <> 0", [])?; }
        match existing_id {
            Some(_) => {
                tx.execute(
                    "UPDATE core_account
                        SET gamertag = ?1, xuid = ?2,
                            avatar_url = ?3, msa_user_id = ?4, active = CASE WHEN ?7 THEN active ELSE 1 END, updated_at = ?5, needs_login = 0
                      WHERE id = ?6",
                    rusqlite::params![
                        account.gamertag,
                        account.xuid,
                        account.avatar_url,
                        account.msa_user_id,
                        now_ms,
                        account.id,
                        cfg!(windows)
                    ],
                )?;
            }
            None => {
                tx.execute(
                    "INSERT INTO core_account
                         (id, gamertag, xuid, wam_account_id, avatar_url, msa_user_id,
                          active, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?8, ?7, ?7)",
                    rusqlite::params![
                        account.id,
                        account.gamertag,
                        account.xuid,
                        account.wam_account_id,
                        account.avatar_url,
                        account.msa_user_id,
                        now_ms,
                        !cfg!(windows)
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    });
    if let Err(error) = saved {
        for service in &written {
            let _ = handles.secret.delete(service.as_str(), &id);
        }
        fail_login(
            handles,
            key,
            LoginFailure::new(LoginErrorCode::Unknown, format!("保存账户失败: {error}")),
        );
        return;
    }
    finish_login(handles, key, LoginState::Done, None, None, None);
    let active = if cfg!(windows) {
        handles.db.with_conn(|conn| {
            conn.query_row("SELECT id,gamertag,xuid,avatar_url FROM core_account WHERE active=1 LIMIT 1", [], |r| {
                Ok(json!({"id":r.get::<_,String>(0)?,"gamertag":r.get::<_,String>(1)?,"xuid":r.get::<_,Option<String>>(2)?,"avatar_url":r.get::<_,Option<String>>(3)?,"active":true}))
            }).map_err(KernelError::Database)
        }).unwrap_or(Value::Null)
    } else { json!(account) };
    handles.events.publish("account.changed", json!({ "account": active }));
}

/// 从设备码/授权码令牌响应里取 MSA 账户对象 ID。
fn identify_oid(body: &Value) -> Option<String> {
    body.get("id_token")
        .and_then(Value::as_str)
        .and_then(|token| {
            let payload = decode_jwt_payload(token)?;
            payload
                .get("oid")
                .or_else(|| payload.get("sub"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            body.get("user_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// 从令牌响应构造 `MsaCredentials`；错误统一转成可映射的 `LoginFailure`。
fn msa_from_body(body: &Value) -> Result<MsaCredentials, LoginFailure> {
    if let Some(error) = body.get("error").and_then(Value::as_str) {
        return Err(classify_oauth(
            error,
            body.get("error_description").and_then(Value::as_str),
        ));
    }
    let access = body
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            LoginFailure::new(LoginErrorCode::Network, "令牌响应缺少 access_token")
        })?;
    let refresh = body
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            LoginFailure::new(
                LoginErrorCode::Unknown,
                "Microsoft 未返回刷新令牌，无法保持登录",
            )
        })?;
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_i64)
        .unwrap_or(3600)
        .max(60);
    Ok(MsaCredentials {
        access_token: access.to_string(),
        refresh_token: refresh.to_string(),
        expires_at_ms: bedrock_auth::now_ms() + expires_in * 1000,
        user_id: identify_oid(body).unwrap_or_default(),
    })
}

/// 一次内置登录的结果文件内容（由 Android WebView Activity 写入）。
#[derive(Debug, serde::Deserialize)]
struct AuthWebResult {
    #[serde(default)]
    redirect_url: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

fn read_auth_web_result(path: &std::path::Path) -> Option<AuthWebResult> {
    let raw = std::fs::read(path).ok()?;
    // 解析成功才删除：Activity 正在写入时可能读到半截 JSON，下一次轮询再试。
    let result = serde_json::from_slice(&raw).ok()?;
    let _ = std::fs::remove_file(path);
    Some(result)
}

/// 等待 Android WebView 把授权码回调写入结果文件。
async fn watch_web_result(
    handles: LoginHandles,
    key: LoginKey,
    result_path: std::path::PathBuf,
) {
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        if !login_is_current(&handles.pending, &key) {
            return;
        }
        if Instant::now() >= deadline {
            fail_login(
                &handles,
                &key,
                LoginFailure::new(LoginErrorCode::Expired, "内置登录超时，请重试"),
            );
            return;
        }
        if let Some(result) = read_auth_web_result(&result_path) {
            if let Some(error) = result.error {
                match error.as_str() {
                    "cancelled" => {
                        finish_login(
                            &handles,
                            &key,
                            LoginState::Cancelled,
                            Some("已取消登录"),
                            None,
                            None,
                        );
                    }
                    "web_ssl" => {
                        fail_login(
                            &handles,
                            &key,
                            LoginFailure::new(
                                LoginErrorCode::WebSsl,
                                "内置登录页证书校验失败",
                            ),
                        );
                    }
                    "web_network" => {
                        fail_login(
                            &handles,
                            &key,
                            LoginFailure::new(
                                LoginErrorCode::WebNetwork,
                                "内置登录页加载失败",
                            ),
                        );
                    }
                    "web_blocked" => {
                        fail_login(
                            &handles,
                            &key,
                            LoginFailure::new(
                                LoginErrorCode::WebBlocked,
                                "登录页尝试跳出 Microsoft 域",
                            ),
                        );
                    }
                    other => {
                        fail_login(
                            &handles,
                            &key,
                            LoginFailure::new(LoginErrorCode::Unknown, other),
                        );
                    }
                }
                return;
            }
            if let Some(redirect_url) = result.redirect_url {
                // 回调无法完成时也要落最终状态，否则界面会一直停在「等待授权」。
                if let Err(failure) = complete_web_login(&handles, &key, &redirect_url).await {
                    fail_login(&handles, &key, failure);
                }
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// 校验内置登录回调并换取 MSA 令牌。
///
/// 返回 `Err` 表示回调本身不可用（地址/state/授权码异常），由调用方统一广播失败；
/// 令牌交换等已在内部处理并广播的失败返回 `Ok(())`，避免重复落状态。
async fn complete_web_login(
    handles: &LoginHandles,
    key: &LoginKey,
    redirect_url: &str,
) -> Result<(), LoginFailure> {
    let LoginKey::Web(expected_state) = key else {
        return Ok(());
    };
    let url = reqwest::Url::parse(redirect_url).map_err(|_| {
        LoginFailure::new(LoginErrorCode::Unknown, "内置登录回调不是合法 URL")
    })?;
    let expected = reqwest::Url::parse(bedrock_auth::MSA_REDIRECT_URI).map_err(|_| {
        LoginFailure::new(LoginErrorCode::Config, "内置登录回调地址配置无效")
    })?;
    // 精确校验注册的 redirect_uri，防止把任意回调当授权码。
    if url.scheme() != expected.scheme()
        || url.host_str() != expected.host_str()
        || url.path() != expected.path()
    {
        return Err(LoginFailure::new(
            LoginErrorCode::Config,
            "内置登录回调 redirect_uri 不匹配",
        ));
    }

    let mut code = None;
    let mut state = None;
    let mut error = None;
    let mut error_description = None;
    for (name, value) in url.query_pairs() {
        match name.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "error_description" => error_description = Some(value.into_owned()),
            _ => {}
        }
    }
    if state.as_deref() != Some(expected_state.as_str()) {
        return Err(LoginFailure::new(
            LoginErrorCode::InvalidCode,
            "内置登录 state 校验失败",
        ));
    }
    if !login_is_current(&handles.pending, key) {
        return Ok(());
    }
    if let Some(error) = error {
        fail_login(
            handles,
            key,
            classify_oauth(&error, error_description.as_deref()),
        );
        return Ok(());
    }
    let Some(code) = code.filter(|value| !value.is_empty()) else {
        return Err(LoginFailure::new(
            LoginErrorCode::InvalidCode,
            "微软回调缺少授权码",
        ));
    };

    publish_login_state_event(&handles.events, LoginState::Authorized, None, None, None);
    let form = [
        ("client_id", MS_CLIENT_ID),
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", bedrock_auth::MSA_REDIRECT_URI),
        ("scope", bedrock_auth::MSA_SCOPE),
    ];
    let response = match post_form_with_retry(handles, MSA_TOKEN_URL, &form).await {
        Ok(response) => response,
        Err(failure) => {
            fail_login(handles, key, failure);
            return Ok(());
        }
    };
    if !login_is_current(&handles.pending, key) {
        return Ok(());
    }
    let status = response.status();
    let body: Value = match response.json().await {
        Ok(body) => body,
        Err(error) => {
            fail_login(
                handles,
                key,
                LoginFailure::new(
                    LoginErrorCode::Network,
                    format!("令牌响应解析失败: {error}"),
                ).with_http_status(status),
            );
            return Ok(());
        }
    };
    let msa = match msa_from_body(&body) {
        Ok(msa) => msa,
        Err(failure) => {
            fail_login(handles, key, failure.with_http_status(status));
            return Ok(());
        }
    };
    let oid = identify_oid(&body);
    complete_login(handles, key, msa, oid, None).await;
    Ok(())
}

fn publish_login_state_event(
    events: &EventBus,
    state: LoginState,
    reason: Option<&str>,
    code: Option<LoginErrorCode>,
    http_status: Option<u16>,
) {
    if matches!(state, LoginState::Failed) {
        report_login_failure(code, http_status);
    }
    events.publish(
        "account.login.state",
        json!({ "state": state, "reason": reason, "code": code }),
    );
}

fn report_login_failure(code: Option<LoginErrorCode>, http_status: Option<u16>) {
    use crate::services::telemetry::{try_report_context, Cause, ErrorCode, Stage};

    let (error_code, cause) = match code {
        Some(LoginErrorCode::Declined | LoginErrorCode::Expired | LoginErrorCode::InvalidCode) => return,
        Some(LoginErrorCode::Network) => (ErrorCode::AccountLoginNetwork, Cause::Network),
        Some(LoginErrorCode::Timeout) => (ErrorCode::AccountLoginNetwork, Cause::Timeout),
        Some(LoginErrorCode::Proxy) => (ErrorCode::AccountLoginNetwork, Cause::Proxy),
        Some(LoginErrorCode::WebNetwork) => (ErrorCode::AccountLoginNetwork, Cause::WebNetwork),
        Some(LoginErrorCode::WebSsl) => (ErrorCode::AccountLoginNetwork, Cause::Tls),
        Some(LoginErrorCode::Server) => (ErrorCode::AccountLoginFailed, Cause::Server),
        Some(LoginErrorCode::AccountMismatch) => (ErrorCode::AccountLoginFailed, Cause::AccountMismatch),
        Some(LoginErrorCode::Config) => (ErrorCode::AccountLoginFailed, Cause::Configuration),
        Some(LoginErrorCode::WebBlocked) => (ErrorCode::AccountLoginFailed, Cause::WebBlocked),
        Some(LoginErrorCode::WebPasskey) => (ErrorCode::AccountLoginFailed, Cause::WebPasskey),
        Some(LoginErrorCode::Unknown) | None => (ErrorCode::AccountLoginFailed, Cause::Unknown),
    };
    try_report_context(error_code, Stage::AccountLogin, cause, http_status);
}

/// 只有仍是当前流程时才清空 pending 并广播最终状态。
fn finish_login(
    handles: &LoginHandles,
    key: &LoginKey,
    state: LoginState,
    reason: Option<&str>,
    code: Option<LoginErrorCode>,
    http_status: Option<u16>,
) {
    if !login_is_current(&handles.pending, key) {
        return;
    }
    *handles.pending.lock() = None;
    publish_login_state_event(&handles.events, state, reason, code, http_status);
}

fn fail_login(handles: &LoginHandles, key: &LoginKey, failure: LoginFailure) {
    log::warn!(
        "[account] 登录失败（{:?}）：{}",
        failure.code,
        failure.detail
    );
    finish_login(
        handles,
        key,
        LoginState::Failed,
        Some(&failure.detail),
        Some(failure.code),
        failure.http_status,
    );
}

/// 登录流程还没建立 pending 时的启动失败（例如设备码接口不可达）。
fn fail_start(handles: &LoginHandles, failure: LoginFailure) {
    log::warn!(
        "[account] 登录启动失败（{:?}）：{}",
        failure.code,
        failure.detail
    );
    publish_login_state_event(
        &handles.events,
        LoginState::Failed,
        Some(&failure.detail),
        Some(failure.code),
        failure.http_status,
    );
}

async fn send_form(
    client: &Client,
    url: &str,
    form: &[(&str, &str)],
) -> reqwest::Result<reqwest::Response> {
    client.post(url).header(reqwest::header::ACCEPT, "application/json").form(form).send().await
}

/// 认证请求：代理失败时用直连客户端重试一次。
async fn post_form_with_fallback(
    handles: &LoginHandles,
    url: &str,
    form: &[(&str, &str)],
) -> Result<reqwest::Response, LoginFailure> {
    match send_form(&handles.client, url, form).await {
        Ok(response) => Ok(response),
        Err(error) if is_transport_error(&error) => {
            if let Some(direct) = &handles.direct {
                log::warn!("[account] 认证请求代理失败，回退直连: {error}");
                return send_form(direct, url, form)
                    .await
                    .map_err(|error| classify_transport(&error, true));
            }
            Err(classify_transport(&error, false))
        }
        Err(error) => Err(classify_transport(&error, false)),
    }
}

/// 一次性认证请求：瞬时传输错误最多重试 3 次（2s / 4s / 8s）。
async fn post_form_with_retry(
    handles: &LoginHandles,
    url: &str,
    form: &[(&str, &str)],
) -> Result<reqwest::Response, LoginFailure> {
    let mut attempt = 0u32;
    loop {
        match post_form_with_fallback(handles, url, form).await {
            Ok(response) => return Ok(response),
            Err(failure) if failure.transient() && attempt < 3 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
            Err(failure) => return Err(failure),
        }
    }
}

fn is_transport_error(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request()
}

fn classify_transport(error: &reqwest::Error, fallback_used: bool) -> LoginFailure {
    if error.is_timeout() {
        LoginFailure::new(LoginErrorCode::Timeout, error.to_string())
    } else if fallback_used {
        // 代理与直连都失败：优先提示代理不可用，用户可以直接关闭代理排查。
        LoginFailure::new(LoginErrorCode::Proxy, error.to_string())
    } else {
        LoginFailure::new(LoginErrorCode::Network, error.to_string())
    }
}

fn classify_oauth(error: &str, description: Option<&str>) -> LoginFailure {
    let code = match error {
        "access_denied" | "authorization_declined" => LoginErrorCode::Declined,
        "expired_token" | "invalid_grant" => LoginErrorCode::Expired,
        "bad_verification_code" => LoginErrorCode::InvalidCode,
        "invalid_client" | "unauthorized_client" => LoginErrorCode::Config,
        "temporarily_unavailable" => LoginErrorCode::Server,
        _ => LoginErrorCode::Unknown,
    };
    let detail = match description.filter(|value| !value.trim().is_empty()) {
        Some(description) => format!("{error}: {description}"),
        None => error.to_string(),
    };
    LoginFailure::new(code, detail)
}

/// 把一次性代码补进授权链接。
///
/// 微软设备码页面接受 `otc` 查询参数，打开后自动填入用户码；用户只需确认账户，
/// 不再需要手工抄写代码。忽略空值，避免生成一个只有 `?otc=` 的无效链接。
fn is_device_verification_url(value: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
            && url.port().is_none() && matches!(url.host_str(), Some("www.microsoft.com" | "microsoft.com" | "login.microsoftonline.com" | "login.live.com" | "microsoftonline.com"))
    })
}

fn complete_verification_uri(verification_uri: &str, user_code: &str) -> String {
    if verification_uri.trim().is_empty() || user_code.trim().is_empty() {
        return verification_uri.to_string();
    }
    let separator = if verification_uri.contains('?') { '&' } else { '?' };
    format!(
        "{verification_uri}{separator}otc={}",
        encode_query_component(user_code)
    )
}

/// 按 RFC 3986 对查询参数值做百分号编码。
fn encode_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
    }
    encoded
}

/// WAM 票据换 XBL User Token。
///
/// WAM 的 Xbox scope 票据本身就是 RPS ticket，**不能再加 `d=` 前缀**。
/// LeviLauncher 的 `xblUserAuth` 也是原样传入。失败时把响应体带出来，避免
/// 只看到一句「网络请求失败」。
async fn exchange_xbox_wam(client: &Client, ticket: &str) -> Result<String, KernelError> {
    let response = client
        .post(XBOX_AUTH_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": ticket,
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        }))
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(KernelError::Account(format!(
            "XBL 用户认证失败（{status}）：{}",
            body.chars().take(300).collect::<String>()
        )));
    }
    let value: Value = serde_json::from_str(&body)
        .map_err(|e| KernelError::Account(format!("XBL 响应不是 JSON: {e}")))?;
    value
        .get("Token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .ok_or_else(|| KernelError::Account("XBL 响应缺少 Token".into()))
}

/// Xbox Live 用户认证。
async fn exchange_xbox(client: &Client, ms_access: &str) -> Result<String, KernelError> {
    let resp = client
        .post(XBOX_AUTH_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={ms_access}"),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        }))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    resp.get("Token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| KernelError::Account("Xbox 认证响应缺少 Token".into()))
}

/// XSTS 响应：Token + 身份（xid / gtg 在响应体的 DisplayClaims 里）。
#[derive(Debug, Clone)]
struct XstsAuth {
    token: String,
    /// 用户的私有化哈希（uhs）。请求 Xbox 档案接口时需要 `XBL3.0 x=<uhs>;<token>`
    /// 形式的授权头，和 Token 一样来自 XSTS 响应体。
    uhs: Option<String>,
    xuid: Option<String>,
    gamertag: String,
}

/// XSTS 授权（RelyingParty `http://xboxlive.com`，MCBE 使用）。
///
/// 身份必须从**响应体**的 `DisplayClaims.xui[0]` 取：`Token` 是 JWT，但
/// `DisplayClaims` 是响应体的顶层字段，不在 JWT payload 里。
async fn exchange_xsts_with_identity(
    client: &Client,
    xbl_token: &str,
) -> Result<XstsAuth, KernelError> {
    let response = client
        .post(XSTS_AUTH_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": {
                "SandboxId": "RETAIL",
                "UserTokens": [xbl_token],
            },
            "RelyingParty": "http://xboxlive.com",
            "TokenType": "JWT",
        }))
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(KernelError::Account(format!(
            "XSTS 授权失败（{status}）：{}",
            body.chars().take(300).collect::<String>()
        )));
    }
    let resp: Value = serde_json::from_str(&body)
        .map_err(|e| KernelError::Account(format!("XSTS 响应不是 JSON: {e}")))?;
    let token = resp
        .get("Token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| KernelError::Account("XSTS 响应缺少 Token".into()))?;
    let claim = resp
        .get("DisplayClaims")
        .and_then(|claims| claims.get("xui"))
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    let xuid = claim
        .and_then(|item| item.get("xid"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let gamertag = claim
        .and_then(|item| item.get("gtg").or_else(|| item.get("gt")))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "玩家".to_string());
    let uhs = claim
        .and_then(|item| item.get("uhs"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(XstsAuth {
        token,
        uhs,
        xuid,
        gamertag,
    })
}

/// 取 Xbox 档案头像 URL（`GameDisplayPicRaw`）。
///
/// 失败一律返回 None 并只记一条 warn：头像缺失是可以接受的降级，
/// 但把它变成登录失败就会让用户莫名其妙地登不进去。
///
/// 授权头是 `XBL3.0 x=<uhs>;<xsts_token>`，两个值都来自同一次 XSTS 响应；
/// 少了 uhs 服务端只会回 401，所以这里直接放弃，不去发一次注定失败的请求。
async fn fetch_avatar(
    client: &Client,
    xsts_token: &str,
    uhs: Option<&str>,
    xuid: Option<&str>,
) -> Option<String> {
    let (Some(uhs), Some(xuid)) = (uhs, xuid) else {
        log::debug!("[account] 缺少 uhs/xuid，跳过头像获取");
        return None;
    };
    let url = XBOX_PROFILE_URL.replace("{xuid}", xuid);
    let request = client
        .get(&url)
        .query(&[("settings", "GameDisplayPicRaw")])
        .header("Authorization", format!("XBL3.0 x={uhs};{xsts_token}"))
        .header("x-xbl-contract-version", "3")
        .header("Accept", "application/json")
        .send();
    let response = match tokio::time::timeout(AVATAR_TIMEOUT, request).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            log::warn!("[account] 头像请求失败: {error}");
            return None;
        }
        Err(_) => {
            log::warn!("[account] 头像请求超时");
            return None;
        }
    };
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        log::warn!(
            "[account] 头像接口返回 {status}: {}",
            body.chars().take(200).collect::<String>()
        );
        return None;
    }
    let body: Value = match response.json().await {
        Ok(value) => value,
        Err(error) => {
            log::warn!("[account] 头像响应不是 JSON: {error}");
            return None;
        }
    };
    avatar_from_profile(&body)
}

/// 从档案响应体里挑出头像地址（单独成函数，便于单测）。
fn avatar_from_profile(body: &Value) -> Option<String> {
    body.get("profileUsers")?
        .as_array()?
        .first()?
        .get("settings")?
        .as_array()?
        .iter()
        .find(|setting| setting.get("id").and_then(Value::as_str) == Some("GameDisplayPicRaw"))
        .and_then(|setting| setting.get("value"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// 只要 XSTS token 的调用方。
async fn exchange_xsts(client: &Client, xbl_token: &str) -> Result<String, KernelError> {
    Ok(exchange_xsts_with_identity(client, xbl_token).await?.token)
}

/// 从 Xbox 认证响应提取身份（xuid / gamertag）。
fn xbl_identity(xbl_token: &str) -> (Option<String>, String) {
    // 尝试从 JWT payload 中解出 DisplayClaims（不严格校验签名，仅读取）。
    let claims = decode_jwt_payload(xbl_token);
    let xui = claims
        .as_ref()
        .and_then(|c| c.get("DisplayClaims"))
        .and_then(|c| c.get("xui"))
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first());
    let xuid = xui.and_then(|u| u.get("xid")).and_then(Value::as_str).map(str::to_string);
    let gamertag = xui
        .and_then(|u| u.get("gtg").or_else(|| u.get("gt")))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "玩家".to_string());
    (xuid, gamertag)
}

/// 解 JWT 的 payload 段（base64url 解码 + JSON 解析，失败返回 None）。
fn decode_jwt_payload(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn avatar_from_profile_picks_display_picture() {
        let body = serde_json::json!({
            "profileUsers": [{
                "id": "2535467518347612",
                "settings": [
                    { "id": "Gamerscore", "value": "1234" },
                    { "id": "GameDisplayPicRaw", "value": "https://images-eds.xboxlive.com/image?url=abc" }
                ]
            }]
        });
        assert_eq!(
            avatar_from_profile(&body).as_deref(),
            Some("https://images-eds.xboxlive.com/image?url=abc")
        );
    }

    #[test]
    fn avatar_from_profile_rejects_empty_and_missing() {
        assert_eq!(avatar_from_profile(&serde_json::json!({})), None);
        let blank = serde_json::json!({
            "profileUsers": [{ "settings": [{ "id": "GameDisplayPicRaw", "value": "   " }] }]
        });
        assert_eq!(avatar_from_profile(&blank), None);
    }

    #[test]
    fn decode_jwt_payload_extracts_claims() {
        // header.payload.signature（payload 为 base64url 的 {"xid":"123","gt":"Steve"}）
        let token = format!(
            "eyJhbGciOiJIUzI1NiJ9.{}.c2ln",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(r#"{"xid":"2535467518347612","gt":"Steve"}"#)
        );
        let claims = decode_jwt_payload(&token).expect("jwt payload should decode");
        assert_eq!(claims["xid"], "2535467518347612");
        assert_eq!(claims["gt"], "Steve");
    }

    #[test]
    fn xbl_identity_extracts_display_claims() {
        let payload = r#"{"DisplayClaims":{"xui":[{"xid":"1","gt":"Copper","uhs":"abc"}]}}"#;
        let token = format!(
            "h.{}.s",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload)
        );
        let (xuid, gt) = xbl_identity(&token);
        assert_eq!(xuid.as_deref(), Some("1"));
        assert_eq!(gt, "Copper");
    }

    #[test]
    fn xbl_identity_falls_back_to_placeholder() {
        let (_, gt) = xbl_identity("not-a-jwt");
        assert_eq!(gt, "玩家");
    }
}
