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
    for manifest in kernel.modules().active_addon_manifests(&kernel) {
        if retiring.contains(&manifest.id) || request.provider_id.as_ref().is_some_and(|id| id != &manifest.id) { continue; }
        let Some(spec) = manifest.native_backend() else { continue; };
        if !manifest.supports_current_platform() || spec.entrypoint().is_none() { continue; }
        for method in &spec.methods {
            let Some(raw) = method.strip_prefix(prefix.as_str()).and_then(|tail| tail.strip_suffix(suffix.as_str())) else { continue; };
            let Ok(version) = raw.parse::<u32>() else { continue; };
            if version.to_string() != raw || !(request.min_version..=request.max_version).contains(&version) { continue; }
            if matches.len() >= 512 { return Err(NativeError::new("provider_limit", "Too many providers; specify a provider ID")); }
            matches.push(ProviderMatch { provider_id: manifest.id.clone(), method: method.clone(), version });
        }
    }
    matches.sort_by(|a, b| b.version.cmp(&a.version).then_with(|| a.provider_id.cmp(&b.provider_id)));
    serde_json::to_value(matches).map_err(|_| NativeError::new("host_failure", "Could not encode provider matches"))
}

pub(super) async fn call(app: &AppHandle, caller: &str, caps: &[String], params: Value) -> Result<Value, NativeError> {
    require_capability(caps, CALL_CAPABILITY)?;
    let invalid = || NativeError::new("invalid_arguments", "Expected a provider ID and published method");
    let request: CallRequest = serde_json::from_value(params).map_err(|_| invalid())?;
    let provider = request.provider_id;
    if provider.is_empty() || provider.len() > 128 || request.method.len() > 128
        || !request.method.strip_prefix(PUBLIC_METHOD_PREFIX).is_some_and(|name| !name.is_empty())
    { return Err(invalid()); }
    let kernel = app.state::<KernelContext>();
    let unavailable = || NativeError::new("provider_unavailable", "The published provider method is not available");
    let manifest = NativeBackends::manifest(&kernel, &provider).map_err(|_| unavailable())?;
    let spec = manifest.native_backend().ok_or_else(unavailable)?;
    if !spec.methods.iter().any(|method| method == &request.method) { return Err(unavailable()); }
    let backends = app.state::<NativeBackends>();
    let edge = (caller.to_owned(), provider.clone());
    let slot = {
        let mut control = backends.control.lock();
        if control.stopped || control.retiring.contains(caller) || control.retiring.contains(&provider) {
            return Err(unavailable());
        }
        if creates_cycle(&control, caller, &provider) {
            return Err(NativeError::new("provider_cycle", "Recursive provider calls are not supported"));
        }
        if control.provider_edges.values().sum::<usize>() >= 128 { return Err(NativeError::busy()); }
        *control.provider_edges.entry(edge.clone()).or_default() += 1;
        control.sessions.entry(provider.clone()).or_default().clone()
    };
    let _reservation = Reservation { backends: backends.inner(), edge };
    let input = serde_json::to_value(ProviderInput { caller_id: caller.to_owned(), params: request.params }).map_err(|_| invalid())?;
    let deadline = Instant::now() + Duration::from_secs(12);
    time::timeout_at(deadline, async {
        let session = slot.ready(app, &provider, &manifest).await?;
        NativeBackends::manifest(&kernel, &provider).map_err(|_| unavailable())?;
        // A caller timing out must not terminate another extension's generation.
        let (_sender, receiver) = watch::channel(false);
        session.request_with_timeout_policy(&request.method, input, deadline, receiver, false).await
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
