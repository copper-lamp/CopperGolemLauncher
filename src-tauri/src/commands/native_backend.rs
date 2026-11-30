use crate::{registry::native_backend::{NativeBackends, NativeError}, state::KernelContext};
use serde_json::Value;
use tauri::{AppHandle, State, WebviewWindow};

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
