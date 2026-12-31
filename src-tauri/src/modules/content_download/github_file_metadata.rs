//! Optional display metadata for exact GitHub release assets.
//! Never use these lookups to resolve or authorize an installation.

use std::{collections::{HashMap, HashSet}, sync::Arc, time::Duration};

use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::{error::KernelError, services::{github_proxy::GithubProxyService, metadata_cache}, state::KernelContext};

use super::model::ContentFile;

const TTL: u64 = 3600;
const MAX_RELEASES_BYTES: usize = 4 * 1024 * 1024;
const RELEASES_PER_PAGE: usize = 50;
const MAX_RELEASE_PAGES: usize = 20;

#[derive(Debug, Deserialize, Serialize)]
struct Release {
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Asset {
    browser_download_url: String,
    size: Option<u64>,
    download_count: Option<u64>,
    updated_at: Option<String>,
}

pub(super) fn github_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https" && url.host_str() == Some("github.com") && url.port().is_none()
        && url.username().is_empty() && url.password().is_none() && url.query().is_none()
        && url.fragment().is_none()).then_some(url)
}

pub(super) fn repository(owner: &str, repo: &str) -> Option<String> {
    let valid = |value: &str| !matches!(value, "" | "." | "..")
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
    (valid(owner) && valid(repo)).then(|| format!("{owner}/{repo}").to_ascii_lowercase())
}

fn asset_url(value: &str) -> Option<(String, Url)> {
    let url = github_url(value)?;
    let repo = {
        let parts: Vec<_> = url.path_segments()?.collect();
        let [owner, repo, "releases", "download", tag, file] = parts.as_slice() else { return None };
        if tag.is_empty() || file.is_empty() { return None; }
        repository(owner, repo)?
    };
    Some((repo, url))
}

async fn fetch_releases(repository: &str, page: usize, proxy: &GithubProxyService) -> Result<Vec<Release>, KernelError> {
    let canonical = format!("https://api.github.com/repos/{repository}/releases?per_page={RELEASES_PER_PAGE}&page={page}");
    for url in proxy.candidates_for(&canonical) {
        let Ok(mut response) = super::http::client().get(url)
            .timeout(Duration::from_secs(5)).send().await.and_then(|r| r.error_for_status()) else { continue };
        let mut bytes = Vec::new();
        let complete = loop {
            match response.chunk().await {
                Ok(Some(chunk)) if chunk.len() <= MAX_RELEASES_BYTES - bytes.len() => bytes.extend_from_slice(&chunk),
                Ok(None) => break true,
                _ => break false,
            }
        };
        if complete {
            if let Ok(releases) = serde_json::from_slice(&bytes) { return Ok(releases); }
        }
    }
    Err(KernelError::Module("github_release_metadata_unavailable".into()))
}

async fn releases_for_assets(kernel: &KernelContext, repo: String, mut pending: HashSet<Url>) -> Vec<Release> {
    let cache_root = kernel.paths().cache_dir();
    let proxy = Arc::clone(kernel.github_proxy());
    let mut result = Vec::new();
    for page in 1..=MAX_RELEASE_PAGES {
        let key = format!("content/github/release-assets/v2/{repo}/{page}");
        let repo = repo.clone();
        let proxy = Arc::clone(&proxy);
        let releases: Result<Vec<Release>, _> = metadata_cache::load_background(cache_root, &key, TTL, move || async move {
            fetch_releases(&repo, page, &proxy).await
        }).await;
        let Ok(releases) = releases else { break };
        let last_page = releases.len() < RELEASES_PER_PAGE;
        for asset in releases.iter().flat_map(|release| &release.assets) {
            if let Some((_, url)) = asset_url(&asset.browser_download_url) { pending.remove(&url); }
        }
        result.extend(releases);
        if pending.is_empty() || last_page { break; }
    }
    result
}

fn fill_from_release_assets(files: &mut [ContentFile], urls: &[Option<String>], releases: &[Release]) {
    let assets: HashMap<_, _> = releases.iter().flat_map(|release| &release.assets)
        .filter_map(|asset| Some((asset_url(&asset.browser_download_url)?.1, asset))).collect();
    for (file, urls) in files.iter_mut().zip(urls) {
        let Some((_, url)) = urls.as_deref().and_then(asset_url) else { continue };
        let Some(asset) = assets.get(&url) else { continue };
        if let Some(size) = asset.size.filter(|size| *size > 0) { file.size = size; }
        file.download_count = asset.download_count;
        if let Some(date) = asset.updated_at.as_deref().filter(|date| chrono::DateTime::parse_from_rfc3339(date).is_ok()) {
            file.published_at_hint = date.to_owned();
        }
    }
}

/// Android and packs already carry exact asset URLs. Query once per repository, not per version.
pub(super) async fn enrich_direct_files(kernel: &KernelContext, files: &mut [ContentFile]) {
    let urls: Vec<_> = files.iter().map(|file| (!file.download_url.is_empty()).then(|| file.download_url.clone())).collect();
    enrich_from_urls(kernel, files, &urls).await;
}

pub(super) async fn enrich_from_urls(kernel: &KernelContext, files: &mut [ContentFile], urls: &[Option<String>]) {
    use futures_util::{stream, StreamExt};
    let mut repos = HashMap::<_, HashSet<_>>::new();
    for (repo, url) in urls.iter().flatten().filter_map(|url| asset_url(url)) {
        repos.entry(repo).or_default().insert(url);
    }
    let mut requests = stream::iter(repos.into_iter().map(|(repo, urls)| releases_for_assets(kernel, repo, urls)))
        .buffer_unordered(4);
    while let Some(releases) = requests.next().await {
        fill_from_release_assets(files, urls, &releases);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_asset_url_preserves_zero_downloads_and_ignores_other_variants() {
        let files = serde_json::json!([{
            "id":"one", "version":"1", "filename":"one", "downloadUrl":"", "size":0,
            "gameVersions":[], "dependencies":[], "releaseType":"release",
            "publishedAtHint":"2026-01-01T01:00:00Z"
        }]);
        let file: Vec<ContentFile> = serde_json::from_value(files).unwrap();
        let mut files = vec![file[0].clone(), file[0].clone()];
        let releases = serde_json::from_value::<Vec<Release>>(serde_json::json!([{"assets":[{
            "browser_download_url":"https://github.com/a/b/releases/download/v1/client.zip",
            "size":1024, "download_count":0, "updated_at":"2026-01-02T01:00:00Z"
        }]}])).unwrap();
        let urls = [Some("https://github.com/a/b/releases/download/v1/client.zip".into()),
            Some("https://github.com/a/b/releases/download/v1/server.zip".into())];
        fill_from_release_assets(&mut files, &urls, &releases);
        assert_eq!((files[0].size, files[0].download_count), (1024, Some(0)));
        assert_eq!(files[0].published_at_hint, "2026-01-02T01:00:00Z");
        assert_eq!((files[1].size, files[1].download_count), (0, None));
        assert_eq!(files[1].published_at_hint, "2026-01-01T01:00:00Z");
    }
}
