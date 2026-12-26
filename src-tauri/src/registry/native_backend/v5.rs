//! Android generation owner. An uncommitted candidate never has live capabilities.
use super::{session::Session, NativeError};
use crate::{registry::{native_grants::NativeGrants, native_install}, state::KernelContext};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tauri::{AppHandle, Emitter, Manager};
use tokio::{sync::watch, time::Instant};

#[derive(Default)]
pub(crate) struct AndroidExtensions { entries: Mutex<HashMap<String, Entry>> }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Candidate, Published, Retired }

struct Entry {
    window: String, module: String, install: String, digest: String, pending_upgrade: bool,
    phase: Phase, backend: Option<Arc<Session>>, methods: Vec<String>,
    capabilities: Vec<String>, _scratch: Option<tempfile::TempDir>,
    requests: HashMap<String, watch::Sender<bool>>,
}

#[derive(Serialize)]
pub(crate) struct Prepared { generation: String }

fn error(code: &'static str, message: &'static str) -> NativeError { NativeError::new(code, message) }
fn io_failure(_: impl std::fmt::Display) -> NativeError { error("extension_storage_unavailable", "Extension storage or install receipt is unavailable") }

impl AndroidExtensions {
    pub(crate) async fn prepare(&self, app: &AppHandle, window: &str, id: &str, install: &str) -> Result<Prepared, NativeError> {
        let _mutation = crate::registry::install::begin_mutation().map_err(io_failure)?;
        super::request_uuid(install)?;
        let kernel = app.state::<KernelContext>();
        let (manifest, actual) = native_install::v5_frontend_manifest(&kernel, id).ok_or_else(NativeError::inactive)?;
        if actual != install { return Err(NativeError::inactive()); }
        let dir = crate::registry::modules::resolve_addon_dir(kernel.paths().modules_dir(), id).map_err(io_failure)?;
        let (app_for_worker, kernel_for_worker) = (app.clone(), kernel.inner().clone());
        let id_owned = id.to_owned();
        let install_owned = install.to_owned();
        let (receipt, started) = tokio::task::spawn_blocking(move || {
            let receipt = native_install::prepare_load_generation(&kernel_for_worker, &id_owned, &dir, &manifest, Some(&install_owned)).map_err(io_failure)?;
            if receipt.approval_id != install_owned { return Err(NativeError::inactive()); }
            let started: Result<_, NativeError> = (|| if let Some(sha) = receipt.executable_sha256.as_deref() {
                let scratch = tempfile::Builder::new().prefix("addon-generation-").tempdir_in(kernel_for_worker.paths().data_dir()).map_err(io_failure)?;
                let backend = Session::start_candidate(&app_for_worker, &manifest, &dir, scratch.path(), sha)?;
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
        let generation = backend.as_ref().map(|s| s.identity().to_owned()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let (methods, capabilities) = receipt.manifest.native_backend().map(|b| (b.methods.clone(), b.capabilities.clone())).unwrap_or_default();
        let entry = Entry { window: window.into(), module: id.into(), install: install.into(), digest: receipt.digest,
            pending_upgrade: receipt.pending_upgrade, phase: Phase::Candidate, backend: backend.clone(), methods, capabilities,
            _scratch: scratch, requests: HashMap::new() };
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
        if entry.backend.as_ref().is_some_and(|s| !s.running()) { return Err(NativeError::inactive()); }
        let (manifest, install) = native_install::v5_frontend_manifest(&kernel, &entry.module).ok_or_else(NativeError::inactive)?;
        if install != entry.install || !manifest.is_v5() { return Err(NativeError::inactive()); }
        let module = entry.module.clone();
        if entry.pending_upgrade { native_install::finish_activation_generation(&kernel, &module, &entry.digest, Some(&entry.install), true).map_err(io_failure)?; }
        for (id, previous) in entries.iter_mut().filter(|(_, e)| e.module == module && e.phase == Phase::Published) {
            Self::seal(&grants, id, previous);
        }
        grants.enable_android_generation(&module, generation)?;
        let entry = entries.get_mut(generation).ok_or_else(NativeError::inactive)?;
        if let Some(session) = &entry.backend { session.set_published(true); }
        entry.pending_upgrade = false;
        entry.phase = Phase::Published;
        Ok(())
    }

    fn seal(grants: &NativeGrants, generation: &str, entry: &mut Entry) {
        if let Some(session) = &entry.backend { session.set_published(false); }
        if entry.phase == Phase::Published { grants.invalidate_android_generation(&entry.module, generation); }
        entry.phase = Phase::Retired;
        for (_, request) in entry.requests.drain() { request.send_replace(true); }
    }

    pub(crate) async fn dispose(&self, app: &AppHandle, window: &str, generation: &str) -> Result<(), NativeError> {
        let grants = app.state::<NativeGrants>();
        let (module, digest, install, candidate, backend) = {
            let mut entries = self.entries.lock();
            let Some(entry) = entries.get_mut(generation) else { return Ok(()); };
            if entry.window != window { return Err(NativeError::inactive()); }
            let candidate = entry.pending_upgrade;
            Self::seal(&grants, generation, entry);
            (entry.module.clone(), entry.digest.clone(), entry.install.clone(), candidate, entry.backend.clone())
        };
        if let Some(session) = backend { tokio::task::spawn_blocking(move || session.shutdown_checked()).await.map_err(io_failure)??; }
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
        let (module, session, caps, rx) = {
            let mut entries = self.entries.lock();
            let e = entries.get_mut(generation).filter(|e| e.window == window && e.phase != Phase::Retired).ok_or_else(NativeError::inactive)?;
            let core = matches!(method, "settings.get" | "settings.set" | "instances.getSelected");
            if e.phase != Phase::Published && method != "settings.get" { return Err(error("candidate_not_published", "Candidate has no published host grants")); }
            if !core && !e.methods.iter().any(|m| m == method) { return Err(error("method_denied", "Method is not declared by the extension")); }
            if e.requests.len() >= 16 || e.requests.contains_key(request) { return Err(NativeError::busy()); }
            let (tx, rx) = watch::channel(false);
            e.requests.insert(request.into(), tx);
            (e.module.clone(), e.backend.clone(), e.capabilities.clone(), rx)
        };
        let _request = RequestGuard(self, generation, request);
        match method {
            "settings.get" | "settings.set" => {
                let entries = self.entries.lock();
                let entry = entries.get(generation).filter(|e| e.phase != Phase::Retired).ok_or_else(NativeError::inactive)?;
                if method == "settings.set" && entry.phase != Phase::Published { return Err(NativeError::inactive()); }
                let key = params.get("key").and_then(Value::as_str).ok_or_else(|| error("invalid_request", "Expected setting key"))?;
                let kernel = app.state::<KernelContext>();
                let store = kernel.module_storage();
                if method == "settings.set" {
                    let value = params.get("value").cloned().ok_or_else(|| error("invalid_request", "Expected setting value"))?;
                    store.set(&module, key, value).map_err(io_failure)?;
                    Ok(Value::Null)
                } else { Ok(store.get(&module, key).map_err(io_failure)?.unwrap_or(Value::Null)) }
            }
            "instances.getSelected" => {
                let sources = Arc::new(crate::registry::instance_source::SessionSources::default());
                let mut rx = rx;
                tokio::select! { biased; _ = super::cancelled(&mut rx) => Err(NativeError::cancelled()),
                    value = sources.dispatch(app.clone(), &caps, method, params) => value }
            }
            _ => session.ok_or_else(NativeError::inactive)?.request(method, params, Instant::now() + Duration::from_millis(timeout.unwrap_or(15_000).clamp(1, 60_000)), rx).await,
        }
    }

    pub(crate) fn cancel(&self, window: &str, generation: &str, request: &str) -> Result<(), NativeError> {
        let entries = self.entries.lock();
        let e = entries.get(generation).filter(|e| e.window == window).ok_or_else(NativeError::inactive)?;
        if let Some(tx) = e.requests.get(request) { tx.send_replace(true); }
        Ok(())
    }
}

struct RequestGuard<'a>(&'a AndroidExtensions, &'a str, &'a str);
impl Drop for RequestGuard<'_> {
    fn drop(&mut self) { if let Some(entry) = self.0.entries.lock().get_mut(self.1) { entry.requests.remove(self.2); } }
}

pub(super) fn backend_stopped(app: &AppHandle, generation: &str) {
    let state = app.state::<AndroidExtensions>();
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
    let to_notify = mark_crashed(app, generation, &mut app.state::<AndroidExtensions>().entries.lock());
    if let Some(window) = to_notify { let _ = app.emit_to(window, "module-v5-stopped", json!({"generation": generation})); }
}

fn mark_crashed(app: &AppHandle, generation: &str, entries: &mut HashMap<String, Entry>) -> Option<String> {
    let entry = entries.get_mut(generation)?;
    if entry.phase != Phase::Published { return None; }
    AndroidExtensions::seal(&app.state::<NativeGrants>(), generation, entry);
    Some(entry.window.clone())
}
