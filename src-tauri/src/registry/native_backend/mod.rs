//! Lazy, per-module native sessions. The WebView is a trusted shared realm;
//! activation tokens scope host APIs, not an OS sandbox for installed code.
//!
//! Two hosting shapes share one session loop: desktop supervises a child process
//! (`session.rs` over `transport::process`), Android loads the backend into the
//! launcher itself (`transport` over `android_inprocess`). The Android shape has
//! no crash isolation, cannot force termination and cannot unload, so callers that
//! replace or re-enable a module must ask [`NativeBackends::requires_restart`].
use crate::state::KernelContext;
use parking_lot::Mutex;
use serde::Serialize;
use std::{collections::{HashMap, HashSet}, sync::Arc};
use tauri::{AppHandle, Manager};
use tokio::sync::watch;

mod transport;

#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod windows_process;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
use windows_process::NativeChild;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod unix_process;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use unix_process::NativeChild;
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
mod android_inprocess;

// Native sessions exist where a backend can actually be hosted: desktop spawns a
// child process, Android maps the library into this process. Keep the platform
// list in this one macro; the remaining inline cfgs below only gate the three
// places a macro cannot expand (struct fields and statements).
macro_rules! hosted_backends {
    ($($item:item)*) => {
        $(
            #[cfg(any(
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
                all(target_os = "linux", target_arch = "x86_64"),
                all(target_os = "android", target_arch = "aarch64")
            ))]
            $item
        )*
    };
}

hosted_backends! {
    mod session;
    mod providers;
    mod observations;
}

#[derive(Debug, Clone, Serialize)]
pub struct NativeError {
    pub code: &'static str,
    pub message: String,
}
impl NativeError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
    fn inactive() -> Self { Self::new("inactive", "Module activation is no longer valid") }
    fn busy() -> Self { Self::new("busy", "Native module request limit reached") }
    fn cancelled() -> Self { Self::new("cancelled", "Native module request cancelled") }
}
impl std::fmt::Display for NativeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for NativeError {}

struct Activation {
    module_id: String,
    window: String,
    requests: HashMap<String, watch::Sender<bool>>,
    cancelled: HashSet<String>,
}

#[derive(Default)]
struct Control {
    stopped: bool,
    retiring: HashSet<String>,
    activations: HashMap<String, Activation>,
    provider_edges: HashMap<(String, String), usize>,
    #[cfg(any(
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "android", target_arch = "aarch64")
    ))]
    sessions: HashMap<String, Arc<session::ModuleSlot>>,
}

#[derive(Clone, Default)]
pub struct NativeBackends {
    control: Arc<Mutex<Control>>,
}

impl NativeBackends {
    pub(crate) fn activate(&self, kernel: &KernelContext, window: &str, id: &str) -> Result<String, NativeError> {
        if window != "main" { return Err(NativeError::inactive()); }
        Self::manifest(kernel, id)?;
        let mut ctrl = self.control.lock();
        if ctrl.stopped || ctrl.retiring.contains(id) { return Err(NativeError::inactive()); }
        // One current activation per module in the main WebView; old HMR callbacks get revoked.
        ctrl.activations.retain(|_, entry| {
            if entry.module_id != id { return true; }
            Self::cancel_requests(entry);
            false
        });
        if ctrl.activations.len() >= 256 { return Err(NativeError::busy()); }
        let token = uuid::Uuid::new_v4().to_string();
        ctrl.activations.insert(token.clone(), Activation {
            module_id: id.to_owned(), window: window.to_owned(), requests: HashMap::new(), cancelled: HashSet::new(),
        });
        Ok(token)
    }

    fn manifest(kernel: &KernelContext, id: &str) -> Result<Arc<super::manifest::ModuleManifest>, NativeError> {
        kernel.modules().active_addon_manifest(kernel, id)
            .filter(|m| m.is_native())
            .ok_or_else(NativeError::inactive)
    }

    pub(crate) fn authorized_activation(&self, kernel: &KernelContext, window: &str, token: &str) -> Result<(String, Vec<String>), NativeError> {
        let id = self.control.lock().activations.get(token)
            .filter(|entry| entry.window == window)
            .map(|entry| entry.module_id.clone()).ok_or_else(NativeError::inactive)?;
        let manifest = Self::manifest(kernel, &id)?;
        let spec = manifest.native_backend().ok_or_else(NativeError::inactive)?;
        Ok((id, spec.capabilities.clone()))
    }

    fn cancel_requests(entry: &Activation) {
        for tx in entry.requests.values() { let _ = tx.send(true); }
    }

    pub(crate) fn deactivate(&self, window: &str, token: &str) {
        let mut ctrl = self.control.lock();
        if ctrl.activations.get(token).is_some_and(|entry| entry.window == window) {
            if let Some(entry) = ctrl.activations.remove(token) { Self::cancel_requests(&entry); }
        }
    }

    pub(crate) fn cancel(&self, window: &str, token: &str, request_id: &str) -> Result<(), NativeError> {
        request_uuid(request_id)?;
        let mut ctrl = self.control.lock();
        let entry = ctrl.activations.get_mut(token)
            .filter(|entry| entry.window == window).ok_or_else(NativeError::inactive)?;
        if let Some(tx) = entry.requests.get(request_id) {
            let _ = tx.send(true);
        } else if entry.cancelled.len() < 256 {
            entry.cancelled.insert(request_id.to_owned());
        } else {
            // Fail closed: do not silently lose a cancel that could arrive before its call.
            Self::cancel_requests(entry);
            ctrl.activations.remove(token);
            return Err(NativeError::busy());
        }
        Ok(())
    }

    /// Whether this process already mapped the module's backend. A mapped library
    /// stays resident, so replacing, re-enabling or removing such a module must
    /// wait for a launcher restart instead of loading a second image.
    pub(crate) fn requires_restart(&self, id: &str) -> bool {
        Self::mapped_in_process(id)
    }

    pub(crate) fn mapped_in_process(id: &str) -> bool {
        transport::already_loaded(id)
    }

    #[cfg(all(debug_assertions, any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64"))))]
    pub(crate) async fn start_development_backend(&self, app: &AppHandle, id: &str) -> Result<(), NativeError> {
        let kernel = app.state::<KernelContext>();
        let manifest = Self::manifest(kernel.inner(), id)?;
        let slot = {
            let mut control = self.control.lock();
            if control.stopped || control.retiring.contains(id) { return Err(NativeError::inactive()); }
            control.sessions.entry(id.to_owned()).or_default().clone()
        };
        slot.ready(app, id, &manifest).await.map(drop)
    }

    pub(crate) async fn call(&self, app: &AppHandle, window: &str, token: &str, request_id: &str, method: &str,
        params: serde_json::Value, timeout_ms: Option<u64>) -> Result<serde_json::Value, NativeError>
    {
        #[cfg(not(any(
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "android", target_arch = "aarch64")
        )))]
        {
            let _ = (app, window, token, request_id, method, params, timeout_ms);
            Err(NativeError::new("unsupported_platform", "A native backend is not available on this platform"))
        }
        #[cfg(any(
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "android", target_arch = "aarch64")
        ))]
        {
            use copper_native_module_protocol::MAX_IN_FLIGHT;
            use std::time::Duration;
            use tokio::time::Instant;
            request_uuid(request_id)?;
            let timeout = timeout_ms.unwrap_or(15_000);
            if !(1..=60_000).contains(&timeout) { return Err(NativeError::new("invalid_request", "Invalid native request timeout")); }
            let deadline = Instant::now() + Duration::from_millis(timeout);
            let kernel = app.state::<KernelContext>();
            let (id, _) = self.authorized_activation(&kernel, window, token)?;
            let manifest = Self::manifest(&kernel, &id)?;
            let spec = manifest.native_backend().ok_or_else(NativeError::inactive)?;
            if method.len() > 128 || !spec.methods.iter().any(|m| m == method) {
                return Err(NativeError::new("unknown_method", "Method is not declared by this module"));
            }
            let (slot, mut cancellation) = {
                let mut ctrl = self.control.lock();
                let entry = ctrl.activations.get_mut(token).ok_or_else(NativeError::inactive)?;
                if entry.cancelled.remove(request_id) { return Err(NativeError::cancelled()); }
                if entry.requests.len() >= MAX_IN_FLIGHT { return Err(NativeError::busy()); }
                if entry.requests.contains_key(request_id) { return Err(NativeError::new("duplicate_request", "Request ID is already active")); }
                let (tx, rx) = watch::channel(false);
                entry.requests.insert(request_id.to_owned(), tx);
                let slot = ctrl.sessions.entry(id.clone()).or_default().clone();
                (slot, rx)
            };
            let _reservation = RequestReservation(self, token, request_id);
            let ready = slot.ready(app, &id, &manifest);
            let session = tokio::select! {
                biased;
                _ = cancelled(&mut cancellation) => return Err(NativeError::cancelled()),
                _ = tokio::time::sleep_until(deadline) => return Err(NativeError::new("timeout", "Native module was not ready before the deadline")),
                result = ready => result?,
            };
            self.authorized_activation(&kernel, window, token)?;
            session.request(method, params, deadline, cancellation).await
        }
    }

    pub(crate) fn retire_blocking(&self, id: &str) {
        if let Err(error) = self.retire_checked(id) {
            log::warn!("Native backend {id} retirement: {error:?}");
        }
    }

    // Keep an unconfirmed slot sealed and available for another retirement attempt.
    pub(crate) fn retire_checked(&self, id: &str) -> Result<(), NativeError> {
        let mut ctrl = self.control.lock();
        if ctrl.stopped || !ctrl.retiring.insert(id.to_owned()) {
            return Err(NativeError::inactive());
        }
        ctrl.activations.retain(|_, entry| {
            if entry.module_id != id { return true; }
            Self::cancel_requests(entry);
            false
        });
        #[cfg(any(
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "android", target_arch = "aarch64")
        ))]
        if let Some(slot) = ctrl.sessions.get(id).cloned() {
            drop(ctrl);
            let result = slot.retire();
            let mut ctrl = self.control.lock();
            if result.is_ok() { ctrl.sessions.remove(id); }
            ctrl.retiring.remove(id);
            return result;
        }
        ctrl.retiring.remove(id);
        Ok(())
    }

    pub(crate) fn shutdown(&self) {
        let mut ctrl = self.control.lock();
        ctrl.stopped = true;
        for entry in ctrl.activations.values() { Self::cancel_requests(entry); }
        ctrl.activations.clear();
        #[cfg(any(
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "android", target_arch = "aarch64")
        ))]
        let sessions = std::mem::take(&mut ctrl.sessions);
        drop(ctrl);
        #[cfg(any(
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
            all(target_os = "linux", target_arch = "x86_64"),
            all(target_os = "android", target_arch = "aarch64")
        ))]
        for (id, slot) in sessions {
            if let Err(error) = slot.retire() {
                log::warn!("Native backend {id} retirement: {error:?}");
            }
        }
    }
}

fn request_uuid(id: &str) -> Result<(), NativeError> {
    if id.len() == 36 && uuid::Uuid::parse_str(id).is_ok() { return Ok(()); }
    Err(NativeError::new("invalid_request", "Expected a UUID request ID"))
}

hosted_backends! {
    struct RequestReservation<'a>(&'a NativeBackends, &'a str, &'a str);

    impl Drop for RequestReservation<'_> {
        fn drop(&mut self) {
            if let Some(entry) = self.0.control.lock().activations.get_mut(self.1) {
                entry.requests.remove(self.2);
            }
        }
    }

    async fn cancelled(rx: &mut watch::Receiver<bool>) {
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() { return; }
        }
    }
}
