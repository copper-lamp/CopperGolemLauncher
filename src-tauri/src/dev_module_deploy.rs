//! Local developer deployment. Not compiled into release builds and not exposed by IPC.
use std::{collections::HashSet, fs, io::Write, path::{Path, PathBuf}, time::Duration};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::{commands::modules::hot_load_development, error::KernelError, registry::{install, native_backend::NativeBackends, native_install}, state::KernelContext};

pub(crate) fn root(app: &AppHandle) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let _ = app;
        if std::env::var_os("COPPER_DEV_MODULE_DEPLOY")?.to_str()? != "1" { return None; }
        let root = PathBuf::from(std::env::var_os("COPPER_DATA_DIR")?);
        root.is_absolute().then_some(root)
    }
    #[cfg(target_os = "android")]
    {
        let root = app.path().app_data_dir().ok()?.join("files/copper-module-dev");
        let marker = fs::symlink_metadata(root.join("enabled")).ok()?;
        let private = app.path().app_data_dir().ok()?.join("files").canonicalize().ok()?;
        (marker.is_file() && marker.len() == 0 && root.canonicalize().ok()? == private.join("copper-module-dev")).then_some(root)
    }
}

pub(crate) fn start(app: AppHandle, root: PathBuf) -> std::io::Result<()> {
    let inbox = root.join("dev-module-deploy");
    fs::create_dir_all(&inbox)?;
    let inbox = inbox.canonicalize()?;
    if inbox.parent() != Some(root.canonicalize()?.as_path()) {
        return Err(std::io::Error::other("development deployment inbox is not inside the data root"));
    }
    tauri::async_runtime::spawn(async move {
        let mut held = HashSet::new();
        let mut first = true;
        loop {
            let scan_app = app.clone();
            let scan_inbox = inbox.clone();
            match tauri::async_runtime::spawn_blocking(move || {
                scan(&scan_app, &scan_inbox, &mut held);
                if first {
                    let kernel = scan_app.state::<KernelContext>();
                    kernel.modules().boot_addons(kernel.inner());
                }
                held
            }).await {
                Ok(next) => held = next,
                Err(error) => { log::error!("[dev-module] worker stopped: {error}"); break; }
            }
            first = false;
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
    });
    Ok(())
}

fn scan(app: &AppHandle, inbox: &Path, held: &mut HashSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(inbox) else { return; };
    held.retain(|path| path.exists());
    let mut packages: Vec<_> = entries.flatten().filter_map(|entry| {
        let file = entry.path();
        let stem = file.file_stem()?.to_str()?;
        let id = uuid::Uuid::parse_str(stem).ok()?;
        (id.to_string() == stem && file.extension().is_some_and(|ext| ext == "cglm")
            && entry.file_type().ok()?.is_file()).then_some(file)
    }).collect();
    packages.sort_unstable();
    for archive in packages {
        if held.contains(&archive) { continue; }
        let receipt = archive.with_extension("json");
        // A process exit between publishing a terminal receipt and unlinking the
        // package must not roll the same request through installation again.
        if fs::read(&receipt).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|value| matches!(value["status"].as_str(), Some("applied" | "error")))
        {
            held.insert(archive.clone());
            let _ = fs::remove_file(&archive);
            continue;
        }
        let mut restart = None;
        let result = deploy(app, &archive, &mut restart);
        let status = match (result, restart) {
            (Ok(value), _) => value,
            (Err(_), Some(id)) => json!({"status":"restart_required", "id":id}),
            (Err(error), None) => json!({"status":"error", "message":error.friendly()}),
        };
        // Restart requests survive this process, but must not be attempted again here.
        held.insert(archive.clone());
        if let Err(error) = write_receipt(&receipt, &status) {
            log::error!("[dev-module] could not write deployment receipt: {error}");
            continue;
        }
        if status["status"] != "restart_required" {
            if let Err(error) = fs::remove_file(&archive) {
                log::warn!("[dev-module] could not remove consumed package: {error}");
            }
        }
    }
}

fn write_receipt(path: &Path, value: &Value) -> std::io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(path.parent().expect("receipt directory"))?;
    serde_json::to_writer(&mut staged, value)?;
    staged.flush()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn deploy(app: &AppHandle, archive: &Path, restart: &mut Option<String>) -> Result<Value, KernelError> {
    let kernel = app.state::<KernelContext>();
    let native = app.state::<NativeBackends>();
    let outcome = install::install_development_package(kernel.inner(), native.inner(), archive, restart)?;
    let id = &outcome.id;
    {
        let _operation = install::begin_mutation()?;
        if native_install::is_native_target(kernel.inner(), id)? {
            let view = native_install::install_view(kernel.inner(), id)
                .ok_or_else(|| KernelError::Module("Development install receipt is missing".into()))?;
            if outcome.package_sha256.as_deref() != Some(view.digest.as_str()) {
                return Err(KernelError::Module("The installed package changed before enablement".into()));
            }
            // The private, explicitly enabled development inbox is the user's authorization.
            // Still bind enablement to exactly the verified receipt and its approval ID.
            native_install::set_enabled(kernel.inner(), id, true, Some(&view.digest), Some(&view.approval_id))?;
        } else {
            kernel.modules().set_enabled(kernel.inner(), id, true)?;
        }
        let report = hot_load_development(kernel.inner(), id);
        if !report.loaded || kernel.modules().active_addon_manifest(kernel.inner(), id).is_none() {
            return Err(KernelError::Module(report.error.unwrap_or_else(|| "Module did not enter the running state".into())));
        }
    }
    #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "android", target_arch = "aarch64")))]
    if native_install::is_native_target(kernel.inner(), id)? {
        tauri::async_runtime::block_on(native.start_development_backend(app, id))
            .map_err(|error| KernelError::Module(format!("Native startup failed ({}): {}", error.code, error.message)))?;
    }
    let window = app.get_webview_window("main")
        .ok_or_else(|| KernelError::Module("The launcher WebView is not available".into()))?;
    // Preserve the current route; starting a fresh document invalidates the JS module map.
    window.eval("window.location.reload()")
        .map_err(|error| KernelError::Module(format!("Module installed, but WebView refresh failed: {error}")))?;
    Ok(json!({"status":"applied", "id":id, "version":outcome.version, "sha256":outcome.package_sha256}))
}
