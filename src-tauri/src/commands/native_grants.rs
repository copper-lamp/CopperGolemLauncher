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

/// Largest file a module may receive through the Android scope picker.
#[cfg(target_os = "android")]
const MAX_SCOPE_BYTES: u64 = 64 * 1024 * 1024;
/// The system picker can stay open for a long time; stop waiting after this.
#[cfg(target_os = "android")]
const SCOPE_PICK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

fn owner(
    backends: &NativeBackends,
    kernel: &KernelContext,
    window: &WebviewWindow,
    activation: &str,
    capability: &str,
) -> Result<String, NativeError> {
    #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
    if let Some(generation) = activation.strip_prefix("v5:") {
        use tauri::Manager;
        return window.state::<crate::registry::native_backend::v5::ExtensionGenerations>()
            .grant_owner(window.label(), generation, capability);
    }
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
        #[cfg(target_os = "android")]
        {
            // Android grants a scoped URI, never a filesystem path. Phase 1 copies
            // one picked file into the module's own data directory and hands back
            // that real path; directories and persistent workspaces would need a
            // persisted SAF grant, which this host does not acquire.
            if kind != ScopeKind::File || lifetime != ScopeLifetime::Once {
                let _ = (module, grants);
                return Err(NativeError::new(
                    "unsupported_platform",
                    "Android supports one-time file selection only",
                ));
            }
            let _prompt = grants.begin_prompt()?;
            let path = pick_android_file(&window, &kernel, &module).await?;
            grant_operation(window, module, activation, FILESYSTEM_SELECT, move |grants, owner, authorize| {
                grants.issue_scope(owner, path, ScopeKind::File, ScopeLifetime::Once, authorize)
            }).await
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (module, grants);
            Err(NativeError::new("unsupported_platform", "Native module file selection requires Windows"))
        }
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
    // Android has no window opener: the system browser must be started through
    // the application handle, which is the only variant the platform accepts.
    // `app_handle` comes from the `Manager` trait, and this file deliberately does
    // not import `Manager` at module scope (it would be unused on Windows), so
    // bring it in here.
    #[cfg(target_os = "android")]
    let opener = {
        use tauri::Manager as _;
        window.app_handle().opener()
    };
    #[cfg(not(target_os = "android"))]
    let opener = window.opener();
    opener.open_url(url.as_str(), None::<&str>)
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

/// Ask the Android system picker for one file and wait for the host inbox copy.
///
/// The SAF grant only lives as long as the picker, so Kotlin copies the picked
/// document into an inbox directory; this function drains leftovers from an
/// earlier request, opens the picker and then waits for exactly one result.
#[cfg(target_os = "android")]
async fn pick_android_file(
    window: &WebviewWindow,
    kernel: &KernelContext,
    module: &str,
) -> Result<std::path::PathBuf, NativeError> {
    use tauri::Manager;

    let app = window.app_handle();
    let mut dirs = Vec::new();
    if let Ok(dir) = app.path().app_cache_dir() {
        dirs.push(dir.join("native-scope"));
    }
    let kernel_inbox = kernel.paths().cache_dir().join("native-scope");
    if !dirs.contains(&kernel_inbox) {
        dirs.push(kernel_inbox);
    }
    // A stale result from a previous request must never be granted to this one.
    for dir in &dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    app.opener().open_url("coppergolem://native-select-scope", None::<&str>)
        .map_err(|_| NativeError::new("dialog_failed", "The Android file picker could not be opened"))?;
    let deadline = std::time::Instant::now() + SCOPE_PICK_TIMEOUT;
    loop {
        for dir in &dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.file_name().and_then(|value| value.to_str()).unwrap_or_default();
                if name.ends_with(".cancelled") {
                    let _ = std::fs::remove_file(&path);
                    return Err(NativeError::new("cancelled", "File selection was cancelled"));
                }
                if name.ends_with(".error") {
                    let _ = std::fs::remove_file(&path);
                    return Err(NativeError::new("dialog_failed", "The selected file could not be read"));
                }
                if name.ends_with(".partial") {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
                if !meta.is_file() || meta.len() > MAX_SCOPE_BYTES {
                    let _ = std::fs::remove_file(&path);
                    return Err(NativeError::new("scope_unavailable", "The selected file cannot be granted"));
                }
                return publish_scope_file(&path, kernel, module);
            }
        }
        if std::time::Instant::now() >= deadline {
            return Err(NativeError::new("dialog_failed", "The Android file picker did not return a file"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Copy the picked file into the module's own data directory and return its real
/// path: the module may only read files it owns, and the URI grant is gone once
/// the picker closes.
#[cfg(target_os = "android")]
fn publish_scope_file(
    source: &std::path::Path,
    kernel: &KernelContext,
    module: &str,
) -> Result<std::path::PathBuf, NativeError> {
    let inbox = kernel.paths().data_dir().join("module_data").join(module).join("inbox");
    std::fs::create_dir_all(&inbox)
        .map_err(|_| NativeError::new("scope_unavailable", "The module data directory is unavailable"))?;
    let name = source.file_name().and_then(|value| value.to_str()).unwrap_or("file");
    // Inbox names are `<uuid>--<display name>`; keep the part the user saw.
    let display = name.split_once("--").map(|(_, rest)| rest).filter(|rest| !rest.is_empty()).unwrap_or(name);
    let target = inbox.join(format!("{}-{}", uuid::Uuid::new_v4(), display));
    std::fs::copy(source, &target)
        .map_err(|_| NativeError::new("scope_unavailable", "The selected file could not be copied"))?;
    let _ = std::fs::remove_file(source);
    Ok(target)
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
