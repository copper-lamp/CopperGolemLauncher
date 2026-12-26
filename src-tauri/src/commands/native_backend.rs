use crate::{registry::native_backend::{NativeBackends, NativeError}, state::KernelContext};
use serde_json::Value;
use tauri::{AppHandle, State, WebviewWindow};

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
use crate::registry::native_backend::v5::{AndroidExtensions, Prepared};

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
#[tauri::command]
pub async fn module_v5_prepare(app: AppHandle, window: WebviewWindow, extensions: State<'_, AndroidExtensions>, module_id: String, install_id: String) -> Result<Prepared, NativeError> {
    extensions.prepare(&app, window.label(), &module_id, &install_id).await
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
#[tauri::command]
pub async fn module_v5_publish(app: AppHandle, window: WebviewWindow, extensions: State<'_, AndroidExtensions>, generation: String) -> Result<(), NativeError> {
    extensions.publish(&app, window.label(), &generation)
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
#[tauri::command]
pub async fn module_v5_dispose(app: AppHandle, window: WebviewWindow, extensions: State<'_, AndroidExtensions>, generation: String) -> Result<(), NativeError> {
    extensions.dispose(&app, window.label(), &generation).await
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
#[tauri::command]
pub async fn module_v5_call(app: AppHandle, window: WebviewWindow, extensions: State<'_, AndroidExtensions>, generation: String, request_id: String, method: String, params: Value, timeout_ms: Option<u64>) -> Result<Value, NativeError> {
    extensions.call(&app, window.label(), &generation, &request_id, &method, params, timeout_ms).await
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
#[tauri::command]
pub fn module_v5_cancel(window: WebviewWindow, extensions: State<'_, AndroidExtensions>, generation: String, request_id: String) -> Result<(), NativeError> {
    extensions.cancel(window.label(), &generation, &request_id)
}

#[tauri::command]
pub fn module_native_activate(window: WebviewWindow, kernel: State<'_, KernelContext>, native: State<'_, NativeBackends>, module_id: String) -> Result<String, NativeError> {
    native.activate(kernel.inner(), window.label(), &module_id)
}

#[tauri::command]
pub async fn module_native_call(app: AppHandle, window: WebviewWindow, native: State<'_, NativeBackends>, activation: String, request_id: String, method: String, params: Value, timeout_ms: Option<u64>) -> Result<Value, NativeError> {
    native.call(&app, window.label(), &activation, &request_id, &method, params, timeout_ms).await
}

#[tauri::command]
pub fn module_native_cancel(window: WebviewWindow, native: State<'_, NativeBackends>, activation: String, request_id: String) -> Result<(), NativeError> {
    native.cancel(window.label(), &activation, &request_id)
}

#[tauri::command]
pub fn module_native_deactivate(window: WebviewWindow, native: State<'_, NativeBackends>, activation: String) {
    native.deactivate(window.label(), &activation);
}
