//! Session-bound provider dispatch over the existing native request channel.
use super::{Control, NativeBackends, NativeError};
use crate::{registry::native_grants::require_capability, state::KernelContext};
use copper_native_module_protocol::providers::{CallRequest, DiscoverRequest, ProviderInput, ProviderMatch, CALL_CAPABILITY, PUBLIC_METHOD_PREFIX};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use tauri::{AppHandle, Manager};
use tokio::{sync::watch, time::{self, Instant}};

pub(super) fn discover(app: &AppHandle, caps: &[String], params: Value) -> Result<Value, NativeError> {
    require_capability(caps, CALL_CAPABILITY)?;
    let invalid = || NativeError::new("invalid_arguments", "Expected a provider contract and version range");
    let request: DiscoverRequest = serde_json::from_value(params).map_err(|_| invalid())?;
    let segment = |value: &str| !value.is_empty() && value.len() <= 48
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !segment(&request.namespace) || !segment(&request.operation) || request.min_version == 0
        || request.min_version > request.max_version
        || request.provider_id.as_ref().is_some_and(|id| id.is_empty() || id.len() > 128)
    { return Err(invalid()); }
    let prefix = format!("{PUBLIC_METHOD_PREFIX}{}.v", request.namespace);
    let suffix = format!(".{}", request.operation);
    let kernel = app.state::<KernelContext>();
    let backends = app.state::<NativeBackends>();
    let retiring = {
        let control = backends.control.lock();
        if control.stopped { return Err(NativeError::inactive()); }
        control.retiring.clone()
    };
    let mut matches = Vec::new();
    #[cfg(target_os = "linux")]
    let published: Vec<_> = kernel.modules().active_addon_manifests(&kernel).into_iter().filter_map(|m|
        Some((m.id.clone(), m.native_backend()?.methods.clone()))).collect();
    #[cfg(not(target_os = "linux"))]
    let published = {
        let mut all = app.state::<super::v5::ExtensionGenerations>().providers();
        if let Ok(dirs) = std::fs::read_dir(kernel.paths().modules_dir()) {
            for entry in dirs.flatten() {
                let Ok(id) = entry.file_name().into_string() else { continue; };
                if !crate::registry::modules::is_valid_module_id(&id) || all.iter().any(|(name, _)| name == &id)
                    || request.provider_id.as_ref().is_some_and(|wanted| wanted != &id) { continue; }
                if let Some((m, _)) = crate::registry::native_install::v5_frontend_manifest(&kernel, &id) {
                    if let Some(b) = m.native_backend() { all.push((id, b.methods.clone())); }
                }
            }
        }
        all
    };
    for (id, methods) in published {
        if retiring.contains(&id) || request.provider_id.as_ref().is_some_and(|wanted| wanted != &id) { continue; }
        for method in &methods {
            let Some(raw) = method.strip_prefix(prefix.as_str()).and_then(|tail| tail.strip_suffix(suffix.as_str())) else { continue; };
            let Ok(version) = raw.parse::<u32>() else { continue; };
            if version.to_string() != raw || !(request.min_version..=request.max_version).contains(&version) { continue; }
            if matches.len() >= 512 { return Err(NativeError::new("provider_limit", "Too many providers; specify a provider ID")); }
            matches.push(ProviderMatch { provider_id: id.clone(), method: method.clone(), version });
        }
    }
    matches.sort_by(|a, b| b.version.cmp(&a.version).then_with(|| a.provider_id.cmp(&b.provider_id)));
    serde_json::to_value(matches).map_err(|_| NativeError::new("host_failure", "Could not encode provider matches"))
}

pub(super) async fn call(app: &AppHandle, caller: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
    require_capability(caps, CALL_CAPABILITY)?;
    let invalid = || NativeError::new("invalid_arguments", "Expected a provider ID and published method");
    let request: CallRequest = serde_json::from_value(params).map_err(|_| invalid())?;
    invoke(app, caller, request, Duration::from_secs(12)).await
}

pub(super) async fn apply_download_mirror(app: &AppHandle, caller: &str, caps: &[String], mut params: Value) -> Value {
    use copper_native_module_protocol::{downloads::{SubmitRequest, SUBMIT_NETWORK_CAPABILITY}, providers::{DownloadMirrorInput, DownloadMirrorOutput, DOWNLOAD_MIRROR_HOOK}};
    if !caps.iter().any(|cap| cap == SUBMIT_NETWORK_CAPABILITY) { return params; }
    let Ok(request) = serde_json::from_value::<SubmitRequest>(params.clone()) else { return params; };
    // A host-selected mirror cannot substitute different bytes or receive URL credentials.
    if !request.sha256.as_ref().is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())) { return params; }
    let Some(url) = crate::registry::download_host::network_download_url(&request.url) else { return params; };
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() { return params; }
    let kernel = app.state::<KernelContext>();
    let setting = "sdk.hooks.downloadMirror.provider";
    let Some(provider_id) = kernel.settings().get::<String>(setting).filter(|id| id != caller) else { return params; };
    let request = CallRequest {
        provider_id: provider_id.clone(), method: DOWNLOAD_MIRROR_HOOK.into(),
        params: serde_json::to_value(DownloadMirrorInput { url: url.to_string() }).unwrap_or(Value::Null),
    };
    let Ok(result) = invoke(app, caller, request, Duration::from_secs(5)).await else { return params; };
    if kernel.settings().get::<String>(setting).as_deref() != Some(provider_id.as_str()) { return params; }
    let Ok(output) = serde_json::from_value::<DownloadMirrorOutput>(result) else { return params; };
    if let Some(candidate) = output.url.as_deref().and_then(crate::registry::download_host::network_download_url) {
        if candidate.username().is_empty() && candidate.password().is_none() && !(url.scheme() == "https" && candidate.scheme() != "https") {
            params["url"] = Value::String(candidate.to_string());
        }
    }
    params
}

async fn invoke(app: &AppHandle, caller: &str, request: CallRequest, timeout: Duration) -> Result<Value, NativeError> {
    let invalid = || NativeError::new("invalid_arguments", "Expected a provider ID and published method");
    let provider = request.provider_id;
    if provider.is_empty() || provider.len() > 128 || request.method.len() > 128
        || !request.method.strip_prefix(PUBLIC_METHOD_PREFIX).is_some_and(|name| !name.is_empty())
    { return Err(invalid()); }
    #[cfg(target_os = "linux")]
    let kernel = app.state::<KernelContext>();
    let unavailable = || NativeError::new("provider_unavailable", "The published provider method is not available");
    let backends = app.state::<NativeBackends>();
    let edge = (caller.to_owned(), provider.clone());
    {
        let mut control = backends.control.lock();
        if control.stopped || control.retiring.contains(caller) || control.retiring.contains(&provider) {
            return Err(unavailable());
        }
        if creates_cycle(&control, caller, &provider) {
            return Err(NativeError::new("provider_cycle", "Recursive provider calls are not supported"));
        }
        if control.provider_edges.values().sum::<usize>() >= 128 { return Err(NativeError::busy()); }
        *control.provider_edges.entry(edge.clone()).or_default() += 1;

    };
    let _reservation = Reservation { backends: backends.inner(), edge };
    let input = serde_json::to_value(ProviderInput { caller_id: caller.to_owned(), params: request.params }).map_err(|_| invalid())?;
    let deadline = Instant::now() + timeout;
    time::timeout_at(deadline, async {
        #[cfg(target_os = "linux")]
        let session = {
            let manifest = NativeBackends::manifest(&kernel, &provider).map_err(|_| unavailable())?;
            if !manifest.native_backend().is_some_and(|b| b.methods.contains(&request.method)) { return Err(unavailable()); }
            let slot = backends.control.lock().sessions.entry(provider.clone()).or_default().clone();
            slot.ready(app, &provider, &manifest).await?
        };
        #[cfg(not(target_os = "linux"))]
        let session = app.state::<super::v5::ExtensionGenerations>().provider_or_wake(app, &provider, &request.method).await?;
        // A caller timing out must not terminate another extension's generation.
        let (_sender, receiver) = watch::channel(false);
        let output = session.request_with_timeout_policy(&request.method, input, deadline, receiver, false).await?;
        #[cfg(not(target_os = "linux"))]
        if !app.state::<super::v5::ExtensionGenerations>().provider(&provider, &request.method)
            .is_some_and(|current| std::sync::Arc::ptr_eq(&session, &current)) { return Err(unavailable()); }
        if backends.control.lock().retiring.contains(&provider) { return Err(unavailable()); }
        Ok(output)
    }).await.map_err(|_| NativeError::new("provider_timeout", "Provider request timed out; execution result is unknown"))?
}

fn creates_cycle(control: &Control, caller: &str, provider: &str) -> bool {
    let mut pending = vec![provider];
    let mut seen = HashSet::new();
    while let Some(node) = pending.pop() {
        if node == caller { return true; }
        if !seen.insert(node) { continue; }
        pending.extend(control.provider_edges.keys().filter(|(from, _)| from == node).map(|(_, to)| to.as_str()));
    }
    false
}

struct Reservation<'a> {
    backends: &'a NativeBackends,
    edge: (String, String),
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut control = self.backends.control.lock();
        if let Some(count) = control.provider_edges.get_mut(&self.edge) {
            *count -= 1;
            if *count == 0 { control.provider_edges.remove(&self.edge); }
        }
    }
}
