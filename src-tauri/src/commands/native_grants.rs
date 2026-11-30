//! Production Tauri entry points: no caller-supplied module IDs, paths, or secrets.

use tauri::{State, WebviewWindow};
use tauri_plugin_opener::OpenerExt;

use crate::{
    registry::{
        native_backend::{NativeBackends, NativeError},
        native_grants::{
            credential_target, credentials, require_capability, validate_selection, validated_https,
            NativeGrants, ScopeKind, ScopeLifetime, ScopeView, BROWSER_OPEN, CREDENTIALS_MANAGE,
            FILESYSTEM_SELECT,
        },
    },
    state::KernelContext,
};

fn owner(
    backends: &NativeBackends,
    kernel: &KernelContext,
    window: &WebviewWindow,
    activation: &str,
    capability: &str,
) -> Result<String, NativeError> {
    let (id, capabilities) = backends.authorized_activation(kernel, window.label(), activation)?;
    require_capability(&capabilities, capability)?;
    Ok(id)
}

#[derive(serde::Serialize)]
pub(crate) struct CredentialStatus {
    configured: bool,
}

#[tauri::command]
pub(crate) async fn native_select_scope(
    window: WebviewWindow,
    kernel: State<'_, KernelContext>,
    backends: State<'_, NativeBackends>,
    grants: State<'_, NativeGrants>,
    activation: String,
    kind: ScopeKind,
    lifetime: ScopeLifetime,
) -> Result<ScopeView, NativeError> {
    let module = owner(&backends, &kernel, &window, &activation, FILESYSTEM_SELECT)?;
    validate_selection(kind, lifetime)?;
    #[cfg(windows)]
    {
        use tauri_plugin_dialog::{DialogExt, FilePath};

        let prompt = grants.begin_prompt()?;
        let chinese = kernel.settings().get_or("locale", "zh-CN".to_string()).starts_with("zh");
        let instruction = match (chinese, kind, lifetime) {
            (true, _, ScopeLifetime::Workspace) => "授权持久工作区",
            (true, ScopeKind::File, _) => "授权一次性文件",
            (true, ScopeKind::Directory, _) => "授权一次性目录",
            (false, _, ScopeLifetime::Workspace) => "Grant a persistent workspace",
            (false, ScopeKind::File, _) => "Grant one-time file access",
            (false, ScopeKind::Directory, _) => "Grant one-time folder access",
        };
        let picker = window.dialog().file().set_parent(&window).set_title(format!("CopperGolem: {instruction} ({module})"));
        let (send, result) = tokio::sync::oneshot::channel();
        let on_choice = move |path| {
            let _prompt = prompt;
            let _ = send.send(path);
        };
        match kind {
            ScopeKind::File => picker.pick_file(on_choice),
            ScopeKind::Directory => picker.pick_folder(on_choice),
        }
        let path = match result.await {
            Ok(Some(FilePath::Path(path))) => path,
            Ok(Some(_)) => return Err(NativeError::new("scope_unavailable", "The picker did not return a filesystem path")),
            Ok(None) => return Err(NativeError::new("cancelled", "File selection was cancelled")),
            Err(_) => return Err(NativeError::new("dialog_failed", "The native file selection dialog could not finish")),
        };
        grant_operation(window, module, activation, FILESYSTEM_SELECT, move |grants, owner, authorize| {
            grants.issue_scope(owner, path, kind, lifetime, authorize)
        }).await
    }
    #[cfg(not(windows))]
    {
        let _ = (module, grants);
        Err(NativeError::new("unsupported_platform", "Native module file selection requires Windows"))
    }
}

#[tauri::command]
pub(crate) async fn native_list_workspaces(
    window: WebviewWindow,
    kernel: State<'_, KernelContext>,
    backends: State<'_, NativeBackends>,
    activation: String,
) -> Result<Vec<ScopeView>, NativeError> {
    let module = owner(&backends, &kernel, &window, &activation, FILESYSTEM_SELECT)?;
    grant_operation(window, module, activation, FILESYSTEM_SELECT, |grants, owner, authorize| {
        grants.list_workspaces(owner, authorize)
    }).await
}

#[tauri::command]
pub(crate) async fn native_revoke_scope(
    window: WebviewWindow,
    kernel: State<'_, KernelContext>,
    backends: State<'_, NativeBackends>,
    activation: String,
    handle: String,
) -> Result<(), NativeError> {
    let module = owner(&backends, &kernel, &window, &activation, FILESYSTEM_SELECT)?;
    grant_operation(window, module, activation, FILESYSTEM_SELECT, move |grants, owner, authorize| {
        grants.revoke_scope(owner, &handle, authorize)
    }).await
}

#[tauri::command]
pub(crate) async fn native_open_browser(
    window: WebviewWindow,
    kernel: State<'_, KernelContext>,
    backends: State<'_, NativeBackends>,
    activation: String,
    url: String,
) -> Result<(), NativeError> {
    owner(&backends, &kernel, &window, &activation, BROWSER_OPEN)?;
    let url = validated_https(&url)?;
    window.opener().open_url(url.as_str(), None::<&str>)
        .map_err(|_| NativeError::new("browser_open_failed", "Could not open the system browser"))
}

#[tauri::command]
pub(crate) async fn native_credential_status(
    window: WebviewWindow,
    kernel: State<'_, KernelContext>,
    backends: State<'_, NativeBackends>,
    activation: String,
    key: String,
) -> Result<CredentialStatus, NativeError> {
    let module = owner(&backends, &kernel, &window, &activation, CREDENTIALS_MANAGE)?;
    let target = credential_target(&module, &key)?;
    grant_operation(window, module, activation, CREDENTIALS_MANAGE, move |_, _, authorize| {
        authorize()?;
        Ok(CredentialStatus { configured: credentials::configured(&target)? })
    }).await
}

#[tauri::command]
pub(crate) async fn native_set_credential(
    window: WebviewWindow,
    kernel: State<'_, KernelContext>,
    backends: State<'_, NativeBackends>,
    grants: State<'_, NativeGrants>,
    activation: String,
    key: String,
) -> Result<CredentialStatus, NativeError> {
    let module = owner(&backends, &kernel, &window, &activation, CREDENTIALS_MANAGE)?;
    let target = credential_target(&module, &key)?;
    #[cfg(windows)]
    {
        let parent = window.hwnd().map_err(|_| NativeError::new("credential_prompt_failed", "Could not identify the host window"))?.0 as usize;
        let prompt = grants.begin_prompt()?;
        let chinese = kernel.settings().get_or("locale", "zh-CN".to_string()).starts_with("zh");
        grant_operation(window, module, activation, CREDENTIALS_MANAGE, move |_, module, authorize| {
            let _prompt = prompt;
            authorize()?;
            let secret = credentials::prompt(parent, module, &key, &target, chinese)?;
            // Never commit a secret collected for a deactivated or replaced module page.
            authorize()?;
            credentials::store(&target, secret)?;
            Ok(CredentialStatus { configured: true })
        }).await
    }
    #[cfg(not(windows))]
    {
        let _ = (grants, target);
        Err(credentials::unavailable())
    }
}

#[tauri::command]
pub(crate) async fn native_delete_credential(
    window: WebviewWindow,
    kernel: State<'_, KernelContext>,
    backends: State<'_, NativeBackends>,
    activation: String,
    key: String,
) -> Result<CredentialStatus, NativeError> {
    let module = owner(&backends, &kernel, &window, &activation, CREDENTIALS_MANAGE)?;
    let target = credential_target(&module, &key)?;
    grant_operation(window, module, activation, CREDENTIALS_MANAGE, move |_, _, authorize| {
        authorize()?;
        credentials::delete(&target)?;
        Ok(CredentialStatus { configured: false })
    }).await
}

async fn grant_operation<T: Send + 'static>(
    window: WebviewWindow,
    module: String,
    activation: String,
    capability: &'static str,
    operation: impl FnOnce(&NativeGrants, &str, &dyn Fn() -> Result<(), NativeError>) -> Result<T, NativeError> + Send + 'static,
) -> Result<T, NativeError> {
    use tauri::Manager;

    tokio::task::spawn_blocking(move || {
        let app = window.app_handle();
        let kernel = app.state::<KernelContext>();
        let backends = app.state::<NativeBackends>();
        let grants = app.state::<NativeGrants>();
        let authorize = || {
            if owner(&backends, &kernel, &window, &activation, capability)? == module {
                Ok(())
            } else {
                Err(NativeError::new("activation_denied", "Native module activation changed"))
            }
        };
        operation(&grants, &module, &authorize)
    }).await.map_err(|_| NativeError::new("grant_operation_failed", "Native host grant operation could not finish"))?
}
