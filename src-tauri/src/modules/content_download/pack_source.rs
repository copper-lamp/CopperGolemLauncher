//! Catalog and transport entry points for BePack installation.
//! Callers own proxy selection, transfer progress, integrity checks and local storage.

use std::time::Duration;

use crate::{error::KernelError, state::KernelContext};

use super::{bepack_market, http, model::ContentDetail};

pub(crate) async fn detail(kernel: &KernelContext, id: &str) -> Result<ContentDetail, KernelError> {
    bepack_market::detail(kernel, id).await
}

pub(crate) async fn fetch_package(url: &str, timeout: Duration) -> reqwest::Result<reqwest::Response> {
    http::client().get(url).timeout(timeout).send().await
}
