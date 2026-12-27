//! Launcher-only wallpaper IPC. Desktop uses folders; Android owns one imported file.
use parking_lot::Mutex;
use tauri::{State, WebviewWindow};

use crate::{
    commands::into_command_error,
    error::{CommandResult, KernelError},
    services::{
        settings::SettingsService,
        wallpaper::{DirectoryStatus, WallpaperImage, WallpaperOrder, WallpaperSession},
    },
    state::KernelContext,
};

#[derive(Default)]
pub(crate) struct WallpaperState {
    session: Mutex<WallpaperSession>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    picker: tokio::sync::Mutex<()>,
}

const fn desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

fn permitted(window: &WebviewWindow) -> Result<(), KernelError> {
    if window.label() != "main" {
        return Err(KernelError::InvalidArgument(
            "Wallpaper is only available in the launcher window".into(),
        ));
    }
    Ok(())
}

fn unavailable() -> KernelError {
    KernelError::InvalidArgument(
        "Wallpaper folder selection is unavailable on this platform".into(),
    )
    .with_code("wallpaper", "wallpaper_unsupported")
}

#[tauri::command]
pub(crate) async fn wallpaper_status(window: WebviewWindow) -> CommandResult<DirectoryStatus> {
    permitted(&window).map_err(into_command_error)?;
    #[cfg(target_os = "android")]
    return managed_operation(window, |store| store.status()).await;
    #[cfg(target_os = "ios")]
    return Ok(DirectoryStatus::default());
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    return wallpaper_operation(window, |session, settings| Ok(session.status(settings))).await;
}

#[tauri::command]
pub(crate) async fn wallpaper_import(window: WebviewWindow, image: String) -> CommandResult<WallpaperImage> {
    permitted(&window).map_err(into_command_error)?;
    #[cfg(target_os = "android")]
    return managed_operation(window, move |store| store.import(&image)).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = image;
        Err(into_command_error(unavailable()))
    }
}

#[tauri::command]
pub(crate) async fn wallpaper_choose(
    window: WebviewWindow,
    wallpaper: State<'_, WallpaperState>,
) -> CommandResult<DirectoryStatus> {
    permitted(&window).map_err(into_command_error)?;
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = wallpaper;
        Err(into_command_error(unavailable()))
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        use tauri_plugin_dialog::{DialogExt, FilePath};
        let _picker = wallpaper.picker.try_lock().map_err(|_| {
            into_command_error(KernelError::Conflict(
                "The wallpaper folder picker is already open".into(),
            ))
        })?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        window
            .dialog()
            .file()
            .set_parent(&window)
            .pick_folder(move |selection| {
                let _ = tx.send(selection);
            });
        let selection = rx.await.map_err(|_| {
            into_command_error(KernelError::Config(
                "The wallpaper folder picker did not return a result".into(),
            ))
        })?;
        match selection {
            Some(FilePath::Path(path)) => {
                wallpaper_operation(window, move |session, settings| {
                    session.choose(settings, &path)
                })
                .await
            }
            Some(_) => Err(into_command_error(KernelError::InvalidArgument(
                "The wallpaper picker did not return a filesystem folder".into(),
            ))),
            None => wallpaper_status(window).await,
        }
    }
}

#[tauri::command]
pub(crate) async fn wallpaper_open(window: WebviewWindow) -> CommandResult<()> {
    permitted(&window).map_err(into_command_error)?;
    if !desktop() {
        return Err(into_command_error(unavailable()));
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    return wallpaper_operation(window, |session, settings| {
        let path = session.path_to_open(settings)?;
        tauri_plugin_opener::open_path(path, None::<&str>).map_err(|_| {
            KernelError::Config("Could not open the wallpaper folder".into())
                .with_code("wallpaper", "wallpaper_open_failed")
        })
    })
    .await;
    #[cfg(any(target_os = "android", target_os = "ios"))]
    Err(into_command_error(unavailable()))
}

#[tauri::command]
pub(crate) async fn wallpaper_clear(window: WebviewWindow) -> CommandResult<DirectoryStatus> {
    permitted(&window).map_err(into_command_error)?;
    #[cfg(target_os = "android")]
    return managed_operation(window, |store| store.clear()).await;
    #[cfg(target_os = "ios")]
    return Ok(DirectoryStatus::default());
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    return wallpaper_operation(window, WallpaperSession::clear).await;
}

#[tauri::command]
pub(crate) async fn wallpaper_next(
    window: WebviewWindow,
    order: WallpaperOrder,
) -> CommandResult<Option<WallpaperImage>> {
    permitted(&window).map_err(into_command_error)?;
    #[cfg(target_os = "android")]
    {
        let _ = order;
        return managed_operation(window, |store| store.next()).await;
    }
    #[cfg(target_os = "ios")]
    {
        let _ = order;
        return Ok(None);
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    return wallpaper_operation(window, move |session, settings| Ok(session.next(settings, order))).await;
}

#[cfg(target_os = "android")]
async fn managed_operation<T: Send + 'static>(
    window: WebviewWindow,
    operation: impl FnOnce(crate::services::wallpaper::managed::ManagedWallpaper) -> Result<T, KernelError> + Send + 'static,
) -> CommandResult<T> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<WallpaperState>();
        let _guard = state.session.lock();
        let root = window.path().app_data_dir().map_err(|e| into_command_error(KernelError::Config(e.to_string())))?;
        operation(crate::services::wallpaper::managed::ManagedWallpaper::new(&root)).map_err(into_command_error)
    }).await.map_err(|_| into_command_error(KernelError::Config("The wallpaper operation did not finish".into())))?
}

async fn wallpaper_operation<T: Send + 'static>(
    window: WebviewWindow,
    operation: impl FnOnce(&mut WallpaperSession, &SettingsService) -> Result<T, KernelError>
        + Send
        + 'static,
) -> CommandResult<T> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let wallpaper = window.state::<WallpaperState>();
        let kernel = window.state::<KernelContext>();
        let mut session = wallpaper.session.lock();
        operation(&mut session, kernel.settings()).map_err(into_command_error)
    })
    .await
    .map_err(|_| {
        into_command_error(KernelError::Config(
            "The wallpaper operation did not finish".into(),
        ))
    })?
}
