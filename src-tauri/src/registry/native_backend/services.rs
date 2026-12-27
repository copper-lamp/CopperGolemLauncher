//! Per-caller state for the shared Worker and WASM host capability router.
use super::NativeError;
use crate::{registry::{core_services_host::LogBudget, native_grants::NativeGrants},state::KernelContext};
use parking_lot::Mutex;
use serde_json::Value;
use std::{sync::Arc, time::Duration, path::PathBuf};
use tauri::{AppHandle, Manager};
use tokio::time;

pub(super) struct Services {
    sources: Arc<crate::registry::instance_source::SessionSources>,
    observations: Option<Arc<super::observations::Observations>>,
    log: Mutex<LogBudget>, notice: Mutex<LogBudget>,
    #[cfg(not(target_os = "linux"))]
    link: super::tls::Link,
}

impl Services {
    pub(super) fn new(app: &AppHandle, module_id: &str, caps: &[String], probe: bool) -> Self {
        let observations = if !probe && caps.iter().any(|cap| cap == copper_native_module_protocol::core_services::OBSERVE) {
            let owner = caps.iter().any(|cap| cap == copper_native_module_protocol::downloads::READ_CAPABILITY).then(|| module_id.to_owned());
            Some(Arc::new(super::observations::Observations::new(app.state::<KernelContext>().events().clone(), owner)))
        } else { None };
        Self { sources: Default::default(), observations, log: Default::default(), notice: Default::default(),
            #[cfg(not(target_os = "linux"))] link: Default::default() }
    }

    pub(super) async fn dispatch(&self, app: AppHandle, module_id: String, generation: String, caps: Vec<String>,
        method: String, params: Value, data: PathBuf, wire_version: u32) -> Result<Value, NativeError> {
        // Downloads outlive the UI; never point them at generation scratch directories.
        let data = if wire_version == 2 && matches!(method.as_str(), copper_native_module_protocol::downloads::SUBMIT | "workshop.project.openFolder") {
            let root = app.state::<KernelContext>().paths().data_dir().to_path_buf();
            let owner = module_id.clone();
            tokio::task::spawn_blocking(move || {
                let invalid = || NativeError::new("data_unavailable", "Invalid module storage root");
                let root = root.canonicalize().map_err(|_| invalid())?;
                let mut path = root.join("module_data");
                for part in [None, Some(owner.as_str())] {
                    if let Some(name) = part { path.push(name); }
                    if !crate::registry::native_install::ensure_plain_dir(&path, true).map_err(|_| invalid())?
                        || path.canonicalize().map_err(|_| invalid())? != path { return Err(invalid()); }
                }
                Ok::<_,NativeError>(path)
            }).await.map_err(|_| NativeError::inactive())??
        } else { data };
        let sources = self.sources.clone();
        let observations = self.observations.clone();
        let (log_budget, notice_budget) = (&self.log, &self.notice);
        #[cfg(not(target_os = "linux"))] let link = &self.link;
        if method == "tasks.sleep" && wire_version == 2 {
            match params["milliseconds"].as_u64().filter(|ms| (10..=60000).contains(ms)) {
                Some(ms) => { time::sleep(Duration::from_millis(ms)).await; Ok(Value::Null) }
                None => Err(NativeError::new("invalid_arguments", "Expected a bounded delay")),
            }
        } else if method.starts_with("network.tls.") && wire_version == 2 {
            #[cfg(not(target_os = "linux"))]
            { link.dispatch(&caps, &method, params).await }
            #[cfg(target_os = "linux")]
            { Err(NativeError::inactive()) }
        } else if crate::registry::instance_source::is_method(&method) {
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
        } else if wire_version == 2 && matches!(method.as_str(), "settings.get" | "settings.set" | "settings.delete") {
            #[cfg(not(target_os = "linux"))]
            { app.state::<super::v5::ExtensionGenerations>().guest_setting(&app, &generation, &method, params) }
            #[cfg(target_os = "linux")]
            { Err(NativeError::inactive()) }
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
        }
    }
}
