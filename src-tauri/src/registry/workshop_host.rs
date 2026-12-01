//! Narrow callbacks for the BePack workshop's authenticated native session.

use std::path::{Path, PathBuf};

use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::native_backend::NativeError;
use super::native_grants::{require_capability, NativeGrants};
use crate::state::KernelContext;

const WORKSHOP: &str = "copper-lamp.pack-workshop";
const PROJECTS: &str = "bepack-projects";
const OPEN_PROJECT: &str = "workshop.project.openFolder";
const CURRENT_DISPLAY: &str = "account.currentDisplay";
pub(super) const OPEN_PROJECT_CAPABILITY: &str = "workshop.project.open";
pub(super) const ACCOUNT_DISPLAY_CAPABILITY: &str = "account.display.read";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenProject {
    project_key: String,
    workspace_handle: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CurrentDisplay {}

pub(super) fn is_method(method: &str) -> bool {
    matches!(method, OPEN_PROJECT | CURRENT_DISPLAY)
}

pub(super) async fn dispatch(
    app: &AppHandle,
    module_id: &str,
    capabilities: &[String],
    session_data: &Path,
    method: &str,
    params: Value,
) -> Result<Value, NativeError> {
    authorize(module_id, capabilities, method)?;
    match method {
        OPEN_PROJECT => {
            let args: OpenProject = parse(params)?;
            if !valid_project_key(&args.project_key) {
                return Err(invalid_arguments());
            }
            let app = app.clone();
            let owner = module_id.to_owned();
            let private_root = session_data.to_owned();
            run_blocking(move || {
                let grants = app.state::<NativeGrants>();
                let selected = match args.workspace_handle.as_deref() {
                    Some(handle) => Some(grants.resolve_workspace(&owner, handle)?),
                    None => None,
                };
                let root = selected.as_deref().unwrap_or(&private_root);
                let target = project_folder(root, &args.project_key)?;
                if let Some(handle) = args.workspace_handle.as_deref() {
                    if grants.resolve_workspace(&owner, handle)? != root {
                        return Err(folder_unavailable());
                    }
                }
                open_folder(&target)?;
                Ok(json!({ "opened": true }))
            }).await
        }
        CURRENT_DISPLAY => {
            let _: CurrentDisplay = parse(params)?;
            let app = app.clone();
            run_blocking(move || {
                let username = app.state::<KernelContext>().account().current().map(|account| account.gamertag);
                Ok(display_response(username))
            }).await
        }
        _ => unreachable!("authorize rejects unknown methods"),
    }
}

fn display_response(username: Option<String>) -> Value {
    json!({ "username": username })
}

fn authorize(module_id: &str, capabilities: &[String], method: &str) -> Result<(), NativeError> {
    if module_id != WORKSHOP {
        return Err(NativeError::new("capability_denied", "This capability is scoped to the BePack workshop"));
    }
    let capability = match method {
        OPEN_PROJECT => OPEN_PROJECT_CAPABILITY,
        CURRENT_DISPLAY => ACCOUNT_DISPLAY_CAPABILITY,
        _ => return Err(NativeError::new("unknown_method", "Unknown workshop host method")),
    };
    require_capability(capabilities, capability)
}

async fn run_blocking(
    work: impl FnOnce() -> Result<Value, NativeError> + Send + 'static,
) -> Result<Value, NativeError> {
    tokio::task::spawn_blocking(work).await.map_err(|_| {
        NativeError::new("host_failure", "Workshop host capability did not complete")
    })?
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, NativeError> {
    if !params.is_object() {
        return Err(invalid_arguments());
    }
    serde_json::from_value(params).map_err(|_| invalid_arguments())
}

fn invalid_arguments() -> NativeError {
    NativeError::new("invalid_arguments", "Invalid workshop host capability arguments")
}

fn folder_unavailable() -> NativeError {
    NativeError::new("project_folder_unavailable", "Project folder is missing or redirected")
}

fn valid_project_key(key: &str) -> bool {
    key.strip_prefix("workshop.pack-").is_some_and(|id| {
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn project_folder(root: &Path, key: &str) -> Result<PathBuf, NativeError> {
    if !valid_project_key(key) {
        return Err(invalid_arguments());
    }
    if !root.is_absolute() {
        return Err(folder_unavailable());
    }
    let target = root.join(PROJECTS).join(key);
    for component in target.ancestors().filter(|path| path.has_root()) {
        let meta = component.symlink_metadata().map_err(|_| folder_unavailable())?;
        if !meta.is_dir() || linked(&meta) {
            return Err(folder_unavailable());
        }
    }
    if target.canonicalize().map_err(|_| folder_unavailable())? != target {
        return Err(folder_unavailable());
    }
    Ok(target)
}

fn linked(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn open_folder(path: &Path) -> Result<(), NativeError> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|_| {
        NativeError::new("project_folder_open_failed", "Could not open the project folder")
    })
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn open_folder(_path: &Path) -> Result<(), NativeError> {
    Err(NativeError::new("unsupported_platform", "Opening a project folder requires a desktop file manager"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "workshop.pack-0123456789abcdef0123456789abcdef";

    #[test]
    fn workshop_callbacks_require_identity_and_individual_capabilities() {
        let open = [OPEN_PROJECT_CAPABILITY.to_owned()];
        let account = [ACCOUNT_DISPLAY_CAPABILITY.to_owned()];
        assert!(authorize(WORKSHOP, &open, OPEN_PROJECT).is_ok());
        assert!(authorize(WORKSHOP, &account, CURRENT_DISPLAY).is_ok());
        assert!(authorize(WORKSHOP, &open, CURRENT_DISPLAY).is_err());
        assert!(authorize(WORKSHOP, &account, OPEN_PROJECT).is_err());
        assert!(authorize("other.module", &open, OPEN_PROJECT).is_err());
        assert!(authorize("other.module", &account, CURRENT_DISPLAY).is_err());
        assert!(!is_method("filesystem.open"));
    }

    #[test]
    fn workshop_params_do_not_accept_paths_or_account_selectors() {
        assert!(parse::<OpenProject>(json!({"projectKey": KEY})).is_ok());
        assert!(parse::<OpenProject>(json!({"projectKey": KEY, "workspaceHandle": "handle"})).is_ok());
        assert!(parse::<OpenProject>(json!({"projectKey": KEY, "path": "anything"})).is_err());
        assert!(parse::<OpenProject>(json!([KEY])).is_err());
        assert!(parse::<CurrentDisplay>(json!({})).is_ok());
        assert!(parse::<CurrentDisplay>(json!({"accountId": "other"})).is_err());
        assert!(parse::<CurrentDisplay>(json!([])).is_err());
        assert_eq!(display_response(None), json!({"username": null}));
        assert_eq!(display_response(Some("Example".into())), json!({"username": "Example"}));
    }

    #[test]
    fn project_folder_accepts_only_existing_directories_with_generated_keys() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let target = root.join(PROJECTS).join(KEY);
        assert!(project_folder(&root, KEY).is_err());
        std::fs::create_dir(root.join(PROJECTS)).unwrap();
        std::fs::write(&target, b"not a folder").unwrap();
        assert!(project_folder(&root, KEY).is_err());
        std::fs::remove_file(&target).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert_eq!(project_folder(&root, KEY).unwrap(), target);
        for key in ["../outside", "workshop.pack-../outside", "workshop.pack-0123456789ABCDEF0123456789ABCDEF"] {
            assert!(project_folder(&root, key).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn project_folder_rejects_linked_workspace_and_project_directories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let original = root.join("original");
        std::fs::create_dir_all(original.join(KEY)).unwrap();
        std::os::unix::fs::symlink(&original, root.join(PROJECTS)).unwrap();
        assert!(project_folder(&root, KEY).is_err());
        std::fs::remove_file(root.join(PROJECTS)).unwrap();
        std::fs::create_dir(root.join(PROJECTS)).unwrap();
        std::os::unix::fs::symlink(original.join(KEY), root.join(PROJECTS).join(KEY)).unwrap();
        assert!(project_folder(&root, KEY).is_err());
    }
}
