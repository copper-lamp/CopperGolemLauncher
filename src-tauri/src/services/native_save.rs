//! Shared native save picker for launcher exports. No destination is retained.

use std::path::Path;

use crate::error::KernelError;

#[cfg(target_os = "android")]
mod android;

/// Ask for a destination, write and validate a staging file, then publish.
/// A cancelled system picker returns false without running the writer.
#[cfg(target_os = "android")]
pub(crate) async fn save(
    app: &tauri::AppHandle,
    suggested_name: String,
    mime_type: &str,
    write: impl FnOnce(&Path) -> Result<(), KernelError> + Send + 'static,
) -> Result<bool, KernelError> {
    android::save(app, suggested_name, mime_type, write).await
}

pub(crate) async fn save_checked(
    app: &tauri::AppHandle,
    suggested_name: String,
    mime_type: &str,
    check_destination: impl FnOnce(&Path) -> Result<(), KernelError> + Send + 'static,
    write: impl FnOnce(&Path) -> Result<(), KernelError> + Send + 'static,
) -> Result<bool, KernelError> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        use tauri::Manager;
        use tauri_plugin_dialog::DialogExt;

        let _ = mime_type;
        let extension = Path::new(&suggested_name)
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_owned);
        let mut picker = app.dialog().file().set_file_name(suggested_name);
        if let Some(extension) = extension.as_deref() {
            picker = picker.add_filter(extension.to_ascii_uppercase(), &[extension]);
        }
        if let Some(window) = app.get_webview_window("main") {
            picker = picker.set_parent(&window);
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        picker.save_file(move |path| {
            let _ = send.send(path);
        });
        let Some(picked) = receive
            .await
            .map_err(|_| KernelError::Config("Native save picker closed unexpectedly".into()))?
        else {
            return Ok(false);
        };
        let destination = picked
            .into_path()
            .map_err(|err| KernelError::InvalidArgument(err.to_string()))?;
        run_writer(move || {
            check_destination(&destination)?;
            let parent = destination.parent().ok_or_else(|| {
                KernelError::InvalidArgument("Save destination has no parent".into())
            })?;
            // An adjacent file allows publishing without truncating an existing destination
            // when packaging or parsing fails.
            let staged = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
            write(&staged)?;
            staged.persist(&destination).map_err(|err| err.error)?;
            Ok(true)
        })
        .await
    }
    #[cfg(target_os = "android")]
    {
        let _ = check_destination; // SAF exposes only the provider URI, not a path.
        save(app, suggested_name, mime_type, write).await
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, suggested_name, mime_type, check_destination, write);
        Err(KernelError::Config(
            "Native export is not supported on this platform".into(),
        ))
    }
}

#[cfg(not(target_os = "ios"))]
async fn run_writer<T: Send + 'static>(
    write: impl FnOnce() -> Result<T, KernelError> + Send + 'static,
) -> Result<T, KernelError> {
    tokio::task::spawn_blocking(write)
        .await
        .map_err(|err| KernelError::Config(format!("Export worker stopped: {err}")))?
}
