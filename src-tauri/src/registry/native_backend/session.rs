use super::{cancelled, transport, NativeError};
use crate::registry::{manifest::ModuleManifest, native_grants::NativeGrants, native_install, package};
use crate::state::KernelContext;
use copper_native_module_protocol::{encode_frame, Outcome, WireMessage, MAX_IN_FLIGHT};
use parking_lot::Mutex;
use serde_json::Value;
use std::{collections::{HashMap, VecDeque}, path::Path, sync::{Arc, Weak}, time::Duration};
use tauri::{AppHandle, Manager};
use tokio::{sync::{mpsc, oneshot, watch}, time::{self, Instant}};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const KILL_GRACE: Duration = Duration::from_millis(350);
const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_STARTS: usize = 3;

#[derive(Default)]
pub(super) struct ModuleSlot {
    state: Mutex<SlotState>,
    retirement: Mutex<()>,
}
#[derive(Default)]
struct SlotState {
    retired: bool,
    starts: VecDeque<Instant>,
    session: Option<Arc<Session>>,
    starting: Option<watch::Receiver<Option<Result<Arc<Session>, NativeError>>>>,
}

impl ModuleSlot {
    pub(super) fn retire(&self) -> Result<(), NativeError> {
        // Launcher shutdown may race a module-specific retirement.
        let _retirement = self.retirement.lock();
        let session = {
            let mut state = self.state.lock();
            state.retired = true;
            // Startup may still own a probe or be finalizing the install journal.
            // Keep the slot for a retry instead of permitting the caller to move files.
            if state.starting.is_some() {
                return Err(NativeError::new(
                    "retirement_unconfirmed",
                    "Native backend startup is still settling; retry retirement",
                ));
            }
            state.session.clone()
        };
        if let Some(session) = session { session.shutdown_checked()?; }
        self.state.lock().session = None;
        Ok(())
    }

    pub(super) async fn ready(self: &Arc<Self>, app: &AppHandle, id: &str, manifest: &Arc<ModuleManifest>) -> Result<Arc<Session>, NativeError> {
        let mut result = {
            let mut state = self.state.lock();
            if state.retired { return Err(NativeError::inactive()); }
            if let Some(starting) = &state.starting {
                starting.clone()
            } else if let Some(session) = state.session.as_ref().filter(|session| session.running()) {
                return Ok(session.clone());
            } else {
                let (tx, rx) = watch::channel(None);
                state.starting = Some(rx.clone());
                let (slot, app, id, manifest) = (self.clone(), app.clone(), id.to_owned(), manifest.clone());
                tauri::async_runtime::spawn(async move {
                    let result = slot.start_generation(&app, &id, &manifest).await;
                    let mut state = slot.state.lock();
                    let result = if state.retired { Err(NativeError::inactive()) } else { result };
                    tx.send_replace(Some(result));
                    state.starting = None;
                });
                rx
            }
        };
        loop {
            if let Some(done) = result.borrow_and_update().clone() { return done; }
            result.changed().await.map_err(|_| NativeError::new("spawn_failed", "Native module startup did not complete"))?;
        }
    }

    async fn start_generation(&self, app: &AppHandle, id: &str, manifest: &ModuleManifest) -> Result<Arc<Session>, NativeError> {
        let kernel = app.state::<KernelContext>();
        let dir = crate::registry::modules::resolve_addon_dir(kernel.paths().modules_dir(), id)
            .map_err(|_| NativeError::new("integrity_failed", "Native module installation is not available"))?;
        let receipt = native_install::prepare_load(&kernel, id, &dir, manifest)
            .map_err(|_| NativeError::new("integrity_failed", "Native module installation does not match its receipt"))?;
        let sha = receipt.executable_sha256.as_deref().ok_or_else(NativeError::inactive)?;
        let data_root = kernel.paths().data_dir();
        let durable_root = data_root.join("module_data").join(id);
        let mut guard = PendingUpgrade::new(app.clone(), id, &receipt.digest, receipt.pending_upgrade);
        if receipt.pending_upgrade {
            let probe = tempfile::Builder::new().prefix("cglm-probe-").tempdir_in(data_root)
                .map_err(|_| NativeError::new("data_unavailable", "Cannot open isolated upgrade data"))?;
            let session = self.spawn(app, id, manifest, &dir, probe.path(), sha, true)?;
            guard.session = Some(session.clone());
            session.await_ready().await?;
            session.shutdown_checked()?;
            guard.session = None;
        }
        std::fs::create_dir_all(&durable_root).map_err(|_| NativeError::new("data_unavailable", "Cannot create module data directory"))?;
        let root = data_root.canonicalize().map_err(|_| NativeError::new("data_unavailable", "Cannot verify module data directory"))?;
        let durable = durable_root.canonicalize().map_err(|_| NativeError::new("data_unavailable", "Cannot verify module data directory"))?;
        if durable != root.join("module_data").join(id) {
            return Err(NativeError::new("data_unavailable", "Module data directory must not be redirected"));
        }
        let session = self.spawn(app, id, manifest, &dir, &durable, sha, false)?;
        if receipt.pending_upgrade { guard.session = Some(session.clone()); }
        session.await_ready().await?;
        if receipt.pending_upgrade {
            native_install::finish_activation(&kernel, id, &receipt.digest, true)
                .map_err(|_| NativeError::new("upgrade_failed", "Could not commit native module upgrade"))?;
            guard.pending = false;
        }
        Ok(session)
    }

    fn spawn(&self, app: &AppHandle, id: &str, manifest: &ModuleManifest, dir: &Path, data: &Path, sha: &str, probe: bool) -> Result<Arc<Session>, NativeError> {
        let mut state = self.state.lock();
        if state.retired { return Err(NativeError::inactive()); }
        if !probe {
            let now = Instant::now();
            state.starts.retain(|t| now - *t < RESTART_WINDOW);
            if state.starts.len() >= MAX_STARTS {
                return Err(NativeError::new("restart_limit", "Native module restart limit reached; try again later"));
            }
            state.starts.push_back(now);
        }
        if let Some(previous) = &state.session {
            previous.shutdown_checked()?;
        }
        state.session = None;
        let mut verified = package::verify_native_executable(dir, manifest, sha)
            .map_err(|_| NativeError::new("integrity_failed", "Native executable failed verification"))?;
        let backend = manifest.native_backend().ok_or_else(NativeError::inactive)?;
        let session = Session::start(app, id, backend.capabilities.clone(), &mut verified, sha, dir, data, probe, backend.ipc_version)?;
        state.session = Some(session.clone());
        Ok(session)
    }
}

// If the initiating IPC future is dropped midway, stop the candidate before rollback.
struct PendingUpgrade {
    app: AppHandle,
    id: String,
    digest: String,
    pending: bool,
    session: Option<Arc<Session>>,
}
impl PendingUpgrade {
    fn new(app: AppHandle, id: &str, digest: &str, pending: bool) -> Self {
        Self { app, id: id.to_owned(), digest: digest.to_owned(), pending, session: None }
    }
}
impl Drop for PendingUpgrade {
    fn drop(&mut self) {
        if !self.pending { return; }
        if let Some(session) = self.session.take() {
            if let Err(error) = session.shutdown_checked() {
                log::warn!("Native module upgrade rollback deferred for {}: {error}", self.id);
                return;
            }
        }
        if let Err(error) = native_install::finish_activation(&self.app.state::<KernelContext>(), &self.id, &self.digest, false) {
            log::warn!("Native module upgrade recovery failed for {}: {error}", self.id);
        }
    }
}

#[derive(Clone)]
enum Status { Starting, Ready, Failed(NativeError) }

pub(super) struct Session {
    identity: String,
    module_id: String,
    backend: Arc<dyn transport::Transport>,
    outbox: mpsc::Sender<Vec<u8>>,
    status: watch::Sender<Status>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, NativeError>>>>,
    published: std::sync::atomic::AtomicBool,
}

impl Session {
    fn start(app: &AppHandle, id: &str, caps: Vec<String>, exe: &mut package::VerifiedNativeExecutable, digest: &str, dir: &Path, data: &Path, probe: bool, wire_version: u32) -> Result<Arc<Self>, NativeError> {
        let generation = uuid::Uuid::new_v4();
        let identity = generation.to_string();
        let channel = transport::open(exe, digest, dir, data, id, generation)?;
        let (outbox, mut frames) = mpsc::channel::<Vec<u8>>(MAX_IN_FLIGHT * 2);
        let (status, _) = watch::channel(Status::Starting);
        let session = Arc::new(Self {
            identity,
            module_id: id.to_owned(),
            backend: channel.transport.clone(),
            outbox,
            status,
            pending: Mutex::new(HashMap::new()),
            published: std::sync::atomic::AtomicBool::new(wire_version == 1),
        });
        let writer = Arc::downgrade(&session);
        let sink = channel.transport.clone();
        transport::thread("cglm-frame-write", move || {
            while let Some(frame) = frames.blocking_recv() {
                if sink.send_frame(&frame).is_err() {
                    if let Some(s) = writer.upgrade() { s.fail(NativeError::new("process_exit", "Native module channel closed")); }
                    break;
                }
                if writer.upgrade().is_none_or(|s| !s.running()) { break; }
            }
        })?;
        session.send(&WireMessage::Hello { version: wire_version, module_id: id.to_owned(), session: session.identity.clone() })?;
        tauri::async_runtime::spawn(Self::drive(Arc::downgrade(&session), app.clone(), caps, channel.inbound, probe, data.to_path_buf(), wire_version));
        Ok(session)
    }

    pub(super) fn identity(&self) -> &str { &self.identity }

    pub(super) fn set_published(&self, active: bool) {
        self.published.store(active, std::sync::atomic::Ordering::Release);
    }

    fn published(&self) -> bool {
        self.published.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn start_candidate(app: &AppHandle, manifest: &ModuleManifest, dir: &Path, data: &Path, sha: &str) -> Result<Arc<Self>, NativeError> {
        let mut image = package::verify_native_executable(dir, manifest, sha)
            .map_err(|_| NativeError::new("integrity_failed", "Extension backend failed verification"))?;
        let backend = manifest.native_backend().ok_or_else(NativeError::inactive)?;
        Self::start(app, &manifest.id, backend.capabilities.clone(), &mut image, sha, dir, data, false, backend.ipc_version)
    }

    pub(super) fn running(&self) -> bool { !matches!(*self.status.borrow(), Status::Failed(_)) }

    pub(super) async fn await_ready(&self) -> Result<(), NativeError> {
        let mut status = self.status.subscribe();
        loop {
            match status.borrow_and_update().clone() {
                Status::Ready => return Ok(()),
                Status::Failed(e) => return Err(e),
                Status::Starting => (),
            }
            status.changed().await.map_err(|_| NativeError::inactive())?;
        }
    }

    fn send(&self, frame: &WireMessage) -> Result<(), NativeError> {
        let data = encode_frame(frame).map_err(|_| NativeError::new("frame_limit", "Native IPC frame exceeds its limit or is invalid"))?;
        self.outbox.try_send(data).map_err(|_| NativeError::busy())
    }

    async fn drive(session: Weak<Self>, app: AppHandle, caps: Vec<String>, mut incoming: mpsc::Receiver<std::io::Result<Option<WireMessage>>>, probe: bool, data: std::path::PathBuf, wire_version: u32) {
        let (mut status, module_id, identity) = match session.upgrade() {
            Some(s) => (s.status.subscribe(), s.module_id.clone(), s.identity.clone()),
            None => return,
        };
        let handshake = time::sleep(HANDSHAKE_TIMEOUT);
        tokio::pin!(handshake);
        let mut ready = false;
        let mut tasks = tokio::task::JoinSet::new();
        let instance_source = Arc::new(crate::registry::instance_source::SessionSources::default());
        let observations = if !probe && caps.iter().any(|cap| cap == copper_native_module_protocol::core_services::OBSERVE) {
            let download_owner = caps.iter().any(|cap| cap == copper_native_module_protocol::downloads::READ_CAPABILITY)
                .then(|| module_id.clone());
            Some(Arc::new(super::observations::Observations::new(app.state::<KernelContext>().events().clone(), download_owner)))
        } else { None };
        let log_budget = Arc::new(Mutex::new(crate::registry::core_services_host::LogBudget::default()));
        let notice_budget = Arc::new(Mutex::new(crate::registry::core_services_host::LogBudget::default()));
        let mut host_pending = std::collections::HashSet::new();
        let mut exit_checks = time::interval(Duration::from_millis(250));
        let error = loop {
            tokio::select! {
                _ = &mut handshake, if !ready => break NativeError::new("handshake_timeout", "Native module did not complete its handshake"),
                changed = status.changed() => {
                    if changed.is_err() || matches!(*status.borrow_and_update(), Status::Failed(_)) {
                        tasks.abort_all();
                        if wire_version == 1 { app.state::<NativeGrants>().invalidate_owner(&module_id); }
                        #[cfg(all(target_os = "android", target_arch = "aarch64"))]
                        if wire_version == 2 { super::v5::backend_stopped(&app, &identity); }
                        return;
                    }
                }
                _ = exit_checks.tick() => {
                    let Some(s) = session.upgrade() else { return; };
                    if !s.backend.alive() {
                        break s.backend.failure().unwrap_or_else(|| NativeError::new("process_exit", "Native module process exited"));
                    }
                }
                result = tasks.join_next(), if !tasks.is_empty() => {
                    let Some(s) = session.upgrade() else { return; };
                    let Some(Ok((id, outcome))) = result else { break NativeError::new("host_failure", "Host capability task failed"); };
                    host_pending.remove(&id);
                    if let Err(e) = s.send(&WireMessage::HostResponse { session: identity.clone(), id, outcome }) { break e; }
                }
                frame = incoming.recv() => {
                    let Some(s) = session.upgrade() else { return; };
                    match frame {
                        Some(Ok(Some(WireMessage::Ready { version, module_id: id, session }))) if !ready && version == wire_version && id == module_id && session == identity => {
                            ready = true;
                            s.status.send_if_modified(|status| {
                                if !matches!(status, Status::Starting) { return false; }
                                *status = Status::Ready;
                                true
                            });
                        }
                        Some(Ok(Some(WireMessage::Response { session, id, outcome }))) if ready && session == identity && super::request_uuid(&id).is_ok() => {
                            if let Some(tx) = s.pending.lock().remove(&id) {
                                let result = match outcome {
                                    Outcome::Ok { value } => Ok(value),
                                    Outcome::Error { .. } => Err(NativeError::new("backend_error", "Native module rejected the request")),
                                };
                                let _ = tx.send(result);
                            }
                        }
                        Some(Ok(Some(WireMessage::HostRequest { session, id, method, params }))) if ready && (!probe || crate::registry::native_injections::is_probe_method(&method)) && session == identity && super::request_uuid(&id).is_ok() && method.len() <= 128 => {
                            if host_pending.len() >= MAX_IN_FLIGHT || !host_pending.insert(id.clone()) {
                                break NativeError::new("protocol_error", "Native module exceeded its host request limits");
                            }
                            if wire_version == 2 && !s.published() {
                                host_pending.remove(&id);
                                if let Err(e) = s.send(&WireMessage::HostResponse { session: identity.clone(), id,
                                    outcome: Outcome::Error { code: "candidate_not_published".into(), message: "Candidate has no published host grants".into() } }) { break e; }
                                continue;
                            }
                            let (app, module_id, caps) = (app.clone(), module_id.clone(), caps.clone());
                            let generation = identity.clone();
                            let sources = instance_source.clone();
                            let data = data.clone();
                            let observations = observations.clone();
                            let log_budget = log_budget.clone();
                            let notice_budget = notice_budget.clone();
                            tasks.spawn(async move {
                                let result = if crate::registry::instance_source::is_method(&method) {
                                    sources.dispatch(app, &caps, &method, params).await
                                } else if method == copper_native_module_protocol::core_services::NOTICE_SHOW {
                                    notice_budget.lock().notify(&app, &module_id, &caps, params)
                                } else if method == copper_native_module_protocol::core_services::LOG_WRITE {
                                    log_budget.lock().write(&module_id, &caps, params)
                                } else if method == copper_native_module_protocol::core_services::POLL_EVENTS {
                                    match observations {
                                        Some(observer) => observer.poll(params),
                                        None => Err(NativeError::new("capability_denied", "Event observation is not granted")),
                                    }
                                } else if method == copper_native_module_protocol::providers::DISCOVER {
                                    super::providers::discover(&app, &caps, params)
                                } else if method == copper_native_module_protocol::providers::CALL {
                                    super::providers::call(&app, &module_id, &caps, params).await
                                } else if crate::registry::core_services_host::is_method(&method) {
                                    crate::registry::core_services_host::dispatch(&app, &module_id, &caps, &method, params).await
                                } else if method == copper_native_module_protocol::downloads::RESTORE_BACKUP {
                                    crate::registry::download_host::restore_backup(&app, &module_id, &caps, params).await
                                } else if method == copper_native_module_protocol::downloads::INSTALL_CONTENT {
                                    crate::registry::download_host::install_content(&app, &module_id, &caps, params).await
                                } else if method == copper_native_module_protocol::downloads::SUBMIT {
                                    let params = super::providers::apply_download_mirror(&app, &module_id, &caps, params).await;
                                    crate::registry::download_host::submit(&app, &module_id, &caps, &data, params).await
                                } else if let Some(action) = copper_native_module_protocol::downloads::Control::from_method(&method) {
                                    crate::registry::download_host::control(&app, &module_id, &caps, action, params).await
                                } else if method == copper_native_module_protocol::downloads::LIST {
                                    crate::registry::download_host::list(&app, &module_id, &caps, params).await
                                } else if method == copper_native_module_protocol::downloads::GET {
                                    crate::registry::download_host::get(&app, &module_id, &caps, params).await
                                } else if crate::registry::theme_host::is_method(&method) {
                                    crate::registry::theme_host::dispatch(&app, &caps, &method, params).await
                                } else if crate::registry::workshop_host::is_method(&method) {
                                    crate::registry::workshop_host::dispatch(&app, &module_id, &caps, &data, &method, params).await
                                } else {
                                    if wire_version == 2 {
                                        app.state::<NativeGrants>().dispatch_host_request_for_generation(&module_id, &generation, &caps, &method, params).await
                                    } else {
                                        app.state::<NativeGrants>().dispatch_host_request(&module_id, &caps, &method, params).await
                                    }
                                };
                                let outcome = match result {
                                    Ok(value) => Outcome::Ok { value },
                                    Err(e) => Outcome::Error { code: e.code.into(), message: e.message },
                                };
                                (id, outcome)
                            });
                        }
                        None | Some(Ok(None)) => break s.backend.failure().unwrap_or_else(|| NativeError::new("process_exit", "Native module pipe closed")),
                        _ if !ready => break NativeError::new("handshake_invalid", "Native module handshake did not match this session"),
                        _ => break NativeError::new("protocol_error", "Invalid native module message"),
                    }
                }
            }
        };
        tasks.abort_all();
        if let Some(s) = session.upgrade() {
            s.fail(error);
            if wire_version == 1 { app.state::<NativeGrants>().invalidate_owner(&module_id); }
            #[cfg(all(target_os = "android", target_arch = "aarch64"))]
            if wire_version == 2 { super::v5::backend_stopped(&app, &identity); }
        }
    }

    pub(super) async fn request(&self, method: &str, params: Value, deadline: Instant, cancellation: watch::Receiver<bool>) -> Result<Value, NativeError> {
        self.request_with_timeout_policy(method, params, deadline, cancellation, true).await
    }

    pub(super) async fn request_with_timeout_policy(&self, method: &str, params: Value, deadline: Instant, mut cancellation: watch::Receiver<bool>, retire_on_timeout: bool) -> Result<Value, NativeError> {
        if *cancellation.borrow() { return Err(NativeError::cancelled()); }
        if Instant::now() >= deadline { return Err(NativeError::new("timeout", "Native module request expired before dispatch")); }
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock();
            if !self.running() { return Err(NativeError::new("process_exit", "Native module has exited")); }
            if pending.len() >= MAX_IN_FLIGHT { return Err(NativeError::busy()); }
            pending.insert(id.clone(), tx);
        }
        let mut guard = PendingCall { session: self, id: &id, sent: false };
        self.send(&WireMessage::Request { session: self.identity.clone(), id: id.clone(), method: method.to_owned(), params })?;
        guard.sent = true;
        tokio::select! {
            biased;
            _ = cancelled(&mut cancellation) => Err(NativeError::cancelled()),
            result = rx => result.unwrap_or_else(|_| Err(NativeError::new("process_exit", "Native module response was lost"))),
            _ = time::sleep_until(deadline) => {
                // Request code may have already executed. Terminate a non-responding generation so a retry can start fresh.
                let error = NativeError::new("timeout", "Native request timed out; execution result is unknown");
                if retire_on_timeout { self.fail(error.clone()); }
                Err(error)
            }
        }
    }

    fn fail(&self, error: NativeError) {
        self.mark_stopped(error);
        self.backend.terminate();
    }

    fn mark_stopped(&self, error: NativeError) {
        self.status.send_if_modified(|status| {
            if matches!(status, Status::Failed(_)) { return false; }
            *status = Status::Failed(error.clone());
            true
        });
        for (_, tx) in self.pending.lock().drain() { let _ = tx.send(Err(error.clone())); }
    }

    pub(super) fn shutdown_checked(&self) -> Result<(), NativeError> {
        if self.running() {
            let _ = self.send(&WireMessage::Shutdown { session: self.identity.clone() });
            self.mark_stopped(NativeError::inactive());
            self.backend.await_closed(KILL_GRACE);
        }
        self.backend.terminate();
        match self.backend.confirm_termination(KILL_GRACE) {
            Some(Ok(false)) => Err(NativeError::new("retirement_unconfirmed", "Native backend process-tree exit was not confirmed before the deadline")),
            Some(Err(error)) => {
                log::warn!("Could not confirm native backend process-tree exit: {error}");
                Err(NativeError::new("retirement_unconfirmed", "Could not query native backend process-tree exit"))
            }
            Some(Ok(true)) | None => Ok(()),
        }
    }
}

struct PendingCall<'a> { session: &'a Session, id: &'a str, sent: bool }
impl Drop for PendingCall<'_> {
    fn drop(&mut self) {
        if self.session.pending.lock().remove(self.id).is_some() && self.sent && self.session.running() {
            let _ = self.session.send(&WireMessage::Cancel { session: self.session.identity.clone(), id: self.id.to_owned() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_stays_unconfirmed_while_startup_is_settling() {
        let slot = ModuleSlot::default();
        let (_sender, receiver) = watch::channel(None);
        slot.state.lock().starting = Some(receiver);

        let error = slot.retire().unwrap_err();
        assert_eq!(error.code, "retirement_unconfirmed");
        {
            let mut state = slot.state.lock();
            assert!(state.retired);
            assert!(state.starting.take().is_some());
        }
        assert!(slot.retire().is_ok());
    }
}
