//! Translation IPC. Credentials never leave the write-only key argument.
use std::{collections::HashMap, sync::Arc};

use tauri::State;

use crate::services::translation::{
    ConnectionTest, TranslationConfig, TranslationError, TranslationRequest, TranslationResponse,
    TranslationService,
    provider::{self, ProviderInfo},
    routing::Status,
};
use crate::state::KernelContext;

async fn service(kernel: &KernelContext) -> Result<Arc<TranslationService>, TranslationError> {
    if let Some(service) = kernel.initialized_translation() {
        return Ok(Arc::clone(service));
    }
    let kernel = (*kernel).clone();
    tauri::async_runtime::spawn_blocking(move || kernel.translation().map(Arc::clone))
        .await
        .map_err(|error| {
            log::warn!("[translation] Initialization task failed: {error}");
            TranslationError::new("storage", false)
        })?
}

#[tauri::command]
pub async fn translation_routing(kernel: State<'_, KernelContext>) -> Result<Status, TranslationError> {
    Ok(service(kernel.inner()).await?.routing_status())
}

#[tauri::command]
pub fn translation_providers() -> Vec<ProviderInfo> {
    provider::registry()
}

#[tauri::command]
pub async fn translation_config(kernel: State<'_, KernelContext>) -> Result<TranslationConfig, TranslationError> {
    service(kernel.inner()).await?.config()
}

#[tauri::command]
pub async fn translation_save_config(
    kernel: State<'_, KernelContext>,
    config: TranslationConfig,
    keys: Option<HashMap<String, String>>,
) -> Result<TranslationConfig, TranslationError> {
    service(kernel.inner()).await?.save_config(config, keys.unwrap_or_default())
}

#[tauri::command]
pub async fn translation_translate(
    kernel: State<'_, KernelContext>,
    request: TranslationRequest,
) -> Result<TranslationResponse, TranslationError> {
    service(kernel.inner()).await?.translate(request).await
}

#[tauri::command]
pub fn translation_cancel(kernel: State<'_, KernelContext>, request_id: String) -> bool {
    kernel.initialized_translation().is_some_and(|service| service.cancel(&request_id))
}

#[tauri::command]
pub async fn translation_clear_cache(kernel: State<'_, KernelContext>) -> Result<u64, TranslationError> {
    service(kernel.inner()).await?.clear_cache()
}

#[tauri::command]
pub async fn translation_test(kernel: State<'_, KernelContext>, provider: String) -> Result<ConnectionTest, TranslationError> {
    service(kernel.inner()).await?.test(&provider).await
}
