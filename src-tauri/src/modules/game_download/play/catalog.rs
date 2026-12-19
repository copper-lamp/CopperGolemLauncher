//! Public Bedrock Android build catalog.
//!
//! Play's `details` only exposes the account's current build, so the download
//! page lists every known build from the community `mcpelauncher-versiondb`
//! catalog instead. The catalog is public metadata: it is available before the
//! user signs in, while downloading still requires a signed-in Play account.
//!
//! Rows are `[versionCode, versionName, beta]`; only 1.21.80 and newer are
//! listed because older builds cannot be delivered through the current Play
//! contract. A bundled snapshot keeps the page usable on first launch or when
//! the network is unavailable.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::state::KernelContext;

const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/minecraft-linux/mcpelauncher-versiondb/master/versions.arm64-v8a.json.min";
const CACHE_FILE: &str = "version_catalog_arm64.json";
const BUNDLED: &str = include_str!("../../../../assets/play/versions.arm64-v8a.json.min");
const MIN_VERSION: &str = "1.21.80";
const MAX_BYTES: usize = 2 * 1024 * 1024;

/// One build the download page can list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogVersion {
    pub version_code: u64,
    pub version_name: String,
    /// Preview channel flag from the catalog (`beta=1`).
    pub beta: bool,
}

fn cache_path(kernel: &KernelContext) -> PathBuf {
    kernel
        .paths()
        .data_dir()
        .join("play")
        .join(CACHE_FILE)
}

/// Refresh the catalog from the network, falling back to cache then bundle.
///
/// A network failure never fails the page: the bundled snapshot is a complete
/// catalog, not a placeholder. Only a malformed cached/bundled document is an
/// error, which indicates a packaging bug rather than an offline device.
pub async fn fetch(kernel: &KernelContext) -> Result<Vec<CatalogVersion>, KernelError> {
    match download().await {
        Ok(raw) => {
            if let Err(error) = write_cache(kernel, &raw).await {
                // A read-only data directory must not break browsing.
                log::warn!("[play] version catalog cache not written: {error}");
            }
            parse(&raw).map_err(|error| {
                KernelError::Module(error.to_string()).with_code("play", "play_catalog_malformed")
            })
        }
        Err(error) => {
            log::warn!("[play] version catalog refresh failed, using cache: {error}");
            if let Ok(raw) = tokio::fs::read(cache_path(kernel)).await {
                if let Ok(versions) = parse(&raw) {
                    if !versions.is_empty() {
                        return Ok(versions);
                    }
                }
            }
            parse(BUNDLED.as_bytes()).map_err(|error| {
                KernelError::Module(error.to_string()).with_code("play", "play_catalog_malformed")
            })
        }
    }
}

async fn download() -> Result<Vec<u8>, KernelError> {
    let client = crate::services::http_client::build_client(Duration::from_secs(40));
    let response = client
        .get(CATALOG_URL)
        .header("Cache-Control", "no-cache")
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(KernelError::Module(format!(
            "HTTP {}",
            response.status().as_u16()
        )).with_code("play", "play_catalog_http"));
    }
    if let Some(length) = response.content_length() {
        if length as usize > MAX_BYTES {
            return Err(KernelError::Module("Play catalog exceeds the size limit".into()).with_code("play", "play_catalog_too_large"));
        }
    }
    let raw = response.bytes().await?;
    if raw.len() > MAX_BYTES {
        return Err(KernelError::Module("Play catalog exceeds the size limit".into()).with_code("play", "play_catalog_too_large"));
    }
    if raw.is_empty() {
        return Err(KernelError::Module("Play catalog is empty".into()).with_code("play", "play_catalog_empty"));
    }
    Ok(raw.to_vec())
}

async fn write_cache(kernel: &KernelContext, raw: &[u8]) -> std::io::Result<()> {
    let target = cache_path(kernel);
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let temp = target.with_extension("tmp");
    tokio::fs::write(&temp, raw).await?;
    tokio::fs::rename(&temp, &target).await
}

fn parse(raw: &[u8]) -> Result<Vec<CatalogVersion>, String> {
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(raw).map_err(|error| error.to_string())?;
    let mut unique: HashMap<u64, CatalogVersion> = HashMap::new();
    for row in rows {
        let Some(cells) = row.as_array() else {
            continue;
        };
        if cells.len() < 3 {
            continue;
        }
        let Some(version_code) = cells[0].as_u64().filter(|code| *code > 0) else {
            continue;
        };
        let Some(version_name) = cells[1].as_str().map(str::trim) else {
            continue;
        };
        let Some(beta) = cells[2].as_u64().filter(|flag| *flag <= 1) else {
            continue;
        };
        if !is_version_name(version_name) || compare_version_names(version_name, MIN_VERSION).is_lt() {
            continue;
        }
        unique.insert(
            version_code,
            CatalogVersion {
                version_code,
                version_name: version_name.to_string(),
                beta: beta == 1,
            },
        );
    }
    if unique.is_empty() {
        return Err("no supported versions in catalog".into());
    }
    let mut versions: Vec<_> = unique.into_values().collect();
    versions.sort_by(|a, b| {
        compare_version_names(&b.version_name, &a.version_name)
            .then_with(|| b.version_code.cmp(&a.version_code))
    });
    Ok(versions)
}

fn is_version_name(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    (3..=4).contains(&parts.len())
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn compare_version_names(a: &str, b: &str) -> Ordering {
    let left: Vec<u64> = a.split('.').map(parse_component).collect();
    let right: Vec<u64> = b.split('.').map(parse_component).collect();
    let len = left.len().max(right.len());
    for index in 0..len {
        let l = left.get(index).copied().unwrap_or(0);
        let r = right.get(index).copied().unwrap_or(0);
        match l.cmp(&r) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

fn parse_component(part: &str) -> u64 {
    part.chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(code: u64, name: &str, beta: u64) -> serde_json::Value {
        serde_json::json!([code, name, beta])
    }

    #[test]
    fn filters_minimum_version_and_bad_rows() {
        let raw = serde_json::to_vec(&vec![
            row(1, "1.20.80.1", 0),
            row(2, "1.21.80.3", 0),
            row(3, "not-a-version", 1),
            serde_json::json!(["x", "1.21.80.4", 0]),
            serde_json::json!([4, "1.21.80.4", 2]),
        ])
        .unwrap();
        let versions = parse(&raw).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version_name, "1.21.80.3");
    }

    #[test]
    fn keeps_latest_row_per_version_code_and_sorts_newest_first() {
        let raw = serde_json::to_vec(&vec![
            row(10, "1.21.80.3", 0),
            row(11, "1.21.90.20", 1),
            row(12, "1.21.90.3", 0),
            row(10, "1.21.80.4", 0),
        ])
        .unwrap();
        let versions = parse(&raw).unwrap();
        let names: Vec<&str> = versions.iter().map(|v| v.version_name.as_str()).collect();
        assert_eq!(names, ["1.21.90.20", "1.21.90.3", "1.21.80.4"]);
        assert!(versions[0].beta);
        assert_eq!(versions[2].version_code, 10);
    }

    #[test]
    fn bundled_catalog_is_complete() {
        let versions = parse(BUNDLED.as_bytes()).unwrap();
        assert!(versions.len() > 10);
        assert!(versions.iter().any(|v| v.version_name == "1.21.80.3"));
    }
}
