//! Host-owned file grants and Windows credentials for authenticated native module sessions.
//!
//! These grants constrain the host APIs, not the native process's OS permissions. Even after
//! revocation, a path previously returned to the trusted backend cannot be undisclosed.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, Ordering}, Arc},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::registry::native_backend::NativeError;

pub(crate) const FILESYSTEM_SELECT: &str = "filesystem:select";
pub(crate) const BROWSER_OPEN: &str = "browser:open";
pub(crate) const CREDENTIALS_MANAGE: &str = "credentials:manage";
pub(crate) use copper_native_module_protocol::android_sessions::{MICROPHONE_CAPABILITY as ANDROID_MICROPHONE, VPN_CAPABILITY as ANDROID_VPN};
const ONCE_TTL: Duration = Duration::from_secs(5 * 60);
const WORKSPACE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_ONCE_PER_OWNER: usize = 64;
const MAX_WORKSPACES_PER_OWNER: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScopeKind {
    File,
    Directory,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScopeLifetime {
    Once,
    Workspace,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScopeView {
    handle: String,
    kind: ScopeKind,
    lifetime: ScopeLifetime,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_id: Option<String>,
}

struct Grant {
    owner: String,
    expires: Instant,
    scope: Scope,
}

enum Scope {
    Once { path: String, kind: ScopeKind },
    Workspace { id: String },
}

impl Scope {
    fn view(&self, handle: String) -> ScopeView {
        match self {
            Self::Once { kind, .. } => ScopeView {
                handle,
                kind: *kind,
                lifetime: ScopeLifetime::Once,
                workspace_id: None,
            },
            Self::Workspace { id } => ScopeView {
                handle,
                kind: ScopeKind::Directory,
                lifetime: ScopeLifetime::Workspace,
                workspace_id: Some(id.clone()),
            },
        }
    }
}

#[derive(Clone)]
pub(crate) struct NativeGrants {
    db: PathBuf,
    /// Module install root, used to resolve `game.inject` paths inside module packages.
    modules_root: PathBuf,
    // Resolve, revoke, and publish are serialized against one another. Native I/O that
    // uses this lock must run on a blocking worker, never on an IPC reader or the UI thread.
    active: Arc<Mutex<HashMap<String, Grant>>>,
    prompt: Arc<AtomicBool>,
}

impl NativeGrants {
    pub(crate) fn new(host_root: PathBuf, modules_root: PathBuf) -> Self {
        Self {
            db: host_root.join("native-grants.sqlite3"),
            modules_root,
            active: Arc::default(),
            prompt: Default::default(),
        }
    }

    fn host_root(&self) -> Result<PathBuf, NativeError> {
        self.db
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(storage_error)
    }

    pub(crate) fn begin_prompt(&self) -> Result<PromptGuard, NativeError> {
        self.prompt
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| NativeError::new("busy", "Another native grant dialog is already open"))?;
        Ok(PromptGuard(self.prompt.clone()))
    }

    pub(crate) fn invalidate_owner(&self, module_id: &str) {
        self.active.lock().retain(|_, grant| grant.owner != module_id);
    }

    /// Called only when the registry publishes a generation, under its lifecycle lock.
    pub(crate) fn enable_android_generation(&self, module_id: &str, generation: &str) -> Result<(), NativeError> {
        #[cfg(target_os = "android")]
        if !crate::platform::android::enable_system_generation(module_id, generation) {
            return Err(NativeError::new("android_generation_conflict", "Another Android resource owner is still published"));
        }
        #[cfg(not(target_os = "android"))]
        let _ = (module_id, generation);
        Ok(())
    }

    /// Closes the generation gate immediately; Android main-looper cleanup is queued.
    pub(crate) fn invalidate_android_generation(&self, module_id: &str, generation: &str) {
        #[cfg(target_os = "android")]
        crate::platform::android::invalidate_system_generation(module_id, generation);
        #[cfg(not(target_os = "android"))]
        let _ = (module_id, generation);
    }

    /// Report actual resource release (not merely dispatch of the stop request).
    /// Never call under registry locks. Timeout does not reopen the gate.
    pub(crate) async fn await_android_generation_reclaimed(&self, module_id: &str, generation: &str) -> Result<(), NativeError> {
        #[cfg(target_os = "android")]
        {
            tokio::time::timeout(Duration::from_secs(3), async {
                let module_id = module_id.to_owned();
                let generation = generation.to_owned();
                loop {
                    let (owner, generation) = (module_id.clone(), generation.clone());
                    let released = tokio::task::spawn_blocking(move ||
                        crate::platform::android::system_generation_reclaimed(&owner, &generation))
                        .await.map_err(|_| worker_error())?
                        .map_err(|e| NativeError::new("android_reclaim_failed", e))?;
                    if released { return Ok::<(), NativeError>(()); }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            }).await.map_err(|_| NativeError::new("android_reclaim_timeout", "Android resource release was not confirmed"))??;
        }
        #[cfg(not(target_os = "android"))]
        let _ = (module_id, generation);
        Ok(())
    }

    fn connection(&self) -> Result<Connection, NativeError> {
        if !self.db.is_absolute() {
            return Err(storage_error());
        }
        std::fs::create_dir_all(self.db.parent().ok_or_else(storage_error)?)
            .map_err(|_| storage_error())?;
        let db = Connection::open(&self.db).map_err(|_| storage_error())?;
        db.busy_timeout(Duration::from_secs(2)).map_err(|_| storage_error())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS workspace_grants (
                owner TEXT NOT NULL,
                id TEXT NOT NULL,
                path TEXT NOT NULL,
                PRIMARY KEY(owner, id),
                UNIQUE(owner, path)
             );",
        )
        .map_err(|_| storage_error())?;
        Ok(db)
    }

    pub(crate) fn issue_scope(
        &self,
        owner: &str,
        path: PathBuf,
        kind: ScopeKind,
        lifetime: ScopeLifetime,
        authorize: impl FnOnce() -> Result<(), NativeError>,
    ) -> Result<ScopeView, NativeError> {
        validate_selection(kind, lifetime)?;
        let path = checked_path(&path, kind)?;
        let path = path.to_str().ok_or_else(path_unavailable)?;
        let mut active = self.active.lock();
        // The native picker can remain open after navigation or disable/update.
        authorize()?;
        active.retain(|_, grant| grant.expires > Instant::now());
        let (scope, ttl) = match lifetime {
            ScopeLifetime::Once => {
                if active.values().filter(|grant| {
                    grant.owner == owner && matches!(grant.scope, Scope::Once { .. })
                }).count() >= MAX_ONCE_PER_OWNER {
                    return Err(grants_full());
                }
                (Scope::Once { path: path.to_owned(), kind }, ONCE_TTL)
            }
            ScopeLifetime::Workspace => {
                let mut db = self.connection()?;
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(|_| storage_error())?;
                let existing = tx.query_row(
                    "SELECT id FROM workspace_grants WHERE owner = ?1 AND path = ?2",
                    params![owner, path],
                    |row| row.get::<_, String>(0),
                ).optional().map_err(|_| storage_error())?;
                let id = if let Some(id) = existing {
                    id
                } else {
                    let count = tx.query_row(
                        "SELECT count(*) FROM workspace_grants WHERE owner = ?1",
                        [owner],
                        |row| row.get::<_, usize>(0),
                    ).map_err(|_| storage_error())?;
                    if count >= MAX_WORKSPACES_PER_OWNER {
                        return Err(grants_full());
                    }
                    let id = Uuid::new_v4().to_string();
                    tx.execute(
                        "INSERT INTO workspace_grants(owner, id, path) VALUES (?1, ?2, ?3)",
                        params![owner, id, path],
                    ).map_err(|_| storage_error())?;
                    id
                };
                tx.commit().map_err(|_| storage_error())?;
                // Keep only one working handle for each currently granted workspace.
                return Ok(workspace_view(&mut active, owner, id));
            }
        };
        Ok(insert_handle(&mut active, owner, scope, ttl))
    }

    pub(crate) fn list_workspaces(
        &self,
        owner: &str,
        authorize: impl FnOnce() -> Result<(), NativeError>,
    ) -> Result<Vec<ScopeView>, NativeError> {
        let mut active = self.active.lock();
        authorize()?;
        let db = self.connection()?;
        let mut query = db.prepare("SELECT id FROM workspace_grants WHERE owner = ?1 ORDER BY id")
            .map_err(|_| storage_error())?;
        let ids = query.query_map([owner], |row| row.get::<_, String>(0))
            .map_err(|_| storage_error())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| storage_error())?;
        active.retain(|_, grant| grant.expires > Instant::now());
        Ok(ids.into_iter().map(|id| workspace_view(&mut active, owner, id)).collect())
    }

    pub(crate) fn revoke_scope(
        &self,
        owner: &str,
        handle: &str,
        authorize: impl FnOnce() -> Result<(), NativeError>,
    ) -> Result<(), NativeError> {
        let mut active = self.active.lock();
        authorize()?;
        let grant = live_grant(&active, owner, handle)?;
        if let Scope::Workspace { id } = &grant.scope {
            self.connection()?.execute(
                "DELETE FROM workspace_grants WHERE owner = ?1 AND id = ?2",
                params![owner, id],
            ).map_err(|_| storage_error())?;
        }
        active.remove(handle);
        Ok(())
    }

    fn resolve(&self, owner: &str, handle: &str) -> Result<Value, NativeError> {
        let (path, kind, lifetime) = {
            let active = self.active.lock();
            let grant = live_grant(&active, owner, handle)?;
            match &grant.scope {
                Scope::Once { path, kind } => (path.clone(), *kind, ScopeLifetime::Once),
                Scope::Workspace { id } => {
                    let path = self.connection()?.query_row(
                        "SELECT path FROM workspace_grants WHERE owner = ?1 AND id = ?2",
                        params![owner, id],
                        |row| row.get::<_, String>(0),
                    ).optional().map_err(|_| storage_error())?.ok_or_else(scope_denied)?;
                    (path, ScopeKind::Directory, ScopeLifetime::Workspace)
                }
            }
        };
        // A selected drive may be slow or offline; never hold the grant lock while probing it.
        if checked_path(Path::new(&path), kind)? != Path::new(&path) {
            return Err(path_unavailable());
        }
        let mut active = self.active.lock();
        live_grant(&active, owner, handle)?;
        if lifetime == ScopeLifetime::Once {
            active.remove(handle);
        }
        Ok(json!({"path": path, "kind": kind, "lifetime": lifetime}))
    }

    /// Resolve a live workspace handle without accepting or consuming one-shot file grants.
    pub(crate) fn resolve_workspace(&self, owner: &str, handle: &str) -> Result<PathBuf, NativeError> {
        let active = self.active.lock();
        let grant = live_grant(&active, owner, handle)?;
        let Scope::Workspace { id } = &grant.scope else { return Err(scope_denied()); };
        self.connection()?.query_row(
            "SELECT path FROM workspace_grants WHERE owner = ?1 AND id = ?2",
            params![owner, id],
            |row| row.get::<_, String>(0),
        ).optional().map_err(|_| storage_error())?.map(PathBuf::from).ok_or_else(scope_denied)
    }

    pub(crate) async fn dispatch_host_request(
        &self,
        module_id: &str,
        capabilities: &[String],
        method: &str,
        params: Value,
    ) -> Result<Value, NativeError> {
        self.dispatch_host_request_inner(module_id, None, capabilities, method, params).await
    }

    pub(crate) async fn dispatch_host_request_for_generation(
        &self,
        module_id: &str,
        generation: &str,
        capabilities: &[String],
        method: &str,
        params: Value,
    ) -> Result<Value, NativeError> {
        if matches!(method, "permissions.status" | "permissions.request") {
            let name = params.get("capability").and_then(Value::as_str).ok_or_else(invalid_args)?;
            if params.as_object().is_none_or(|o| o.len() != 1) { return Err(invalid_args()); }
            let prompt = method == "permissions.request";
            let target = match (name, prompt) {
                (ANDROID_VPN, false) => "android.vpn.status",
                (ANDROID_VPN, true) => "android.vpn.request",
                (ANDROID_MICROPHONE, false) => "android.microphone.status",
                (ANDROID_MICROPHONE, true) => "android.microphone.request",
                _ => return Err(invalid_args()),
            };
            if !cfg!(target_os = "android") { return Ok(json!({"state":"unsupported"})); }
            if !capabilities.iter().any(|c| c == name) { return Ok(json!({"state":"denied"})); }
            return self.dispatch_host_request_inner(module_id, Some(generation), capabilities, target, json!({})).await;
        }
        self.dispatch_host_request_inner(module_id, Some(generation), capabilities, method, params).await
    }

    async fn dispatch_host_request_inner(
        &self,
        module_id: &str,
        _generation: Option<&str>,
        capabilities: &[String],
        method: &str,
        params: Value,
    ) -> Result<Value, NativeError> {
        match method {
            "android.vpn.status" | "android.vpn.request" | "android.microphone.status" | "android.microphone.request" => {
                let capability = if method.starts_with("android.vpn.") { ANDROID_VPN } else { ANDROID_MICROPHONE };
                require_capability(capabilities, capability)?;
                if !params.is_null() && params.as_object().is_none_or(|p| !p.is_empty()) {
                    return Err(invalid_args());
                }
                #[cfg(target_os = "android")]
                {
                    let kind = if capability == ANDROID_VPN { "vpn" } else { "microphone" };
                    let prompt = method.ends_with(".request");
                    let owner = module_id.to_owned();
                    let generation = active_android_generation(module_id, _generation)?.to_owned();
                    let state = tokio::task::spawn_blocking(move || crate::platform::android::system_consent(kind, &owner, &generation, prompt))
                        .await.map_err(|_| worker_error())?
                        .map_err(|e| NativeError::new("android_consent_unavailable", e))?;
                    Ok(json!({ "state": match state { 0 => "granted", 1 => "pending", _ => "not_granted" } }))
                }
                #[cfg(not(target_os = "android"))]
                Err(NativeError::new("unsupported_platform", "Android system consent is unavailable on this platform"))
            }
            copper_native_module_protocol::android_sessions::VPN_START
            | "android.vpn.session.exchange"
            | copper_native_module_protocol::android_sessions::VPN_STATUS
            | copper_native_module_protocol::android_sessions::VPN_STOP
            | copper_native_module_protocol::android_sessions::VOICE_START
            | copper_native_module_protocol::android_sessions::VOICE_STATUS
            | copper_native_module_protocol::android_sessions::VOICE_STOP
            | copper_native_module_protocol::android_sessions::VOICE_MUTE => {
                let capability = if method.starts_with("android.vpn.") { ANDROID_VPN } else { ANDROID_MICROPHONE };
                require_capability(capabilities, capability)?;
                #[cfg(target_os = "android")]
                {
                    let owner = module_id.to_owned();
                    let method = method.to_owned();
                    let generation = active_android_generation(module_id, _generation)?.to_owned();
                    let stop_vpn = method == copper_native_module_protocol::android_sessions::VPN_STOP;
                    let mut result = tokio::task::spawn_blocking({
                        let owner = owner.clone(); let generation = generation.clone();
                        move || crate::platform::android::system_session(&method, &owner, &generation, params)
                    }).await.map_err(|_| worker_error())?.map_err(|e| NativeError::new("android_session_failed", e))?;
                    if stop_vpn {
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
                        while result["state"] == "stopping" {
                            if tokio::time::Instant::now() >= deadline {
                                return Err(NativeError::new("vpn_stop_timeout", "VPN shutdown not confirmed"));
                            }
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            let (owner, generation) = (owner.clone(), generation.clone());
                            result = tokio::task::spawn_blocking(move || crate::platform::android::system_session(
                                copper_native_module_protocol::android_sessions::VPN_STATUS, &owner, &generation, json!({})))
                                .await.map_err(|_| worker_error())?.map_err(|e| NativeError::new("android_session_failed", e))?;
                        }
                    }
                    Ok(result)
                }
                #[cfg(not(target_os = "android"))]
                Err(NativeError::new("unsupported_platform", "Android sessions are unavailable on this platform"))
            }
            "filesystem.resolve" => {
                require_capability(capabilities, FILESYSTEM_SELECT)?;
                let args: ResolveArgs = serde_json::from_value(params).map_err(|_| invalid_args())?;
                let grants = self.clone();
                let module_id = module_id.to_owned();
                tokio::task::spawn_blocking(move || grants.resolve(&module_id, &args.handle))
                    .await.map_err(|_| worker_error())?
            }
            "credentials.read" => {
                require_capability(capabilities, CREDENTIALS_MANAGE)?;
                let args: CredentialArgs = serde_json::from_value(params).map_err(|_| invalid_args())?;
                let target = credential_target(module_id, &args.key)?;
                tokio::task::spawn_blocking(move || {
                    // Move the value into the backend-only response without cloning it.
                    let secret = Value::String(credentials::read(&target)?);
                    Ok(Value::Object(std::iter::once(("secret".to_owned(), secret)).collect()))
                }).await.map_err(|_| worker_error())?
            }
            "game.inject.status" => {
                require_capability(capabilities, crate::registry::native_injections::GAME_INJECT)?;
                let args: InjectPlatformArgs = serde_json::from_value(params).map_err(|_| invalid_args())?;
                let host_root = self.host_root()?;
                let module_id = module_id.to_owned();
                let platform = args.platform;
                let registered = tokio::task::spawn_blocking(move || {
                    crate::registry::native_injections::status(&host_root, &module_id, &platform)
                })
                .await
                .map_err(|_| worker_error())??;
                Ok(json!({
                    "supported": !crate::registry::native_injections::supported_platform().is_empty(),
                    "registered": registered,
                }))
            }
            "game.inject.register" => {
                require_capability(capabilities, crate::registry::native_injections::GAME_INJECT)?;
                let args: InjectRegisterArgs = serde_json::from_value(params).map_err(|_| invalid_args())?;
                let host_root = self.host_root()?;
                let modules_root = self.modules_root.clone();
                let module_id = module_id.to_owned();
                let platform = args.platform.clone();
                let target = tokio::task::spawn_blocking(move || {
                    crate::registry::native_injections::register(
                        &host_root,
                        &modules_root,
                        &module_id,
                        &platform,
                        &args.module_relative_path,
                        &args.sha256,
                        args.mod_version.as_deref(),
                    )
                })
                .await
                .map_err(|_| worker_error())??;
                Ok(json!({
                    "registered": true,
                    "platform": args.platform,
                    "target": target.to_string_lossy(),
                }))
            }
            "game.inject.unregister" => {
                require_capability(capabilities, crate::registry::native_injections::GAME_INJECT)?;
                let args: InjectPlatformArgs = serde_json::from_value(params).map_err(|_| invalid_args())?;
                let host_root = self.host_root()?;
                let module_id = module_id.to_owned();
                let platform = args.platform;
                let removed = tokio::task::spawn_blocking(move || {
                    crate::registry::native_injections::unregister(&host_root, &module_id, &platform)
                })
                .await
                .map_err(|_| worker_error())??;
                Ok(json!({ "registered": false, "removed": removed }))
            }
            _ => Err(NativeError::new("unknown_method", "Unknown native host capability method")),
        }
    }
}

pub(crate) struct PromptGuard(Arc<AtomicBool>);
impl Drop for PromptGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn insert_handle(active: &mut HashMap<String, Grant>, owner: &str, scope: Scope, ttl: Duration) -> ScopeView {
    let handle = Uuid::new_v4().to_string();
    let view = scope.view(handle.clone());
    active.insert(handle, Grant { owner: owner.to_owned(), expires: Instant::now() + ttl, scope });
    view
}

fn workspace_view(active: &mut HashMap<String, Grant>, owner: &str, id: String) -> ScopeView {
    for (handle, grant) in active.iter_mut() {
        if grant.owner == owner && matches!(&grant.scope, Scope::Workspace { id: existing } if *existing == id) {
            grant.expires = Instant::now() + WORKSPACE_TTL;
            return grant.scope.view(handle.clone());
        }
    }
    insert_handle(active, owner, Scope::Workspace { id }, WORKSPACE_TTL)
}

fn live_grant<'a>(active: &'a HashMap<String, Grant>, owner: &str, handle: &str) -> Result<&'a Grant, NativeError> {
    active.get(handle).filter(|grant| grant.owner == owner && grant.expires > Instant::now())
        .ok_or_else(scope_denied)
}

pub(crate) fn validate_selection(kind: ScopeKind, lifetime: ScopeLifetime) -> Result<(), NativeError> {
    if lifetime == ScopeLifetime::Workspace && kind != ScopeKind::Directory {
        return Err(invalid_args());
    }
    Ok(())
}

fn checked_path(path: &Path, kind: ScopeKind) -> Result<PathBuf, NativeError> {
    if !path.is_absolute() {
        return Err(path_unavailable());
    }
    let path = std::fs::canonicalize(path).map_err(|_| path_unavailable())?;
    let metadata = std::fs::metadata(&path).map_err(|_| path_unavailable())?;
    let correct_type = match kind {
        ScopeKind::File => metadata.is_file(),
        ScopeKind::Directory => metadata.is_dir(),
    };
    if !correct_type {
        return Err(path_unavailable());
    }
    Ok(path)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveArgs { handle: String }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialArgs { key: String }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InjectPlatformArgs { platform: String }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InjectRegisterArgs {
    platform: String,
    module_relative_path: String,
    sha256: String,
    #[serde(default)]
    mod_version: Option<String>,
}

#[cfg(target_os = "android")]
fn active_android_generation<'a>(owner: &str, generation: Option<&'a str>) -> Result<&'a str, NativeError> {
    generation.filter(|generation| crate::platform::android::system_generation_active(owner, generation))
        .ok_or_else(|| NativeError::new("android_generation_inactive", "The Android resource owner is no longer published"))
}

pub(crate) fn require_capability(capabilities: &[String], capability: &str) -> Result<(), NativeError> {
    if capabilities.iter().any(|entry| entry == capability) {
        Ok(())
    } else {
        Err(NativeError::new("capability_denied", "Native module did not declare this capability"))
    }
}

pub(crate) fn validated_https(input: &str) -> Result<tauri::Url, NativeError> {
    let invalid = || NativeError::new("invalid_url", "A well-formed HTTPS URL without embedded credentials is required");
    if input.len() > 8192
        || input.bytes().any(|c| b"\\\"<>^{|}".contains(&c) || c == 0x60)
        || input.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid());
    }
    if !input.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://")) {
        return Err(invalid());
    }
    let authority = input[8..].split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.ends_with(':') {
        return Err(invalid());
    }
    for (offset, byte) in input.bytes().enumerate() {
        if byte == b'%' && !input.as_bytes().get(offset + 1..offset + 3)
            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)) {
            return Err(invalid());
        }
    }
    let url = tauri::Url::parse(input).map_err(|_| invalid())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    let host = url.host_str().ok_or_else(invalid)?;
    if !host.starts_with('[') {
        let hostname = host.strip_suffix('.').unwrap_or(host);
        if hostname.len() > 253 || !hostname.split('.').all(|part| {
            (1..=63).contains(&part.len()) && !part.starts_with('-') && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) {
            return Err(invalid());
        }
    }
    Ok(url)
}

pub(crate) fn credential_target(owner: &str, key: &str) -> Result<String, NativeError> {
    if !copper_module_abi::module_id::is_valid_module_id(owner)
        || !(1..=64).contains(&key.len())
        || !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
    {
        return Err(invalid_args());
    }
    // An authenticated manifest provides the owner. The key cannot contain the separator or
    // change its spelling under Credential Manager's case-insensitive target lookup.
    Ok(format!("CopperGolem/native-module/{owner}/{key}"))
}

fn invalid_args() -> NativeError {
    NativeError::new("invalid_arguments", "Invalid native host capability arguments")
}
fn scope_denied() -> NativeError {
    NativeError::new("scope_denied", "Scope is unavailable for this module")
}
fn path_unavailable() -> NativeError {
    NativeError::new("scope_unavailable", "The selected path is unavailable or no longer matches the grant")
}
fn worker_error() -> NativeError {
    NativeError::new("grant_operation_failed", "Native host grant operation could not finish")
}
fn storage_error() -> NativeError {
    NativeError::new("grant_storage_failed", "Could not access the native workspace grant store")
}
fn grants_full() -> NativeError {
    NativeError::new("grant_limit", "Too many native file grants; revoke an existing grant first")
}

#[cfg(windows)]
pub(crate) mod credentials {
    use std::{ptr, sync::atomic::{compiler_fence, Ordering}};
    use windows::{
        core::{PCWSTR, PWSTR},
        Win32::{
            Foundation::{ERROR_CANCELLED, ERROR_NOT_FOUND, ERROR_SUCCESS, HWND},
            Security::Credentials::{
                CredDeleteW, CredFree, CredReadW, CredUIPromptForCredentialsW, CredWriteW,
                CREDENTIALW, CREDUI_FLAGS_ALWAYS_SHOW_UI, CREDUI_FLAGS_DO_NOT_PERSIST,
                CREDUI_FLAGS_EXCLUDE_CERTIFICATES, CREDUI_FLAGS_GENERIC_CREDENTIALS,
                CREDUI_FLAGS_KEEP_USERNAME, CREDUI_INFOW,
                CREDUI_MAX_USERNAME_LENGTH, CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE,
                CRED_TYPE_GENERIC,
            },
        },
    };
    use super::NativeError;

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() }

    fn failed() -> NativeError {
        NativeError::new("credential_store_failed", "Windows Credential Manager operation failed")
    }

    fn wipe<T: Copy + Default>(buffer: &mut [T]) {
        for byte in buffer {
            // Volatile writes prevent removal of the wipe before deallocation.
            unsafe { ptr::write_volatile(byte, T::default()) };
        }
        compiler_fence(Ordering::SeqCst);
    }

    pub(crate) struct SecretInput(Vec<u16>);
    impl Drop for SecretInput {
        fn drop(&mut self) { wipe(&mut self.0); }
    }

    struct StoredCredential(*mut CREDENTIALW);
    impl Drop for StoredCredential {
        fn drop(&mut self) {
            // CredReadW allocates one mutable buffer for the structure and its fields.
            unsafe {
                let entry = &*self.0;
                if !entry.CredentialBlob.is_null() && entry.CredentialBlobSize <= CRED_MAX_CREDENTIAL_BLOB_SIZE {
                    wipe(std::slice::from_raw_parts_mut(entry.CredentialBlob, entry.CredentialBlobSize as usize));
                }
                CredFree(self.0.cast());
            }
        }
    }

    pub(crate) fn prompt(parent_hwnd: usize, owner: &str, key: &str, target: &str, chinese: bool) -> Result<SecretInput, NativeError> {
        let caption = wide(if chinese { "铜傀儡：配置模块凭据" } else { "CopperGolem: Set a module credential" });
        let text = if chinese {
            format!("为模块 {owner} 设置凭据：{key}。请在密码字段输入凭据。")
        } else {
            format!("Set credential {key} for module {owner}. Enter the value in the password field.")
        };
        let message = wide(&text);
        let info = CREDUI_INFOW {
            cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
            hwndParent: HWND(parent_hwnd as *mut _),
            pszMessageText: PCWSTR(message.as_ptr()),
            pszCaptionText: PCWSTR(caption.as_ptr()),
            ..Default::default()
        };
        let target = wide(target);
        let mut user = vec![0; CREDUI_MAX_USERNAME_LENGTH as usize + 1];
        let label = wide("CopperGolem");
        user[..label.len()].copy_from_slice(&label);
        // CredUI's legacy generic dialog supports up to PWLEN (256) characters.
        let mut secret = SecretInput(vec![0; 257]);
        let status = unsafe {
            CredUIPromptForCredentialsW(
                Some(&info), PCWSTR(target.as_ptr()), None, 0, &mut user, &mut secret.0, None,
                CREDUI_FLAGS_GENERIC_CREDENTIALS | CREDUI_FLAGS_ALWAYS_SHOW_UI
                    | CREDUI_FLAGS_DO_NOT_PERSIST | CREDUI_FLAGS_KEEP_USERNAME
                    | CREDUI_FLAGS_EXCLUDE_CERTIFICATES,
            )
        };
        wipe(&mut user);
        if status == ERROR_CANCELLED {
            return Err(NativeError::new("cancelled", "Credential input was cancelled"));
        }
        if status != ERROR_SUCCESS {
            return Err(NativeError::new("credential_prompt_failed", "Windows credential input is unavailable"));
        }
        let end = secret.0.iter().position(|c| *c == 0).unwrap_or(0);
        if end == 0 || char::decode_utf16(secret.0[..end].iter().copied()).any(|scalar| scalar.is_err()) {
            return Err(NativeError::new("invalid_credential", "The credential is empty or invalid"));
        }
        wipe(&mut secret.0[end..]);
        secret.0.truncate(end);
        Ok(secret)
    }

    pub(crate) fn store(target: &str, mut input: SecretInput) -> Result<(), NativeError> {
        let mut target = wide(target);
        let mut user = wide("CopperGolem");
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: (input.0.len() * 2) as u32,
            CredentialBlob: input.0.as_mut_ptr().cast(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        unsafe { CredWriteW(&credential, 0) }.map_err(|_| failed())
    }

    fn get(target: &str) -> Result<Option<StoredCredential>, NativeError> {
        let target = wide(target);
        let mut entry = ptr::null_mut();
        match unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut entry) } {
            Ok(()) if !entry.is_null() => Ok(Some(StoredCredential(entry))),
            Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
            _ => Err(failed()),
        }
    }

    pub(crate) fn configured(target: &str) -> Result<bool, NativeError> {
        Ok(get(target)?.is_some())
    }

    pub(crate) fn read(target: &str) -> Result<String, NativeError> {
        let entry = get(target)?.ok_or_else(|| NativeError::new("credential_missing", "Credential has not been configured"))?;
        let value = unsafe { &*entry.0 };
        let len = value.CredentialBlobSize as usize;
        if len == 0 || len % 2 != 0 || len > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize || value.CredentialBlob.is_null() {
            return Err(failed());
        }
        let bytes = unsafe { std::slice::from_raw_parts(value.CredentialBlob, len) };
        let mut decoded = SecretInput(bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect());
        let secret = String::from_utf16(&decoded.0).map_err(|_| failed());
        wipe(&mut decoded.0);
        secret
    }

    pub(crate) fn delete(target: &str) -> Result<(), NativeError> {
        let target = wide(target);
        match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0) } {
            Ok(()) => Ok(()),
            Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
            Err(_) => Err(failed()),
        }
    }
}

#[cfg(not(windows))]
pub(crate) mod credentials {
    use super::NativeError;
    pub(crate) fn unavailable() -> NativeError {
        NativeError::new("unsupported_platform", "Native module credentials require Windows Credential Manager")
    }
    pub(crate) fn configured(_: &str) -> Result<bool, NativeError> { Err(unavailable()) }
    pub(crate) fn read(_: &str) -> Result<String, NativeError> { Err(unavailable()) }
    pub(crate) fn delete(_: &str) -> Result<(), NativeError> { Err(unavailable()) }
}


#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "native.owner";
    const OTHER: &str = "other.module";

    #[tokio::test]
    async fn once_scope_is_opaque_owner_bound_and_consumed_by_the_backend() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("example.txt");
        std::fs::write(&path, "test").unwrap();
        let grants = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        let selection = grants.issue_scope(OWNER, path.clone(), ScopeKind::File, ScopeLifetime::Once, || Ok(())).unwrap();
        let serialized = serde_json::to_value(&selection).unwrap();
        assert_eq!(serialized, json!({"handle": selection.handle, "kind": "file", "lifetime": "once"}));
        let args = json!({"handle": selection.handle});
        let caps = [FILESYSTEM_SELECT.to_owned()];
        // Possession of a handle alone is insufficient. Neither denied call consumes it.
        assert!(grants.dispatch_host_request(OWNER, &[], "filesystem.resolve", args.clone()).await.is_err());
        assert!(grants.dispatch_host_request(OTHER, &caps, "filesystem.resolve", args.clone()).await.is_err());
        let outcome = grants.dispatch_host_request(OWNER, &caps, "filesystem.resolve", args.clone()).await.unwrap();
        assert_eq!(outcome, json!({"path": std::fs::canonicalize(path).unwrap().to_str().unwrap(), "kind": "file", "lifetime": "once"}));
        assert!(grants.dispatch_host_request(OWNER, &caps, "filesystem.resolve", args).await.is_err());
    }

    #[tokio::test]
    async fn simultaneous_once_resolves_are_single_use() {
        let root = tempfile::tempdir().unwrap();
        let grants = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        let selection = grants.issue_scope(
            OWNER,
            root.path().to_owned(),
            ScopeKind::Directory,
            ScopeLifetime::Once,
            || Ok(()),
        ).unwrap();
        let caps = [FILESYSTEM_SELECT.to_owned()];
        let args = json!({"handle": selection.handle});
        let (first, second) = tokio::join!(
            grants.dispatch_host_request(OWNER, &caps, "filesystem.resolve", args.clone()),
            grants.dispatch_host_request(OWNER, &caps, "filesystem.resolve", args),
        );
        assert_ne!(first.is_ok(), second.is_ok());
    }

    #[test]
    fn workspace_reloads_with_new_handle_and_remains_revocable() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("workspace");
        std::fs::create_dir(&folder).unwrap();
        let first = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        let original = first.issue_scope(OWNER, folder, ScopeKind::Directory, ScopeLifetime::Workspace, || Ok(())).unwrap();
        let workspace_id = original.workspace_id.as_ref().unwrap();
        assert!(first.resolve(OWNER, workspace_id).is_err());
        assert!(first.resolve(OWNER, &original.handle).is_ok());
        assert!(first.resolve(OWNER, &original.handle).is_ok());
        first.invalidate_owner(OWNER);
        assert!(first.resolve(OWNER, &original.handle).is_err());
        drop(first);

        let second = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        assert!(second.list_workspaces(OTHER, || Ok(())).unwrap().is_empty());
        let listed = second.list_workspaces(OWNER, || Ok(())).unwrap();
        assert_eq!(listed.len(), 1);
        let workspace = &listed[0];
        assert_eq!(workspace.workspace_id.as_ref().unwrap(), workspace_id);
        assert_ne!(workspace.handle, original.handle);
        assert!(second.revoke_scope(OTHER, &workspace.handle, || Ok(())).is_err());
        assert!(second.resolve(OWNER, &workspace.handle).is_ok());
        second.revoke_scope(OWNER, &workspace.handle, || Ok(())).unwrap();
        assert!(second.resolve(OWNER, &workspace.handle).is_err());
        let restarted = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        assert!(restarted.list_workspaces(OWNER, || Ok(())).unwrap().is_empty());
    }

    #[test]
    fn stale_activation_and_expired_or_missing_scope_fail_closed() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("workspace");
        std::fs::create_dir(&folder).unwrap();
        let grants = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        assert!(grants.issue_scope(OWNER, folder.clone(), ScopeKind::Directory, ScopeLifetime::Workspace, || {
            Err(NativeError::new("activation_denied", "test"))
        }).is_err());
        assert!(grants.list_workspaces(OWNER, || Ok(())).unwrap().is_empty());
        assert!(validate_selection(ScopeKind::File, ScopeLifetime::Workspace).is_err());
        assert!(grants.issue_scope(OWNER, folder.clone(), ScopeKind::File, ScopeLifetime::Once, || Ok(())).is_err());
        let early = grants.issue_scope(OWNER, folder.clone(), ScopeKind::Directory, ScopeLifetime::Once, || Ok(())).unwrap();
        grants.active.lock().get_mut(&early.handle).unwrap().expires = Instant::now();
        assert!(grants.resolve(OWNER, &early.handle).is_err());
        let missing = grants.issue_scope(OWNER, folder.clone(), ScopeKind::Directory, ScopeLifetime::Workspace, || Ok(())).unwrap();
        std::fs::remove_dir(folder).unwrap();
        assert!(grants.resolve(OWNER, &missing.handle).is_err());
    }

    #[test]
    fn project_folder_workspace_lookup_requires_a_live_owner_bound_workspace() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("workspace");
        std::fs::create_dir(&folder).unwrap();
        let grants = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        let once = grants.issue_scope(OWNER, folder.clone(), ScopeKind::Directory, ScopeLifetime::Once, || Ok(())).unwrap();
        let workspace = grants.issue_scope(OWNER, folder.clone(), ScopeKind::Directory, ScopeLifetime::Workspace, || Ok(())).unwrap();
        assert!(grants.resolve_workspace(OWNER, &once.handle).is_err());
        assert!(grants.resolve(OWNER, &once.handle).is_ok(), "a denied lookup must not consume the one-shot grant");
        assert!(grants.resolve_workspace(OTHER, &workspace.handle).is_err());
        assert!(grants.resolve_workspace(OWNER, workspace.workspace_id.as_deref().unwrap()).is_err());
        assert_eq!(grants.resolve_workspace(OWNER, &workspace.handle).unwrap(), folder.canonicalize().unwrap());
        grants.active.lock().get_mut(&workspace.handle).unwrap().expires = Instant::now();
        assert!(grants.resolve_workspace(OWNER, &workspace.handle).is_err());
        let refreshed = grants.list_workspaces(OWNER, || Ok(())).unwrap().pop().unwrap();
        grants.revoke_scope(OWNER, &refreshed.handle, || Ok(())).unwrap();
        assert!(grants.resolve_workspace(OWNER, &refreshed.handle).is_err());
    }

    #[test]
    fn native_prompts_do_not_overlap() {
        let root = tempfile::tempdir().unwrap();
        let grants = NativeGrants::new(root.path().to_owned(), root.path().join("modules"));
        let prompt = grants.begin_prompt().unwrap();
        assert!(grants.begin_prompt().is_err());
        drop(prompt);
        assert!(grants.begin_prompt().is_ok());
    }

    #[test]
    fn url_policy_and_credential_namespaces_are_strict() {
        for url in ["https://example.com", "HTTPS://example.com:8443/oauth?state=a%20b#continue", "https://[::1]:444/"] {
            assert!(validated_https(url).is_ok(), "{url}");
        }
        for url in ["http://example.com", "file:///C:/", "javascript:void(0)", "https:example.com", "https:///example.com", "https://", "https://@example.com", "https://user:pass@example.com", "https://example.com:", "https://example.com:65536", "https://.", "https://-bad.example", "https://bad..example", "https://example.com\\test", "https://exam\nple.com", "https://example.com/a%G0", "https://example.com/%", " https://example.com"] {
            assert!(validated_https(url).is_err(), "{url}");
        }
        assert_ne!(credential_target(OWNER, "oauth.token").unwrap(), credential_target(OTHER, "oauth.token").unwrap());
        for key in ["", "UPPER", "other/value", "a b", "a\0b"] {
            assert!(credential_target(OWNER, key).is_err());
        }
    }
}
