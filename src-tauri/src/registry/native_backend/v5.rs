//! Cross-platform generation owner. An uncommitted candidate never has live capabilities.
use super::{session::Session, NativeError};
use crate::{registry::{native_grants::NativeGrants, native_install}, state::KernelContext};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tauri::{AppHandle, Emitter, Manager};
use tokio::{sync::watch, time::Instant};

#[derive(Default)]
pub(crate) struct ExtensionGenerations {
    entries: Mutex<HashMap<String, Entry>>,
    published: tokio::sync::Notify,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Candidate, Published, Retired }

struct Entry {
    window: String, module: String, install: String, digest: String, pending_upgrade: bool,
    phase: Phase, backend: Option<Arc<Session>>, methods: Vec<String>,
    capabilities: Vec<String>, scratch: Option<tempfile::TempDir>,
    startup: Arc<tokio::sync::Mutex<()>>,
    worker_caps: Vec<String>,
    services: Option<Arc<super::services::Services>>,
    requests: HashMap<String, watch::Sender<bool>>,
    reads: HashMap<String, [u8; 32]>,
}

#[derive(Serialize)]
pub(crate) struct Prepared { generation: String }

fn fingerprint(value: &Option<Value>) -> Result<[u8; 32], NativeError> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(serde_json::to_vec(&(value.is_some(), value)).map_err(io_failure)?).into())
}

fn error(code: &'static str, message: &'static str) -> NativeError { NativeError::new(code, message) }
fn io_failure(_: impl std::fmt::Display) -> NativeError { error("extension_storage_unavailable", "Extension storage or install receipt is unavailable") }

impl ExtensionGenerations {
    pub(crate) fn shutdown(&self, app: &AppHandle) {
        let grants = app.state::<NativeGrants>();
        let mut entries = std::mem::take(&mut *self.entries.lock());
        for (id, entry) in &mut entries { Self::seal(&grants, id, entry); }
        for entry in entries.into_values() {
            if let Some(session) = entry.backend {
                if let Err(error) = session.shutdown_checked() { log::warn!("WASM shutdown: {error}"); }
            }
        }
    }

    pub(super) fn guest_setting(&self, app: &AppHandle, generation: &str, method: &str, params: Value) -> Result<Value, NativeError> {
        use copper_native_module_protocol::core_services as c;
        let entries = self.entries.lock();
        let entry = entries.get(generation).filter(|e| e.phase == Phase::Published).ok_or_else(NativeError::inactive)?;
        crate::registry::native_grants::require_capability(&entry.capabilities, if method == c::SETTINGS_GET { c::SETTINGS_READ } else { c::SETTINGS_WRITE })?;
        let key = params.get("key").and_then(Value::as_str).ok_or_else(|| error("invalid_request", "Expected setting key"))?;
        let kernel = app.state::<KernelContext>();
        let store = kernel.module_storage();
        match method {
            c::SETTINGS_GET => Ok(match store.get(&entry.module, key).map_err(io_failure)? {
                Some(value) => json!({"value":value}), None => json!({}),
            }),
            c::SETTINGS_DELETE => Ok(json!({"deleted":store.remove(&entry.module, key).map_err(io_failure)?})),
            c::SETTINGS_SET => {
                let value = params.get("value").ok_or_else(|| error("invalid_request", "Missing value"))?;
                if serde_json::to_vec(value).map_err(io_failure)?.len() > 256 * 1024 { return Err(error("invalid_request", "Setting exceeds the IPC budget")); }
                store.set(&entry.module, key, value.clone()).map_err(io_failure)?; Ok(Value::Null)
            }
            _ => Err(NativeError::inactive()),
        }
    }

    pub(crate) fn grant_owner(&self, window: &str, generation: &str, capability: &str) -> Result<String, NativeError> {
        // Picker completion can hold the grant lock. Never wait for the lifecycle lock in reverse order.
        let entries = self.entries.try_lock().ok_or_else(NativeError::busy)?;
        let entry = entries.get(generation).filter(|e| e.phase == Phase::Published && e.window == window && window == "main")
            .ok_or_else(NativeError::inactive)?;
        if !entry.worker_caps.iter().any(|cap| cap == capability) {
            crate::registry::native_grants::require_capability(&entry.capabilities, capability)?;
        }
        Ok(entry.module.clone())
    }

    pub(super) fn providers(&self) -> Vec<(String, Vec<String>)> {
        self.entries.lock().values().filter(|e| e.phase == Phase::Published && !e.methods.is_empty())
            .map(|e| (e.module.clone(), e.methods.clone())).collect()
    }

    pub(super) fn provider(&self, id: &str, method: &str) -> Option<Arc<Session>> {
        self.entries.lock().values().find(|e| e.phase == Phase::Published && e.module == id
            && e.methods.iter().any(|m| m == method))?.backend.clone()
    }

    fn published_method(&self, id: &str, method: &str) -> Option<String> {
        self.entries.lock().iter().find(|(_,e)| e.module == id && e.phase == Phase::Published
            && e.methods.iter().any(|m| m == method)).map(|(key,_)| key.clone())
    }

    async fn ensure_backend(&self, app: &AppHandle, generation: &str) -> Result<Arc<Session>, NativeError> {
        let gate = self.entries.lock().get(generation).map(|e| e.startup.clone()).ok_or_else(NativeError::inactive)?;
        let _lock = gate.lock().await;
        let (module, install) = {
            let entries = self.entries.lock();
            // Recheck after acquiring the startup gate; retirement can win while waiting.
            let e = entries.get(generation).filter(|e| e.phase == Phase::Published).ok_or_else(NativeError::inactive)?;
            if let Some(session) = &e.backend { return Ok(session.clone()); }
            (e.module.clone(), e.install.clone())
        };
        let identity = uuid::Uuid::parse_str(generation).map_err(io_failure)?;
        let handle = app.clone();
        let (scratch, session) = tokio::task::spawn_blocking(move || {
            let _mutation = crate::registry::install::begin_mutation().map_err(io_failure)?;
            let kernel = handle.state::<KernelContext>();
            let (dir, receipt) = native_install::prepare_worker_slot(&kernel, &module, &install).map_err(io_failure)?;
            let sha = receipt.executable_sha256.as_deref().ok_or_else(NativeError::inactive)?;
            let scratch = tempfile::Builder::new().prefix("addon-generation-").tempdir_in(kernel.paths().data_dir()).map_err(io_failure)?;
            let s = Session::start_candidate(&handle, &receipt.manifest, &dir, scratch.path(), sha, identity)?;
            Ok::<_, NativeError>((scratch,s))
        }).await.map_err(io_failure)??;
        let ready = session.await_ready().await;
        if ready.is_ok() && session.ready_to_publish() {
            let mut entries = self.entries.lock();
            if let Some(entry) = entries.get_mut(generation).filter(|e| e.phase == Phase::Published && session.ready_to_publish()) {
                entry.scratch = Some(scratch); entry.backend = Some(session.clone());
                session.set_published(true); return Ok(session);
            }
        }
        tokio::task::spawn_blocking(move || session.shutdown_checked()).await.map_err(io_failure)??;
        ready?; Err(NativeError::inactive())
    }

    /// Only receipt-approved public methods can wake a dormant provider. The shell owns
    /// the Worker and performs the same two-phase activation as for a visible route.
    pub(super) async fn provider_or_wake(&self, app: &AppHandle, id: &str, method: &str) -> Result<Arc<Session>, NativeError> {
        if let Some(generation) = self.published_method(id, method) { return self.ensure_backend(app, &generation).await; }
        let kernel = app.state::<KernelContext>();
        let (manifest, install) = native_install::v5_frontend_manifest(&kernel, id).ok_or_else(NativeError::inactive)?;
        if !manifest.native_backend().is_some_and(|b| b.methods.iter().any(|m| m == method)) { return Err(NativeError::inactive()); }
        if self.entries.lock().values().any(|e| e.module == id && e.phase == Phase::Published) {
            let generation = self.published_method(id, method).ok_or_else(NativeError::inactive)?;
            return self.ensure_backend(app, &generation).await;
        }
        let mut requested = false;
        loop {
            let changed = self.published.notified();
            if let Some(generation) = self.published_method(id, method) { return self.ensure_backend(app, &generation).await; }
            if !requested {
                app.emit_to("main", "module-v5-wake", json!({"id":id,"install":install})).map_err(io_failure)?;
                requested = true;
            }
            changed.await;
        }
    }

    pub(crate) async fn prepare(&self, app: &AppHandle, window: &str, id: &str, install: &str) -> Result<Prepared, NativeError> {
        let _mutation = crate::registry::install::begin_mutation().map_err(io_failure)?;
        super::request_uuid(install)?;
        let kernel = app.state::<KernelContext>();
        if !native_install::v5_frontend_manifest(&kernel, id).is_some_and(|(_, actual)| actual == install) { return Err(NativeError::inactive()); }
        let (app_for_worker, kernel_for_worker) = (app.clone(), kernel.inner().clone());
        let id_owned = id.to_owned();
        let install_owned = install.to_owned();
        {
            let entries = self.entries.lock();
            if entries.len() >= 32 || entries.values().any(|e| e.module == id && e.phase == Phase::Candidate) {
                return Err(NativeError::busy());
            }
        }
        let identity = uuid::Uuid::new_v4();
        let replacing_live = self.entries.lock().values().any(|e| e.module == id && e.phase == Phase::Published && e.backend.is_some());
        let (receipt, started) = tokio::task::spawn_blocking(move || {
            let (dir, receipt) = native_install::prepare_worker_slot(&kernel_for_worker, &id_owned, &install_owned).map_err(io_failure)?;
            let manifest = &receipt.manifest;
            let started: Result<_, NativeError> = (|| if let Some(sha) = receipt.executable_sha256.as_deref().filter(|_| replacing_live || receipt.pending_upgrade) {
                let scratch = tempfile::Builder::new().prefix("addon-generation-").tempdir_in(kernel_for_worker.paths().data_dir()).map_err(io_failure)?;
                let backend = Session::start_candidate(&app_for_worker, manifest, &dir, scratch.path(), sha, identity)?;
                Ok((Some(scratch), Some(backend)))
            } else { Ok((None, None)) })();
            Ok::<_, NativeError>((receipt, started))
        }).await.map_err(io_failure)??;
        let (scratch, backend) = match started {
            Ok(started) => started,
            Err(error) => {
                if receipt.pending_upgrade {
                    native_install::finish_activation_generation(&kernel, id, &receipt.digest, Some(install), false).map_err(io_failure)?;
                }
                return Err(error);
            }
        };
        let generation = identity.to_string();
        let (methods, capabilities) = receipt.manifest.native_backend().map(|b| (b.methods.clone(), b.capabilities.clone())).unwrap_or_default();
        let entry = Entry { window: window.into(), module: id.into(), install: install.into(), digest: receipt.digest,
            pending_upgrade: receipt.pending_upgrade, phase: Phase::Candidate, backend: backend.clone(), methods, capabilities,
            worker_caps: receipt.manifest.worker_capabilities.clone(), services: None,
            scratch, startup: Default::default(), requests: HashMap::new(), reads: HashMap::new() };
        let accepted = {
            let mut entries = self.entries.lock();
            if entries.len() >= 32 || entries.values().any(|e| e.module == id && e.phase == Phase::Candidate) { false }
            else { entries.insert(generation.clone(), entry); true }
        };
        if !accepted {
            if let Some(s) = backend { let _ = tokio::task::spawn_blocking(move || s.shutdown_checked()).await; }
            return Err(error("extension_busy", "An extension candidate is already pending or the generation limit was reached"));
        }
        if let Some(backend) = backend {
            if let Err(e) = backend.await_ready().await {
                let _ = self.dispose(app, window, &generation).await;
                return Err(e);
            }
        }
        Ok(Prepared { generation })
    }

    pub(crate) fn publish(&self, app: &AppHandle, window: &str, generation: &str) -> Result<(), NativeError> {
        let kernel = app.state::<KernelContext>();
        let grants = app.state::<NativeGrants>();
        let mut entries = self.entries.lock();
        let entry = entries.get(generation).filter(|e| e.window == window && e.phase == Phase::Candidate).ok_or_else(NativeError::inactive)?;
        if entry.backend.as_ref().is_some_and(|s| !s.ready_to_publish()) { return Err(NativeError::inactive()); }
        let (manifest, install) = native_install::v5_frontend_manifest(&kernel, &entry.module).ok_or_else(NativeError::inactive)?;
        if install != entry.install || !manifest.is_v5() { return Err(NativeError::inactive()); }
        let module = entry.module.clone();
        // A candidate must never publish an obsolete snapshot over old-generation edits.
        for (key, expected) in &entry.reads {
            let value = kernel.module_storage().get(&module, key).map_err(io_failure)?;
            if &fingerprint(&value)? != expected { return Err(error("candidate_stale", "Reopen the extension after editing finishes")); }
        }
        #[cfg(target_os = "android")]
        if !crate::platform::android::can_publish_generation(&module, entries.iter().find_map(|(id, e)|
            (e.module == module && e.phase == Phase::Published).then_some(id.as_str()))) {
            return Err(error("generation_conflict", "Resource owner changed before publication"));
        }
        if entry.pending_upgrade { native_install::finish_activation_generation(&kernel, &module, &entry.digest, Some(&entry.install), true).map_err(io_failure)?; }
        for (id, previous) in entries.iter_mut().filter(|(_, e)| e.module == module && e.phase == Phase::Published) {
            Self::seal(&grants, id, previous);
        }
        grants.enable_android_generation(&module, generation)?;
        let entry = entries.get_mut(generation).ok_or_else(NativeError::inactive)?;
        if let Some(session) = &entry.backend { session.set_published(true); }
        entry.services = Some(Arc::new(super::services::Services::new(app, &module, &entry.worker_caps, false)));
        entry.reads.clear();
        entry.pending_upgrade = false;
        entry.phase = Phase::Published;
        self.published.notify_waiters();
        Ok(())
    }

    fn seal(grants: &NativeGrants, generation: &str, entry: &mut Entry) {
        if let Some(session) = &entry.backend { session.set_published(false); }
        if entry.phase == Phase::Published {
            grants.invalidate_android_generation(&entry.module, generation);
            grants.invalidate_owner(&entry.module);
        }
        entry.services.take();
        entry.phase = Phase::Retired;
        for (_, request) in entry.requests.drain() { request.send_replace(true); }
    }

    pub(crate) async fn dispose(&self, app: &AppHandle, window: &str, generation: &str) -> Result<(), NativeError> {
        let grants = app.state::<NativeGrants>();
        let (module, digest, install, candidate, backend, startup) = {
            let mut entries = self.entries.lock();
            let Some(entry) = entries.get_mut(generation) else { return Ok(()); };
            if entry.window != window { return Err(NativeError::inactive()); }
            let candidate = entry.pending_upgrade;
            Self::seal(&grants, generation, entry);
            (entry.module.clone(), entry.digest.clone(), entry.install.clone(), candidate, entry.backend.clone(), entry.startup.clone())
        };
        let _starting = startup.lock().await;
        if let Some(session) = backend {
            let worker = session.clone();
            tokio::task::spawn_blocking(move || worker.shutdown_checked()).await.map_err(io_failure)??;
            session.await_drained().await?;
        }
        grants.await_android_generation_reclaimed(&module, generation).await?;
        if candidate {
            let kernel = app.state::<KernelContext>();
            if native_install::v5_frontend_manifest(&kernel, &module).is_some_and(|(_, current)| current == install) {
                native_install::finish_activation_generation(&kernel, &module, &digest, Some(&install), false).map_err(io_failure)?;
            }
        }
        self.entries.lock().remove(generation);
        Ok(())
    }

    pub(crate) async fn retire_module(&self, app: &AppHandle, module: &str) -> Result<(), NativeError> {
        let generations: Vec<_> = {
            let mut entries = self.entries.lock();
            entries.iter_mut().filter(|(_, e)| e.module == module).map(|(id, e)| {
                Self::seal(&app.state::<NativeGrants>(), id, e);
                (id.clone(), e.window.clone())
            }).collect()
        };
        for (generation, window) in generations { self.dispose(app, &window, &generation).await?; }
        Ok(())
    }

    pub(crate) async fn call(&self, app: &AppHandle, window: &str, generation: &str, request: &str, method: &str, params: Value, timeout: Option<u64>) -> Result<Value, NativeError> {
        super::request_uuid(request)?;
        if method.len() > 128 || serde_json::to_vec(&params).map_err(io_failure)?.len() > 256 * 1024 { return Err(error("invalid_request", "Extension request exceeds its limits")); }
        let (module, session, caps, rx, services, backend_method) = {
            let mut entries = self.entries.lock();
            let e = entries.get_mut(generation).filter(|e| e.window == window && e.phase != Phase::Retired).ok_or_else(NativeError::inactive)?;
            if method == "lifecycle.idle" {
                return Ok(Value::Bool(e.phase == Phase::Published && e.requests.is_empty() && e.startup.try_lock().is_ok()
                    && !e.backend.as_ref().is_some_and(|s| s.busy_or_recent())));
            }
            let core = matches!(method, "settings.get" | "settings.set" | "settings.delete" | "instances.getSelected" | "sdk.describe");
            if e.phase != Phase::Published && method != "settings.get" { return Err(error("candidate_not_published", "Candidate has no published host grants")); }
            let backend_method = !core && e.methods.iter().any(|m| m == method);
            if !backend_method && matches!(method, "credentials.read" | "filesystem.resolve" | "game.inject.register" | "game.inject.unregister" | "game.inject.status") {
                return Err(error("method_denied", "Raw paths, secrets and injection are not Worker services"));
            }
            if e.requests.len() >= 16 || e.requests.contains_key(request) { return Err(NativeError::busy()); }
            let (tx, rx) = watch::channel(false);
            e.requests.insert(request.into(), tx);
            let mut caps = e.worker_caps.clone();
            if method == "instances.getSelected" && e.capabilities.iter().any(|cap| cap == "instance.source.read") {
                caps.push("instance.source.read".into());
            }
            (e.module.clone(), e.backend.clone(), caps, rx, e.services.clone(), backend_method)
        };
        let _request = RequestGuard(self, generation, request);
        if *rx.borrow() { return Err(NativeError::cancelled()); }
        match method {
            "sdk.describe" => {
                use copper_native_module_protocol::core_services::{PollEventsRequest, SdkMethod};
                let _: PollEventsRequest = serde_json::from_value(params).map_err(|_| error("invalid_arguments", "Expected empty SDK query"))?;
                let mut description = crate::registry::core_services_host::describe(&caps);
                let entries = self.entries.lock();
                let entry = entries.get(generation).filter(|e| e.phase == Phase::Published).ok_or_else(NativeError::inactive)?;
                for row in &mut description.methods {
                    if matches!(row.method.as_str(), "settings.get" | "settings.set" | "settings.delete") {
                        row.authorized = true; row.any_capability.clear();
                    }
                    if row.method == "instances.getSelected" && entry.capabilities.iter().any(|c| c == "instance.source.read") { row.authorized = true; }
                }
                for (name, supported, cap) in [
                    ("filesystem.select", true, "filesystem:select"), ("filesystem.workspaces", cfg!(windows), "filesystem:select"),
                    ("filesystem.revoke", true, "filesystem:select"), ("browser.open", true, "browser:open"),
                    ("credentials.status", cfg!(windows), "credentials:manage"), ("credentials.set", cfg!(windows), "credentials:manage"),
                    ("credentials.delete", cfg!(windows), "credentials:manage"),
                ] {
                    let authorized = supported && caps.iter().chain(&entry.capabilities).any(|c| c == cap);
                    description.methods.push(SdkMethod {method:name.into(),version:1,supported,authorized,any_capability:vec![cap.into()]});
                }
                let mut result = serde_json::to_value(description).map_err(io_failure)?;
                result["backendMethods"] = json!(entry.methods);
                result["workerCapabilities"] = json!(entry.worker_caps);
                result["androidPermissions"] = json!(["android:vpn", "android:microphone"].map(|cap| json!({
                    "capability":cap, "supported":cfg!(target_os="android"),
                    "authorized":cfg!(target_os="android") && caps.iter().any(|c| c == cap),
                })));
                Ok(result)
            }
            "settings.get" | "settings.set" | "settings.delete" => {
                let mut entries = self.entries.lock();
                let entry = entries.get_mut(generation).filter(|e| e.phase != Phase::Retired).ok_or_else(NativeError::inactive)?;
                if *rx.borrow() { return Err(NativeError::cancelled()); }
                if method != "settings.get" && entry.phase != Phase::Published { return Err(NativeError::inactive()); }
                let key = params.get("key").and_then(Value::as_str).ok_or_else(|| error("invalid_request", "Expected setting key"))?;
                let kernel = app.state::<KernelContext>();
                let store = kernel.module_storage();
                if method == "settings.delete" {
                    return Ok(json!({"deleted":store.remove(&module, key).map_err(io_failure)?}));
                }
                if method == "settings.set" {
                    let value = params.get("value").cloned().ok_or_else(|| error("invalid_request", "Expected setting value"))?;
                    store.set(&module, key, value).map_err(io_failure)?;
                    Ok(Value::Null)
                } else {
                    let value = store.get(&module, key).map_err(io_failure)?;
                    if entry.phase == Phase::Candidate {
                        if entry.reads.len() >= 128 && !entry.reads.contains_key(key) { return Err(NativeError::busy()); }
                        entry.reads.entry(key.to_owned()).or_insert(fingerprint(&value)?);
                    }
                    Ok(value.unwrap_or(Value::Null))
                }
            }
            _ if !backend_method => {
                let services = services.ok_or_else(NativeError::inactive)?;
                let mut rx = rx;
                let result = tokio::select! { biased;
                    _ = super::cancelled(&mut rx) => return Err(NativeError::cancelled()),
                    value = services.dispatch(app.clone(), module, generation.to_owned(), caps, method.to_owned(), params, Default::default(), 2) => value,
                };
                if *rx.borrow() { return Err(NativeError::inactive()); }
                result
            }
            _ => {
                let backend = match session { Some(s) => s, None => self.ensure_backend(app, generation).await? };
                backend.request(method, params, Instant::now() + Duration::from_millis(timeout.unwrap_or(15_000).clamp(1, 60_000)), rx).await
            }
        }
    }

    pub(crate) fn cancel(&self, window: &str, generation: &str, request: &str) -> Result<(), NativeError> {
        let entries = self.entries.lock();
        let e = entries.get(generation).filter(|e| e.window == window).ok_or_else(NativeError::inactive)?;
        if let Some(tx) = e.requests.get(request) { tx.send_replace(true); }
        Ok(())
    }
}

struct RequestGuard<'a>(&'a ExtensionGenerations, &'a str, &'a str);
impl Drop for RequestGuard<'_> {
    fn drop(&mut self) { if let Some(entry) = self.0.entries.lock().get_mut(self.1) { entry.requests.remove(self.2); } }
}

pub(super) fn backend_stopped(app: &AppHandle, generation: &str) {
    let state = app.state::<ExtensionGenerations>();
    let to_notify = {
        let Ok(mut entries) = state.entries.try_lock().ok_or(()) else {
            let (app, generation) = (app.clone(), generation.to_owned());
            tauri::async_runtime::spawn(async move { stop_and_notify(&app, &generation); });
            return;
        };
        mark_crashed(app, generation, &mut entries)
    };
    if let Some(window) = to_notify { let _ = app.emit_to(window, "module-v5-stopped", json!({"generation": generation})); }
}

fn stop_and_notify(app: &AppHandle, generation: &str) {
    let to_notify = mark_crashed(app, generation, &mut app.state::<ExtensionGenerations>().entries.lock());
    if let Some(window) = to_notify { let _ = app.emit_to(window, "module-v5-stopped", json!({"generation": generation})); }
}

fn mark_crashed(app: &AppHandle, generation: &str, entries: &mut HashMap<String, Entry>) -> Option<String> {
    let entry = entries.get_mut(generation)?;
    if entry.phase != Phase::Published || entry.backend.is_none() { return None; }
    ExtensionGenerations::seal(&app.state::<NativeGrants>(), generation, entry);
    Some(entry.window.clone())
}
